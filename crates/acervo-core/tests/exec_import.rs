//! End-to-end import: copy, move, another volume, quarantine, failures, space,
//! cancellation and undo. Temporary folders only.

mod exec_support;

use acervo_core::db::Error;
use acervo_core::execute::{batches_list, excluded_of_batch, execute, undo_batch};
use acervo_core::model::*;
use acervo_core::platform::StdFs;
use acervo_core::query::item_detail;
use exec_support::*;

const RAW: &str = "2019/03/2019-03-12 18.42.07.arw";
const MTS1: &str = "2019/03/2019-03-12 18.45.10.mts";
const MTS2: &str = "2020/01/2020-01-01 10.00.00.mts";
const MP4: &str = "2021/07/2021-07-01 09.00.00.mp4";
const XML: &str = "2021/07/2021-07-01 09.00.00.xml";

/// A typical batch: RAW with its twin JPG, two `00001.MTS` from different cards, an MP4 with
/// its Sony XML and a duplicate copy of the RAW with another name.
fn typical(env: &Env) -> PlanBuilder {
    let mut b = PlanBuilder::default();
    let raw = env.file("tarjeta1/DCIM/DSC01234.ARW", b"raw-bytes-1234");
    let jpg = env.file("tarjeta1/DCIM/DSC01234.JPG", b"jpg-bytes-1234");
    let dup = env.file("respaldo/copia de foto.arw", b"raw-bytes-1234");
    let m1 = env.file("tarjeta1/PRIVATE/AVCHD/BDMV/STREAM/00001.MTS", b"video uno");
    let m2 = env.file("tarjeta2/PRIVATE/AVCHD/BDMV/STREAM/00001.MTS", b"video dos, otra fecha");
    let mp4 = env.file("tarjeta2/PRIVATE/M4ROOT/CLIP/C0001.MP4", b"xavc s");
    let xml = env.file("tarjeta2/PRIVATE/M4ROOT/CLIP/C0001M01.XML", b"<xml/>");

    let r = b.import(
        analyzed(&raw, MediaKind::Raw, Some(raw_meta(Some(dt(2019, 3, 12, 18, 42, 7))))),
        RAW,
        Category::Dated,
        Some(dt(2019, 3, 12, 18, 42, 7)),
    );
    b.exclude(analyzed(&jpg, MediaKind::Image, Some(jpeg_meta(Some(dt(2019, 3, 12, 18, 42, 7))))), ExclusionReason::RawTwin, Some(r));
    b.exclude(analyzed(&dup, MediaKind::Raw, None), ExclusionReason::Duplicate, Some(r));
    b.import(
        analyzed(&m1, MediaKind::Video, Some(video_meta(Some(dt(2019, 3, 12, 18, 45, 10))))),
        MTS1,
        Category::Dated,
        Some(dt(2019, 3, 12, 18, 45, 10)),
    );
    b.import(
        analyzed(&m2, MediaKind::Video, Some(video_meta(Some(dt(2020, 1, 1, 10, 0, 0))))),
        MTS2,
        Category::Dated,
        Some(dt(2020, 1, 1, 10, 0, 0)),
    );
    let v = b.import(analyzed(&mp4, MediaKind::Video, None), MP4, Category::Dated, Some(dt(2021, 7, 1, 9, 0, 0)));
    b.companion(companion(&xml, CompanionKind::SonyXml), v, CompanionKind::SonyXml, XML);
    b
}

fn item_count(env: &Env) -> i64 {
    env.lib.db().conn().query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0)).unwrap()
}

