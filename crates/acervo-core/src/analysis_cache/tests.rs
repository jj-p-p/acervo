//! Pruebas de la caché persistente del análisis (ADR-0017).

use super::*;
use crate::model::{CompanionKind, DateTime};
use std::path::PathBuf;

fn ts(origin: TimeOrigin, basis: TimeBasis) -> Timestamp {
    Timestamp {
        dt: DateTime { year: 2019, month: 3, day: 12, hour: 18, minute: 42, second: 7 },
        basis,
        offset_minutes: Some(-180),
        subsec_ms: Some(123),
        origin,
    }
}

fn full_meta() -> MediaMeta {
    MediaMeta {
        format: Format::Raw(RawKind::Cr3),
        capture: Some(ts(TimeOrigin::ExifOriginal, TimeBasis::Local)),
        digitized: Some(ts(TimeOrigin::ExifDigitized, TimeBasis::Utc)),
        modified: None,
        make: Some("Sony".into()),
        model: Some("ILCE-7M3".into()),
        serial: Some("ñ123".into()),
        lens: None,
        software: Some("Lightroom \"6\"".into()),
        width: Some(6000),
        height: Some(4000),
        orientation: Some(6),
        gps: Some(Gps { lat: -33.456_789_123, lon: -70.648_271_9, alt: Some(520.25) }),
        duration_ms: Some(u64::MAX),
        exposure: Exposure { iso: Some(100), exposure_time: Some((1, 250)), f_number: Some(2.8), focal_mm: Some(35.0) },
        previews: vec![
            Preview { offset: 1 << 40, len: 123_456, width: Some(1616), height: None },
            Preview { offset: 10, len: 20, width: None, height: Some(120) },
        ],
        user_comment: Some("Screenshot".into()),
    }
}

#[test]
fn metadata_round_trips_exactly() {
    let m = full_meta();
    assert_eq!(meta_from_json(&meta_to_json(&m)), Some(m.clone()));
    let mut empty = MediaMeta::empty(Format::Mp4);
    assert_eq!(meta_from_json(&meta_to_json(&empty)), Some(empty.clone()));
    // Todas las fuentes de fecha y todos los formatos sobreviven.
    for (o, _) in ORIGINS {
        empty.capture = Some(ts(o, TimeBasis::Utc));
        assert_eq!(meta_from_json(&meta_to_json(&empty)).unwrap().capture, empty.capture);
    }
    for f in [
        Format::Jpeg,
        Format::Png,
        Format::Gif,
        Format::Bmp,
        Format::Tiff,
        Format::Webp,
        Format::Heif,
        Format::Avif,
        Format::Jxl,
        Format::Raw(RawKind::TiffBased),
        Format::Raw(RawKind::Cr3),
        Format::Raw(RawKind::Raf),
        Format::Raw(RawKind::Other),
        Format::Mp4,
        Format::Mts,
        Format::Avi,
        Format::Mkv,
        Format::Wmv,
        Format::Mpeg,
        Format::Unknown,
    ] {
        assert_eq!(format_from(&format_str(f)), Some(f), "{f:?}");
    }
}

#[test]
fn malformed_metadata_is_rejected_not_guessed() {
    let mut v = meta_to_json(&full_meta());
    v["format"] = json!("cinta");
    assert!(meta_from_json(&v).is_none());
    let mut v = meta_to_json(&full_meta());
    v["width"] = json!(-1);
    assert!(meta_from_json(&v).is_none());
    let mut v = meta_to_json(&full_meta());
    v["capture"]["origin"] = json!("otra");
    assert!(meta_from_json(&v).is_none());
}

struct Env {
    _t: tempfile::TempDir,
    db: PathBuf,
    thumbs: PathBuf,
    src: PathBuf,
}

fn env() -> Env {
    let t = tempfile::tempdir().unwrap();
    let db = t.path().join("cache").join("analisis.db");
    let thumbs = t.path().join("thumbs");
    let src = t.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    Env { db, thumbs, src, _t: t }
}

