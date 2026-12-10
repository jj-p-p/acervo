//! End-to-end date adjustment: rename with companions and `.xmp`, bursts, collisions,
//! items without a date, foreign XMP and undo.

mod exec_support;

use acervo_core::adjust::{adjust_dates, preview, DateAdjustment};
use acervo_core::execute::undo_batch;
use acervo_core::model::*;
use acervo_core::platform::StdFs;
use acervo_core::query::{item_detail, update_items, ItemPatch};
use exec_support::*;

fn id_of(env: &Env, rel: &str) -> i64 {
    env.lib.db().conn().query_row("SELECT id FROM items WHERE rel_path = ?1", [rel], |r| r.get(0)).unwrap()
}

fn rel_of(env: &Env, id: i64) -> String {
    env.lib.db().conn().query_row("SELECT rel_path FROM items WHERE id = ?1", [id], |r| r.get(0)).unwrap()
}

#[test]
fn shift_renames_item_companion_and_sidecar_and_undo_restores() {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let mp4 = env.file("C0001.MP4", b"video");
    let xml = env.file("C0001M01.XML", b"<xml/>");
    let v = b.import(
        analyzed(&mp4, MediaKind::Video, None),
        "2021/07/2021-07-01 23.30.00.mp4",
        Category::Dated,
        Some(dt(2021, 7, 1, 23, 30, 0)),
    );
    b.companion(companion(&xml, CompanionKind::SonyXml), v, CompanionKind::SonyXml, "2021/07/2021-07-01 23.30.00.xml");
    run(&env, &b, ImportMode::Copy, &StdFs);
    let id = id_of(&env, "2021/07/2021-07-01 23.30.00.mp4");
    // A previous own .xmp (the user rated the photo).
    update_items(&env.lib, &[id], &ItemPatch { rating: Some(4), ..Default::default() }).unwrap();
    assert!(env.lib.abs("2021/07/2021-07-01 23.30.00.xmp").exists());
    let before = snapshot(env.lib.root());

    // +1 hour crosses a month: the folder changes too.
    let rep = adjust_dates(&env.lib, &[id], &DateAdjustment::Shift { seconds: 3600 }, &StdFs).unwrap();
    assert_eq!(rep.renamed, 1, "{:?}", rep.problems);
    let new = "2021/07/2021-07-02 00.30.00";
    assert_eq!(rel_of(&env, id), format!("{new}.mp4"));
    assert!(env.lib.abs(&format!("{new}.xml")).exists());
    assert!(env.lib.abs(&format!("{new}.xmp")).exists());
    assert!(!env.lib.abs("2021/07/2021-07-01 23.30.00.mp4").exists());
    let d = item_detail(&env.lib, id).unwrap();
    assert_eq!(d.summary.capture.as_deref(), Some("2021-07-02 00:30:00"));
    assert_eq!(d.date_source, Some(DateSource::Manual));
    assert_eq!(d.companions[0].rel_path, format!("{new}.xml"));
    let xmp = std::fs::read_to_string(env.lib.abs(&format!("{new}.xmp"))).unwrap();
    assert!(xmp.contains("exif:DateTimeOriginal=\"2021-07-02T00:30:00\""), "{xmp}");
    assert!(xmp.contains("xmp:Rating=\"4\""));

    let undo = undo_batch(&env.lib, rep.batch_id, &StdFs, &no_progress).unwrap();
    assert!(undo.problems.is_empty(), "{:?}", undo.problems);
    assert_eq!(rel_of(&env, id), "2021/07/2021-07-01 23.30.00.mp4");
    let d = item_detail(&env.lib, id).unwrap();
    assert_eq!(d.summary.capture.as_deref(), Some("2021-07-01 23:30:00"));
    assert_eq!(d.date_source, Some(DateSource::Exif));
    assert_eq!(d.companions[0].rel_path, "2021/07/2021-07-01 23.30.00.xml");
    let after = snapshot(env.lib.root());
    // The media and the companion come back exactly; the `.xmp` returns to its name (its content
    // already recorded the adjusted date; it is rewritten at the next edit).
    for k in ["2021/07/2021-07-01 23.30.00.mp4", "2021/07/2021-07-01 23.30.00.xml"] {
        assert_eq!(after[k], before[k]);
    }
    assert!(after.contains_key("2021/07/2021-07-01 23.30.00.xmp"));
    assert!(!env.lib.root().join("2021").join("07").join("2021-07-02 00.30.00.mp4").exists());
}

