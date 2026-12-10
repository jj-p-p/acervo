//! Persistent analysis cache (ADR-0017) over the realistic world of the end-to-end
//! tests: the plan with cache is identical to the plan without cache, the second pass rereads nothing and
//! the import with an analysis taken from the cache verifies the same as always.

mod e2e_support;

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use acervo_core::analysis_cache::AnalysisCache;
use acervo_core::model::*;
use acervo_core::pipeline::Analysis;
use acervo_core::platform::{FsOps, StdFs};
use e2e_support::*;

/// `StdFs` that counts the content reads.
#[derive(Default)]
struct CountFs {
    reads: AtomicUsize,
}

impl FsOps for CountFs {
    fn copy_no_replace(&self, s: &Path, d: &Path) -> io::Result<()> {
        StdFs.copy_no_replace(s, d)
    }
    fn rename_no_replace(&self, s: &Path, d: &Path) -> io::Result<()> {
        StdFs.rename_no_replace(s, d)
    }
    fn remove_file(&self, p: &Path) -> io::Result<()> {
        StdFs.remove_file(p)
    }
    fn create_dir_all(&self, p: &Path) -> io::Result<()> {
        StdFs.create_dir_all(p)
    }
    fn same_volume(&self, a: &Path, b: &Path) -> io::Result<bool> {
        StdFs.same_volume(a, b)
    }
    fn free_space(&self, p: &Path) -> io::Result<u64> {
        StdFs.free_space(p)
    }
    fn exists(&self, p: &Path) -> bool {
        p.exists()
    }
    fn hash_file(&self, p: &Path) -> io::Result<Hash32> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        StdFs.hash_file(p)
    }
    fn files_equal(&self, a: &Path, b: &Path) -> io::Result<bool> {
        StdFs.files_equal(a, b)
    }
    fn read_all(&self, p: &Path) -> io::Result<Vec<u8>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        std::fs::read(p)
    }
}

type Row = (String, Hash32, Option<MediaMeta>, Option<String>, Option<Timestamp>, Option<u64>, Option<(u32, u32)>, u32);

fn rows(a: &Analysis) -> Vec<Row> {
    a.analyzed
        .iter()
        .map(|x| {
            (
                x.file.path.display().to_string(),
                x.hash,
                x.meta.clone(),
                x.meta_error.clone(),
                x.sidecar_time,
                x.dhash,
                x.thumb_dims,
                x.content_id,
            )
        })
        .collect()
}

fn decisions() -> PlanDecisions {
    PlanDecisions { policy: preset("mejor"), ..Default::default() }
}

#[test]
fn plans_with_and_without_the_cache_are_identical() {
    let w = World::new();
    let roots = build_world(&w);
    let cache = AnalysisCache::open(&w.tmp.path().join("cache").join("analisis.db")).unwrap();

    // Without a cache and with its own thumbnails folder: the reference is a first analysis.
    let plain_thumbs = w.tmp.path().join("cache").join("thumbs-sin-cache");
    let plain = analyze_and_plan(&w.lib, &plain_thumbs, &roots, decisions(), &StdFs, &TestPlatform, None);
    assert!(plain.analysis.errors.is_empty(), "{:?}", plain.analysis.errors);
    let cold_fs = CountFs::default();
    let cold = analyze_and_plan_cached(&w.lib, &w.thumbs, &roots, decisions(), &cold_fs, &TestPlatform, None, Some(&cache));
    assert!(cold_fs.reads.load(Ordering::SeqCst) > 0);
    assert!(!cache.is_empty());

    // Second pass, in another order: everything comes from the cache and nothing is reread.
    let warm_fs = CountFs::default();
    let warm = analyze_and_plan_cached(&w.lib, &w.thumbs, &roots, decisions(), &warm_fs, &TestPlatform, Some(17), Some(&cache));
    assert_eq!(warm_fs.reads.load(Ordering::SeqCst), 0, "con la caché completa no se lee ningún archivo");

    assert_eq!(rows(&cold.analysis), rows(&plain.analysis));
    let mut warm_rows = rows(&warm.analysis);
    let mut plain_rows = rows(&plain.analysis);
    // The input order changes `content_id`; the data of each file is compared.
    for r in warm_rows.iter_mut().chain(plain_rows.iter_mut()) {
        r.7 = 0;
    }
    warm_rows.sort_by(|a, b| a.0.cmp(&b.0));
    plain_rows.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(warm_rows, plain_rows);

    for flow in [&cold, &warm] {
        assert_eq!(flow.plan.summary, plain.plan.summary);
        assert_eq!(exclusions(&w, &flow.plan), exclusions(&w, &plain.plan));
        assert_eq!(destinations(&flow.plan), destinations(&plain.plan));
        assert_eq!(flow.analysis.near_groups.len(), plain.analysis.near_groups.len());
    }
    assert_eq!(cold.plan.entries, plain.plan.entries, "mismo orden de entrada: plan idéntico entrada por entrada");
}

/// Destination of each source that enters, sorted by source path.
fn destinations(plan: &Plan) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = plan
        .entries
        .iter()
        .filter_map(|e| match &e.action {
            PlanAction::Import { dest_rel, .. } | PlanAction::Companion { dest_rel, .. } => {
                Some((e.source.display().to_string(), dest_rel.clone()))
            }
            PlanAction::Exclude { .. } => None,
        })
        .collect();
    out.sort();
    out
}

#[test]
fn importing_from_a_cached_analysis_still_verifies_every_copy() {
    let w = World::new();
    let roots = build_world(&w);
    let cache = AnalysisCache::open(&w.tmp.path().join("cache").join("analisis.db")).unwrap();
    let _ = analyze_and_plan_cached(&w.lib, &w.thumbs, &roots, decisions(), &StdFs, &TestPlatform, None, Some(&cache));
    let flow = analyze_and_plan_cached(&w.lib, &w.thumbs, &roots, decisions(), &StdFs, &TestPlatform, None, Some(&cache));
    // A source changes content without changing size or date after the analysis: the
    // cache does not see it, but the verified copy does.
    let victim = flow
        .plan
        .entries
        .iter()
        .find(|e| matches!(e.action, PlanAction::Import { .. }))
        .map(|e| e.source.clone())
        .unwrap();
    let meta = std::fs::metadata(&victim).unwrap();
    let mut bytes = std::fs::read(&victim).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xFF;
    std::fs::write(&victim, &bytes).unwrap();
    let f = std::fs::OpenOptions::new().write(true).open(&victim).unwrap();
    f.set_modified(meta.modified().unwrap()).unwrap();
    drop(f);
    let report = run(&w.lib, &flow, ImportMode::Copy, &StdFs);
    assert_eq!(report.failed.len(), 1, "{:?}", report.failed);
    assert_eq!(report.failed[0].path, victim.display().to_string());
    assert!(report.imported > 0);
}
