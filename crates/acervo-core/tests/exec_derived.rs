//! Versiones generadas por la app (ADR-0022): la versión mejorada de un video entra a la
//! biblioteca en la familia del original, con diario, y deshacer la quita sin tocar el
//! original. Cortes y fallas no dejan parciales ni ítems huérfanos.

mod exec_support;

use acervo_core::adjust::{adjust_dates, DateAdjustment};
use acervo_core::derived::{abandon, begin_batch, commit, finish_batch, reserve, GeneratedMeta};
use acervo_core::execute::undo_batch;
use acervo_core::model::*;
use acervo_core::platform::StdFs;
use acervo_core::query::item_detail;
use exec_support::*;

const VIDEO: &str = "2021/07/2021-07-01 23.30.00.mp4";
const ENHANCED: &str = "2021/07/2021-07-01 23.30.00 (mejorada).mp4";

fn id_of(env: &Env, rel: &str) -> i64 {
    env.lib.db().conn().query_row("SELECT id FROM items WHERE rel_path = ?1", [rel], |r| r.get(0)).unwrap()
}

fn family_of(env: &Env, id: i64) -> Option<i64> {
    env.lib.db().conn().query_row("SELECT family_id FROM items WHERE id = ?1", [id], |r| r.get(0)).unwrap()
}

fn count(env: &Env, sql: &str) -> i64 {
    env.lib.db().conn().query_row(sql, [], |r| r.get(0)).unwrap()
}

/// Importa un video y le pone una etiqueta. Devuelve (lote de importación, id del ítem).
fn library_with_video(env: &Env) -> (i64, i64) {
    let mut b = PlanBuilder::default();
    let mp4 = env.file("C0001.MP4", b"video original de 2021");
    b.import(analyzed(&mp4, MediaKind::Video, Some(video_meta(Some(dt(2021, 7, 1, 23, 30, 0))))), VIDEO, Category::Dated, Some(dt(2021, 7, 1, 23, 30, 0)));
    let rep = run(env, &b, ImportMode::Copy, &StdFs);
    let id = id_of(env, VIDEO);
    let conn = env.lib.db().conn();
    conn.execute("INSERT INTO tags (name) VALUES ('playa')", []).unwrap();
    conn.execute("INSERT INTO item_tags (item_id, tag_id) VALUES (?1, 1)", [id]).unwrap();
    (rep.batch_id, id)
}

/// Genera una versión con `content` como si fuera la salida del codificador.
fn generate(env: &Env, batch: i64, source: i64, content: &[u8]) -> (acervo_core::derived::Reservation, i64) {
    let res = reserve(&env.lib, &StdFs, batch, source).unwrap();
    assert!(res.partial.to_string_lossy().ends_with(".acervo-parcial"));
    std::fs::write(&res.partial, content).unwrap();
    let item = commit(&env.lib, &StdFs, &res, GeneratedMeta { width: 1440, height: 1080, duration_ms: 2000 }).unwrap();
    (res, item)
}