#[test]
fn shifting_a_burst_reuses_the_names_it_frees() {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let mut ids_rel = Vec::new();
    for s in 0..3u8 {
        let f = env.file(&format!("r{s}.jpg"), format!("rafaga {s}").as_bytes());
        let rel = format!("2019/03/2019-03-12 10.00.0{s}.jpg");
        b.import(analyzed(&f, MediaKind::Image, None), &rel, Category::Dated, Some(dt(2019, 3, 12, 10, 0, s)));
        ids_rel.push(rel);
    }
    run(&env, &b, ImportMode::Copy, &StdFs);
    let ids: Vec<i64> = ids_rel.iter().map(|r| id_of(&env, r)).collect();
    let rep = adjust_dates(&env.lib, &ids, &DateAdjustment::Shift { seconds: 1 }, &StdFs).unwrap();
    assert_eq!(rep.renamed, 3, "{:?}", rep.problems);
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(rel_of(&env, *id), format!("2019/03/2019-03-12 10.00.0{}.jpg", i + 1));
        assert_eq!(std::fs::read(env.lib.abs(&rel_of(&env, *id))).unwrap(), format!("rafaga {i}").as_bytes());
    }
    // And undoing walks backwards without collisions.
    let undo = undo_batch(&env.lib, rep.batch_id, &StdFs, &no_progress).unwrap();
    assert!(undo.problems.is_empty(), "{:?}", undo.problems);
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(rel_of(&env, *id), ids_rel[i]);
    }
}

#[test]
fn a_name_held_by_another_item_gets_a_suffix() {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let a = env.file("a.jpg", b"a");
    let c = env.file("c.jpg", b"c");
    b.import(analyzed(&a, MediaKind::Image, None), "2019/03/2019-03-12 10.00.00.jpg", Category::Dated, Some(dt(2019, 3, 12, 10, 0, 0)));
    b.import(analyzed(&c, MediaKind::Image, None), "2019/03/2019-03-12 11.00.00.jpg", Category::Dated, Some(dt(2019, 3, 12, 11, 0, 0)));
    run(&env, &b, ImportMode::Copy, &StdFs);
    let id = id_of(&env, "2019/03/2019-03-12 10.00.00.jpg");
    let rep = adjust_dates(&env.lib, &[id], &DateAdjustment::Shift { seconds: 3600 }, &StdFs).unwrap();
    assert_eq!(rep.renamed, 1);
    assert_eq!(rel_of(&env, id), "2019/03/2019-03-12 11.00.00_2.jpg");
    assert_eq!(std::fs::read(env.lib.abs("2019/03/2019-03-12 11.00.00.jpg")).unwrap(), b"c", "el otro no se toca");
}

#[test]
fn setting_a_date_moves_an_undated_item_out_of_sin_fecha() {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let f = env.file("foto rara.jpg", b"sin fecha");
    b.import(analyzed(&f, MediaKind::Image, None), "Sin fecha/foto rara.jpg", Category::Undated, None);
    run(&env, &b, ImportMode::Copy, &StdFs);
    let id = id_of(&env, "Sin fecha/foto rara.jpg");

    let shift = adjust_dates(&env.lib, &[id], &DateAdjustment::Shift { seconds: 60 }, &StdFs).unwrap();
    assert_eq!(shift.renamed, 0);
    assert!(shift.problems[0].error.contains("fecha fija"));

    let p = preview(&env.lib, &[id, id], &DateAdjustment::Set { date: "2005-12-24 21:00:00".into() }).unwrap();
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].new_capture.as_deref(), Some("2005-12-24 21:00:00"));

    let rep = adjust_dates(&env.lib, &[id], &DateAdjustment::Set { date: "2005-12-24 21:00:00".into() }, &StdFs).unwrap();
    assert_eq!(rep.renamed, 1);
    assert_eq!(rel_of(&env, id), "2005/12/2005-12-24 21.00.00.jpg");
    let d = item_detail(&env.lib, id).unwrap();
    assert_eq!(d.category, Category::Dated);
    assert!(!env.lib.root().join("Sin fecha").exists(), "la carpeta que quedó vacía se elimina");
    let undo = undo_batch(&env.lib, rep.batch_id, &StdFs, &no_progress).unwrap();
    assert!(undo.problems.is_empty());
    assert_eq!(rel_of(&env, id), "Sin fecha/foto rara.jpg");
    assert_eq!(item_detail(&env.lib, id).unwrap().category, Category::Undated);
    assert_eq!(item_detail(&env.lib, id).unwrap().summary.capture, None);
}

