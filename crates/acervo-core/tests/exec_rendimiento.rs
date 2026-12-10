//! Import performance without losing guarantees (ADR-0023): copy with the hash computed while
//! copying, comparison with read-ahead and journal closes that do not wait for the
//! disk. With the real file functions (`StdFs`) and only temporary folders.

mod exec_support;

use acervo_core::execute::{execute_with_workers, EXEC_WORKERS};
use acervo_core::hash::hash_bytes;
use acervo_core::model::*;
use exec_support::*;

/// More than one copy block (8 MiB): it goes through the read-ahead.
const BIG: usize = (8 << 20) + 12_345;

fn data(seed: u8, len: usize) -> Vec<u8> {
    (0..len).map(|i| (i as u32).wrapping_mul(2_654_435_761).wrapping_add(seed as u32) as u8).collect()
}

fn op_states(env: &Env) -> Vec<(String, String)> {
    let conn = env.lib.db().conn();
    let mut st = conn.prepare("SELECT kind, state FROM ops ORDER BY seq, id").unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap()
}

fn plan(env: &Env, files: &[(&str, Vec<u8>)]) -> PlanBuilder {
    let mut b = PlanBuilder::default();
    for (i, (name, bytes)) in files.iter().enumerate() {
        let p = env.file(name, bytes);
        let a = stamped(analyzed(&p, MediaKind::Raw, None));
        b.import(a, &format!("2020/01/f{i}.arw"), Category::Dated, Some(dt(2020, 1, 1, 0, 0, 0)));
    }
    b
}

fn run_cross(env: &Env, b: &PlanBuilder) -> acervo_core::execute::ImportReport {
    execute_with_workers(
        &env.lib,
        &b.plan,
        &b.analyzed,
        ImportMode::Move,
        std::slice::from_ref(&env.src),
        &CrossFs,
        &no_progress,
        &not_cancelled(),
        EXEC_WORKERS,
    )
    .unwrap()
}

#[test]
fn cross_volume_move_with_real_files_copies_verifies_and_removes_sources() {
    let env = Env::new();
    let files = vec![("a/grande.arw", data(1, BIG)), ("a/chico.arw", data(2, 5000)), ("b/vacio.arw", Vec::new())];
    let b = plan(&env, &files);
    let r = run_cross(&env, &b);
    assert_eq!(r.imported, 3, "{:?}", r.failed);
    assert_eq!(r.sources_removed, 3, "{:?}", r.sources_kept);
    for (i, (name, bytes)) in files.iter().enumerate() {
        assert!(!env.src.join(name).exists(), "origen eliminado: {name}");
        let copy = env.lib.abs(&format!("2020/01/f{i}.arw"));
        assert_eq!(hash_bytes(&std::fs::read(&copy).unwrap()), hash_bytes(bytes), "{name}");
    }
    let snap = snapshot(env.lib.root());
    assert!(snap.keys().all(|k| !k.ends_with(".acervo-parcial")), "sin parciales: {snap:?}");
    assert!(op_states(&env).iter().all(|(_, s)| s == "done"), "{:?}", op_states(&env));
}

#[test]
fn source_changed_since_analysis_is_rejected_while_copying_and_kept() {
    // The hash is computed while copying: a source different from the analyzed one (same size)
    // does not enter the library and is not deleted.
    let env = Env::new();
    let files = vec![("a/grande.arw", data(3, BIG)), ("a/chico.arw", data(4, 7000))];
    let b = plan(&env, &files);
    let mut changed = Vec::new();
    for (name, bytes) in &files {
        let mut other = bytes.clone();
        let last = other.len() - 1;
        other[last] ^= 0x01;
        std::fs::write(env.src.join(name), &other).unwrap();
        changed.push(other);
    }
    let r = run_cross(&env, &b);
    assert_eq!(r.imported, 0);
    assert_eq!(r.failed.len(), 2, "{:?}", r.failed);
    assert!(r.failed.iter().all(|p| p.error.contains("no coincide")), "{:?}", r.failed);
    assert_eq!(r.sources_removed, 0);
    for ((name, _), other) in files.iter().zip(&changed) {
        assert_eq!(&std::fs::read(env.src.join(name)).unwrap(), other, "el origen sigue intacto: {name}");
    }
    assert!(snapshot(env.lib.root()).is_empty(), "nada en la biblioteca, ni parciales");
    let items: i64 = env.lib.db().conn().query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0)).unwrap();
    assert_eq!(items, 0);
}

