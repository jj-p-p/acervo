//! Mover en el mismo volumen (ADR-0019): el renombre se comprueba con tamaño y fecha de
//! modificación, sin releer el archivo; si el análisis no tiene la fecha, se relee como
//! antes. Solo carpetas temporales.

mod exec_support;

use std::path::Path;
use std::time::{Duration, SystemTime};

use acervo_core::execute::undo_batch;
use acervo_core::model::*;
use exec_support::*;

const DEST: &str = "2019/03/2019-03-12 18.42.07.arw";
const DATA: &[u8] = b"raw-bytes-1234";

fn one(env: &Env, stamp: bool) -> PlanBuilder {
    let mut b = PlanBuilder::default();
    let raw = env.file("tarjeta/DSC01234.ARW", DATA);
    let a = analyzed(&raw, MediaKind::Raw, Some(raw_meta(Some(dt(2019, 3, 12, 18, 42, 7)))));
    let a = if stamp { stamped(a) } else { a };
    b.import(a, DEST, Category::Dated, Some(dt(2019, 3, 12, 18, 42, 7)));
    b
}

fn set_mtime(p: &Path, t: SystemTime) {
    std::fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
}

fn mtime(p: &Path) -> SystemTime {
    std::fs::metadata(p).unwrap().modified().unwrap()
}

fn item_count(env: &Env) -> i64 {
    env.lib.db().conn().query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0)).unwrap()
}

fn op_states(env: &Env) -> Vec<String> {
    let conn = env.lib.db().conn();
    let mut st = conn.prepare("SELECT state FROM ops ORDER BY id").unwrap();
    st.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
}

/// El archivo quedó en su lugar, con el problema de siempre, y nada en la biblioteca.
fn assert_left_in_place(env: &Env, report: &acervo_core::execute::ImportReport, src: &Path) {
    assert_eq!(report.imported, 0);
    assert_eq!(report.failed.len(), 1, "{:?}", report.failed);
    assert!(report.failed[0].error.contains("cambió desde el análisis"), "{:?}", report.failed);
    assert!(report.failed[0].error.contains("se dejó en su lugar"), "{:?}", report.failed);
    assert!(src.exists(), "el original sigue en su carpeta");
    assert!(snapshot(env.lib.root()).is_empty(), "nada entra a la biblioteca");
    assert_eq!(item_count(env), 0);
    assert_eq!(op_states(env), vec!["failed".to_string()]);
}

#[test]
fn unchanged_size_and_mtime_moves_without_rereading_and_undo_restores() {
    let env = Env::new();
    let b = one(&env, true);
    let src = b.analyzed[0].file.path.clone();
    let before = snapshot(&env.src);
    let t0 = mtime(&src);
    let fs = TestFs::default();
    let report = run(&env, &b, ImportMode::Move, &fs);

    assert_eq!(report.imported, 1, "{:?}", report.failed);
    assert!(report.failed.is_empty());
    assert_eq!(report.bytes, 0, "renombrar no copia bytes");
    assert!(fs.hashed.lock().unwrap().is_empty(), "no se releyó nada: {:?}", fs.hashed.lock().unwrap());
    assert!(fs.removed.lock().unwrap().is_empty(), "no se eliminó nada");
    assert!(!src.exists());
    let moved = env.lib.abs(DEST);
    assert_eq!(std::fs::read(&moved).unwrap(), DATA, "el contenido es el mismo");
    assert_eq!(mtime(&moved), t0, "el renombre conserva la fecha");
    assert_eq!(op_states(&env), vec!["done".to_string()]);
    let pending: i64 = env.lib.db().conn().query_row("SELECT pending FROM items", [], |r| r.get(0)).unwrap();
    assert_eq!(pending, 0);

    let undo = undo_batch(&env.lib, report.batch_id, &fs, &no_progress).unwrap();
    assert!(undo.problems.is_empty(), "{:?}", undo.problems);
    assert_eq!(undo.restored, 1);
    assert_eq!(snapshot(&env.src), before, "deshacer deja el origen bit a bit igual");
    assert_eq!(mtime(&src), t0);
}