#[test]
fn copy_imports_verified_copies_and_never_touches_originals() {
    let env = Env::new();
    let b = typical(&env);
    let before = snapshot(&env.src);
    let fs = TestFs::default();
    let report = run(&env, &b, ImportMode::Copy, &fs);

    assert_eq!(report.imported, 4);
    assert_eq!(report.companions, 1);
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(report.bytes, (14 + 9 + 21 + 6 + 6) as u64);
    assert_eq!(snapshot(&env.src), before, "copiar no cambia nada en el origen");
    assert!(fs.removed.lock().unwrap().is_empty(), "no se eliminó nada");

    let lib = snapshot(env.lib.root());
    assert_eq!(lib.len(), 5);
    assert_eq!(lib[RAW], before["tarjeta1/DCIM/DSC01234.ARW"]);
    assert_eq!(lib[MTS1], before["tarjeta1/PRIVATE/AVCHD/BDMV/STREAM/00001.MTS"]);
    assert_eq!(lib[MTS2], before["tarjeta2/PRIVATE/AVCHD/BDMV/STREAM/00001.MTS"]);
    assert_eq!(lib[XML], before["tarjeta2/PRIVATE/M4ROOT/CLIP/C0001M01.XML"]);
    assert!(!lib.keys().any(|k| k.ends_with(".acervo-parcial")));

    // Database: visible items, companion, excluded files with their reason and their kept file.
    assert_eq!(env.lib.db().item_count().unwrap(), 4);
    let excluded = excluded_of_batch(&env.lib, report.batch_id).unwrap();
    assert_eq!(excluded.len(), 2);
    assert_eq!(excluded[0].1, "raw_twin");
    assert!(excluded[0].2.as_deref().unwrap().ends_with("DSC01234.ARW"));
    assert_eq!(excluded[1].1, "duplicate");

    let raw_id: i64 = env.lib.db().conn().query_row("SELECT id FROM items WHERE rel_path = ?1", [RAW], |r| r.get(0)).unwrap();
    let d = item_detail(&env.lib, raw_id).unwrap();
    assert_eq!(d.summary.capture.as_deref(), Some("2019-03-12 18:42:07"));
    assert_eq!(d.summary.kind, "raw");
    assert_eq!(d.format, "arw");
    assert_eq!(d.exposure.as_deref(), Some("1/250"));
    assert_eq!(d.make.as_deref(), Some("SONY"));
    assert!(d.original_path.ends_with("DSC01234.ARW"));
    let mp4_id: i64 = env.lib.db().conn().query_row("SELECT id FROM items WHERE rel_path = ?1", [MP4], |r| r.get(0)).unwrap();
    let d = item_detail(&env.lib, mp4_id).unwrap();
    assert!(d.playable);
    assert_eq!(d.companions.len(), 1);
    assert_eq!(d.companions[0].kind, CompanionKind::SonyXml);

    let batches = batches_list(&env.lib).unwrap();
    assert_eq!(batches[0].state, "done");
    assert_eq!(batches[0].items, 4);
}

#[test]
fn undo_of_a_copy_removes_only_our_copies_and_leaves_the_origin_bit_for_bit() {
    let env = Env::new();
    let b = typical(&env);
    let before = snapshot(&env.src);
    let fs = TestFs::default();
    let report = run(&env, &b, ImportMode::Copy, &fs);
    let undo = undo_batch(&env.lib, report.batch_id, &fs, &no_progress).unwrap();
    assert_eq!(undo.removed, 5);
    assert!(undo.problems.is_empty(), "{:?}", undo.problems);
    assert_eq!(snapshot(&env.src), before);
    assert!(snapshot(env.lib.root()).is_empty());
    assert_eq!(item_count(&env), 0);
    // Everything deleted was inside the library.
    for p in fs.removed.lock().unwrap().iter() {
        assert!(p.starts_with(env.lib.root()), "{}", p.display());
    }
    // The empty folders the import created disappear.
    assert!(!env.lib.root().join("2019").exists());
    assert_eq!(batches_list(&env.lib).unwrap()[0].state, "undone");
    assert!(undo_batch(&env.lib, report.batch_id, &fs, &no_progress).is_err(), "no se deshace dos veces");
}

/// Paths of the typical batch's clones (JPG twin and duplicate), which are never touched on import.
const CLONES: [&str; 2] = ["tarjeta1/DCIM/DSC01234.JPG", "respaldo/copia de foto.arw"];

