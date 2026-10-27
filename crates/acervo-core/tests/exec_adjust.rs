//! Ajuste de fecha de punta a punta: renombre con compañeros y `.xmp`, ráfagas, colisiones,
//! ítems sin fecha, XMP ajeno y deshacer.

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
    let v = b.import(analyzed(&mp4, MediaKind::Video, None), "2021/07/2021-07-01 23.30.00.mp4", Category::Dated, Some(dt(2021, 7, 1, 23, 30, 0)));
    b.companion(companion(&xml, CompanionKind::SonyXml), v, CompanionKind::SonyXml, "2021/07/2021-07-01 23.30.00.xml");
    run(&env, &b, ImportMode::Copy, &StdFs);
    let id = id_of(&env, "2021/07/2021-07-01 23.30.00.mp4");
    // Un .xmp propio previo (el usuario calificó la foto).
    update_items(&env.lib, &[id], &ItemPatch { rating: Some(4), ..Default::default() }).unwrap();
    assert!(env.lib.abs("2021/07/2021-07-01 23.30.00.xmp").exists());
    let before = snapshot(env.lib.root());

    // +1 hora cruza de mes: cambia también la carpeta.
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
    // Los medios y el compañero vuelven exactos; el `.xmp` vuelve a su nombre (su contenido
    // ya registraba la fecha ajustada; se reescribe en la próxima edición).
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
    // Y deshacer recorre al revés sin choques.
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
    assert!(!env.lib.root().join("Sin fecha").exists(), "la carpeta vacía se elimina al deshacer, no aquí");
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
    b.import(analyzed(&f, MediaKind::Image, None), "Capturas/2020/01/2020-01-01 10.00.00.png", Category::Screenshot, Some(dt(2020, 1, 1, 10, 0, 0)));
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
    let r = b.import(analyzed(&raw, MediaKind::Raw, None), "2019/03/2019-03-12 10.00.00.arw", Category::Dated, Some(dt(2019, 3, 12, 10, 0, 0)));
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