#[test]
fn screenshots_stay_in_capturas() {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let f = env.file("Screenshot_1.png", b"png");
    b.import(
        analyzed(&f, MediaKind::Image, None),
        "Capturas/2020/01/2020-01-01 10.00.00.png",
        Category::Screenshot,
        Some(dt(2020, 1, 1, 10, 0, 0)),
    );
    run(&env, &b, ImportMode::Copy, &StdFs);
    let id = id_of(&env, "Capturas/2020/01/2020-01-01 10.00.00.png");
    adjust_dates(&env.lib, &[id], &DateAdjustment::Shift { seconds: -86_400 * 40 }, &StdFs).unwrap();
    assert_eq!(rel_of(&env, id), "Capturas/2019/11/2019-11-22 10.00.00.png");
}

#[test]
fn a_foreign_xmp_companion_is_renamed_but_never_rewritten() {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let raw = env.file("DSC1.ARW", b"raw");
    let lr = b"<x:xmpmeta><rdf:Description crs:Exposure2012=\"+1.0\"/></x:xmpmeta>";
    let xmp = env.file("DSC1.xmp", lr);
    let r =
        b.import(analyzed(&raw, MediaKind::Raw, None), "2019/03/2019-03-12 10.00.00.arw", Category::Dated, Some(dt(2019, 3, 12, 10, 0, 0)));
    b.companion(companion(&xmp, CompanionKind::Xmp), r, CompanionKind::Xmp, "2019/03/2019-03-12 10.00.00.xmp");
    run(&env, &b, ImportMode::Copy, &StdFs);
    let id = id_of(&env, "2019/03/2019-03-12 10.00.00.arw");
    update_items(&env.lib, &[id], &ItemPatch { add_tags: Some(vec!["viaje".into()]), ..Default::default() }).unwrap();
    assert_eq!(std::fs::read(env.lib.abs("2019/03/2019-03-12 10.00.00.xmp")).unwrap(), lr, "el de Lightroom intacto");
    assert!(env.lib.abs("2019/03/2019-03-12 10.00.00.acervo.xmp").exists());

    adjust_dates(&env.lib, &[id], &DateAdjustment::Shift { seconds: 5 }, &StdFs).unwrap();
    assert_eq!(std::fs::read(env.lib.abs("2019/03/2019-03-12 10.00.05.xmp")).unwrap(), lr);
    let own = std::fs::read_to_string(env.lib.abs("2019/03/2019-03-12 10.00.05.acervo.xmp")).unwrap();
    assert!(own.contains("viaje") && own.contains("2019-03-12T10:00:05"));
}

#[test]
fn undo_of_an_import_waits_for_a_later_adjust() {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let f = env.file("a.jpg", b"a");
    b.import(analyzed(&f, MediaKind::Image, None), "2019/03/2019-03-12 10.00.00.jpg", Category::Dated, Some(dt(2019, 3, 12, 10, 0, 0)));
    let imp = run(&env, &b, ImportMode::Copy, &StdFs);
    let id = id_of(&env, "2019/03/2019-03-12 10.00.00.jpg");
    let adj = adjust_dates(&env.lib, &[id], &DateAdjustment::Shift { seconds: 1 }, &StdFs).unwrap();
    let err = undo_batch(&env.lib, imp.batch_id, &StdFs, &no_progress).unwrap_err();
    assert!(err.to_string().contains(&format!("lote {}", adj.batch_id)), "{err}");
    assert!(env.lib.abs("2019/03/2019-03-12 10.00.01.jpg").exists());
    undo_batch(&env.lib, adj.batch_id, &StdFs, &no_progress).unwrap();
    let u = undo_batch(&env.lib, imp.batch_id, &StdFs, &no_progress).unwrap();
    assert_eq!(u.removed, 1);
}

#[test]
fn invalid_set_dates_are_refused() {
    let env = Env::new();
    for bad in ["2019-02-30 00:00:00", "ayer", "2019-03-12T25:00:00"] {
        assert!(adjust_dates(&env.lib, &[1], &DateAdjustment::Set { date: bad.into() }, &StdFs).is_err(), "{bad}");
    }
}

fn source_of(env: &Env, id: i64) -> Option<String> {
    env.lib.db().conn().query_row("SELECT date_source FROM items WHERE id = ?1", [id], |r| r.get(0)).unwrap()
}

