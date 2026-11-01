//! Eliminar clones (ADR-0014/0015) de punta a punta. La "raíz del volumen" se inyecta como la
//! carpeta temporal de la prueba: nada se escribe fuera de ella.

mod exec_support;

use std::path::{Path, PathBuf};

use acervo_core::execute::undo_batch;
use acervo_core::model::*;
use acervo_core::platform::StdFs;
use acervo_core::release::*;
use exec_support::*;

struct Fixture {
    env: Env,
    import: i64,
    b: PlanBuilder,
}

/// Importación en modo copiar con un maestro de cada tipo de clon:
/// 0 RAW maestro, 1 JPG gemelo, 2 duplicado del RAW, 3 exportación, 4 reescalada,
/// 5 parecida descartada, 6 foto suelta.
fn fixture() -> Fixture {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let raw = env.file("tarjeta/DSC1.ARW", b"raw original");
    let twin = env.file("tarjeta/DSC1.JPG", b"jpg gemelo");
    let dup = env.file("respaldo/DSC1 copia.ARW", b"raw original");
    let exp = env.file("export/DSC1.jpg", b"exportacion");
    let wa = env.file("whatsapp/IMG-WA0001.jpg", b"reducida");
    let near = env.file("rafaga/DSC2.JPG", b"casi igual");
    let solo = env.file("sueltas/otra.jpg", b"otra foto");
    let d = Some(dt(2019, 3, 12, 18, 42, 7));
    let r = b.import(analyzed(&raw, MediaKind::Raw, Some(raw_meta(d))), "2019/03/2019-03-12 18.42.07.arw", Category::Dated, d);
    b.exclude(analyzed(&twin, MediaKind::Image, None), ExclusionReason::RawTwin, Some(r));
    b.exclude(analyzed(&dup, MediaKind::Raw, None), ExclusionReason::Duplicate, Some(r));
    b.exclude(analyzed(&exp, MediaKind::Image, None), ExclusionReason::Export, Some(r));
    b.exclude(analyzed(&wa, MediaKind::Image, None), ExclusionReason::Resized, Some(r));
    b.exclude(analyzed(&near, MediaKind::Image, None), ExclusionReason::NearDuplicateDiscarded, Some(r));
    b.import(analyzed(&solo, MediaKind::Image, None), "2019/03/2019-03-12 20.00.00.jpg", Category::Dated, Some(dt(2019, 3, 12, 20, 0, 0)));
    let report = run(&env, &b, ImportMode::Copy, &StdFs);
    Fixture { env, import: report.batch_id, b }
}

impl Fixture {
    fn root(&self) -> PathBuf {
        self.env.dir.path().to_path_buf()
    }

    fn volume_root(&self) -> impl Fn(&Path) -> Option<PathBuf> + '_ {
        move |p: &Path| p.starts_with(self.env.dir.path()).then(|| self.root())
    }

    fn stage(&self, classes: &[ReleaseClass], fs: &dyn acervo_core::platform::FsOps) -> ReleaseReport {
        let c = release_candidates(&self.env.lib, self.import, classes).unwrap();
        release_stage(&self.env.lib, self.import, &c, &self.volume_root(), fs, &no_progress, &not_cancelled()).unwrap()
    }

    fn staging(&self, batch: i64) -> PathBuf {
        self.root().join(STAGING_DIR).join(batch.to_string())
    }
}

