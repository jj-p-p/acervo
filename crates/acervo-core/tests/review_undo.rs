//! Regresiones de la revisión independiente sobre deshacer (hallazgo 1): deshacer nunca
//! elimina de la biblioteca una copia cuyo original no está intacto en su lugar. Solo
//! carpetas temporales.

mod exec_support;

use acervo_core::execute::undo_batch;
use acervo_core::model::*;
use exec_support::*;

const A: &str = "2019/03/2019-03-12 18.42.07.jpg";
const B: &str = "2019/03/2019-03-12 18.42.08.jpg";

fn two_photos(env: &Env) -> PlanBuilder {
    let mut b = PlanBuilder::default();
    let a = env.file("tarjeta/A.JPG", b"foto a");
    let bb = env.file("tarjeta/B.JPG", b"foto b");
    b.import(analyzed(&a, MediaKind::Image, Some(jpeg_meta(Some(dt(2019, 3, 12, 18, 42, 7))))), A, Category::Dated, Some(dt(2019, 3, 12, 18, 42, 7)));
    b.import(analyzed(&bb, MediaKind::Image, Some(jpeg_meta(Some(dt(2019, 3, 12, 18, 42, 8))))), B, Category::Dated, Some(dt(2019, 3, 12, 18, 42, 8)));
    b
}

#[test]
fn undo_of_a_cross_volume_move_keeps_the_copy_when_the_source_cannot_be_restored() {
    let env = Env::new();
    let b = two_photos(&env);
    let fs = TestFs { other_volumes: vec![env.src.clone()], ..Default::default() };
    let report = run(&env, &b, ImportMode::Move, &fs);
    assert_eq!(report.sources_removed, 2);
    // Algo ocupa la ruta original de A: la restauración de A falla.
    std::fs::write(env.src.join("tarjeta").join("A.JPG"), b"otro archivo del usuario").unwrap();

    let undo = undo_batch(&env.lib, report.batch_id, &fs, &no_progress).unwrap();
    assert!(!undo.problems.is_empty(), "debe informar el problema de A");
    // La única copia del contenido de A sigue en la biblioteca.
    assert_eq!(std::fs::read(env.lib.abs(A)).unwrap(), b"foto a");
    assert_eq!(std::fs::read(env.src.join("tarjeta").join("A.JPG")).unwrap(), b"otro archivo del usuario");
    // B se deshizo completo.
    assert_eq!(std::fs::read(env.src.join("tarjeta").join("B.JPG")).unwrap(), b"foto b");
    assert!(!env.lib.abs(B).exists());
}

#[test]
fn undo_of_a_copy_keeps_copies_whose_original_was_deleted() {
    let env = Env::new();
    let b = two_photos(&env);
    let fs = TestFs::default();
    let report = run(&env, &b, ImportMode::Copy, &fs);
    // El usuario formateó la tarjeta.
    std::fs::remove_dir_all(env.src.join("tarjeta")).unwrap();

    let undo = undo_batch(&env.lib, report.batch_id, &fs, &no_progress).unwrap();
    assert_eq!(undo.removed, 0);
    assert_eq!(undo.problems.len(), 2, "{:?}", undo.problems);
    assert_eq!(std::fs::read(env.lib.abs(A)).unwrap(), b"foto a");
    assert_eq!(std::fs::read(env.lib.abs(B)).unwrap(), b"foto b");
    assert!(fs.removed.lock().unwrap().is_empty());
}

#[test]
fn undo_of_a_copy_keeps_copies_whose_original_changed() {
    let env = Env::new();
    let b = two_photos(&env);
    let fs = TestFs::default();
    let report = run(&env, &b, ImportMode::Copy, &fs);
    // El usuario editó el original de A (misma longitud, otro contenido).
    std::fs::write(env.src.join("tarjeta").join("A.JPG"), b"foto x").unwrap();

    let undo = undo_batch(&env.lib, report.batch_id, &fs, &no_progress).unwrap();
    assert_eq!(undo.removed, 1, "B sí se quita: su original está intacto");
    assert_eq!(undo.problems.len(), 1, "{:?}", undo.problems);
    assert_eq!(std::fs::read(env.lib.abs(A)).unwrap(), b"foto a");
    assert!(!env.lib.abs(B).exists());
}