#[test]
fn from_name_dates_undated_items_in_name_order_leaves_the_rest_and_undo_restores() {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    // Library names in reverse order to the original name: the suffix must follow
    // the original (`WA0015` before `WA0016`), not the current path.
    let undated = [
        ("respaldo/IMG-20201120-WA0016.jpg", "Sin fecha/a.jpg"),
        ("otro/IMG-20201120-WA0015.jpg", "Sin fecha/b.jpg"),
        ("VID-20220607-WA0058.mp4", "Sin fecha/VID-20220607-WA0058.mp4"),
        ("IMG_20190312_184207.jpg", "Sin fecha/IMG_20190312_184207.jpg"),
        ("foto rara.jpg", "Sin fecha/foto rara.jpg"),
        ("VID_20990707_131217_644.mp4", "Sin fecha/VID_20990707_131217_644.mp4"),
        ("VID_90840331_131217_644.mp4", "Sin fecha/VID_90840331_131217_644.mp4"),
    ];
    for (src, dest) in undated {
        let f = env.file(src, src.as_bytes());
        let kind = if src.ends_with(".mp4") { MediaKind::Video } else { MediaKind::Image };
        b.import(analyzed(&f, kind, None), dest, Category::Undated, None);
    }
    run(&env, &b, ImportMode::Copy, &StdFs);
    let ids: Vec<i64> = undated.iter().map(|(_, d)| id_of(&env, d)).collect();
    let before = snapshot(env.lib.root());

    let p = preview(&env.lib, &ids, &DateAdjustment::FromName).unwrap();
    assert_eq!(p.len(), 7);
    assert_eq!(p[0].new_capture.as_deref(), Some("2020-11-20 00:00:00"));
    assert_eq!(p[3].new_capture.as_deref(), Some("2019-03-12 18:42:07"));
    for q in &p[4..] {
        assert_eq!(q.new_capture, None, "{}", q.rel_path);
        assert!(q.error.is_some(), "{}", q.rel_path);
    }

    let rep = adjust_dates(&env.lib, &ids, &DateAdjustment::FromName, &StdFs).unwrap();
    assert_eq!(rep.renamed, 4, "{:?}", rep.problems);
    let mut bad: Vec<&str> = rep.problems.iter().map(|p| p.path.as_str()).collect();
    bad.sort();
    assert_eq!(bad, ["Sin fecha/VID_20990707_131217_644.mp4", "Sin fecha/VID_90840331_131217_644.mp4", "Sin fecha/foto rara.jpg"]);

    assert_eq!(rel_of(&env, ids[1]), "2020/11/2020-11-20 00.00.00.jpg");
    assert_eq!(rel_of(&env, ids[0]), "2020/11/2020-11-20 00.00.00_2.jpg");
    assert_eq!(std::fs::read(env.lib.abs(&rel_of(&env, ids[1]))).unwrap(), b"otro/IMG-20201120-WA0015.jpg");
    assert_eq!(rel_of(&env, ids[2]), "2022/06/2022-06-07 00.00.00.mp4");
    assert_eq!(rel_of(&env, ids[3]), "2019/03/2019-03-12 18.42.07.jpg");
    for id in &ids[..3] {
        assert_eq!(source_of(&env, *id).as_deref(), Some("file_name_date_only"));
        assert_eq!(item_detail(&env.lib, *id).unwrap().category, Category::Dated);
    }
    assert_eq!(item_detail(&env.lib, ids[3]).unwrap().date_source, Some(DateSource::FileName));
    assert_eq!(item_detail(&env.lib, ids[1]).unwrap().summary.capture.as_deref(), Some("2020-11-20 00:00:00"));
    // Those without a valid date in the name are not touched.
    for k in 4..7 {
        assert_eq!(rel_of(&env, ids[k]), undated[k].1);
        assert_eq!(source_of(&env, ids[k]), None);
        let d = item_detail(&env.lib, ids[k]).unwrap();
        assert_eq!((d.category, d.summary.capture), (Category::Undated, None));
    }

    let undo = undo_batch(&env.lib, rep.batch_id, &StdFs, &no_progress).unwrap();
    assert!(undo.problems.is_empty(), "{:?}", undo.problems);
    for (k, id) in ids.iter().enumerate() {
        assert_eq!(rel_of(&env, *id), undated[k].1);
        assert_eq!(source_of(&env, *id), None);
        let d = item_detail(&env.lib, *id).unwrap();
        assert_eq!((d.category, d.summary.capture), (Category::Undated, None));
    }
    let after = snapshot(env.lib.root());
    for (_, dest) in undated {
        assert_eq!(after[dest], before[dest], "{dest}");
    }
}

