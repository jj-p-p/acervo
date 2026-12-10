//! Regression from the independent review on date adjustment (finding 11): if a
//! rename cannot be reverted, the database points to the real name on disk. Temporary
//! folders only.

mod exec_support;

use acervo_core::adjust::{adjust_dates, DateAdjustment};
use acervo_core::model::*;
use acervo_core::platform::StdFs;
use exec_support::*;

#[test]
fn an_item_whose_rename_cannot_be_reverted_is_never_orphaned() {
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
    let id: i64 = env.lib.db().conn().query_row("SELECT id FROM items", [], |r| r.get(0)).unwrap();

    // Rename 1 (video) fine, rename 2 (XML) fails, and the reversion of the video (3) also.
    let fs = TestFs { fail_renames: vec![2, 3], ..Default::default() };
    let rep = adjust_dates(&env.lib, &[id], &DateAdjustment::Shift { seconds: 60 }, &fs).unwrap();
    assert_eq!(rep.renamed, 0);
    assert_eq!(rep.problems.len(), 1, "{:?}", rep.problems);

    // Each database row points to a file that exists.
    let rel: String = env.lib.db().conn().query_row("SELECT rel_path FROM items WHERE id = ?1", [id], |r| r.get(0)).unwrap();
    assert!(env.lib.abs(&rel).exists(), "el ítem apunta a {rel}, que no existe");
    assert_eq!(rel, "2021/07/2021-07-01 23.31.00.mp4");
    let crel: String = env.lib.db().conn().query_row("SELECT rel_path FROM companions", [], |r| r.get(0)).unwrap();
    assert!(env.lib.abs(&crel).exists(), "el compañero apunta a {crel}, que no existe");
}