#[test]
fn done_marks_lost_in_a_power_cut_are_completed_by_recovery() {
    // The closes that do not wait for the disk (copy done at rename, source deleted) may
    // be lost in a cut. It is simulated by leaving them pending: recovery finds them
    // complete on disk and considers them done, with no alerts.
    let mut env = Env::new();
    let files = vec![("a/uno.arw", data(5, BIG)), ("a/dos.arw", data(6, 3000))];
    let b = plan(&env, &files);
    let r = run_cross(&env, &b);
    assert_eq!(r.sources_removed, 2);
    {
        let conn = env.lib.db().conn();
        conn.execute("UPDATE ops SET state = 'pending' WHERE kind = 'remove_source'", []).unwrap();
        conn.execute("UPDATE batches SET state = 'running'", []).unwrap();
    }
    let report = env.reopen(&CrossFs);
    assert!(report.alerts.is_empty(), "{:?}", report.alerts);
    assert_eq!(report.completed, 2, "{report:?}");
    assert!(op_states(&env).iter().all(|(_, s)| s == "done"), "{:?}", op_states(&env));

    // Move on the same volume: the lost rename close is also completed.
    let mut env = Env::new();
    let b = plan(&env, &[("c/tres.arw", data(7, 4000))]);
    let r = execute_with_workers(
        &env.lib,
        &b.plan,
        &b.analyzed,
        ImportMode::Move,
        std::slice::from_ref(&env.src),
        &acervo_core::platform::StdFs,
        &no_progress,
        &not_cancelled(),
        1,
    )
    .unwrap();
    assert_eq!(r.imported, 1);
    {
        let conn = env.lib.db().conn();
        conn.execute("UPDATE ops SET state = 'pending'", []).unwrap();
        conn.execute("UPDATE items SET pending = 1", []).unwrap();
        conn.execute("UPDATE batches SET state = 'running'", []).unwrap();
    }
    let report = env.reopen(&acervo_core::platform::StdFs);
    assert_eq!(report.completed, 1, "{report:?}");
    let pending: i64 = env.lib.db().conn().query_row("SELECT COUNT(*) FROM items WHERE pending = 1", [], |r| r.get(0)).unwrap();
    assert_eq!(pending, 0);
}

/// `CrossFs` that counts the full reads of files.
#[derive(Default)]
struct Counting {
    hashed: std::sync::Mutex<Vec<std::path::PathBuf>>,
    checked: std::sync::Mutex<Vec<(std::path::PathBuf, std::path::PathBuf)>>,
}

impl acervo_core::platform::FsOps for Counting {
    fn copy_no_replace(&self, src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
        CrossFs.copy_no_replace(src, dst)
    }
    fn copy_no_replace_unflushed(&self, src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
        CrossFs.copy_no_replace_unflushed(src, dst)
    }
    fn copy_no_replace_unflushed_hashed(&self, src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<Hash32> {
        CrossFs.copy_no_replace_unflushed_hashed(src, dst)
    }
    fn check_copy(&self, copy: &std::path::Path, original: &std::path::Path) -> std::io::Result<acervo_core::platform::CopyCheck> {
        self.checked.lock().unwrap().push((copy.to_path_buf(), original.to_path_buf()));
        CrossFs.check_copy(copy, original)
    }
    fn rename_no_replace(&self, src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
        CrossFs.rename_no_replace(src, dst)
    }
    fn remove_file(&self, path: &std::path::Path) -> std::io::Result<()> {
        CrossFs.remove_file(path)
    }
    fn create_dir_all(&self, path: &std::path::Path) -> std::io::Result<()> {
        CrossFs.create_dir_all(path)
    }
    fn same_volume(&self, a: &std::path::Path, b: &std::path::Path) -> std::io::Result<bool> {
        CrossFs.same_volume(a, b)
    }
    fn free_space(&self, path: &std::path::Path) -> std::io::Result<u64> {
        CrossFs.free_space(path)
    }
    fn exists(&self, path: &std::path::Path) -> bool {
        CrossFs.exists(path)
    }
    fn hash_file(&self, path: &std::path::Path) -> std::io::Result<Hash32> {
        self.hashed.lock().unwrap().push(path.to_path_buf());
        CrossFs.hash_file(path)
    }
    fn files_equal(&self, a: &std::path::Path, b: &std::path::Path) -> std::io::Result<bool> {
        CrossFs.files_equal(a, b)
    }
}

#[test]
fn cross_volume_move_reads_the_copy_once_and_always_checks_it_before_removing() {
    // A single reread of the copy: the uncached verification against the original, right
    // before removing it. The cached reread from before is no longer done.
    let env = Env::new();
    let files = vec![("a/uno.arw", data(8, BIG)), ("a/dos.arw", data(9, 2000))];
    let b = plan(&env, &files);
    let fs = Counting::default();
    let r = execute_with_workers(
        &env.lib,
        &b.plan,
        &b.analyzed,
        ImportMode::Move,
        std::slice::from_ref(&env.src),
        &fs,
        &no_progress,
        &not_cancelled(),
        1,
    )
    .unwrap();
    assert_eq!(r.sources_removed, 2, "{:?}", r.sources_kept);
    assert!(fs.hashed.lock().unwrap().is_empty(), "sin relectura con caché: {:?}", fs.hashed.lock().unwrap());
    let checked = fs.checked.lock().unwrap();
    assert_eq!(checked.len(), 2, "una verificación sin caché por archivo");
    for (i, (name, _)) in files.iter().enumerate() {
        assert!(checked.contains(&(env.lib.abs(&format!("2020/01/f{i}.arw")), env.src.join(name))), "{name}");
    }
}
