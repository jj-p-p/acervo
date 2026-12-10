//! Track G2, scenario 9: invariants over randomly generated trees with a fixed seed.
//! In each world: (a) importing and undoing leaves the sources identical; (b) importing and
//! deleting clones keeps every photo (at least one version of each shot in the library) and
//! only deletes clones whose master is in the library with its hash.

mod e2e_support;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use acervo_core::execute::undo_batch;
use acervo_core::model::*;
use acervo_core::release::{release_candidates, release_delete, release_stage, ALL_CLASSES};
use e2e_support::*;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
}

/// Generates a random world. Returns the roots and, by content hash, the shot (seed)
/// each file belongs to.
fn random_world(w: &World, rng: &mut Rng) -> (Vec<PathBuf>, HashMap<Hash32, u64>) {
    let disks = ["D1", "D2", "D3"];
    for d in disks {
        std::fs::create_dir_all(w.disk(d)).unwrap();
    }
    let mut owner: HashMap<Hash32, u64> = HashMap::new();
    let counter = std::cell::Cell::new(0u32);
    let next = || {
        counter.set(counter.get() + 1);
        counter.get()
    };
    let put = |w: &World, rng: &mut Rng, owner: &mut HashMap<Hash32, u64>, seed: u64, ext: &str, data: &[u8]| {
        let n = next();
        let disk = disks[rng.below(3) as usize];
        let folder = ["DCIM", "respaldo", "WhatsApp", "varios"][rng.below(4) as usize];
        let path = w.put(&format!("{disk}/{folder}/f{n:04}.{ext}"), data);
        owner.insert(acervo_core::hash::hash_file(&path).unwrap(), seed);
        // Exact duplicates with another name.
        for _ in 0..rng.below(3) {
            let n = next();
            let disk = disks[rng.below(3) as usize];
            w.put(&format!("{disk}/copias/copia{n:04}.{ext}"), data);
        }
    };
    let shots = 2 + rng.below(6);
    for i in 0..shots {
        let seed = 1000 + i * 37 + rng.below(30);
        let capture = dt(
            2010 + rng.below(12) as i32,
            1 + rng.below(12) as u8,
            1 + rng.below(28) as u8,
            rng.below(24) as u8,
            rng.below(60) as u8,
            rng.below(60) as u8,
        );
        let mut cam = Shot::camera(capture, seed);
        cam.serial = if rng.chance(50) { Some("123456") } else { None };
        let stem = format!("_DSC{:04}", rng.below(20));
        let disk = disks[rng.below(3) as usize];
        let has_raw = rng.chance(60);
        if has_raw {
            let p = w.put(&format!("{disk}/DCIM{i}/{stem}.ARW"), &arw(&cam));
            owner.insert(acervo_core::hash::hash_file(&p).unwrap(), seed);
        }
        if !has_raw || rng.chance(60) {
            let data = jpeg(&cam);
            let p = w.put(&format!("{disk}/DCIM{i}/{stem}.JPG"), &data);
            owner.insert(acervo_core::hash::hash_file(&p).unwrap(), seed);
            if rng.chance(40) {
                let n = next();
                w.put(&format!("{}/copias/dup{n:04}.jpg", disks[rng.below(3) as usize]), &data);
            }
        }
        if rng.chance(50) {
            let mut e = cam.clone();
            e.software = Some("Adobe Photoshop Lightroom Classic 12.0 (Windows)");
            e.width = 3000;
            e.height = 2000;
            put(w, rng, &mut owner, seed, "jpg", &jpeg(&e));
        }
        if rng.chance(40) {
            put(w, rng, &mut owner, seed, "jpg", &jpeg(&Shot::bare(1200, 800, seed)));
        }
    }
    // Some images without a date.
    for i in 0..rng.below(3) {
        put(w, rng, &mut owner, 9000 + i, "png", &png(&Shot::bare(640, 480, 9000 + i)));
    }
    (vec![w.disk("D1"), w.disk("D2"), w.disk("D3")], owner)
}

const SEEDS: std::ops::Range<u64> = 1..31;