#[test]
fn candidates_are_split_by_class_and_only_what_is_asked() {
    let f = fixture();
    let lib = &f.env.lib;
    let count = |c: &[ReleaseClass]| release_candidates(lib, f.import, c).unwrap().len();
    assert_eq!(count(&[ReleaseClass::InLibrary]), 2, "los dos originales copiados");
    assert_eq!(count(&[ReleaseClass::Duplicates]), 1);
    assert_eq!(count(&[ReleaseClass::RawTwins]), 1);
    assert_eq!(count(&[ReleaseClass::Exports]), 1);
    assert_eq!(count(&[ReleaseClass::Resized]), 1);
    assert_eq!(count(&[ReleaseClass::NearDiscarded]), 1);
    assert_eq!(count(&[]), 0);
    assert_eq!(count(&ALL_CLASSES), 7);
    let twin = &release_candidates(lib, f.import, &[ReleaseClass::RawTwins]).unwrap()[0];
    assert_eq!(twin.keeper_hash, f.b.analyzed[0].hash, "el maestro es el RAW");
    assert_eq!(twin.size, 10);
    let o = release_overview(lib, f.import).unwrap();
    assert_eq!(o.classes.iter().map(|c| c.count).sum::<u64>(), 7);
    // Un solo disco: una entrada por clase, con los mismos bytes que el resumen de la clase.
    assert_eq!(o.per_volume.len(), o.classes.len());
    for c in &o.classes {
        let v: Vec<_> = o.per_volume.iter().filter(|v| v.class == c.class).collect();
        assert_eq!(v.len(), 1, "{:?}", c.class);
        assert_eq!(v[0].bytes, c.bytes, "{:?}", c.class);
    }
    // Solo desde lotes de importación terminados.
    assert!(release_candidates(lib, 999, &ALL_CLASSES).is_err());
}

#[test]
fn staging_moves_clones_aside_and_undo_puts_them_back_bit_for_bit() {
    let f = fixture();
    let before = snapshot(&f.env.src);
    let lib_before = snapshot(f.env.lib.root());
    let fs = TestFs::default();
    let r = f.stage(&ALL_CLASSES, &fs);
    assert_eq!(r.staged, 7, "{:?}", r.skipped);
    assert!(snapshot(&f.env.src).is_empty(), "todo lo candidato salió del origen");
    assert!(fs.removed.lock().unwrap().is_empty(), "preparar no elimina nada");
    let staged = snapshot(&f.staging(r.release_batch_id));
    assert_eq!(staged.len(), 7);
    assert!(staged.contains_key("gemelos JPG/origen/tarjeta/DSC1.JPG"), "{staged:?}");
    assert!(staged.contains_key("duplicados/origen/respaldo/DSC1 copia.ARW"));
    assert_eq!(snapshot(f.env.lib.root()), lib_before, "la biblioteca no cambia");
    // Lo ya preparado no vuelve a ser candidato.
    assert!(release_candidates(&f.env.lib, f.import, &ALL_CLASSES).unwrap().is_empty());

    let undo = undo_batch(&f.env.lib, r.release_batch_id, &fs, &no_progress).unwrap();
    assert!(undo.problems.is_empty(), "{:?}", undo.problems);
    assert_eq!(undo.restored, 7);
    assert_eq!(snapshot(&f.env.src), before);
    assert!(!f.root().join(STAGING_DIR).join(r.release_batch_id.to_string()).exists());
}

#[test]
fn wrong_confirmation_deletes_nothing() {
    let f = fixture();
    let fs = TestFs::default();
    let r = f.stage(&[ReleaseClass::Duplicates, ReleaseClass::RawTwins], &fs);
    assert_eq!(r.staged, 2);
    for n in [0, 1, 3, 100] {
        let e = release_delete(&f.env.lib, r.release_batch_id, n, &fs, &no_progress, &not_cancelled());
        assert!(e.is_err(), "{n}");
    }
    assert!(fs.removed.lock().unwrap().is_empty());
    assert_eq!(snapshot(&f.staging(r.release_batch_id)).len(), 2);
}

#[test]
fn delete_rechecks_every_file_and_removes_only_verified_clones() {
    let f = fixture();
    let fs = TestFs::default();
    let lib_before = snapshot(f.env.lib.root());
    let r = f.stage(&ALL_CLASSES, &fs);
    let staging = f.staging(r.release_batch_id);
    // Un archivo preparado cambia antes de eliminar: se conserva.
    let edited = staging.join("exportaciones").join("origen").join("export").join("DSC1.jpg");
    std::fs::write(&edited, b"exportacion retocada").unwrap();
    let d = release_delete(&f.env.lib, r.release_batch_id, 7, &fs, &no_progress, &not_cancelled()).unwrap();
    assert_eq!(d.deleted, 6);
    assert_eq!(d.skipped.len(), 1);
    assert!(d.skipped[0].error.contains("cambió"), "{:?}", d.skipped);
    assert!(edited.exists());
    let removed = fs.removed.lock().unwrap().clone();
    assert_eq!(removed.len(), 6);
    for p in &removed {
        assert!(p.starts_with(&staging), "solo dentro de la preparación del lote: {}", p.display());
    }
    assert_eq!(snapshot(f.env.lib.root()), lib_before, "la biblioteca intacta");
    // Las carpetas que quedaron vacías se eliminan; la que tiene el editado, no.
    assert!(!staging.join("duplicados").exists());
    assert!(staging.join("exportaciones").exists());
    // Lo eliminado ya no se puede restaurar y se informa; lo que queda vuelve.
    let undo = undo_batch(&f.env.lib, r.release_batch_id, &fs, &no_progress).unwrap();
    assert_eq!(undo.problems.len(), 6);
    assert_eq!(undo.restored, 1);
    assert_eq!(std::fs::read(&f.b.analyzed[3].file.path).unwrap(), b"exportacion retocada");
}