#[test]
fn move_same_volume_renames_masters_leaves_clones_and_undo_restores_everything() {
    let env = Env::new();
    let b = typical(&env);
    let before = snapshot(&env.src);
    let fs = TestFs::default();
    let report = run(&env, &b, ImportMode::Move, &fs);
    assert_eq!(report.imported, 4);
    assert_eq!(report.bytes, 0, "renombrar no copia bytes");
    assert_eq!(report.sources_removed, 0);
    assert!(fs.removed.lock().unwrap().is_empty(), "en el mismo disco no se elimina nada");
    let left = snapshot(&env.src);
    assert_eq!(left.keys().cloned().collect::<Vec<_>>(), {
        let mut v: Vec<String> = CLONES.iter().map(|s| s.to_string()).collect();
        v.sort();
        v
    });
    for c in CLONES {
        assert_eq!(left[c], before[c], "los clones quedan intactos en su lugar");
    }
    assert!(!env.lib.root().join(".acervo").join("cuarentena").exists());

    let undo = undo_batch(&env.lib, report.batch_id, &fs, &no_progress).unwrap();
    assert_eq!(undo.restored, 5);
    assert!(undo.problems.is_empty(), "{:?}", undo.problems);
    assert_eq!(snapshot(&env.src), before, "deshacer deja el origen bit a bit igual");
    assert!(snapshot(env.lib.root()).is_empty());
    assert_eq!(item_count(&env), 0);
}

#[test]
fn move_across_volumes_removes_each_source_only_after_a_verified_copy() {
    let env = Env::new();
    let b = typical(&env);
    let before = snapshot(&env.src);
    let fs = TestFs { other_volumes: vec![env.src.clone()], ..Default::default() };
    let report = run(&env, &b, ImportMode::Move, &fs);
    assert_eq!(report.imported, 4);
    assert_eq!(report.sources_removed, 5, "4 medios y 1 compañero");
    assert!(report.sources_kept.is_empty(), "{:?}", report.sources_kept);
    assert_eq!(report.bytes, 56);
    // Only the clones remain in the source, intact.
    let left = snapshot(&env.src);
    assert_eq!(left.len(), 2);
    for c in CLONES {
        assert_eq!(left[c], before[c]);
    }
    // What was deleted is exactly the five imported sources, and the library has them.
    let mut removed: Vec<_> = fs.removed.lock().unwrap().clone();
    removed.sort();
    let mut expected: Vec<_> = [0usize, 3, 4, 5, 6].iter().map(|i| b.analyzed[*i].file.path.clone()).collect();
    expected.sort();
    assert_eq!(removed, expected);
    let lib = snapshot(env.lib.root());
    assert_eq!(lib[RAW], before["tarjeta1/DCIM/DSC01234.ARW"]);
    assert_eq!(lib[XML], before["tarjeta2/PRIVATE/M4ROOT/CLIP/C0001M01.XML"]);

    // Undoing returns each file to its disk with a verified copy and removes the copies.
    let undo = undo_batch(&env.lib, report.batch_id, &fs, &no_progress).unwrap();
    assert!(undo.problems.is_empty(), "{:?}", undo.problems);
    assert_eq!(undo.restored, 5);
    assert_eq!(undo.removed, 5);
    assert_eq!(snapshot(&env.src), before, "el origen vuelve bit a bit");
    assert!(snapshot(env.lib.root()).is_empty());
    assert!(!snapshot(&env.src).keys().any(|k| k.ends_with(".acervo-parcial")));
}

#[test]
fn a_source_edited_after_its_copy_is_kept_in_place() {
    let env = Env::new();
    let b = typical(&env);
    // The second copy is the first MTS's: its source changes right after being copied.
    let fs = TestFs { other_volumes: vec![env.src.clone()], tamper_source_after_copy: Some(2), ..Default::default() };
    let report = run(&env, &b, ImportMode::Move, &fs);
    assert_eq!(report.imported, 4);
    assert_eq!(report.sources_removed, 4);
    assert_eq!(report.sources_kept.len(), 1);
    assert!(report.sources_kept[0].error.contains("byte a byte"), "{:?}", report.sources_kept);
    let src = &b.analyzed[3].file.path;
    assert_eq!(std::fs::read(src).unwrap(), b"video uno!", "el origen editado se conserva");
    assert!(!fs.removed.lock().unwrap().contains(src));
}

