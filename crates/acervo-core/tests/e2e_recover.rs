//! Pista G2, escenario 5: corte (pánico) o error inyectado en la N-ésima operación de disco
//! durante la importación, para cada N posible; luego reabrir (recuperación), comprobar que
//! no se perdió contenido ni quedó un parcial, que la base coincide con el disco y que
//! deshacer deja los orígenes bit a bit.

mod e2e_support;

use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering;

use acervo_core::execute::undo_batch;
use acervo_core::model::*;
use e2e_support::*;

/// Escenario reducido (para recorrer todos los N): dos copias de A, B con su gemelo JPG y un
/// video con XML compañero, repartidos en dos discos.
fn small_world(w: &World) -> Vec<std::path::PathBuf> {
    let a = jpeg(&Shot::camera(d_a(), 101));
    w.put("D1/DCIM/IMG_0001.JPG", &a);
    w.put("D2/respaldo/foto.jpg", &a);
    let b = Shot::camera(d_b(), 202);
    w.put("D1/DCIM/_DSC0003.ARW", &arw(&b));
    w.put("D1/DCIM/_DSC0003.JPG", &jpeg(&b));
    w.put("D2/CLIP/C0001.MP4", &mp4(dt(2016, 7, 2, 0, 0, 0).to_unix(), b"XAVC", 1));
    w.put("D2/CLIP/C0001M01.XML", &sony_xml("2016-07-02T15:00:00+01:00"));
    w.put("D2/otra/IMG_5000.JPG", &jpeg(&Shot::camera(dt(2021, 1, 1, 8, 0, 0), 808)));
    vec![w.disk("D1"), w.disk("D2")]
}

/// La base y el disco coinciden: cada ítem registrado existe con su hash y cada archivo de
/// la biblioteca (salvo `.xmp`) está registrado como ítem o compañero.
fn assert_db_matches_disk(w: &World) {
    let mut registered: BTreeMap<String, Option<Vec<u8>>> = BTreeMap::new();
    {
        let conn = w.lib.db().conn();
        let mut stmt = conn.prepare("SELECT rel_path, hash FROM items WHERE pending = 0").unwrap();
        for r in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))).unwrap() {
            let (rel, h) = r.unwrap();
            registered.insert(rel.to_lowercase(), Some(h));
        }
        let mut stmt = conn.prepare("SELECT rel_path FROM companions WHERE pending = 0").unwrap();
        for r in stmt.query_map([], |r| r.get::<_, String>(0)).unwrap() {
            registered.insert(r.unwrap().to_lowercase(), None);
        }
    }
    let files = library_files(w);
    for (rel, h) in &registered {
        let (_, disk_h) = files
            .iter()
            .find(|(k, _)| k.to_lowercase() == *rel)
            .unwrap_or_else(|| panic!("la base registra {rel} pero no está en el disco"));
        if let Some(h) = h {
            assert_eq!(&disk_h.0[..], &h[..], "hash distinto en {rel}");
        }
    }
    for rel in files.keys() {
        if rel.ends_with(".xmp") {
            continue;
        }
        assert!(registered.contains_key(&rel.to_lowercase()), "{rel} está en el disco pero no en la base");
    }
}

fn total_ops(mode: ImportMode, cross_volume: bool) -> usize {
    let w = World::new();
    let roots = small_world(&w);
    let fs = FaultFs::new(if cross_volume { roots.clone() } else { Vec::new() });
    let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, PlanDecisions::default(), &fs, &TestPlatform, None);
    let r = run(&w.lib, &flow, mode, &fs);
    assert!(r.failed.is_empty());
    fs.ops.load(Ordering::SeqCst)
}

