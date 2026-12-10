//! Plan tests: one per rule from ADR-0003 to ADR-0006.

use super::*;
use crate::model::{Hash32, ResolvedDate, SourceFile};
use acervo_meta::{Format, MediaMeta, RawKind, TimeBasis, Timestamp};

const NOW: i64 = 1_800_000_000;

fn utc_minus3(u: i64) -> DateTime {
    DateTime::from_unix(u - 3 * 3600)
}

fn dt(y: i32, mo: u8, d: u8, h: u8, mi: u8, s: u8) -> DateTime {
    DateTime::new(y, mo, d, h, mi, s).unwrap()
}

/// File with content `content` (same content = same hash and content_id).
fn file(path: &str, content: u32) -> Analyzed {
    let p = PathBuf::from(path);
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let class = crate::scan::classify(&ext);
    let format = match class {
        FileClass::Media(MediaKind::Raw) => Some(Format::Raw(RawKind::TiffBased)),
        FileClass::Media(MediaKind::Video) => Some(if ext == "mts" { Format::Mts } else { Format::Mp4 }),
        FileClass::Media(MediaKind::Image) => Some(if ext == "png" { Format::Png } else { Format::Jpeg }),
        _ => None,
    };
    Analyzed {
        file: SourceFile { path: p, size: 1000 + content as u64, mtime: None, ext, class },
        hash: Hash32([content as u8; 32]),
        meta: format.map(MediaMeta::empty),
        meta_error: None,
        sidecar_time: None,
        dhash: None,
        thumb_dims: None,
        content_id: content,
    }
}

fn exif(mut a: Analyzed, d: DateTime, make: Option<&str>, model: Option<&str>) -> Analyzed {
    let m = a.meta.as_mut().unwrap();
    m.capture = Some(Timestamp { dt: d, basis: TimeBasis::Local, offset_minutes: None, subsec_ms: None, origin: TimeOrigin::ExifOriginal });
    m.make = make.map(String::from);
    m.model = model.map(String::from);
    a
}

fn video_time(mut a: Analyzed, d: DateTime, origin: TimeOrigin) -> Analyzed {
    a.meta.as_mut().unwrap().capture =
        Some(Timestamp { dt: d, basis: TimeBasis::Local, offset_minutes: None, subsec_ms: None, origin });
    a
}

fn visual(mut a: Analyzed, h: u64, w: u32, hh: u32) -> Analyzed {
    a.dhash = Some(h);
    a.thumb_dims = Some((w, hh));
    a
}

struct Ctx {
    library: LibraryIndex,
    lib_items: HashMap<u32, i64>,
    near: Vec<NearGroup>,
    decisions: PlanDecisions,
}

impl Ctx {
    fn new() -> Self {
        Self { library: LibraryIndex::default(), lib_items: HashMap::new(), near: Vec::new(), decisions: PlanDecisions::default() }
    }

    fn build(&self, an: &[Analyzed]) -> Plan {
        build(&PlanInput {
            analyzed: an,
            library: &self.library,
            library_items_by_content: &self.lib_items,
            near_groups: &self.near,
            decisions: &self.decisions,
            utc_to_local: &utc_minus3,
            now_unix: NOW,
            other_files: 0,
        })
    }
}

fn plan(an: &[Analyzed]) -> Plan {
    Ctx::new().build(an)
}

fn entry<'a>(p: &'a Plan, src: &str) -> &'a PlanEntry {
    p.entries.iter().find(|e| e.source == Path::new(src)).unwrap_or_else(|| panic!("sin entrada para {src}"))
}

fn dest(p: &Plan, src: &str) -> String {
    match &entry(p, src).action {
        PlanAction::Import { dest_rel, .. } => dest_rel.clone(),
        PlanAction::Companion { dest_rel, .. } => dest_rel.clone(),
        a => panic!("{src} no entra: {a:?}"),
    }
}

fn excluded(p: &Plan, src: &str) -> (ExclusionReason, Option<String>, Option<i64>) {
    match &entry(p, src).action {
        PlanAction::Exclude { reason, keeper, library_item } => {
            (*reason, keeper.map(|k| p.entries[k].source.to_string_lossy().into_owned()), *library_item)
        }
        a => panic!("{src} no está excluido: {a:?}"),
    }
}

// ------------------------------------------------------------------ nombres y fechas

#[test]
fn dated_photo_goes_to_month_folder_with_normalized_extension() {
    let p = plan(&[exif(file("C:/f/IMG_1.JPEG", 1), dt(2019, 3, 12, 18, 42, 7), None, None)]);
    assert_eq!(dest(&p, "C:/f/IMG_1.JPEG"), "2019/03/2019-03-12 18.42.07.jpg");
    match &entry(&p, "C:/f/IMG_1.JPEG").action {
        PlanAction::Import { category, date, .. } => {
            assert_eq!(*category, Category::Dated);
            assert_eq!(*date, Some(ResolvedDate { dt: dt(2019, 3, 12, 18, 42, 7), source: crate::model::DateSource::Exif }));
        }
        _ => unreachable!(),
    }
}

