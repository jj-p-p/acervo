//! Regresiones de la revisión independiente sobre durabilidad (hallazgo 2): un origen solo se
//! elimina cuando su copia está en el disco físico y verificada sin caché; la recuperación no
//! da por buena la eliminación de un origen si su copia falta. Solo carpetas temporales.

mod exec_support;

use acervo_core::model::*;
use exec_support::*;

const A: &str = "2019/03/2019-03-12 18.42.07.jpg";

fn one_photo(env: &Env) -> PlanBuilder {
    let mut b = PlanBuilder::default();
    let a = env.file("tarjeta/A.JPG", b"foto a");
    b.import(analyzed(&a, MediaKind::Image, Some(jpeg_meta(Some(dt(2019, 3, 12, 18, 42, 7))))), A, Category::Dated, Some(dt(2019, 3, 12, 18, 42, 7)));
    b
}

#[test]
fn a_copy_not_yet_on_disk_never_lets_the_source_go() {
    let env = Env::new();
    let b = one_photo(&env);
    let fs = TestFs { other_volumes: vec![env.src.clone()], stale_cache: true, ..Default::default() };
    let report = run(&env, &b, ImportMode::Move, &fs);
    assert_eq!(report.imported, 1);
    assert_eq!(report.sources_removed, 0);
    assert_eq!(report.sources_kept.len(), 1);
    assert!(env.src.join("tarjeta").join("A.JPG").exists());
    assert!(fs.removed.lock().unwrap().is_empty());
}

#[test]
fn a_rename_that_cannot_be_flushed_never_lets_the_source_go() {
    let env = Env::new();
    let b = one_photo(&env);
    let fs = TestFs { other_volumes: vec![env.src.clone()], fail_flush_dir: true, ..Default::default() };
    let report = run(&env, &b, ImportMode::Move, &fs);
    assert_eq!(report.imported, 1, "importar no depende de vaciar la carpeta");
    assert_eq!(report.sources_removed, 0);
    assert!(env.src.join("tarjeta").join("A.JPG").exists());
}

fn reset_remove_source_to_pending(env: &Env) {
    let n = env
        .lib
        .db()
        .conn()
        .execute("UPDATE ops SET state = 'pending' WHERE kind = 'remove_source'", [])
        .unwrap();
    assert_eq!(n, 1);
}

#[test]
fn recovery_raises_an_alert_and_touches_nothing_when_the_copy_is_missing() {
    let mut env = Env::new();
    let b = one_photo(&env);
    let fs = TestFs { other_volumes: vec![env.src.clone()], ..Default::default() };
    let report = run(&env, &b, ImportMode::Move, &fs);
    assert_eq!(report.sources_removed, 1);
    // Simula un corte: la eliminación del origen quedó pendiente y la copia quedó dañada.
    reset_remove_source_to_pending(&env);
    std::fs::write(env.lib.abs(A), b"foto ?").unwrap();

    let rec = env.reopen(&fs);
    assert_eq!(rec.alerts.len(), 1, "{rec:?}");
    assert_eq!(rec.completed, 0);
    assert_eq!(std::fs::read(env.lib.abs(A)).unwrap(), b"foto ?", "no se toca nada");
    let state: String = env
        .lib
        .db()
        .conn()
        .query_row("SELECT state FROM ops WHERE kind = 'remove_source'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(state, "failed");
}

#[test]
fn recovery_accepts_the_removal_when_the_copy_is_intact() {
    let mut env = Env::new();
    let b = one_photo(&env);
    let fs = TestFs { other_volumes: vec![env.src.clone()], ..Default::default() };
    run(&env, &b, ImportMode::Move, &fs);
    reset_remove_source_to_pending(&env);
    let rec = env.reopen(&fs);
    assert!(rec.alerts.is_empty(), "{rec:?}");
    assert_eq!(rec.completed, 1);
}
