//! Recuperación al abrir (ADR-0007): cada estado posible de una operación interrumpida.
//! El corte se simula ejecutando de verdad y luego devolviendo el diario y el disco al
//! estado en que habrían quedado.

mod exec_support;

use acervo_core::model::*;
use acervo_core::platform::StdFs;
use exec_support::*;

const DST: &str = "2019/03/2019-03-12 18.42.07.jpg";

fn one(env: &Env) -> PlanBuilder {
    let mut b = PlanBuilder::default();
    let f = env.file("DCIM/foto.jpg", b"contenido de la foto");
    b.import(analyzed(&f, MediaKind::Image, Some(jpeg_meta(Some(dt(2019, 3, 12, 18, 42, 7))))), DST, Category::Dated, Some(dt(2019, 3, 12, 18, 42, 7)));
    b
}

fn sql(env: &Env, s: &str) {
    env.lib.db().conn().execute_batch(s).unwrap();
}

fn op_state(env: &Env) -> String {
    env.lib.db().conn().query_row("SELECT state FROM ops ORDER BY id LIMIT 1", [], |r| r.get(0)).unwrap()
}

fn items(env: &Env) -> (i64, i64) {
    env.lib
        .db()
        .conn()
        .query_row("SELECT COUNT(*), COALESCE(SUM(pending), 0) FROM items", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
}

/// Corte después del renombre final y antes de marcar `done`.
#[test]
fn copy_finished_on_disk_is_completed() {
    let mut env = Env::new();
    run(&env, &one(&env), ImportMode::Copy, &StdFs);
    sql(&env, "UPDATE ops SET state = 'pending'; UPDATE items SET pending = 1;");
    let r = env.reopen(&StdFs);
    assert_eq!((r.completed, r.failed), (1, 0));
    assert_eq!(op_state(&env), "done");
    assert_eq!(items(&env), (1, 0));
    assert!(env.lib.abs(DST).exists());
}

/// Corte con la copia a medias: solo existe el parcial propio.
#[test]
fn copy_interrupted_mid_way_removes_only_the_partial() {
    let mut env = Env::new();
    let b = one(&env);
    run(&env, &b, ImportMode::Copy, &StdFs);
    let partial = env.lib.root().join("2019").join("03").join("2019-03-12 18.42.07.jpg.acervo-parcial");
    std::fs::rename(env.lib.abs(DST), &partial).unwrap();
    std::fs::write(&partial, b"contenido de").unwrap();
    sql(&env, "UPDATE ops SET state = 'pending'; UPDATE items SET pending = 1;");
    let r = env.reopen(&StdFs);
    assert_eq!((r.completed, r.failed), (0, 1));
    assert!(!partial.exists());
    assert_eq!(op_state(&env), "failed");
    assert_eq!(items(&env), (0, 0), "el ítem pendiente se descarta");
    assert_eq!(std::fs::read(&b.analyzed[0].file.path).unwrap(), b"contenido de la foto");
}

/// Un destino con contenido ajeno nunca se toma por bueno ni se toca.
#[test]
fn copy_destination_with_other_content_fails_and_is_left_alone() {
    let mut env = Env::new();
    run(&env, &one(&env), ImportMode::Copy, &StdFs);
    std::fs::write(env.lib.abs(DST), b"otra cosa").unwrap();
    sql(&env, "UPDATE ops SET state = 'pending'; UPDATE items SET pending = 1;");
    let r = env.reopen(&StdFs);
    assert_eq!(r.failed, 1);
    assert_eq!(std::fs::read(env.lib.abs(DST)).unwrap(), b"otra cosa");
}

#[test]
fn move_finished_on_disk_is_completed() {
    let mut env = Env::new();
    let fs = TestFs::default();
    run(&env, &one(&env), ImportMode::Move, &fs);
    sql(&env, "UPDATE ops SET state = 'pending'; UPDATE items SET pending = 1;");
    let r = env.reopen(&fs);
    assert_eq!(r.completed, 1);
    assert_eq!(items(&env), (1, 0));
}

#[test]
fn move_not_started_is_failed_and_the_original_stays() {
    let mut env = Env::new();
    let b = one(&env);
    let fs = TestFs::default();
    run(&env, &b, ImportMode::Move, &fs);
    std::fs::rename(env.lib.abs(DST), &b.analyzed[0].file.path).unwrap();
    sql(&env, "UPDATE ops SET state = 'pending'; UPDATE items SET pending = 1;");
    let r = env.reopen(&fs);
    assert_eq!(r.failed, 1);
    assert_eq!(items(&env), (0, 0));
    assert_eq!(std::fs::read(&b.analyzed[0].file.path).unwrap(), b"contenido de la foto");
}

/// Corte entre el renombre y la verificación, con un archivo que no es el analizado: se
/// devuelve a su lugar original.
#[test]
fn moved_file_with_unexpected_content_goes_back_home() {
    let mut env = Env::new();
    let b = one(&env);
    let fs = TestFs::default();
    run(&env, &b, ImportMode::Move, &fs);
    std::fs::write(env.lib.abs(DST), b"cambiado").unwrap();
    sql(&env, "UPDATE ops SET state = 'pending'; UPDATE items SET pending = 1;");
    let r = env.reopen(&fs);
    assert_eq!(r.reverted, 1);
    assert_eq!(std::fs::read(&b.analyzed[0].file.path).unwrap(), b"cambiado");
    assert!(!env.lib.abs(DST).exists());
    assert_eq!(items(&env), (0, 0));
}

/// Corte durante un deshacer de copia, después de eliminar la copia.
#[test]
fn undoing_copy_already_removed_is_finished() {
    let mut env = Env::new();
    run(&env, &one(&env), ImportMode::Copy, &StdFs);
    std::fs::remove_file(env.lib.abs(DST)).unwrap();
    sql(&env, "UPDATE ops SET state = 'undoing';");
    let r = env.reopen(&StdFs);
    assert_eq!(r.completed, 1);
    assert_eq!(op_state(&env), "undone");
    assert_eq!(items(&env), (0, 0));
}

/// Corte durante un deshacer antes de tocar el disco: vuelve a `done`.
#[test]
fn undoing_not_started_goes_back_to_done() {
    let mut env = Env::new();
    run(&env, &one(&env), ImportMode::Copy, &StdFs);
    sql(&env, "UPDATE ops SET state = 'undoing';");
    let r = env.reopen(&StdFs);
    assert_eq!(r.failed, 1);
    assert_eq!(op_state(&env), "done");
    assert_eq!(items(&env), (1, 0));
    assert!(env.lib.abs(DST).exists());
}

/// Corte durante un deshacer de movimiento, con el archivo ya devuelto.
#[test]
fn undoing_move_already_restored_is_finished() {
    let mut env = Env::new();
    let b = one(&env);
    let fs = TestFs::default();
    run(&env, &b, ImportMode::Move, &fs);
    std::fs::rename(env.lib.abs(DST), &b.analyzed[0].file.path).unwrap();
    sql(&env, "UPDATE ops SET state = 'undoing';");
    let r = env.reopen(&fs);
    assert_eq!(r.completed, 1);
    assert_eq!(op_state(&env), "undone");
    assert_eq!(items(&env), (0, 0));
}

#[test]
fn a_batch_left_running_is_closed() {
    let mut env = Env::new();
    run(&env, &one(&env), ImportMode::Copy, &StdFs);
    sql(&env, "UPDATE batches SET state = 'running', finished_at = NULL;");
    env.reopen(&StdFs);
    let (state, fin): (String, Option<String>) =
        env.lib.db().conn().query_row("SELECT state, finished_at FROM batches", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(state, "done");
    assert!(fin.is_some());
    // Sin operaciones hechas, queda fallido.
    sql(&env, "UPDATE ops SET state = 'failed'; UPDATE batches SET state = 'running';");
    env.reopen(&StdFs);
    let state: String = env.lib.db().conn().query_row("SELECT state FROM batches", [], |r| r.get(0)).unwrap();
    assert_eq!(state, "failed");
}

/// Un ajuste de fecha interrumpido con el archivo ya renombrado pero la base sin actualizar
/// se revierte.
#[test]
fn interrupted_adjust_rename_is_reverted() {
    let mut env = Env::new();
    run(&env, &one(&env), ImportMode::Copy, &StdFs);
    let id: i64 = env.lib.db().conn().query_row("SELECT id FROM items", [], |r| r.get(0)).unwrap();
    let rep = acervo_core::adjust::adjust_dates(
        &env.lib,
        &[id],
        &acervo_core::adjust::DateAdjustment::Shift { seconds: 3600 },
        &StdFs,
    )
    .unwrap();
    assert_eq!(rep.renamed, 1);
    const NEW: &str = "2019/03/2019-03-12 19.42.07.jpg";
    assert!(env.lib.abs(NEW).exists());
    // Estado de corte: diario pendiente y base con los valores anteriores.
    sql(&env, &format!(
        "UPDATE ops SET state = 'pending' WHERE kind = 'rename';
         UPDATE items SET rel_path = '{DST}', capture = '2019-03-12 18:42:07';"
    ));
    let r = env.reopen(&StdFs);
    assert!(r.reverted >= 1);
    assert!(env.lib.abs(DST).exists());
    assert!(!env.lib.abs(NEW).exists());
}

fn cross_volume(env: &Env) -> (PlanBuilder, TestFs) {
    let b = one(env);
    let fs = TestFs { other_volumes: vec![env.src.clone()], ..Default::default() };
    run(env, &b, ImportMode::Move, &fs);
    (b, fs)
}

/// Corte con el origen ya eliminado y el diario sin cerrar.
#[test]
fn remove_source_that_happened_is_completed() {
    let mut env = Env::new();
    let (b, fs) = cross_volume(&env);
    assert!(!b.analyzed[0].file.path.exists());
    sql(&env, "UPDATE ops SET state = 'pending' WHERE kind = 'remove_source';");
    let r = env.reopen(&fs);
    assert_eq!(r.completed, 1);
    assert_eq!(items(&env), (1, 0));
}

/// Corte antes de eliminar el origen: queda en su lugar y la copia sigue siendo buena.
#[test]
fn remove_source_not_done_keeps_both_copies() {
    let mut env = Env::new();
    let (b, fs) = cross_volume(&env);
    std::fs::write(&b.analyzed[0].file.path, b"contenido de la foto").unwrap();
    sql(&env, "UPDATE ops SET state = 'pending' WHERE kind = 'remove_source';");
    let r = env.reopen(&fs);
    assert_eq!(r.failed, 1);
    assert_eq!(items(&env), (1, 0), "el ítem copiado sigue en la biblioteca");
    assert!(b.analyzed[0].file.path.exists());
    assert!(env.lib.abs(DST).exists());
}

/// Corte durante el deshacer de un origen eliminado: con el parcial a medias se descarta el
/// parcial y la operación vuelve a `done`; con el origen completo, se da por deshecha.
#[test]
fn undoing_remove_source_is_reconciled() {
    let mut env = Env::new();
    let (b, fs) = cross_volume(&env);
    let src = &b.analyzed[0].file.path;
    let mut partial = src.clone().into_os_string();
    partial.push(".acervo-parcial");
    std::fs::write(&partial, b"conten").unwrap();
    sql(&env, "UPDATE ops SET state = 'undoing' WHERE kind = 'remove_source';");
    let r = env.reopen(&fs);
    assert_eq!(r.failed, 1);
    assert!(!std::path::Path::new(&partial).exists());
    assert!(!src.exists());

    std::fs::write(src, b"contenido de la foto").unwrap();
    sql(&env, "UPDATE ops SET state = 'undoing' WHERE kind = 'remove_source';");
    let r = env.reopen(&fs);
    assert_eq!(r.completed, 1);
    let st: String = env.lib.db().conn().query_row("SELECT state FROM ops WHERE kind = 'remove_source'", [], |r| r.get(0)).unwrap();
    assert_eq!(st, "undone");
}

/// Una eliminación de clon interrumpida: si el archivo ya no está, quedó hecha; si está,
/// falló y el archivo sigue en la preparación.
#[test]
fn interrupted_clone_deletion_is_reconciled() {
    use acervo_core::release::*;
    let mut env = Env::new();
    let mut b = PlanBuilder::default();
    let master = env.file("m.jpg", b"igual");
    let dup = env.file("copia/m.jpg", b"igual");
    let m = b.import(analyzed(&master, MediaKind::Image, None), DST, Category::Dated, Some(dt(2019, 3, 12, 18, 42, 7)));
    b.exclude(analyzed(&dup, MediaKind::Image, None), ExclusionReason::Duplicate, Some(m));
    let imp = run(&env, &b, ImportMode::Copy, &StdFs).batch_id;
    let root = env.dir.path().to_path_buf();
    let vr = move |_: &std::path::Path| Some(root.clone());
    let c = release_candidates(&env.lib, imp, &[ReleaseClass::Duplicates]).unwrap();
    let st = release_stage(&env.lib, imp, &c, &vr, &StdFs, &no_progress, &not_cancelled()).unwrap();
    assert_eq!(st.staged, 1);
    let staged: String = env.lib.db().conn().query_row("SELECT dst FROM ops WHERE kind = 'stage'", [], |r| r.get(0)).unwrap();
    sql(
        &env,
        "INSERT INTO ops (batch_id, seq, kind, src, dst, size, hash, state)
         SELECT batch_id, seq, 'delete', dst, dst, size, hash, 'pending' FROM ops WHERE kind = 'stage';",
    );
    let r = env.reopen(&StdFs);
    assert_eq!(r.failed, 1, "el archivo sigue ahí: no se eliminó");
    assert!(std::path::Path::new(&staged).exists());
    std::fs::remove_file(&staged).unwrap();
    sql(&env, "UPDATE ops SET state = 'pending' WHERE kind = 'delete';");
    let r = env.reopen(&StdFs);
    assert_eq!(r.completed, 1);
}