#[test]
fn same_second_from_two_cameras_gets_deterministic_suffixes() {
    let d = dt(2019, 3, 12, 18, 42, 7);
    let an = vec![
        exif(file("C:/a/DSC1.JPG", 1), d, Some("Sony"), Some("ILCE-6000")),
        exif(file("C:/b/IMG1.JPG", 2), d, Some("Canon"), Some("EOS")),
    ];
    let p = plan(&an);
    assert_eq!(dest(&p, "C:/b/IMG1.JPG"), "2019/03/2019-03-12 18.42.07.jpg");
    assert_eq!(dest(&p, "C:/a/DSC1.JPG"), "2019/03/2019-03-12 18.42.07_2.jpg");
    let mut rev = an.clone();
    rev.reverse();
    let p2 = plan(&rev);
    assert_eq!(dest(&p2, "C:/b/IMG1.JPG"), "2019/03/2019-03-12 18.42.07.jpg");
}

#[test]
fn subsecond_orders_before_camera() {
    let d = dt(2019, 3, 12, 18, 42, 7);
    let mut x = exif(file("C:/a/x.jpg", 1), d, Some("Canon"), Some("A"));
    x.meta.as_mut().unwrap().capture.as_mut().unwrap().subsec_ms = Some(500);
    let mut y = exif(file("C:/a/y.jpg", 2), d, Some("Sony"), Some("B"));
    y.meta.as_mut().unwrap().capture.as_mut().unwrap().subsec_ms = Some(100);
    let p = plan(&[x, y]);
    assert_eq!(dest(&p, "C:/a/y.jpg"), "2019/03/2019-03-12 18.42.07.jpg");
    assert_eq!(dest(&p, "C:/a/x.jpg"), "2019/03/2019-03-12 18.42.07_2.jpg");
}

#[test]
fn same_day_names_without_time_get_suffixes_in_name_order() {
    // Folders in reverse order of name: the name rules, not the full path.
    let an = vec![
        file("C:/a/IMG-20201120-WA0017.jpg", 3),
        file("C:/b/IMG-20201120-WA0016.jpg", 2),
        file("C:/c/IMG-20201120-WA0015.jpg", 1),
        file("C:/d/IMG-20201121-WA0001.jpg", 4),
    ];
    for input in [an.clone(), an.iter().rev().cloned().collect::<Vec<_>>()] {
        let p = plan(&input);
        assert_eq!(dest(&p, "C:/c/IMG-20201120-WA0015.jpg"), "2020/11/2020-11-20 00.00.00.jpg");
        assert_eq!(dest(&p, "C:/b/IMG-20201120-WA0016.jpg"), "2020/11/2020-11-20 00.00.00_2.jpg");
        assert_eq!(dest(&p, "C:/a/IMG-20201120-WA0017.jpg"), "2020/11/2020-11-20 00.00.00_3.jpg");
        assert_eq!(dest(&p, "C:/d/IMG-20201121-WA0001.jpg"), "2020/11/2020-11-21 00.00.00.jpg");
        match &entry(&p, "C:/c/IMG-20201120-WA0015.jpg").action {
            PlanAction::Import { category, date, .. } => {
                assert_eq!(*category, Category::Dated);
                assert_eq!(date.unwrap().source, crate::model::DateSource::FileNameDateOnly);
            }
            a => panic!("{a:?}"),
        }
    }
}

#[test]
fn library_stems_are_respected() {
    let mut c = Ctx::new();
    c.library.taken_stems.insert("2019/03/2019-03-12 18.42.07".into());
    let p = c.build(&[exif(file("C:/a/x.arw", 1), dt(2019, 3, 12, 18, 42, 7), None, None)]);
    assert_eq!(dest(&p, "C:/a/x.arw"), "2019/03/2019-03-12 18.42.07_2.arw");
}

#[test]
fn two_cards_with_00001_mts_never_collide() {
    let an = vec![
        video_time(file("D:/card1/AVCHD/00001.MTS", 1), dt(2016, 5, 1, 10, 0, 0), TimeOrigin::AvchdMdpm),
        video_time(file("E:/card2/AVCHD/00001.MTS", 2), dt(2017, 8, 9, 11, 30, 5), TimeOrigin::AvchdMdpm),
    ];
    let p = plan(&an);
    assert_eq!(dest(&p, "D:/card1/AVCHD/00001.MTS"), "2016/05/2016-05-01 10.00.00.mts");
    assert_eq!(dest(&p, "E:/card2/AVCHD/00001.MTS"), "2017/08/2017-08-09 11.30.05.mts");
    assert_eq!(p.summary.videos, 2);
}