/// Marca `p` como modificado `secs` segundos en el futuro (una edición posterior a preparar).
fn touch_later(p: &Path, secs: u64) {
    let f = std::fs::File::options().write(true).open(p).unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(secs)).unwrap();
}

#[test]
fn delete_skips_same_size_edits_of_the_clone_or_the_master_without_rereading() {
    let f = fixture();
    let fs = TestFs::default();
    let r = f.stage(&[ReleaseClass::Duplicates, ReleaseClass::RawTwins, ReleaseClass::Resized], &fs);
    assert_eq!(r.staged, 3, "{:?}", r.skipped);
    let staging = f.staging(r.release_batch_id);
    // El duplicado preparado se reescribe con el mismo tamaño: se conserva.
    let dup = staging.join("duplicados").join("origen").join("respaldo").join("DSC1 copia.ARW");
    std::fs::write(&dup, b"raw ORIGINAL").unwrap();
    touch_later(&dup, 120);
    let d = release_delete(&f.env.lib, r.release_batch_id, 3, &fs, &no_progress, &not_cancelled()).unwrap();
    assert_eq!(d.deleted, 2, "{:?}", d.skipped);
    assert_eq!(d.skipped.len(), 1);
    assert!(d.skipped[0].error.contains("se modificó después de prepararlo"), "{:?}", d.skipped);
    assert!(dup.exists());

    // El maestro se edita con el mismo tamaño después de preparar: ninguno de sus clones se va.
    let f = fixture();
    let fs = TestFs::default();
    let r = f.stage(&[ReleaseClass::RawTwins, ReleaseClass::Exports], &fs);
    assert_eq!(r.staged, 2);
    let master = f.env.lib.abs("2019/03/2019-03-12 18.42.07.arw");
    std::fs::write(&master, b"raw ORIGINAL").unwrap();
    touch_later(&master, 120);
    let hashed_before = fs.hashed.lock().unwrap().len();
    let d = release_delete(&f.env.lib, r.release_batch_id, 2, &fs, &no_progress, &not_cancelled()).unwrap();
    assert_eq!(d.deleted, 0);
    assert!(d.skipped.iter().all(|p| p.error.contains("se modificó después de preparar")), "{:?}", d.skipped);
    assert!(fs.removed.lock().unwrap().is_empty());
    // Eliminar no vuelve a calcular hashes: la preparación ya comparó el contenido.
    assert_eq!(fs.hashed.lock().unwrap().len(), hashed_before, "{:?}", fs.hashed.lock().unwrap());
}

#[test]
fn a_failed_removal_in_a_group_keeps_that_file_staged_and_the_rest_are_deleted() {
    let f = fixture();
    let fs = TestFs { fail_remove: Some(3), ..TestFs::default() };
    let r = f.stage(&ALL_CLASSES, &fs);
    assert_eq!(r.staged, 7);
    let d = release_delete(&f.env.lib, r.release_batch_id, 7, &fs, &no_progress, &not_cancelled()).unwrap();
    assert_eq!(d.deleted, 6);
    assert_eq!(d.skipped.len(), 1);
    assert!(d.skipped[0].error.contains("no se pudo eliminar"), "{:?}", d.skipped);
    assert!(Path::new(&d.skipped[0].path).exists(), "el que falló sigue en la preparación");
    // El diario no queda con nada pendiente y lo que falló se puede terminar después.
    let pending: i64 = f.env.lib.db().conn().query_row("SELECT COUNT(*) FROM ops WHERE state = 'pending'", [], |r| r.get(0)).unwrap();
    assert_eq!(pending, 0);
    let p = release_pending(&f.env.lib).unwrap();
    assert_eq!((p[0].staged, p[0].deleted), (1, 6));
    let d = release_delete(&f.env.lib, r.release_batch_id, 1, &TestFs::default(), &no_progress, &not_cancelled()).unwrap();
    assert_eq!(d.deleted, 1);
    assert!(snapshot(&f.staging(r.release_batch_id)).is_empty());
}