#[test]
fn from_name_does_not_take_names_already_used_in_the_library() {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let a = env.file("ya.jpg", b"ya");
    let w = env.file("IMG-20201120-WA0015.jpg", b"wa");
    b.import(analyzed(&a, MediaKind::Image, None), "2020/11/2020-11-20 00.00.00.jpg", Category::Dated, Some(dt(2020, 11, 20, 0, 0, 0)));
    b.import(analyzed(&w, MediaKind::Image, None), "Sin fecha/IMG-20201120-WA0015.jpg", Category::Undated, None);
    run(&env, &b, ImportMode::Copy, &StdFs);
    let id = id_of(&env, "Sin fecha/IMG-20201120-WA0015.jpg");
    let rep = adjust_dates(&env.lib, &[id], &DateAdjustment::FromName, &StdFs).unwrap();
    assert_eq!(rep.renamed, 1, "{:?}", rep.problems);
    assert_eq!(rel_of(&env, id), "2020/11/2020-11-20 00.00.00_2.jpg");
    assert_eq!(std::fs::read(env.lib.abs("2020/11/2020-11-20 00.00.00.jpg")).unwrap(), b"ya", "el otro no se toca");
}

#[test]
fn from_name_moves_a_family_with_the_master_date() {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let raw = env.file("20201120_101010.ARW", b"raw");
    let exp = env.file("export/editada final.jpg", b"export");
    let r = b.import(analyzed(&raw, MediaKind::Raw, None), "Sin fecha/20201120_101010.arw", Category::Undated, None);
    let e = b.import(analyzed(&exp, MediaKind::Image, None), "Sin fecha/20201120_101010 (export).jpg", Category::Undated, None);
    b.family(r, 3, VersionKind::Raw, true);
    b.family(e, 3, VersionKind::Export, false);
    run(&env, &b, ImportMode::Copy, &StdFs);
    let raw_id = id_of(&env, "Sin fecha/20201120_101010.arw");
    let exp_id = id_of(&env, "Sin fecha/20201120_101010 (export).jpg");

    // The export has no date in its name: it takes the master's, also in the preview.
    let p = preview(&env.lib, &[exp_id], &DateAdjustment::FromName).unwrap();
    assert_eq!(p[0].new_capture.as_deref(), Some("2020-11-20 10:10:10"));

    let rep = adjust_dates(&env.lib, &[exp_id], &DateAdjustment::FromName, &StdFs).unwrap();
    assert_eq!(rep.renamed, 2, "{:?}", rep.problems);
    assert_eq!(rel_of(&env, raw_id), "2020/11/2020-11-20 10.10.10.arw");
    assert_eq!(rel_of(&env, exp_id), "2020/11/2020-11-20 10.10.10 (export).jpg");
    for id in [raw_id, exp_id] {
        assert_eq!(source_of(&env, id).as_deref(), Some("file_name"));
    }
    undo_batch(&env.lib, rep.batch_id, &StdFs, &no_progress).unwrap();
    assert_eq!(rel_of(&env, exp_id), "Sin fecha/20201120_101010 (export).jpg");
}