// ------------------------------------------------------------------ duplicados

#[test]
fn four_copies_import_once_with_date_from_any_name() {
    let an = vec![
        file("C:/fotos/viejas/foto.jpg", 1),
        file("C:/w/IMG_20190312_184207.jpg", 1),
        file("D:/respaldo/2019/copia de foto.jpg", 1),
        file("C:/x/a.jpg", 1),
    ];
    let p = plan(&an);
    assert_eq!(dest(&p, "C:/x/a.jpg"), "2019/03/2019-03-12 18.42.07.jpg");
    for s in ["C:/fotos/viejas/foto.jpg", "C:/w/IMG_20190312_184207.jpg", "D:/respaldo/2019/copia de foto.jpg"] {
        assert_eq!(excluded(&p, s), (ExclusionReason::Duplicate, Some("C:/x/a.jpg".into()), None));
    }
    assert_eq!(p.summary.duplicates, 3);
    assert_eq!(p.summary.to_import, 1);
}

#[test]
fn content_already_in_library_is_excluded() {
    let mut c = Ctx::new();
    c.lib_items.insert(1, 77);
    let p = c.build(&[file("C:/a.jpg", 1), file("C:/b/a.jpg", 1)]);
    assert_eq!(excluded(&p, "C:/a.jpg"), (ExclusionReason::AlreadyInLibrary, None, Some(77)));
    assert_eq!(excluded(&p, "C:/b/a.jpg"), (ExclusionReason::AlreadyInLibrary, None, Some(77)));
    assert_eq!(p.summary.already_in_library, 2);
}

// ------------------------------------------------------------------ gemelos RAW + JPG

const H: u64 = 0x0F0F_F0F0_1234_5678;

fn raw(path: &str, content: u32, d: DateTime) -> Analyzed {
    visual(exif(file(path, content), d, Some("SONY"), Some("ILCE-6000")), H, 4000, 6000)
}

fn jpg(path: &str, content: u32, d: DateTime) -> Analyzed {
    visual(exif(file(path, content), d, Some("SONY"), Some("ILCE-6000")), H ^ 0b1111, 6000, 4000)
}

const D0: (i32, u8, u8, u8, u8, u8) = (2019, 3, 12, 18, 42, 7);

fn d0() -> DateTime {
    dt(D0.0, D0.1, D0.2, D0.3, D0.4, D0.5)
}

/// Clone class of the JPG with respect to the RAW (`None` if it is imported as its own photo).
fn clone_class(raw_a: Analyzed, jpg_a: Analyzed) -> Option<ExclusionReason> {
    let rp = raw_a.file.path.to_string_lossy().into_owned();
    let jp = jpg_a.file.path.to_string_lossy().into_owned();
    let p = plan(&[raw_a, jpg_a]);
    assert!(matches!(entry(&p, &rp).action, PlanAction::Import { .. }), "el RAW siempre entra");
    match &entry(&p, &jp).action {
        PlanAction::Exclude { reason, keeper, .. } => {
            assert_eq!(p.entries[keeper.unwrap()].source, Path::new(&rp));
            Some(*reason)
        }
        PlanAction::Import { .. } => None,
        a => panic!("{a:?}"),
    }
}

fn is_twin(raw_a: Analyzed, jpg_a: Analyzed) -> bool {
    clone_class(raw_a, jpg_a) == Some(ExclusionReason::RawTwin)
}

#[test]
fn raw_twin_when_everything_matches_even_in_another_folder_and_rotated() {
    assert!(is_twin(raw("C:/a/DSC01234.ARW", 1, d0()), jpg("C:/a/DSC01234.JPG", 2, d0())));
    assert!(is_twin(raw("C:/raw/dsc01234.arw", 1, d0()), jpg("C:/jpg/DSC01234.JPG", 2, d0())));
    // Equal aspect ratio (not inverted) also counts; HEIC is also a candidate.
    let j = visual(jpg("C:/a/DSC01234.HEIC", 2, d0()), H, 4000, 6000);
    assert!(is_twin(raw("C:/a/DSC01234.ARW", 1, d0()), j));
}

#[test]
fn raw_twin_requires_same_stem_and_a_renamed_camera_jpg_is_kept() {
    assert!(!is_twin(raw("C:/a/DSC01234.ARW", 1, d0()), jpg("C:/a/DSC01235.JPG", 2, d0())));
    // A JPG from the same camera with camera Software cannot be an export (review,
    // finding 4): without the RAW's stem there is no way to distinguish it from another shot of a
    // burst, so it is imported as its own photo.
    assert_eq!(clone_class(raw("C:/a/DSC01234.ARW", 1, d0()), jpg("C:/b/vacaciones 3.JPG", 2, d0())), None);
}