#[test]
fn remove_source_after_copy_refuses_without_journal_or_inside_the_library() {
    use acervo_core::library::remove_source_after_copy;
    let env = Env::new();
    let b = typical(&env);
    let report = run(&env, &b, ImportMode::Copy, &StdFs);
    let src = &b.analyzed[0].file.path;
    let h = b.analyzed[0].hash;
    // There is a copy done in the journal, but no pending remove_source: it is refused.
    assert!(remove_source_after_copy(&env.lib, &StdFs, report.batch_id, src, RAW, h).is_err());
    assert!(src.exists());
    // With an invented pending remove_source, but pointing to a library file.
    let inside = env.lib.abs(MTS1);
    env.lib
        .db()
        .conn()
        .execute(
            "INSERT INTO ops (batch_id, seq, kind, src, dst, size, hash, state) VALUES (?1, 99, 'remove_source', ?2, ?3, 1, ?4, 'pending');
             ",
            rusqlite::params![report.batch_id, inside.display().to_string(), MTS1, b.analyzed[3].hash.0.to_vec()],
        )
        .unwrap();
    env.lib
        .db()
        .conn()
        .execute(
            "INSERT INTO ops (batch_id, seq, kind, src, dst, size, hash, state) VALUES (?1, 99, 'copy', ?2, ?3, 1, ?4, 'done')",
            rusqlite::params![report.batch_id, inside.display().to_string(), MTS1, b.analyzed[3].hash.0.to_vec()],
        )
        .unwrap();
    assert!(remove_source_after_copy(&env.lib, &StdFs, report.batch_id, &inside, MTS1, b.analyzed[3].hash).is_err());
    assert!(inside.exists());
}

#[test]
fn an_existing_destination_is_never_overwritten() {
    let env = Env::new();
    let b = typical(&env);
    let dst = env.lib.abs(MTS1);
    std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
    std::fs::write(&dst, b"ya estaba aqui").unwrap();
    let report = run(&env, &b, ImportMode::Copy, &StdFs);
    assert_eq!(report.imported, 3);
    assert_eq!(report.failed.len(), 1);
    assert!(report.failed[0].path.ends_with("00001.MTS"));
    assert_eq!(std::fs::read(&dst).unwrap(), b"ya estaba aqui");
    let n: i64 = env.lib.db().conn().query_row("SELECT COUNT(*) FROM items WHERE rel_path = ?1", [MTS1], |r| r.get(0)).unwrap();
    assert_eq!(n, 0, "el ítem fallido no queda en la base");

    // The same in move mode: the original stays in place.
    let env = Env::new();
    let b = typical(&env);
    let dst = env.lib.abs(MTS1);
    std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
    std::fs::write(&dst, b"ya estaba aqui").unwrap();
    let report = run(&env, &b, ImportMode::Move, &TestFs::default());
    assert_eq!(report.failed.len(), 1);
    assert_eq!(std::fs::read(&dst).unwrap(), b"ya estaba aqui");
    assert_eq!(std::fs::read(&b.analyzed[3].file.path).unwrap(), b"video uno");
}

#[test]
fn a_corrupted_copy_is_rejected_and_its_partial_removed() {
    let env = Env::new();
    let b = typical(&env);
    let before = snapshot(&env.src);
    let fs = TestFs { corrupt_copy: Some(1), ..Default::default() };
    let report = run(&env, &b, ImportMode::Copy, &fs);
    assert_eq!(report.imported, 3);
    assert_eq!(report.failed.len(), 1);
    assert!(report.failed[0].error.contains("no coincide"), "{}", report.failed[0].error);
    assert!(!env.lib.abs(RAW).exists());
    let lib = snapshot(env.lib.root());
    assert!(!lib.keys().any(|k| k.ends_with(".acervo-parcial")));
    assert_eq!(snapshot(&env.src), before);
    let removed = fs.removed.lock().unwrap();
    assert_eq!(removed.len(), 1);
    assert!(removed[0].to_string_lossy().ends_with(".acervo-parcial"));
    assert!(removed[0].starts_with(env.lib.root()));
}

#[test]
fn a_failed_copy_does_not_stop_the_rest_and_its_companions_stay_out() {
    let env = Env::new();
    let b = typical(&env);
    // Order of copies: RAW, MTS1, MTS2, MP4, XML. The MP4's fails.
    let fs = TestFs { fail_copy: Some(4), ..Default::default() };
    let report = run(&env, &b, ImportMode::Copy, &fs);
    assert_eq!(report.imported, 3);
    assert_eq!(report.companions, 0);
    assert_eq!(report.failed.len(), 2);
    assert!(report.failed[1].error.contains("principal"), "{:?}", report.failed);
    assert!(!env.lib.abs(XML).exists());
}