fn file(dir: &Path, name: &str, size: u64, mtime: Option<i64>) -> SourceFile {
    let ext = name.rsplit('.').next().unwrap().to_ascii_lowercase();
    SourceFile { path: dir.join(name), size, mtime, class: crate::scan::classify(&ext), ext }
}

fn analyzed(f: SourceFile, seed: u8, with_meta: bool) -> Analyzed {
    Analyzed {
        file: f,
        hash: Hash32([seed; 32]),
        meta: with_meta.then(full_meta),
        meta_error: (!with_meta).then(|| "formato desconocido".to_string()),
        sidecar_time: None,
        dhash: Some(0xDEAD_BEEF_0000_0001 ^ seed as u64),
        thumb_dims: Some((320, 213)),
        content_id: 77,
    }
}

fn same(a: &Analyzed, b: &Analyzed) {
    assert_eq!(a.file, b.file);
    assert_eq!(a.hash, b.hash);
    assert_eq!(a.meta, b.meta);
    assert_eq!(a.meta_error, b.meta_error);
    assert_eq!(a.dhash, b.dhash);
    assert_eq!(a.thumb_dims, b.thumb_dims);
}

#[test]
fn hit_only_when_path_size_and_mtime_match() {
    let e = env();
    let f = file(&e.src, "IMG_0001.JPG", 1000, Some(1_600_000_000));
    let a = analyzed(f.clone(), 1, true);
    {
        let c = AnalysisCache::open(&e.db).unwrap();
        c.put(&a, false);
        c.flush().unwrap();
    }
    let c = AnalysisCache::open(&e.db).unwrap();
    let got = c.get(&f, &e.thumbs).expect("misma ruta, tamaño y fecha");
    same(&got, &a);
    assert_eq!(got.content_id, 0, "content_id lo asigna dedupe, nunca la caché");
    // La ruta se compara normalizada (mayúsculas y separadores de Windows).
    let mut upper = f.clone();
    upper.path = PathBuf::from(f.path.to_string_lossy().to_uppercase().replace('\\', "/"));
    assert!(c.get(&upper, &e.thumbs).is_some());
    // Cualquier cambio de tamaño o fecha obliga a releer.
    assert!(c.get(&SourceFile { size: 1001, ..f.clone() }, &e.thumbs).is_none());
    assert!(c.get(&SourceFile { mtime: Some(1_600_000_001), ..f.clone() }, &e.thumbs).is_none());
    assert!(c.get(&SourceFile { mtime: None, ..f.clone() }, &e.thumbs).is_none());
    assert!(c.get(&file(&e.src, "IMG_0002.JPG", 1000, Some(1_600_000_000)), &e.thumbs).is_none());
}

#[test]
fn files_without_mtime_are_not_stored() {
    let e = env();
    let c = AnalysisCache::open(&e.db).unwrap();
    c.put(&analyzed(file(&e.src, "a.jpg", 5, None), 1, true), false);
    c.flush().unwrap();
    assert!(c.is_empty());
    assert!(cacheable(&file(&e.src, "a.jpg", 5, Some(1))));
    assert!(!cacheable(&file(&e.src, "a.jpg", 5, None)));
    assert!(!cacheable(&file(&e.src, "notas.txt", 5, Some(1))));
    assert!(cacheable(&SourceFile { class: FileClass::Companion(CompanionKind::Xmp), ..file(&e.src, "a.xmp", 5, Some(1)) }));
}

#[test]
fn a_missing_thumbnail_turns_a_hit_into_a_miss() {
    let e = env();
    let f = file(&e.src, "a.jpg", 10, Some(5));
    let a = analyzed(f.clone(), 9, true);
    let c = AnalysisCache::open(&e.db).unwrap();
    c.put(&a, true);
    c.flush().unwrap();
    assert!(c.get(&f, &e.thumbs).is_none(), "la miniatura no está: hay que regenerarla");
    let thumb = crate::pipeline::thumb_path(&e.thumbs, &a.hash);
    std::fs::create_dir_all(thumb.parent().unwrap()).unwrap();
    std::fs::write(&thumb, b"x").unwrap();
    assert!(c.get(&f, &e.thumbs).is_some());
}