#[test]
fn enhanced_version_joins_the_family_and_undo_removes_only_it() {
    let env = Env::new();
    let (_, src) = library_with_video(&env);
    let before = snapshot(env.lib.root());
    assert_eq!(family_of(&env, src), None);

    let batch = begin_batch(&env.lib, &[env.lib.abs(VIDEO).display().to_string()]).unwrap();
    let (res, item) = generate(&env, batch, src, b"video mejorado");
    finish_batch(&env.lib, batch).unwrap();
    assert_eq!(res.rel, ENHANCED);
    assert_eq!(std::fs::read(env.lib.abs(ENHANCED)).unwrap(), b"video mejorado");
    assert!(!res.partial.exists(), "no queda parcial");

    let d = item_detail(&env.lib, item).unwrap();
    assert_eq!(d.summary.capture.as_deref(), Some("2021-07-01 23:30:00"), "hereda la fecha");
    assert_eq!(d.summary.family_id, family_of(&env, src));
    assert!(d.summary.family_id.is_some());
    assert_eq!(d.versions.len(), 2);
    assert!(d.versions.iter().any(|v| v.id == src && v.master));
    assert!(d.versions.iter().any(|v| v.id == item && !v.master && v.kind == Some(VersionKind::Enhanced)));
    assert_eq!(d.tags.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["playa"], "hereda las etiquetas");
    let (w, h, faces): (i64, i64, i64) = env
        .lib
        .db()
        .conn()
        .query_row("SELECT width, height, faces_state FROM items WHERE id = ?1", [item], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap();
    assert_eq!((w, h, faces), (1440, 1080, 1), "medidas de la salida y sin buscar caras repetidas");
    assert_eq!(count(&env, "SELECT COUNT(*) FROM batches WHERE kind = 'enhance' AND state = 'done'"), 1);

    let undo = undo_batch(&env.lib, batch, &StdFs, &no_progress).unwrap();
    assert!(undo.problems.is_empty(), "{:?}", undo.problems);
    assert_eq!(undo.removed, 1);
    assert_eq!(snapshot(env.lib.root()), before, "el original queda byte a byte igual y la versión desaparece");
    assert_eq!(count(&env, &format!("SELECT COUNT(*) FROM items WHERE id = {item}")), 0);
    assert_eq!(family_of(&env, src), None, "el original vuelve a no tener familia");
}

#[test]
fn second_version_gets_a_number_and_unknown_files_are_never_overwritten() {
    let env = Env::new();
    let (_, src) = library_with_video(&env);
    // Un archivo que la base no conoce ocupa el primer nombre.
    std::fs::write(env.lib.abs(ENHANCED), b"ajeno").unwrap();
    let batch = begin_batch(&env.lib, &[]).unwrap();
    let (r1, _) = generate(&env, batch, src, b"uno");
    let (r2, i2) = generate(&env, batch, src, b"dos");
    assert_eq!(r1.rel, "2021/07/2021-07-01 23.30.00 (mejorada 2).mp4");
    assert_eq!(r2.rel, "2021/07/2021-07-01 23.30.00 (mejorada 3).mp4");
    assert_eq!(std::fs::read(env.lib.abs(ENHANCED)).unwrap(), b"ajeno");
    // Mejorar la versión mejorada: el nombre sigue al maestro.
    let (r3, _) = generate(&env, batch, i2, b"tres");
    assert_eq!(r3.rel, "2021/07/2021-07-01 23.30.00 (mejorada 4).mp4");
    // El original no tenía familia: se creó una sola para todos.
    let fid = family_of(&env, src).unwrap();
    assert_eq!(count(&env, &format!("SELECT COUNT(*) FROM items WHERE family_id = {fid}")), 4);
}

#[test]
fn only_videos_can_be_enhanced() {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let jpg = env.file("a.jpg", b"foto");
    b.import(analyzed(&jpg, MediaKind::Image, None), "2020/01/a.jpg", Category::Dated, None);
    run(&env, &b, ImportMode::Copy, &StdFs);
    let batch = begin_batch(&env.lib, &[]).unwrap();
    assert!(reserve(&env.lib, &StdFs, batch, id_of(&env, "2020/01/a.jpg")).is_err());
    assert!(reserve(&env.lib, &StdFs, batch, 9999).is_err());
}

#[test]
fn the_import_cannot_be_undone_before_its_enhanced_version() {
    let env = Env::new();
    let (import, src) = library_with_video(&env);
    let batch = begin_batch(&env.lib, &[]).unwrap();
    generate(&env, batch, src, b"mejorado");
    finish_batch(&env.lib, batch).unwrap();
    let e = undo_batch(&env.lib, import, &StdFs, &no_progress).unwrap_err();
    assert!(e.to_string().contains(&format!("lote {batch}")), "{e}");
    undo_batch(&env.lib, batch, &StdFs, &no_progress).unwrap();
    let r = undo_batch(&env.lib, import, &StdFs, &no_progress).unwrap();
    assert!(r.problems.is_empty(), "{:?}", r.problems);
}

#[test]
fn undo_keeps_a_changed_version_or_one_whose_original_is_gone() {
    let env = Env::new();
    let (_, src) = library_with_video(&env);
    let batch = begin_batch(&env.lib, &[]).unwrap();
    generate(&env, batch, src, b"mejorado");
    finish_batch(&env.lib, batch).unwrap();
    // Cambió después de generarse (otro programa la editó).
    std::fs::write(env.lib.abs(ENHANCED), b"editado por otro programa").unwrap();
    let r = undo_batch(&env.lib, batch, &StdFs, &no_progress).unwrap();
    assert_eq!(r.removed, 0);
    assert!(r.problems[0].error.contains("cambió"), "{:?}", r.problems);
    assert!(env.lib.abs(ENHANCED).exists());

    // Sin el original, lo generado es lo único que queda: se conserva.
    std::fs::write(env.lib.abs(ENHANCED), b"mejorado").unwrap();
    std::fs::remove_file(env.lib.abs(VIDEO)).unwrap();
    let r = undo_batch(&env.lib, batch, &StdFs, &no_progress).unwrap();
    assert_eq!(r.removed, 0);
    assert!(r.problems[0].error.contains("original"), "{:?}", r.problems);
    assert!(env.lib.abs(ENHANCED).exists());
}

#[test]
fn abandon_and_failed_rename_leave_nothing_behind() {
    let env = Env::new();
    let (_, src) = library_with_video(&env);
    let before = snapshot(env.lib.root());
    let batch = begin_batch(&env.lib, &[]).unwrap();
    // La conversión falló a mitad: quedó un parcial.
    let res = reserve(&env.lib, &StdFs, batch, src).unwrap();
    std::fs::write(&res.partial, b"a medias").unwrap();
    abandon(&env.lib, &StdFs, &res, "la GPU se reinició").unwrap();
    assert!(!res.partial.exists());
    // Falla el renombre final: commit deshace lo suyo.
    let fs = TestFs { fail_rename: Some(1), ..TestFs::default() };
    let res = reserve(&env.lib, &fs, batch, src).unwrap();
    std::fs::write(&res.partial, b"completo").unwrap();
    assert!(commit(&env.lib, &fs, &res, GeneratedMeta::default()).is_err());
    finish_batch(&env.lib, batch).unwrap();
    assert_eq!(snapshot(env.lib.root()), before);
    assert_eq!(count(&env, "SELECT COUNT(*) FROM items"), 1);
    assert_eq!(count(&env, "SELECT COUNT(*) FROM ops WHERE kind = 'generate' AND state = 'failed'"), 2);
    assert_eq!(family_of(&env, src), None);
    assert_eq!(count(&env, &format!("SELECT COUNT(*) FROM batches WHERE id = {batch} AND state = 'failed'")), 1);
}

#[test]
fn recovery_discards_an_interrupted_generation() {
    let mut env = Env::new();
    let (_, src) = library_with_video(&env);
    let before = snapshot(env.lib.root());
    let batch = begin_batch(&env.lib, &[]).unwrap();
    let res = reserve(&env.lib, &StdFs, batch, src).unwrap();
    std::fs::write(&res.partial, b"cortado por un apagon").unwrap();
    // Cierre forzado: se reabre sin commit ni abandon.
    let report = env.reopen(&StdFs);
    assert_eq!(report.failed, 1, "{report:?}");
    assert_eq!(snapshot(env.lib.root()), before, "el parcial se eliminó");
    assert_eq!(count(&env, "SELECT COUNT(*) FROM ops WHERE kind = 'generate' AND state = 'failed'"), 1);
    assert_eq!(count(&env, &format!("SELECT COUNT(*) FROM batches WHERE id = {batch} AND state = 'failed'")), 1);
}

#[test]
fn recovery_completes_a_generation_whose_rename_happened() {
    let mut env = Env::new();
    let (_, src) = library_with_video(&env);
    let batch = begin_batch(&env.lib, &[]).unwrap();
    let (res, item) = generate(&env, batch, src, b"mejorado");
    // Simula el corte justo después del renombre: el diario y el ítem siguen pendientes.
    env.lib.db().conn().execute("UPDATE ops SET state = 'pending' WHERE id = ?1", [res.op_id]).unwrap();
    env.lib.db().conn().execute("UPDATE items SET pending = 1 WHERE id = ?1", [item]).unwrap();
    let report = env.reopen(&StdFs);
    assert_eq!(report.completed, 1, "{report:?}");
    assert_eq!(count(&env, &format!("SELECT COUNT(*) FROM items WHERE id = {item} AND pending = 0")), 1);
    assert!(env.lib.abs(ENHANCED).exists());
}

#[test]
fn date_adjustment_moves_the_enhanced_version_with_its_label() {
    let env = Env::new();
    let (_, src) = library_with_video(&env);
    let batch = begin_batch(&env.lib, &[]).unwrap();
    let (_, item) = generate(&env, batch, src, b"mejorado");
    let rep = adjust_dates(&env.lib, &[src], &DateAdjustment::Shift { seconds: 3600 }, &StdFs).unwrap();
    assert!(rep.problems.is_empty(), "{:?}", rep.problems);
    let rel: String = env.lib.db().conn().query_row("SELECT rel_path FROM items WHERE id = ?1", [item], |r| r.get(0)).unwrap();
    assert_eq!(rel, "2021/07/2021-07-02 00.30.00 (mejorada).mp4");
    // Ahora el ajuste es posterior: deshacer la mejora exige deshacer antes el ajuste.
    assert!(undo_batch(&env.lib, batch, &StdFs, &no_progress).is_err());
}