fn crash_at_every_step(mode: ImportMode, cross_volume: bool, panic: bool) {
    let total = total_ops(mode, cross_volume);
    assert!(total >= 5, "muy pocas operaciones: {total}");
    for n in 1..=total {
        let mut w = World::new();
        let roots = small_world(&w);
        let before = sources_snapshot(&w);
        let mut fs = FaultFs::new(if cross_volume { roots.clone() } else { Vec::new() });
        let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, PlanDecisions::default(), &fs, &TestPlatform, None);
        fs.fail_at = Some(n);
        fs.panic = panic;
        let outcome = catch_unwind(AssertUnwindSafe(|| run(&w.lib, &flow, mode, &fs)));
        let ctx = format!("{mode:?} entre volúmenes={cross_volume} pánico={panic} N={n}/{total}");
        if !panic {
            let report = outcome.unwrap_or_else(|_| panic!("{ctx}: un error de E/S no debe entrar en pánico"));
            assert!(!report.failed.is_empty() || report.imported > 0, "{ctx}");
        } else {
            assert!(outcome.is_err(), "{ctx}: el pánico inyectado debía propagarse");
        }

        // Reabrir: la recuperación reconcilia el diario con el disco.
        let fs_ok = FaultFs::new(fs.volumes.clone());
        let recovery = w.reopen(&fs_ok);
        assert!(recovery.problems.is_empty(), "{ctx}: {:?}", recovery.problems);
        assert_no_content_lost(&w, &before);
        assert_db_matches_disk(&w);

        // Deshacer lo que haya quedado hecho deja los orígenes bit a bit.
        let batch: i64 = w.lib.db().conn().query_row("SELECT MAX(id) FROM batches", [], |r| r.get(0)).unwrap();
        let state: String =
            w.lib.db().conn().query_row("SELECT state FROM batches WHERE id = ?1", [batch], |r| r.get(0)).unwrap();
        assert_ne!(state, "running", "{ctx}: tras recuperar, el lote no puede seguir en curso");
        if let Ok(undo) = undo_batch(&w.lib, batch, &fs_ok, &no_progress) {
            assert!(undo.problems.is_empty(), "{ctx}: {:?}", undo.problems);
        }
        assert_eq!(sources_snapshot(&w), before, "{ctx}: los orígenes no volvieron bit a bit");
        for (rel, h) in library_files(&w) {
            assert!(rel.ends_with(".xmp"), "{ctx}: quedó {rel} en la biblioteca tras deshacer ({h:?})");
        }
    }
}

#[test]
fn crash_during_copy_import_at_every_step() {
    crash_at_every_step(ImportMode::Copy, false, true);
}

#[test]
fn crash_during_same_volume_move_at_every_step() {
    crash_at_every_step(ImportMode::Move, false, true);
}

#[test]
fn crash_during_cross_volume_move_at_every_step() {
    crash_at_every_step(ImportMode::Move, true, true);
}

#[test]
fn io_error_during_cross_volume_move_at_every_step() {
    crash_at_every_step(ImportMode::Move, true, false);
}

#[test]
fn io_error_during_copy_import_at_every_step() {
    crash_at_every_step(ImportMode::Copy, false, false);
}

#[test]
fn reopening_twice_is_harmless() {
    let mut w = World::new();
    let roots = small_world(&w);
    let before = sources_snapshot(&w);
    let mut fs = FaultFs::new(roots.clone());
    let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, PlanDecisions::default(), &fs, &TestPlatform, None);
    fs.fail_at = Some(4);
    fs.panic = true;
    let _ = catch_unwind(AssertUnwindSafe(|| run(&w.lib, &flow, ImportMode::Move, &fs)));
    let ok = FaultFs::new(roots.clone());
    w.reopen(&ok);
    let lib1 = library_files(&w);
    let src1 = sources_snapshot(&w);
    let second = w.reopen(&ok);
    assert_eq!(second.completed + second.failed + second.reverted, 0, "{second:?}");
    assert_eq!(library_files(&w), lib1);
    assert_eq!(sources_snapshot(&w), src1);
    assert_no_content_lost(&w, &before);
}

#[test]
fn a_corrupted_copy_is_rejected_and_its_source_is_kept() {
    // Un disco que escribe mal la N-ésima copia: esa importación falla, el original queda en
    // su lugar (también al mover entre volúmenes) y nada corrupto entra a la biblioteca.
    for (mode, cross) in [(ImportMode::Copy, false), (ImportMode::Move, true)] {
        for n in 1..=4 {
            let w = World::new();
            let roots = small_world(&w);
            let before = sources_snapshot(&w);
            let mut fs = FaultFs::new(if cross { roots.clone() } else { Vec::new() });
            let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, PlanDecisions::default(), &fs, &TestPlatform, None);
            fs.corrupt_copy_at = Some(n);
            let report = run(&w.lib, &flow, mode, &fs);
            let ctx = format!("{mode:?} entre volúmenes={cross} copia {n}");
            // Falla ese archivo (y su compañero, si lo tiene); el resto sigue.
            assert!(!report.failed.is_empty() && report.failed.len() <= 2, "{ctx}: {:?}", report.failed);
            let src_hashes: std::collections::HashSet<_> = before.values().map(|v| v.0).collect();
            for (rel, h) in library_files(&w) {
                assert!(src_hashes.contains(&h), "{ctx}: entró una copia corrupta: {rel}");
            }
            assert_no_content_lost(&w, &before);
            assert_db_matches_disk(&w);
            let now = sources_snapshot(&w);
            for f in &report.failed {
                let rel = rel_of(&w, std::path::Path::new(&f.path));
                assert_eq!(now.get(&rel), before.get(&rel), "{ctx}: el original de {rel} no quedó intacto");
            }
        }
    }
}