#[test]
fn a_missing_master_blocks_its_clones() {
    let f = fixture();
    let fs = TestFs::default();
    // El maestro desaparece de la biblioteca antes de preparar.
    let master = f.env.lib.abs("2019/03/2019-03-12 18.42.07.arw");
    let hidden = master.with_extension("oculto");
    std::fs::rename(&master, &hidden).unwrap();
    let r = f.stage(&[ReleaseClass::RawTwins, ReleaseClass::Duplicates, ReleaseClass::Exports], &fs);
    assert_eq!(r.staged, 0);
    assert_eq!(r.skipped.len(), 3);
    assert!(f.b.analyzed[1].file.path.exists());

    // Y si desaparece entre preparar y eliminar, tampoco se elimina nada.
    std::fs::rename(&hidden, &master).unwrap();
    let r = f.stage(&[ReleaseClass::RawTwins, ReleaseClass::Resized], &fs);
    assert_eq!(r.staged, 2);
    std::fs::write(&master, b"raw modificado").unwrap();
    let d = release_delete(&f.env.lib, r.release_batch_id, 2, &fs, &no_progress, &not_cancelled()).unwrap();
    assert_eq!(d.deleted, 0);
    assert_eq!(d.skipped.len(), 2);
    assert!(fs.removed.lock().unwrap().is_empty());
}

#[test]
fn a_duplicate_that_differs_from_the_library_copy_is_not_staged() {
    let f = fixture();
    // Mismo tamaño, contenido distinto: el diario dice duplicado pero los bytes no.
    std::fs::write(&f.b.analyzed[2].file.path, b"raw ORIGINAL").unwrap();
    let r = f.stage(&[ReleaseClass::Duplicates], &StdFs);
    assert_eq!(r.staged, 0);
    assert!(r.skipped[0].error.contains("byte a byte"), "{:?}", r.skipped);
}

#[test]
fn the_path_guard_refuses_anything_outside_the_batch_staging_folder() {
    let f = fixture();
    let fs = TestFs::default();
    let r = f.stage(&[ReleaseClass::Duplicates], &fs);
    let batch = r.release_batch_id;
    // Se manipula el diario para que apunte a un archivo del usuario fuera de la preparación.
    let outsider = f.env.file("importante/no borrar.ARW", b"raw original");
    f.env
        .lib
        .db()
        .conn()
        .execute("UPDATE ops SET dst = ?1 WHERE batch_id = ?2 AND kind = 'stage'", rusqlite::params![outsider.display().to_string(), batch])
        .unwrap();
    assert!(check_deletable(&f.env.lib, batch, &outsider.display().to_string()).is_err());
    let d = release_delete(&f.env.lib, batch, 1, &fs, &no_progress, &not_cancelled()).unwrap();
    assert_eq!(d.deleted, 0);
    assert!(outsider.exists());
    assert!(fs.removed.lock().unwrap().is_empty());

    // Una carpeta de preparación con otro nombre tampoco sirve.
    let fake = f.root().join("otra carpeta").join(batch.to_string());
    std::fs::create_dir_all(&fake).unwrap();
    let victim = fake.join("x.ARW");
    std::fs::write(&victim, b"raw original").unwrap();
    f.env
        .lib
        .db()
        .conn()
        .execute(
            "UPDATE ops SET dst = ?1, data = json_set(data, '$.staging', ?2) WHERE batch_id = ?3 AND kind = 'stage'",
            rusqlite::params![victim.display().to_string(), fake.display().to_string(), batch],
        )
        .unwrap();
    assert!(check_deletable(&f.env.lib, batch, &victim.display().to_string()).is_err());
    // Y una ruta que no figura en el diario, aunque esté dentro de la preparación.
    let inside = f.staging(batch).join("intrusa.ARW");
    std::fs::create_dir_all(inside.parent().unwrap()).unwrap();
    std::fs::write(&inside, b"x").unwrap();
    assert!(check_deletable(&f.env.lib, batch, &inside.display().to_string()).is_err());
    assert!(victim.exists() && inside.exists());
}