#[test]
fn results_are_written_in_batches_and_survive_a_hard_close() {
    let e = env();
    let c = AnalysisCache::open(&e.db).unwrap();
    for i in 0..BATCH + 3 {
        c.put(&analyzed(file(&e.src, &format!("f{i}.jpg"), 10, Some(1)), (i % 250) as u8, false), false);
    }
    // Cierre abrupto: sin `flush` ni `Drop`. Lo del lote completo ya está en disco.
    std::mem::forget(c);
    let c = AnalysisCache::open(&e.db).unwrap();
    assert_eq!(c.len(), BATCH);
}

#[test]
fn drop_flushes_what_is_pending() {
    let e = env();
    {
        let c = AnalysisCache::open(&e.db).unwrap();
        c.put(&analyzed(file(&e.src, "a.jpg", 10, Some(1)), 1, false), false);
        assert_eq!(c.len(), 0, "todavía en memoria");
    }
    assert_eq!(AnalysisCache::open(&e.db).unwrap().len(), 1);
}

#[test]
fn a_corrupted_file_is_discarded_and_rebuilt() {
    let e = env();
    std::fs::create_dir_all(e.db.parent().unwrap()).unwrap();
    std::fs::write(&e.db, b"esto no es una base de datos SQLite, solo basura".repeat(100)).unwrap();
    let c = AnalysisCache::open(&e.db).expect("se recrea");
    assert!(c.is_empty());
    let f = file(&e.src, "a.jpg", 10, Some(1));
    c.put(&analyzed(f.clone(), 3, true), false);
    c.flush().unwrap();
    assert!(c.get(&f, &e.thumbs).is_some());
}

#[test]
fn an_unknown_schema_is_discarded() {
    let e = env();
    let f = file(&e.src, "a.jpg", 10, Some(1));
    {
        let c = AnalysisCache::open(&e.db).unwrap();
        c.put(&analyzed(f.clone(), 3, true), false);
        c.flush().unwrap();
        c.conn.lock().unwrap().pragma_update(None, "user_version", 99).unwrap();
    }
    let c = AnalysisCache::open(&e.db).unwrap();
    assert!(c.is_empty(), "un esquema que no se entiende no se usa");
    assert!(c.get(&f, &e.thumbs).is_none());
}

#[test]
fn another_analysis_engine_version_empties_the_cache() {
    let e = env();
    let f = file(&e.src, "a.jpg", 10, Some(1));
    {
        let c = AnalysisCache::open(&e.db).unwrap();
        c.put(&analyzed(f.clone(), 3, true), false);
        c.flush().unwrap();
        c.conn.lock().unwrap().execute("UPDATE info SET v = '0.0.0+0' WHERE k = 'engine'", []).unwrap();
    }
    let c = AnalysisCache::open(&e.db).unwrap();
    assert!(c.get(&f, &e.thumbs).is_none());
    assert!(c.is_empty());
}

#[test]
fn an_unreadable_entry_is_a_miss() {
    let e = env();
    let f = file(&e.src, "a.jpg", 10, Some(1));
    let c = AnalysisCache::open(&e.db).unwrap();
    c.put(&analyzed(f.clone(), 3, true), false);
    c.flush().unwrap();
    c.conn.lock().unwrap().execute("UPDATE entries SET data = '{\"meta\": 5}'", []).unwrap();
    assert!(c.get(&f, &e.thumbs).is_none());
    c.put(&analyzed(f.clone(), 3, true), false);
    c.flush().unwrap();
    assert!(c.get(&f, &e.thumbs).is_some());
    c.conn.lock().unwrap().execute("UPDATE entries SET hash = x'0102'", []).unwrap();
    assert!(c.get(&f, &e.thumbs).is_none());
}