#[test]
fn versions_keep_their_numbering_when_the_database_order_differs() {
    // The import names versions by quality, but the database ids follow the order in which the
    // copies finished. The adjustment must keep each version's current number, not renumber
    // them by id.
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let raw = env.file("DSC1.ARW", b"raw");
    let second = env.file("export/second.jpg", b"second");
    let first = env.file("export/first.jpg", b"first");
    let r =
        b.import(analyzed(&raw, MediaKind::Raw, None), "2020/05/2020-05-01 10.00.00.arw", Category::Dated, Some(dt(2020, 5, 1, 10, 0, 0)));
    let e2 = b.import(
        analyzed(&second, MediaKind::Image, None),
        "2020/05/2020-05-01 10.00.00 (export 2).jpg",
        Category::Dated,
        Some(dt(2020, 5, 1, 10, 0, 0)),
    );
    let e1 = b.import(
        analyzed(&first, MediaKind::Image, None),
        "2020/05/2020-05-01 10.00.00 (export).jpg",
        Category::Dated,
        Some(dt(2020, 5, 1, 10, 0, 0)),
    );
    b.family(r, 3, VersionKind::Raw, true);
    b.family(e2, 3, VersionKind::Export, false);
    b.family(e1, 3, VersionKind::Export, false);
    run(&env, &b, ImportMode::Copy, &StdFs);
    let raw_id = id_of(&env, "2020/05/2020-05-01 10.00.00.arw");
    let second_id = id_of(&env, "2020/05/2020-05-01 10.00.00 (export 2).jpg");
    let first_id = id_of(&env, "2020/05/2020-05-01 10.00.00 (export).jpg");
    assert!(second_id < first_id, "the scenario needs (export 2) to have the lower id");

    let rep = adjust_dates(&env.lib, &[raw_id], &DateAdjustment::Shift { seconds: 3600 }, &StdFs).unwrap();
    assert!(rep.problems.is_empty(), "{:?}", rep.problems);
    assert_eq!(rel_of(&env, first_id), "2020/05/2020-05-01 11.00.00 (export).jpg");
    assert_eq!(rel_of(&env, second_id), "2020/05/2020-05-01 11.00.00 (export 2).jpg");
    assert_eq!(std::fs::read(env.lib.abs("2020/05/2020-05-01 11.00.00 (export).jpg")).unwrap(), b"first");
}

#[test]
fn shift_and_set_still_record_manual() {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let f = env.file("IMG-20201120-WA0015.jpg", b"wa");
    b.import(analyzed(&f, MediaKind::Image, None), "Sin fecha/x.jpg", Category::Undated, None);
    run(&env, &b, ImportMode::Copy, &StdFs);
    let id = id_of(&env, "Sin fecha/x.jpg");
    adjust_dates(&env.lib, &[id], &DateAdjustment::FromName, &StdFs).unwrap();
    assert_eq!(source_of(&env, id).as_deref(), Some("file_name_date_only"));
    adjust_dates(&env.lib, &[id], &DateAdjustment::Shift { seconds: 3600 }, &StdFs).unwrap();
    assert_eq!(source_of(&env, id).as_deref(), Some("manual"));
    assert_eq!(rel_of(&env, id), "2020/11/2020-11-20 01.00.00.jpg");
}

#[test]
fn a_journal_path_that_escapes_the_library_is_refused_on_undo_and_recovery() {
    // The journal is trusted only with paths that stay inside the library: a crafted `src` must
    // not move the media out of it, neither when undoing nor when recovering after a cut.
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let mp4 = env.file("C0001.MP4", b"video");
    let v = b.import(
        analyzed(&mp4, MediaKind::Video, None),
        "2021/07/2021-07-01 23.30.00.mp4",
        Category::Dated,
        Some(dt(2021, 7, 1, 23, 30, 0)),
    );
    let _ = v;
    run(&env, &b, ImportMode::Copy, &StdFs);
    let id = id_of(&env, "2021/07/2021-07-01 23.30.00.mp4");
    let rep = adjust_dates(&env.lib, &[id], &DateAdjustment::Shift { seconds: 3600 }, &StdFs).unwrap();
    assert_eq!(rep.renamed, 1, "{:?}", rep.problems);
    let new_rel = "2021/07/2021-07-02 00.30.00.mp4";
    let outside = env.dir.path().join("escape.mp4");
    {
        let conn = env.lib.db().conn();
        let n = conn
            .execute("UPDATE ops SET src = ?1 WHERE batch_id = ?2 AND kind = 'rename'", rusqlite::params!["..\\escape.mp4", rep.batch_id])
            .unwrap();
        assert!(n >= 1);
    }
    let undo = undo_batch(&env.lib, rep.batch_id, &StdFs, &no_progress).unwrap();
    assert!(!undo.problems.is_empty(), "la ruta que sale de la biblioteca se rechaza");
    assert!(env.lib.abs(new_rel).exists(), "el archivo sigue en la biblioteca");
    assert!(!outside.exists(), "nada se movió fuera de la biblioteca");
    // The same operation left pending by a cut: recovery refuses it too.
    env.lib.db().conn().execute("UPDATE ops SET state = 'pending' WHERE batch_id = ?1 AND kind = 'rename'", [rep.batch_id]).unwrap();
    let rec = acervo_core::execute::recover(&env.lib, &StdFs).unwrap();
    assert!(!rec.problems.is_empty(), "la recuperación también la rechaza");
    assert!(env.lib.abs(new_rel).exists() && !outside.exists());
}