#[test]
fn raw_twin_requires_same_capture_second() {
    assert!(!is_twin(raw("C:/a/X.ARW", 1, d0()), jpg("C:/a/X.JPG", 2, dt(2019, 3, 12, 18, 42, 8))));
    let mut j = jpg("C:/a/X.JPG", 2, d0());
    j.meta.as_mut().unwrap().capture = None;
    assert!(!is_twin(raw("C:/a/X.ARW", 1, d0()), j));
}

#[test]
fn raw_twin_requires_same_subsecond_when_both_have_it() {
    let set = |mut a: Analyzed, ms: u16| {
        a.meta.as_mut().unwrap().capture.as_mut().unwrap().subsec_ms = Some(ms);
        a
    };
    assert!(!is_twin(set(raw("C:/a/X.ARW", 1, d0()), 100), set(jpg("C:/a/X.JPG", 2, d0()), 200)));
    assert!(is_twin(set(raw("C:/a/X.ARW", 1, d0()), 100), set(jpg("C:/a/X.JPG", 2, d0()), 100)));
    assert!(is_twin(set(raw("C:/a/X.ARW", 1, d0()), 100), jpg("C:/a/X.JPG", 2, d0())));
}

#[test]
fn raw_twin_requires_make_and_model_present_and_equal() {
    // The JPG lacks the camera: it is not a twin, but it is an export (derived).
    let mut j = jpg("C:/a/X.JPG", 2, d0());
    j.meta.as_mut().unwrap().make = None;
    assert_eq!(clone_class(raw("C:/a/X.ARW", 1, d0()), j), Some(ExclusionReason::Export));
    let mut j = jpg("C:/a/X.JPG", 2, d0());
    j.meta.as_mut().unwrap().model = None;
    assert_eq!(clone_class(raw("C:/a/X.ARW", 1, d0()), j), Some(ExclusionReason::Export));
    // The RAW lacks the camera or the camera differs: own photo.
    let mut r = raw("C:/a/X.ARW", 1, d0());
    r.meta.as_mut().unwrap().make = None;
    assert_eq!(clone_class(r, jpg("C:/a/X.JPG", 2, d0())), None);
    let mut j = jpg("C:/a/X.JPG", 2, d0());
    j.meta.as_mut().unwrap().model = Some("ILCE-6400".into());
    assert_eq!(clone_class(raw("C:/a/X.ARW", 1, d0()), j), None);
    let mut j = jpg("C:/a/X.JPG", 2, d0());
    j.meta.as_mut().unwrap().make = Some("Canon".into());
    assert_eq!(clone_class(raw("C:/a/X.ARW", 1, d0()), j), None);
    // Case and spaces do not matter.
    let mut j = jpg("C:/a/X.JPG", 2, d0());
    j.meta.as_mut().unwrap().make = Some(" sony ".into());
    assert!(is_twin(raw("C:/a/X.ARW", 1, d0()), j));
}

#[test]
fn raw_twin_requires_same_serial_when_both_have_it() {
    let ser = |mut a: Analyzed, s: &str| {
        a.meta.as_mut().unwrap().serial = Some(s.into());
        a
    };
    assert!(!is_twin(ser(raw("C:/a/X.ARW", 1, d0()), "111"), ser(jpg("C:/a/X.JPG", 2, d0()), "222")));
    assert!(is_twin(ser(raw("C:/a/X.ARW", 1, d0()), "111"), ser(jpg("C:/a/X.JPG", 2, d0()), "111")));
    assert!(is_twin(ser(raw("C:/a/X.ARW", 1, d0()), "111"), jpg("C:/a/X.JPG", 2, d0())));
}

#[test]
fn edited_jpg_with_other_software_is_an_export_not_a_twin() {
    let soft = |mut a: Analyzed, s: Option<&str>| {
        a.meta.as_mut().unwrap().software = s.map(String::from);
        a
    };
    let r = || soft(raw("C:/a/X.ARW", 1, d0()), Some("ILCE-6000 v3.20"));
    assert_eq!(
        clone_class(r(), soft(jpg("C:/a/X.JPG", 2, d0()), Some("Adobe Photoshop Lightroom Classic 12.0"))),
        Some(ExclusionReason::Export)
    );
    assert!(is_twin(r(), soft(jpg("C:/a/X.JPG", 2, d0()), Some("ILCE-6000 v3.20"))));
    assert!(is_twin(r(), soft(jpg("C:/a/X.JPG", 2, d0()), None)));
    assert!(!is_twin(soft(raw("C:/a/X.ARW", 1, d0()), None), soft(jpg("C:/a/X.JPG", 2, d0()), Some("Algo"))));
}

