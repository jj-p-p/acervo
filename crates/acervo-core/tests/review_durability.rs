//! Regressions from the independent review on durability (finding 2): a source is only
//! deleted when its copy is on the physical disk and verified without cache; recovery does not
//! accept the deletion of a source as good if its copy is missing. Temporary folders only.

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
    // Simulates a cut: the deletion of the source was left pending and the copy was left damaged.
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

// ------------------------------------------------------------------ hallazgo 8

/// A drive letter that does not exist on this machine.
fn absent_drive() -> String {
    for c in ('F'..='Z').rev() {
        let root = format!("{c}:\\");
        if !std::path::Path::new(&root).exists() {
            return format!("{c}:");
        }
    }
    panic!("no hay ninguna letra de unidad libre para la prueba");
}

#[test]
fn recovery_postpones_operations_on_disconnected_disks() {
    let mut env = Env::new();
    let q = absent_drive();
    {
        let conn = env.lib.db().conn();
        conn.execute("INSERT INTO batches (kind, state, started_at) VALUES ('release', 'running', 'x')", []).unwrap();
        let b = conn.last_insert_rowid();
        for (seq, kind, src, dst) in [
            (0, "stage", format!(r"{q}\Fotos\a.jpg"), format!(r"{q}\Acervo - clones por eliminar\1\a.jpg")),
            (1, "delete", format!(r"{q}\Fotos\b.jpg"), format!(r"{q}\Acervo - clones por eliminar\1\b.jpg")),
            (2, "remove_source", format!(r"{q}\Fotos\c.jpg"), "2019/03/c.jpg".to_string()),
        ] {
            conn.execute(
                "INSERT INTO ops (batch_id, seq, kind, src, dst, size, hash, state) VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, 'pending')",
                rusqlite_params(b, seq, kind, &src, &dst),
            )
            .unwrap();
        }
    }
    let rec = env.reopen(&TestFs::default());
    assert_eq!(rec.postponed, 3, "{rec:?}");
    assert_eq!(rec.completed + rec.failed + rec.reverted, 0);
    assert!(rec.alerts.is_empty());
    let pending: i64 = env.lib.db().conn().query_row("SELECT COUNT(*) FROM ops WHERE state = 'pending'", [], |r| r.get(0)).unwrap();
    assert_eq!(pending, 3, "quedan pendientes para cuando el disco vuelva");
}

fn rusqlite_params<'a>(b: i64, seq: i64, kind: &'a str, src: &'a str, dst: &'a str) -> impl rusqlite::Params + 'a {
    (b, seq, kind, src, dst, vec![0u8; 32])
}