#[test]
fn not_enough_space_writes_nothing() {
    let env = Env::new();
    let b = typical(&env);
    let fs = TestFs { free: (1 << 30) + 10, ..Default::default() };
    match execute(&env.lib, &b.plan, &b.analyzed, ImportMode::Copy, &[], &fs, &no_progress, &not_cancelled()) {
        Err(Error::NoSpace { needed, free }) => {
            assert_eq!(needed, 56 + (1 << 30));
            assert_eq!(free, (1 << 30) + 10);
        }
        other => panic!("se esperaba NoSpace: {other:?}"),
    }
    assert!(snapshot(env.lib.root()).is_empty());
    assert!(batches_list(&env.lib).unwrap().is_empty());
    // Exactly what is needed plus the margin is enough.
    let fs = TestFs { free: 56 + (1 << 30), ..Default::default() };
    assert_eq!(run(&env, &b, ImportMode::Copy, &fs).imported, 4);
}

#[test]
fn moving_on_the_same_volume_needs_no_space() {
    let env = Env::new();
    let b = typical(&env);
    let fs = TestFs { free: 0, ..Default::default() };
    assert_eq!(run(&env, &b, ImportMode::Move, &fs).imported, 4);
}

#[test]
fn cancelling_stops_between_operations() {
    let env = Env::new();
    let b = typical(&env);
    let cancel = acervo_core::model::Cancel::new(true);
    let report = execute(&env.lib, &b.plan, &b.analyzed, ImportMode::Copy, &[], &StdFs, &no_progress, &cancel).unwrap();
    assert!(report.cancelled);
    assert_eq!(report.imported, 0);
    assert_eq!(batches_list(&env.lib).unwrap()[0].state, "cancelled");
    assert!(snapshot(env.lib.root()).is_empty());
}

#[test]
fn a_source_changed_after_the_analysis_is_not_imported() {
    let env = Env::new();
    let b = typical(&env);
    std::fs::write(&b.analyzed[0].file.path, b"raw-bytes-1234 editado").unwrap();
    let report = run(&env, &b, ImportMode::Copy, &StdFs);
    assert_eq!(report.failed.len(), 1);
    assert!(!env.lib.abs(RAW).exists());

    // In move mode it goes back to its place.
    let env = Env::new();
    let b = typical(&env);
    std::fs::write(&b.analyzed[0].file.path, b"otro contenido").unwrap();
    let report = run(&env, &b, ImportMode::Move, &TestFs::default());
    assert_eq!(report.failed.len(), 1);
    assert!(report.failed[0].error.contains("cambió"), "{:?}", report.failed);
    assert_eq!(std::fs::read(&b.analyzed[0].file.path).unwrap(), b"otro contenido");
    assert!(!env.lib.abs(RAW).exists());
}

#[test]
fn invalid_plans_are_refused_before_touching_anything() {
    let env = Env::new();
    for bad in ["../fuera.jpg", "C:/x.jpg", ".acervo/acervo.db", "a//b.jpg"] {
        let mut b = PlanBuilder::default();
        let f = env.file("a.jpg", b"x");
        b.import(analyzed(&f, MediaKind::Image, None), bad, Category::Undated, None);
        let r = execute(&env.lib, &b.plan, &b.analyzed, ImportMode::Copy, &[], &StdFs, &no_progress, &not_cancelled());
        assert!(matches!(r, Err(Error::Invalid(_))), "{bad}");
    }
    let mut b = PlanBuilder::default();
    let f = env.file("a.jpg", b"x");
    let g = env.file("b.jpg", b"y");
    b.import(analyzed(&f, MediaKind::Image, None), "Sin fecha/a.jpg", Category::Undated, None);
    b.import(analyzed(&g, MediaKind::Image, None), "Sin fecha/A.JPG", Category::Undated, None);
    let r = execute(&env.lib, &b.plan, &b.analyzed, ImportMode::Copy, &[], &StdFs, &no_progress, &not_cancelled());
    assert!(matches!(r, Err(Error::Invalid(_))), "destino repetido sin distinguir mayúsculas");
    assert!(snapshot(env.lib.root()).is_empty());
    assert!(batches_list(&env.lib).unwrap().is_empty());
}