#[test]
fn raw_twin_requires_visual_match() {
    // Distancia 12 vale, 13 no.
    let r = || raw("C:/a/X.ARW", 1, d0());
    assert!(is_twin(r(), visual(jpg("C:/a/X.JPG", 2, d0()), H ^ 0xFFF, 6000, 4000)));
    assert!(!is_twin(r(), visual(jpg("C:/a/X.JPG", 2, d0()), H ^ 0x1FFF, 6000, 4000)));
    // Without a dHash on either one: they are not twins.
    let mut j = jpg("C:/a/X.JPG", 2, d0());
    j.dhash = None;
    assert!(!is_twin(r(), j));
    let mut rr = r();
    rr.dhash = None;
    assert!(!is_twin(rr, jpg("C:/a/X.JPG", 2, d0())));
    // Aspect ratio: 2 % is fine (direct or inverted), more is not.
    assert!(is_twin(r(), visual(jpg("C:/a/X.JPG", 2, d0()), H, 6000, 4080)));
    assert!(!is_twin(r(), visual(jpg("C:/a/X.JPG", 2, d0()), H, 6000, 4500)));
    assert!(!is_twin(r(), visual(jpg("C:/a/X.JPG", 2, d0()), H, 4000, 4000)));
}

#[test]
fn five_dsc0003_from_different_shoots_pair_only_with_their_own_raw() {
    let days = [1u8, 2, 3, 4, 5];
    let mut an = Vec::new();
    for (n, d) in days.iter().enumerate() {
        let when = dt(2020, 1, *d, 10, 0, 0);
        an.push(raw(&format!("C:/s{n}/_DSC0003.ARW"), 10 + n as u32, when));
        an.push(jpg(&format!("C:/s{n}/_DSC0003.JPG"), 20 + n as u32, when));
    }
    // A sixth JPG with the same name but from another day: independent photo.
    an.push(jpg("C:/otro/_DSC0003.JPG", 99, dt(2021, 6, 6, 6, 6, 6)));
    let p = plan(&an);
    for (n, d) in days.iter().enumerate() {
        assert_eq!(dest(&p, &format!("C:/s{n}/_DSC0003.ARW")), format!("2020/01/2020-01-0{d} 10.00.00.arw"));
        let (reason, keeper, _) = excluded(&p, &format!("C:/s{n}/_DSC0003.JPG"));
        assert_eq!(reason, ExclusionReason::RawTwin);
        assert_eq!(keeper, Some(format!("C:/s{n}/_DSC0003.ARW")));
    }
    assert_eq!(dest(&p, "C:/otro/_DSC0003.JPG"), "2021/06/2021-06-06 06.06.06.jpg");
    assert_eq!(p.summary.raw_twins, 5);
}

#[test]
fn jpg_matching_two_distinct_raws_pairs_with_none() {
    let an = vec![raw("C:/a/X.ARW", 1, d0()), raw("C:/b/X.ARW", 2, d0()), jpg("C:/a/X.JPG", 3, d0())];
    let p = plan(&an);
    assert!(matches!(entry(&p, "C:/a/X.JPG").action, PlanAction::Import { .. }));
    // Identical copies of the same RAW do not count as two RAWs.
    let an = vec![raw("C:/a/X.ARW", 1, d0()), raw("C:/b/X.ARW", 1, d0()), jpg("C:/a/X.JPG", 3, d0())];
    let p = plan(&an);
    assert_eq!(excluded(&p, "C:/a/X.JPG").0, ExclusionReason::RawTwin);
}

#[test]
fn copies_of_a_twin_jpg_are_also_out() {
    let an = vec![raw("C:/a/X.ARW", 1, d0()), jpg("C:/a/X.JPG", 2, d0()), jpg("D:/respaldo/renombrada.JPG", 2, d0())];
    let p = plan(&an);
    assert_eq!(excluded(&p, "C:/a/X.JPG").0, ExclusionReason::RawTwin);
    assert_eq!(excluded(&p, "D:/respaldo/renombrada.JPG").0, ExclusionReason::RawTwin);
}

#[test]
fn twin_of_a_raw_already_in_library_stays_out() {
    let mut c = Ctx::new();
    c.lib_items.insert(1, 5);
    let p = c.build(&[raw("C:/a/X.ARW", 1, d0()), jpg("C:/a/X.JPG", 2, d0())]);
    assert_eq!(excluded(&p, "C:/a/X.ARW"), (ExclusionReason::AlreadyInLibrary, None, Some(5)));
    assert_eq!(excluded(&p, "C:/a/X.JPG"), (ExclusionReason::RawTwin, None, Some(5)));
}

