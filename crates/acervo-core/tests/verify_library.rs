//! Verificar biblioteca (ADR-0019): relee cada archivo y lo compara con la base, sin tocar
//! nada. Solo carpetas temporales.

mod exec_support;

use acervo_core::model::*;
use acervo_core::platform::StdFs;
use acervo_core::verify::{verify_library, VerifyIssue, VerifyReport};
use exec_support::*;

const A: &str = "2019/03/2019-03-12 18.42.07.arw";
const B: &str = "2019/03/2019-03-12 18.45.10.mts";
const C: &str = "2021/07/2021-07-01 09.00.00.mp4";
const XML: &str = "2021/07/2021-07-01 09.00.00.xml";

/// Biblioteca con tres medios y un compañero, importados copiando.
fn library(env: &Env) {
    let mut b = PlanBuilder::default();
    let a = env.file("a/DSC01234.ARW", b"raw-bytes-1234");
    let m = env.file("a/00001.MTS", b"video uno");
    let v = env.file("b/C0001.MP4", b"xavc s");
    let x = env.file("b/C0001M01.XML", b"<xml/>");
    b.import(analyzed(&a, MediaKind::Raw, None), A, Category::Dated, Some(dt(2019, 3, 12, 18, 42, 7)));
    b.import(analyzed(&m, MediaKind::Video, None), B, Category::Dated, Some(dt(2019, 3, 12, 18, 45, 10)));
    let p = b.import(analyzed(&v, MediaKind::Video, None), C, Category::Dated, Some(dt(2021, 7, 1, 9, 0, 0)));
    b.companion(companion(&x, CompanionKind::SonyXml), p, CompanionKind::SonyXml, XML);
    let r = run(env, &b, ImportMode::Copy, &TestFs::default());
    assert_eq!((r.imported, r.companions), (3, 1), "{:?}", r.failed);
}

fn verify(env: &Env, cancel: &Cancel) -> VerifyReport {
    verify_library(&env.lib, &StdFs, &no_progress, cancel).unwrap()
}

/// Lo que la verificación no debe cambiar: archivos de la biblioteca y filas de la base.
fn state(env: &Env) -> (std::collections::BTreeMap<String, Hash32>, i64, i64, i64) {
    let conn = env.lib.db().conn();
    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    (
        snapshot(env.lib.root()),
        count("SELECT COUNT(*) FROM items"),
        count("SELECT COUNT(*) FROM companions"),
        count("SELECT COUNT(*) FROM ops"),
    )
}

#[test]
fn an_intact_library_has_no_problems() {
    let env = Env::new();
    library(&env);
    let before = state(&env);
    let r = verify(&env, &not_cancelled());
    assert_eq!((r.total, r.checked, r.ok), (4, 4, 4));
    assert_eq!(r.bytes, 14 + 9 + 6 + 6);
    assert!(r.problems.is_empty(), "{:?}", r.problems);
    assert!(!r.cancelled);
    assert_eq!(state(&env), before, "solo lee");
}

#[test]
fn a_modified_file_and_a_missing_one_are_reported_and_left_alone() {
    let env = Env::new();
    library(&env);
    std::fs::write(env.lib.abs(B), b"video UNO").unwrap();
    std::fs::remove_file(env.lib.abs(XML)).unwrap();
    let before = state(&env);
    let r = verify(&env, &not_cancelled());
    assert_eq!((r.total, r.checked, r.ok), (4, 4, 2));
    let mut got: Vec<(String, VerifyIssue, bool)> =
        r.problems.iter().map(|p| (p.rel_path.clone(), p.issue, p.companion)).collect();
    got.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        got,
        vec![(B.to_string(), VerifyIssue::Mismatch, false), (XML.to_string(), VerifyIssue::Missing, true)]
    );
    assert_eq!(state(&env), before, "no repara, no mueve, no borra: solo informa");
    assert_eq!(std::fs::read(env.lib.abs(B)).unwrap(), b"video UNO");
}

#[test]
fn cancel_before_starting_checks_nothing() {
    let env = Env::new();
    library(&env);
    let cancel = Cancel::new(true);
    let r = verify(&env, &cancel);
    assert!(r.cancelled);
    assert_eq!((r.total, r.checked, r.ok), (4, 0, 0));
    assert!(r.problems.is_empty());
}

#[test]
fn cancel_midway_stops_between_files() {
    let env = Env::new();
    library(&env);
    let cancel = not_cancelled();
    let progress = |p: Progress| {
        if p.done == 2 {
            cancel.cancel();
        }
    };
    let r = verify_library(&env.lib, &StdFs, &progress, &cancel).unwrap();
    assert!(r.cancelled);
    assert_eq!(r.checked, 2, "termina el archivo en curso y no empieza otro");
    assert_eq!(r.ok, 2);
}

#[test]
fn pause_waits_and_resume_finishes() {
    let env = Env::new();
    library(&env);
    let cancel = std::sync::Arc::new(not_cancelled());
    cancel.set_paused(true);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        let c = cancel.clone();
        let lib = &env.lib;
        s.spawn(move || {
            let _ = tx.send(verify_library(lib, &StdFs, &no_progress, &c).unwrap());
        });
        assert!(rx.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "en pausa no termina");
        cancel.set_paused(false);
        let r = rx.recv_timeout(LIMIT).expect("al reanudar termina");
        assert_eq!((r.checked, r.ok), (4, 4));
    });
}

#[test]
fn a_pending_item_is_not_verified() {
    let env = Env::new();
    library(&env);
    env.lib.db().conn().execute("UPDATE items SET pending = 1 WHERE rel_path = ?1", [A]).unwrap();
    std::fs::remove_file(env.lib.abs(A)).unwrap();
    let r = verify(&env, &not_cancelled());
    assert_eq!(r.total, 3, "una importación a medias no cuenta");
    assert!(r.problems.is_empty(), "{:?}", r.problems);
}

#[test]
fn it_does_not_run_alongside_a_job_that_modifies_files() {
    let env = Env::new();
    library(&env);
    let _job = env.lib.begin_job("importar").unwrap();
    assert!(verify_library(&env.lib, &StdFs, &no_progress, &not_cancelled()).is_err());
}