#[test]
fn random_worlds_import_then_undo_restores_sources() {
    for s in SEEDS {
        let mut rng = Rng(s * 0x9e37_79b9 + 1);
        let w = World::new();
        let (roots, _) = random_world(&w, &mut rng);
        let before = sources_snapshot(&w);
        let preset_name = PRESETS[rng.below(5) as usize];
        let (mode, cross) = match rng.below(3) {
            0 => (ImportMode::Copy, false),
            1 => (ImportMode::Move, false),
            _ => (ImportMode::Move, true),
        };
        let fs = FaultFs::new(if cross { roots.clone() } else { Vec::new() });
        let d = PlanDecisions { policy: preset(preset_name), ..Default::default() };
        let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, d, &fs, &TestPlatform, Some(s));
        let report = run(&w.lib, &flow, mode, &fs);
        let ctx = format!("semilla {s}, {preset_name}, {mode:?}, entre volúmenes {cross}");
        assert!(report.failed.is_empty(), "{ctx}: {:?}", report.failed);
        assert_no_content_lost(&w, &before);
        let undo = undo_batch(&w.lib, report.batch_id, &fs, &no_progress).unwrap();
        assert!(undo.problems.is_empty(), "{ctx}: {:?}", undo.problems);
        assert_eq!(sources_snapshot(&w), before, "{ctx}");
        assert!(library_files(&w).is_empty(), "{ctx}");
    }
}

#[test]
fn random_worlds_deleting_clones_keeps_every_photo() {
    for s in SEEDS {
        let mut rng = Rng(s * 0x51_7cc1_b727 + 3);
        let w = World::new();
        let (roots, owner) = random_world(&w, &mut rng);
        let before = sources_snapshot(&w);
        let preset_name = PRESETS[rng.below(5) as usize];
        let d = PlanDecisions { policy: preset(preset_name), ..Default::default() };
        let fs = FaultFs::new(Vec::new());
        let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, d, &fs, &TestPlatform, None);
        let report = run(&w.lib, &flow, ImportMode::Copy, &fs);
        let ctx = format!("semilla {s}, {preset_name}");
        assert!(report.failed.is_empty(), "{ctx}: {:?}", report.failed);

        let cands = release_candidates(&w.lib, report.batch_id, &ALL_CLASSES).unwrap();
        let cancel = acervo_core::model::Cancel::new(false);
        let vol = w.volume_root();
        let staged = release_stage(&w.lib, report.batch_id, &cands, &vol, &fs, &no_progress, &cancel).unwrap();
        let del = release_delete(&w.lib, staged.release_batch_id, staged.staged, &fs, &no_progress, &cancel).unwrap();
        assert_eq!(del.deleted, staged.staged, "{ctx}: {:?}", del.skipped);

        let lib = library_files(&w);
        let lib_hashes: HashSet<Hash32> = lib.values().copied().collect();
        // Each deleted file was a candidate with its master in the library with that hash.
        let cand_by_hash: HashMap<Hash32, &acervo_core::release::ReleaseCandidate> = cands.iter().map(|c| (c.hash, c)).collect();
        let after = sources_snapshot(&w);
        let now: HashSet<Hash32> = after.values().map(|v| v.0).chain(lib_hashes.iter().copied()).collect();
        for (rel, (h, _, _)) in &before {
            if now.contains(h) {
                continue;
            }
            let c = cand_by_hash.get(h).unwrap_or_else(|| panic!("{ctx}: se perdió {rel}, que no era clon"));
            assert_eq!(lib.get(&c.keeper_rel), Some(&c.keeper_hash), "{ctx}: {rel} eliminado sin su maestro");
        }
        // Every shot keeps at least one version in the library.
        let seeds: HashSet<u64> = owner.values().copied().collect();
        let kept: HashSet<u64> = lib_hashes.iter().filter_map(|h| owner.get(h)).copied().collect();
        for seed in seeds {
            assert!(kept.contains(&seed), "{ctx}: la toma {seed} quedó sin ninguna versión");
        }
    }
}