#[test]
fn twin_of_a_raw_in_excluded_folder_is_imported() {
    let mut c = Ctx::new();
    c.decisions.excluded_dirs.push(PathBuf::from("C:/raws"));
    let p = c.build(&[raw("C:/raws/X.ARW", 1, d0()), jpg("C:/a/X.JPG", 2, d0())]);
    assert!(matches!(entry(&p, "C:/a/X.JPG").action, PlanAction::Import { .. }));
}

// ------------------------------------------------------------------ companions

#[test]
fn sony_xml_follows_its_video() {
    let v = video_time(file("C:/M4ROOT/CLIP/C0001.MP4", 1), dt(2018, 2, 3, 4, 5, 6), TimeOrigin::QuickTimeMvhd);
    let mut v = v;
    v.meta.as_mut().unwrap().capture.as_mut().unwrap().basis = TimeBasis::Local;
    let p = plan(&[v, file("C:/M4ROOT/CLIP/C0001M01.XML", 2)]);
    assert_eq!(dest(&p, "C:/M4ROOT/CLIP/C0001.MP4"), "2018/02/2018-02-03 04.05.06.mp4");
    assert_eq!(dest(&p, "C:/M4ROOT/CLIP/C0001M01.XML"), "2018/02/2018-02-03 04.05.06.xml");
    match entry(&p, "C:/M4ROOT/CLIP/C0001M01.XML").action {
        PlanAction::Companion { primary, kind, .. } => {
            assert_eq!(kind, CompanionKind::SonyXml);
            assert_eq!(p.entries[primary].source, Path::new("C:/M4ROOT/CLIP/C0001.MP4"));
        }
        _ => unreachable!(),
    }
    assert_eq!(p.summary.companions, 1);
}

#[test]
fn companion_of_excluded_primary_stays_out_with_its_own_reason() {
    let an = vec![
        file("C:/a/C0001.MP4", 1),
        file("C:/a/C0001M01.XML", 5),
        file("C:/b/C0001.MP4", 1),
        file("C:/b/C0001M01.XML", 6),
    ];
    let p = plan(&an);
    assert_eq!(excluded(&p, "C:/b/C0001.MP4"), (ExclusionReason::Duplicate, Some("C:/a/C0001.MP4".into()), None));
    // Review, finding 3: the companion does not inherit the clone class (never proposed for
    // deletion); it is left out with its own reason and points to its primary.
    assert_eq!(
        excluded(&p, "C:/b/C0001M01.XML"),
        (ExclusionReason::CompanionOfExcluded, Some("C:/b/C0001.MP4".into()), None)
    );
    assert!(matches!(entry(&p, "C:/a/C0001M01.XML").action, PlanAction::Companion { .. }));
    // Excluded companions do not count as media duplicates.
    assert_eq!(p.summary.duplicates, 1);
}

#[test]
fn orphan_companions_are_left_alone() {
    let p = plan(&[file("C:/a/nada.xmp", 1), file("C:/a/C0009M01.XML", 2), file("C:/a/notas.XML", 3)]);
    assert!(p.entries.is_empty());
    assert_eq!(p.summary.other_files, 3);
    assert_eq!(p.summary.scanned, 3);
}

#[test]
fn xmp_thm_aae_srt_rules() {
    let d = d0();
    let an = vec![
        raw("C:/a/DSC1.ARW", 1, d),
        visual(exif(file("C:/a/DSC1.JPG", 2), dt(2020, 1, 1, 0, 0, 0), None, None), 1, 3, 2),
        file("C:/a/DSC1.xmp", 3),
        file("C:/a/DSC1.JPG.xmp", 4),
        video_time(file("C:/v/00001.MTS", 5), dt(2016, 1, 1, 1, 1, 1), TimeOrigin::AvchdMdpm),
        file("C:/v/00001.THM", 6),
        exif(file("C:/i/IMG_7.HEIC", 7), dt(2022, 2, 2, 2, 2, 2), None, None),
        file("C:/i/IMG_7.AAE", 8),
        {
            let mut v = video_time(file("C:/d/DJI_1.MP4", 9), dt(2023, 3, 3, 3, 3, 3), TimeOrigin::QuickTimeMvhd);
            v.meta.as_mut().unwrap().capture.as_mut().unwrap().basis = TimeBasis::Utc;
            v
        },
        file("C:/d/DJI_1.SRT", 10),
    ];
    let p = plan(&an);
    assert_eq!(dest(&p, "C:/a/DSC1.xmp"), "2019/03/2019-03-12 18.42.07.xmp");
    assert_eq!(dest(&p, "C:/a/DSC1.JPG.xmp"), "2020/01/2020-01-01 00.00.00.xmp");
    assert_eq!(dest(&p, "C:/v/00001.THM"), "2016/01/2016-01-01 01.01.01.thm");
    assert_eq!(dest(&p, "C:/i/IMG_7.AAE"), "2022/02/2022-02-02 02.02.02.aae");
    // mvhd es UTC: 03:03:03 UTC = 00:03:03 local (-3).
    assert_eq!(dest(&p, "C:/d/DJI_1.SRT"), "2023/03/2023-03-03 00.03.03.srt");
}