#[test]
fn the_import_cannot_be_undone_while_its_clones_are_staged() {
    let f = fixture();
    let fs = TestFs::default();
    let r = f.stage(&[ReleaseClass::InLibrary], &fs);
    assert_eq!(r.staged, 2);
    let e = undo_batch(&f.env.lib, f.import, &fs, &no_progress).unwrap_err();
    assert!(e.to_string().contains(&format!("lote {}", r.release_batch_id)), "{e}");
    undo_batch(&f.env.lib, r.release_batch_id, &fs, &no_progress).unwrap();
    assert!(undo_batch(&f.env.lib, f.import, &fs, &no_progress).is_ok());
}

#[test]
fn moved_masters_are_not_in_library_candidates() {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let f = env.file("a.jpg", b"a");
    b.import(analyzed(&f, MediaKind::Image, None), "2019/03/2019-03-12 10.00.00.jpg", Category::Dated, Some(dt(2019, 3, 12, 10, 0, 0)));
    let fs = TestFs { other_volumes: vec![env.src.clone()], ..Default::default() };
    let report = run(&env, &b, ImportMode::Move, &fs);
    assert_eq!(report.sources_removed, 1);
    assert!(release_candidates(&env.lib, report.batch_id, &[ReleaseClass::InLibrary]).unwrap().is_empty());
}

#[test]
fn pending_reports_what_is_staged_until_it_is_deleted_or_undone() {
    let f = fixture();
    let fs = TestFs::default();
    let lib = &f.env.lib;
    assert!(release_pending(lib).unwrap().is_empty(), "sin liberaciones no hay nada pendiente");

    // Preparar: todo queda pendiente, con sus bytes, y apunta a la importación de origen.
    let r = f.stage(&[ReleaseClass::Duplicates, ReleaseClass::RawTwins, ReleaseClass::Exports], &fs);
    assert_eq!(r.staged, 3);
    let p = release_pending(lib).unwrap();
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].release_batch_id, r.release_batch_id);
    assert_eq!(p[0].import_batch_id, f.import);
    assert_eq!((p[0].staged, p[0].staged_bytes), (3, r.bytes));
    assert_eq!((p[0].deleted, p[0].deleted_bytes), (0, 0));

    // Una confirmación equivocada no cambia nada.
    assert!(release_delete(lib, r.release_batch_id, 2, &fs, &no_progress, &not_cancelled()).is_err());
    assert_eq!(release_pending(lib).unwrap()[0].staged, 3);

    // Eliminar con un archivo cambiado: ese sigue pendiente y los demás cuentan como eliminados.
    let edited = f.staging(r.release_batch_id).join("exportaciones").join("origen").join("export").join("DSC1.jpg");
    std::fs::write(&edited, b"exportacion retocada").unwrap();
    let d = release_delete(lib, r.release_batch_id, 3, &fs, &no_progress, &not_cancelled()).unwrap();
    assert_eq!(d.deleted, 2);
    let p = release_pending(lib).unwrap();
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].staged, 1, "lo que no se eliminó sigue preparado");
    assert_eq!(p[0].staged_bytes, 11, "tamaño registrado de la exportación");
    assert_eq!(p[0].deleted, 2);
    assert_eq!(p[0].deleted_bytes, r.bytes - 11);

    // Una segunda preparación deshecha no aparece; la primera sigue.
    let r2 = f.stage(&[ReleaseClass::Resized], &fs);
    assert_eq!(r2.staged, 1);
    let ids: Vec<i64> = release_pending(lib).unwrap().iter().map(|p| p.release_batch_id).collect();
    assert_eq!(ids, vec![r2.release_batch_id, r.release_batch_id], "del más nuevo al más viejo");
    undo_batch(lib, r2.release_batch_id, &fs, &no_progress).unwrap();
    let ids: Vec<i64> = release_pending(lib).unwrap().iter().map(|p| p.release_batch_id).collect();
    assert_eq!(ids, vec![r.release_batch_id]);
}