#[test]
fn undo_keeps_a_copy_the_user_changed_and_reports_it() {
    let env = Env::new();
    let b = typical(&env);
    let fs = TestFs::default();
    let report = run(&env, &b, ImportMode::Copy, &fs);
    std::fs::write(env.lib.abs(MTS1), b"editado por el usuario").unwrap();
    let undo = undo_batch(&env.lib, report.batch_id, &fs, &no_progress).unwrap();
    assert_eq!(undo.problems.len(), 1);
    assert_eq!(std::fs::read(env.lib.abs(MTS1)).unwrap(), b"editado por el usuario");
    assert_eq!(item_count(&env), 1, "el ítem conservado sigue en la base");
    assert_eq!(batches_list(&env.lib).unwrap()[0].state, "done", "el lote no figura deshecho");
}

#[test]
fn reimport_is_idempotent_through_the_index() {
    let env = Env::new();
    let b = typical(&env);
    run(&env, &b, ImportMode::Copy, &StdFs);
    let idx = env.lib.index().unwrap();
    assert_eq!(idx.files.len(), 4);
    assert!(idx.taken_stems.contains("2021/07/2021-07-01 09.00.00"));
    assert!(idx.files.iter().any(|f| f.hash == b.analyzed[0].hash));
}

#[test]
fn undo_never_puts_back_a_library_copy_that_changed() {
    let env = Env::new();
    let b = typical(&env);
    let fs = TestFs { other_volumes: vec![env.src.clone()], ..Default::default() };
    let report = run(&env, &b, ImportMode::Move, &fs);
    // The user edits the library copy after moving.
    std::fs::write(env.lib.abs(MTS1), b"video uno editado").unwrap();
    let undo = undo_batch(&env.lib, report.batch_id, &fs, &no_progress).unwrap();
    assert!(!undo.problems.is_empty());
    let src = &b.analyzed[3].file.path;
    assert!(!src.exists(), "no se devuelve un contenido distinto del original");
    assert_eq!(std::fs::read(env.lib.abs(MTS1)).unwrap(), b"video uno editado", "y la copia editada se conserva");
    let mut partial = src.clone().into_os_string();
    partial.push(".acervo-parcial");
    assert!(!std::path::Path::new(&partial).exists());
}

/// A serious database error in the middle of the import (ADR-0024): the batch has already started, so
/// the error says so (so the interface does not offer the same plan again), the batch is not
/// left "in progress" and on reopening no copied file is left orphaned in the library.
#[test]
fn a_fatal_error_mid_run_reports_an_interrupted_batch_and_orphans_nothing() {
    let mut env = Env::new();
    let b = typical(&env);
    let before = snapshot(&env.src);
    // The second operation cannot be closed in the journal: the database "stops responding".
    env.lib
        .db()
        .conn()
        .execute_batch(
            "CREATE TRIGGER falla BEFORE UPDATE OF state ON ops WHEN NEW.state = 'done' AND OLD.seq = 1
             BEGIN SELECT RAISE(ABORT, 'la base no responde'); END;",
        )
        .unwrap();
    let src = std::slice::from_ref(&env.src);
    let fs = TestFs::default();
    let r = acervo_core::execute::execute_with_workers(
        &env.lib,
        &b.plan,
        &b.analyzed,
        ImportMode::Copy,
        src,
        &fs,
        &no_progress,
        &not_cancelled(),
        1,
    );
    let batch = match r {
        Err(Error::Interrupted { batch, cause, .. }) => {
            assert!(!cause.is_empty());
            batch
        }
        other => panic!("se esperaba un lote interrumpido: {other:?}"),
    };
    let state: String = env.lib.db().conn().query_row("SELECT state FROM batches WHERE id = ?1", [batch], |r| r.get(0)).unwrap();
    assert_ne!(state, "running", "el lote se cierra enseguida");
    assert_eq!(snapshot(&env.src), before, "copiar no toca el origen");

    // The database responds again: on reopening, every library file has its row.
    env.lib.db().conn().execute_batch("DROP TRIGGER falla;").unwrap();
    env.reopen(&StdFs);
    for rel in snapshot(env.lib.root()).keys() {
        let rows: i64 = env
            .lib
            .db()
            .conn()
            .query_row(
                "SELECT (SELECT COUNT(*) FROM items WHERE rel_path = ?1 AND pending = 0)
                      + (SELECT COUNT(*) FROM companions WHERE rel_path = ?1 AND pending = 0)",
                [rel],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 1, "{rel} quedó huérfano en la biblioteca");
    }
}