#[test]
fn live_photo_video_joins_its_image_only_when_close_in_time() {
    let img = exif(file("C:/i/IMG_1.HEIC", 1), dt(2022, 2, 2, 2, 2, 2), None, None);
    let mov = |s: u8| video_time(file("C:/i/IMG_1.MOV", 2), dt(2022, 2, 2, 2, 2, s), TimeOrigin::AppleCreationDate);
    let p = plan(&[img.clone(), mov(5)]);
    assert_eq!(dest(&p, "C:/i/IMG_1.MOV"), "2022/02/2022-02-02 02.02.02.mov");
    assert!(matches!(entry(&p, "C:/i/IMG_1.MOV").action, PlanAction::Companion { kind: CompanionKind::LiveVideo, .. }));
    assert_eq!(p.summary.videos, 0);
    let p = plan(&[img, mov(6)]);
    assert_eq!(dest(&p, "C:/i/IMG_1.MOV"), "2022/02/2022-02-02 02.02.06.mov");
    assert!(matches!(entry(&p, "C:/i/IMG_1.MOV").action, PlanAction::Import { .. }));
}

#[test]
fn live_video_copies_elsewhere_are_duplicates_of_it() {
    let img = exif(file("C:/i/IMG_1.HEIC", 1), dt(2022, 2, 2, 2, 2, 2), None, None);
    let mov = video_time(file("C:/i/IMG_1.MOV", 2), dt(2022, 2, 2, 2, 2, 3), TimeOrigin::AppleCreationDate);
    let copy = video_time(file("C:/x.MOV", 2), dt(2022, 2, 2, 2, 2, 3), TimeOrigin::AppleCreationDate);
    let p = plan(&[img, mov, copy]);
    assert_eq!(excluded(&p, "C:/x.MOV"), (ExclusionReason::Duplicate, Some("C:/i/IMG_1.MOV".into()), None));
}

// ------------------------------------------------------------------ categories

#[test]
fn screenshots_and_undated() {
    let an = vec![
        file("C:/s/Screenshot_20190312-184207.png", 1),
        file("C:/s/Screenshot_sin_fecha.png", 2),
        file("C:/u/CON.jpg", 3),
        file("C:/u/foto.jpg", 4),
        file("C:/v/foto.jpg", 5),
    ];
    let p = plan(&an);
    assert_eq!(dest(&p, "C:/s/Screenshot_20190312-184207.png"), "Capturas/2019/03/2019-03-12 18.42.07.png");
    assert_eq!(dest(&p, "C:/s/Screenshot_sin_fecha.png"), "Sin fecha/Screenshot_sin_fecha.png");
    assert_eq!(dest(&p, "C:/u/CON.jpg"), "Sin fecha/CON_.jpg");
    assert_eq!(dest(&p, "C:/u/foto.jpg"), "Sin fecha/foto.jpg");
    assert_eq!(dest(&p, "C:/v/foto.jpg"), "Sin fecha/foto_2.jpg");
    assert_eq!(p.summary.screenshots, 1);
    assert_eq!(p.summary.undated, 4);
}

#[test]
fn excluded_folder_copy_does_not_steal_the_keeper() {
    let mut c = Ctx::new();
    c.decisions.excluded_dirs.push(PathBuf::from("C:/a"));
    let p = c.build(&[file("C:/a/x.jpg", 1), file("C:/zzz/long/x.jpg", 1), file("C:/a/sub/y.jpg", 2)]);
    assert_eq!(excluded(&p, "C:/a/x.jpg").0, ExclusionReason::ExcludedFolder);
    assert_eq!(excluded(&p, "C:/a/sub/y.jpg").0, ExclusionReason::ExcludedFolder);
    assert!(matches!(entry(&p, "C:/zzz/long/x.jpg").action, PlanAction::Import { .. }));
    assert_eq!(p.summary.excluded_folder, 2);
}

// ------------------------------------------------------------------ parecidas

