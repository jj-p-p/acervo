//! Regressions from the independent review on undo (finding 1): undo never
//! deletes from the library a copy whose original is not intact in its place. Temporary
//! folders only.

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
    b.import(
        analyzed(&a, MediaKind::Image, Some(jpeg_meta(Some(dt(2019, 3, 12, 18, 42, 7))))),
        A,
        Category::Dated,
        Some(dt(2019, 3, 12, 18, 42, 7)),
    );
    b.import(
        analyzed(&bb, MediaKind::Image, Some(jpeg_meta(Some(dt(2019, 3, 12, 18, 42, 8))))),
        B,
        Category::Dated,
        Some(dt(2019, 3, 12, 18, 42, 8)),
    );
    b
}

#[test]
fn undo_of_a_cross_volume_move_keeps_the_copy_when_the_source_cannot_be_restored() {
    let env = Env::new();
    let b = two_photos(&env);
    let fs = TestFs { other_volumes: vec![env.src.clone()], ..Default::default() };
    let report = run(&env, &b, ImportMode::Move, &fs);
    assert_eq!(report.sources_removed, 2);
    // Something occupies A's original path: the restoration of A fails.
    std::fs::write(env.src.join("tarjeta").join("A.JPG"), b"otro archivo del usuario").unwrap();

    let undo = undo_batch(&env.lib, report.batch_id, &fs, &no_progress).unwrap();
    assert!(!undo.problems.is_empty(), "debe informar el problema de A");
    // The only copy of A's content is still in the library.
    assert_eq!(std::fs::read(env.lib.abs(A)).unwrap(), b"foto a");
    assert_eq!(std::fs::read(env.src.join("tarjeta").join("A.JPG")).unwrap(), b"otro archivo del usuario");
    // B was fully undone.
    assert_eq!(std::fs::read(env.src.join("tarjeta").join("B.JPG")).unwrap(), b"foto b");
    assert!(!env.lib.abs(B).exists());
}

#[test]
fn undo_of_a_copy_keeps_copies_whose_original_was_deleted() {
    let env = Env::new();
    let b = two_photos(&env);
    let fs = TestFs::default();
    let report = run(&env, &b, ImportMode::Copy, &fs);
    // The user formatted the card.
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
    // The user edited A's original (same length, other content).
    std::fs::write(env.src.join("tarjeta").join("A.JPG"), b"foto x").unwrap();

    let undo = undo_batch(&env.lib, report.batch_id, &fs, &no_progress).unwrap();
    assert_eq!(undo.removed, 1, "B sí se quita: su original está intacto");
    assert_eq!(undo.problems.len(), 1, "{:?}", undo.problems);
    assert_eq!(std::fs::read(env.lib.abs(A)).unwrap(), b"foto a");
    assert!(!env.lib.abs(B).exists());
}

// ------------------------------------------------------------------ finding 7

#[test]
fn only_one_file_changing_job_runs_at_a_time() {
    let env = Env::new();
    let b = two_photos(&env);
    let fs = TestFs::default();
    let report = {
        let busy = env.lib.begin_job("prueba").unwrap();
        let e = acervo_core::execute::execute(
            &env.lib,
            &b.plan,
            &b.analyzed,
            ImportMode::Copy,
            std::slice::from_ref(&env.src),
            &fs,
            &no_progress,
            &not_cancelled(),
        )
        .unwrap_err();
        assert!(e.to_string().contains("otro trabajo"), "{e}");
        assert!(!env.lib.abs(A).exists(), "no se tocó nada");
        drop(busy);
        run(&env, &b, ImportMode::Copy, &fs)
    };
    {
        let _busy = env.lib.begin_job("prueba").unwrap();
        assert!(undo_batch(&env.lib, report.batch_id, &fs, &no_progress).is_err());
        assert!(env.lib.begin_job("otra").is_err(), "el candado es exclusivo");
    }
    let undo = undo_batch(&env.lib, report.batch_id, &fs, &no_progress).unwrap();
    assert_eq!(undo.removed, 2);
}

/// `FsOps` that, on the first deletion, records in the journal a later batch that uses
/// the same items (simulates another job that started in the middle of the undo).
struct InterleavingFs<'a> {
    inner: TestFs,
    lib: &'a acervo_core::library::Library,
    fired: std::sync::atomic::AtomicBool,
}

impl acervo_core::platform::FsOps for InterleavingFs<'_> {
    fn copy_no_replace(&self, s: &std::path::Path, d: &std::path::Path) -> std::io::Result<()> {
        self.inner.copy_no_replace(s, d)
    }
    fn rename_no_replace(&self, s: &std::path::Path, d: &std::path::Path) -> std::io::Result<()> {
        self.inner.rename_no_replace(s, d)
    }
    fn remove_file(&self, p: &std::path::Path) -> std::io::Result<()> {
        self.inner.remove_file(p)?;
        if !self.fired.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let conn = self.lib.db().conn();
            conn.execute("INSERT INTO batches (kind, state, started_at) VALUES ('release', 'done', 'x')", []).unwrap();
            let b = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO ops (batch_id, seq, kind, src, dst, size, hash, state, item_id)
                 SELECT ?1, 0, 'stage', 'x', 'y', 0, hash, 'done', id FROM items",
                [b],
            )
            .unwrap();
        }
        Ok(())
    }
    fn create_dir_all(&self, p: &std::path::Path) -> std::io::Result<()> {
        self.inner.create_dir_all(p)
    }
    fn same_volume(&self, a: &std::path::Path, b: &std::path::Path) -> std::io::Result<bool> {
        self.inner.same_volume(a, b)
    }
    fn free_space(&self, p: &std::path::Path) -> std::io::Result<u64> {
        self.inner.free_space(p)
    }
    fn exists(&self, p: &std::path::Path) -> bool {
        self.inner.exists(p)
    }
    fn hash_file(&self, p: &std::path::Path) -> std::io::Result<Hash32> {
        self.inner.hash_file(p)
    }
    fn files_equal(&self, a: &std::path::Path, b: &std::path::Path) -> std::io::Result<bool> {
        self.inner.files_equal(a, b)
    }
}

#[test]
fn undo_stops_if_another_batch_starts_using_its_files_midway() {
    let env = Env::new();
    let b = two_photos(&env);
    let report = run(&env, &b, ImportMode::Copy, &TestFs::default());
    let fs = InterleavingFs { inner: TestFs::default(), lib: &env.lib, fired: false.into() };
    let undo = undo_batch(&env.lib, report.batch_id, &fs, &no_progress).unwrap();
    assert_eq!(undo.removed, 1, "solo la primera, antes de que apareciera el otro lote");
    assert!(undo.problems.iter().any(|p| p.error.contains("se detuvo")), "{:?}", undo.problems);
    assert!(env.lib.abs(A).exists() || env.lib.abs(B).exists(), "la segunda copia sigue");
}