#[test]
fn changed_mtime_with_same_size_is_left_in_place() {
    let env = Env::new();
    let b = one(&env, true);
    let src = b.analyzed[0].file.path.clone();
    // El usuario lo editó después del análisis sin cambiar el tamaño: otra fecha.
    std::fs::write(&src, b"RAW-BYTES-1234").unwrap();
    set_mtime(&src, mtime(&src) + Duration::from_secs(3600));
    let fs = TestFs::default();
    let report = run(&env, &b, ImportMode::Move, &fs);
    assert_left_in_place(&env, &report, &src);
    assert_eq!(std::fs::read(&src).unwrap(), b"RAW-BYTES-1234", "la edición del usuario sigue intacta");
    assert_eq!(fs.renames.load(std::sync::atomic::Ordering::SeqCst), 0, "ni siquiera se intentó mover");
}

#[test]
fn changed_size_with_same_mtime_is_left_in_place() {
    let env = Env::new();
    let b = one(&env, true);
    let src = b.analyzed[0].file.path.clone();
    let t0 = mtime(&src);
    std::fs::write(&src, b"raw-bytes-1234 y algo mas").unwrap();
    // Algunos programas conservan la fecha al guardar: el tamaño lo delata igual.
    set_mtime(&src, t0);
    let fs = TestFs::default();
    let report = run(&env, &b, ImportMode::Move, &fs);
    assert_left_in_place(&env, &report, &src);
    assert_eq!(fs.renames.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn a_change_while_renaming_sends_the_file_back() {
    let env = Env::new();
    let b = one(&env, true);
    let src = b.analyzed[0].file.path.clone();
    // Justo después del renombre el archivo cambia: la segunda comprobación lo detecta.
    let fs = TestFs { edit_after_rename: Some(1), ..Default::default() };
    let report = run(&env, &b, ImportMode::Move, &fs);
    assert_left_in_place(&env, &report, &src);
    assert_eq!(fs.renames.load(std::sync::atomic::Ordering::SeqCst), 2, "ida y vuelta");
    let mut edited = DATA.to_vec();
    edited.push(b'!');
    assert_eq!(std::fs::read(&src).unwrap(), edited, "volvió a su lugar con la edición");
}

#[test]
fn without_analysed_mtime_the_moved_file_is_reread() {
    let env = Env::new();
    let b = one(&env, false);
    assert!(b.analyzed[0].file.mtime.is_none());
    let fs = TestFs::default();
    let report = run(&env, &b, ImportMode::Move, &fs);
    assert_eq!(report.imported, 1, "{:?}", report.failed);
    assert_eq!(*fs.hashed.lock().unwrap(), vec![env.lib.abs(DEST)], "se relee el archivo movido");
}

#[test]
fn without_analysed_mtime_a_changed_file_is_still_detected() {
    let env = Env::new();
    let b = one(&env, false);
    let src = b.analyzed[0].file.path.clone();
    // Mismo tamaño y misma fecha: solo el BLAKE3 lo detecta.
    let t0 = mtime(&src);
    std::fs::write(&src, b"RAW-BYTES-1234").unwrap();
    set_mtime(&src, t0);
    let report = run(&env, &b, ImportMode::Move, &TestFs::default());
    assert_left_in_place(&env, &report, &src);
}

#[test]
fn a_source_that_vanished_after_analysis_fails_without_touching_anything() {
    let env = Env::new();
    let b = one(&env, true);
    let src = b.analyzed[0].file.path.clone();
    std::fs::remove_file(&src).unwrap();
    let report = run(&env, &b, ImportMode::Move, &TestFs::default());
    assert_eq!(report.imported, 0);
    assert_eq!(report.failed.len(), 1);
    assert!(snapshot(env.lib.root()).is_empty());
    assert_eq!(item_count(&env), 0);
}

#[test]
fn copy_mode_still_rereads_every_copy() {
    // Copiar no cambia: la copia escribe bytes nuevos y siempre se verifica releyéndola.
    let env = Env::new();
    let b = one(&env, true);
    let fs = TestFs::default();
    let report = run(&env, &b, ImportMode::Copy, &fs);
    assert_eq!(report.imported, 1, "{:?}", report.failed);
    assert_eq!(fs.hashed.lock().unwrap().len(), 1, "la copia se relee");
}