#[test]
fn near_discard_points_to_kept_member_and_never_drops_all() {
    let an = vec![file("C:/a.jpg", 1), file("C:/b.jpg", 2), file("C:/b2.jpg", 2)];
    let mut c = Ctx::new();
    c.near = vec![NearGroup { id: 1, members: vec![0, 1] }];
    c.decisions.discard_near.insert(0);
    let p = c.build(&an);
    assert_eq!(excluded(&p, "C:/a.jpg"), (ExclusionReason::NearDuplicateDiscarded, Some("C:/b.jpg".into()), None));
    assert!(matches!(entry(&p, "C:/b.jpg").action, PlanAction::Import { .. }));
    assert_eq!(p.summary.near_discarded, 1);
    assert_eq!(p.summary.near_groups, 1);
    // Dismissing through one copy dismisses the content.
    let mut c2 = Ctx::new();
    c2.near = vec![NearGroup { id: 1, members: vec![0, 1] }];
    c2.decisions.discard_near.insert(2);
    let p = c2.build(&an);
    assert_eq!(excluded(&p, "C:/b.jpg").0, ExclusionReason::NearDuplicateDiscarded);
    assert_eq!(excluded(&p, "C:/b2.jpg").0, ExclusionReason::NearDuplicateDiscarded);
    // Todos descartados: nadie queda fuera.
    c.decisions.discard_near.insert(1);
    let p = c.build(&an);
    assert!(matches!(entry(&p, "C:/a.jpg").action, PlanAction::Import { .. }));
    assert!(matches!(entry(&p, "C:/b.jpg").action, PlanAction::Import { .. }));
}

// ------------------------------------------------------------------ resumen y determinismo

fn mixed() -> Vec<Analyzed> {
    vec![
        raw("C:/a/DSC1.ARW", 1, d0()),
        jpg("C:/a/DSC1.JPG", 2, d0()),
        file("C:/a/DSC1.xmp", 3),
        jpg("C:/b/copia.JPG", 2, d0()),
        file("C:/w/IMG-20190312-WA0001.jpg", 4),
        file("C:/x/sin.jpg", 5),
        exif(file("C:/y/p.png", 6), dt(2021, 1, 1, 0, 0, 0), None, None),
        video_time(file("C:/v/00001.MTS", 7), dt(2016, 1, 1, 1, 1, 1), TimeOrigin::AvchdMdpm),
        file("C:/v/huerfano.thm", 8),
    ]
}

#[test]
fn summary_counts_everything() {
    let mut c = Ctx::new();
    c.lib_items.insert(6, 1);
    let p = build(&PlanInput {
        analyzed: &mixed(),
        library: &c.library,
        library_items_by_content: &c.lib_items,
        near_groups: &c.near,
        decisions: &c.decisions,
        utc_to_local: &utc_minus3,
        now_unix: NOW,
        other_files: 10,
    });
    let s = &p.summary;
    assert_eq!(s.scanned, 19);
    assert_eq!(s.to_import, 4); // ARW, WA (day only, at 00:00), without.jpg, MTS
    assert_eq!(s.companions, 1);
    assert_eq!(s.raw_twins, 2);
    assert_eq!(s.already_in_library, 1);
    assert_eq!(s.undated, 1);
    assert_eq!(s.raws, 1);
    assert_eq!(s.images, 2);
    assert_eq!(s.videos, 1);
    assert_eq!(s.other_files, 11);
    let bytes: u64 = p
        .entries
        .iter()
        .filter(|e| matches!(e.action, PlanAction::Import { .. } | PlanAction::Companion { .. }))
        .map(|e| e.size)
        .sum();
    assert_eq!(s.to_import_bytes, bytes);
}

#[test]
fn plan_is_independent_of_input_order() {
    let an = mixed();
    let p1 = plan(&an);
    let mut rev = an.clone();
    rev.reverse();
    let p2 = plan(&rev);
    let strip = |p: &Plan| -> Vec<(PathBuf, PlanAction)> { p.entries.iter().map(|e| (e.source.clone(), e.action.clone())).collect() };
    assert_eq!(strip(&p1), strip(&p2));
    assert_eq!(p1.summary, p2.summary);
    // The entries are in path order and each source_index points to its analyzed file.
    for e in &p2.entries {
        assert_eq!(rev[e.source_index].file.path, e.source);
    }
}

#[test]
fn folders_lists_media_dirs_with_exclusion_flag() {
    let mut d = PlanDecisions::default();
    d.excluded_dirs.push(PathBuf::from("C:/a"));
    let f = folders(&mixed(), &d);
    assert_eq!(f[0], (PathBuf::from("C:/a"), 2, true));
    assert!(f.iter().any(|(p, c, ex)| p == Path::new("C:/v") && *c == 1 && !ex));
    assert!(!f.iter().any(|(p, _, _)| p == Path::new("C:/nada")));
}

mod families;
mod review;
