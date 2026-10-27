//! Pista G2, escenario 4: Eliminar clones de punta a punta. Preparar, deshacer la
//! preparación, volver a preparar, alterar un clon preparado y un maestro de la biblioteca, y
//! eliminar: solo desaparecen clones cuyo maestro sigue en la biblioteca con su hash.

mod e2e_support;

use std::collections::{BTreeMap, HashSet};

use acervo_core::execute::undo_batch;
use acervo_core::model::*;
use acervo_core::platform::StdFs;
use acervo_core::release::{release_candidates, release_delete, release_stage, ReleaseClass, STAGING_DIR};
use e2e_support::*;

const CLONE_CLASSES: [ReleaseClass; 4] =
    [ReleaseClass::Duplicates, ReleaseClass::RawTwins, ReleaseClass::Exports, ReleaseClass::Resized];

fn imported_world() -> (World, i64, Snap) {
    let w = World::new();
    let roots = build_world(&w);
    let before = sources_snapshot(&w);
    let d = PlanDecisions { policy: preset("mejor"), ..Default::default() };
    let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, d, &StdFs, &TestPlatform, None);
    let report = run(&w.lib, &flow, ImportMode::Copy, &StdFs);
    assert!(report.failed.is_empty());
    (w, report.batch_id, before)
}

fn append_byte(p: &std::path::Path) {
    let mut b = std::fs::read(p).unwrap();
    b.push(b'!');
    std::fs::write(p, b).unwrap();
}

/// Clones esperados con "solo la mejor versión": tres copias de A y las cinco versiones de
/// B y C1 que no se conservan.
fn expected_clones() -> HashSet<String> {
    [
        "D1/DCIM/100MSDCF/IMG_0001.JPG",
        "D2/respaldo/fotos viejas/foto.jpg",
        "D3/WhatsApp/Media/IMG-20190312-WA0001.jpg",
        B_JPG,
        C1_JPG,
        B_EXP1,
        B_EXP2,
        B_RES,
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

#[test]
fn candidates_are_exactly_the_clones() {
    let (w, batch, _) = imported_world();
    let cands = release_candidates(&w.lib, batch, &CLONE_CLASSES).unwrap();
    let got: HashSet<String> = cands.iter().map(|c| rel_of(&w, std::path::Path::new(&c.original))).collect();
    assert_eq!(got, expected_clones());
    // Cada candidato apunta a un maestro que está en la biblioteca con ese hash.
    let lib = library_files(&w);
    for c in &cands {
        assert_eq!(lib.get(&c.keeper_rel), Some(&c.keeper_hash), "{c:?}");
    }
}

#[test]
fn stage_undo_restage_and_delete_only_verified_clones() {
    let (w, batch, before) = imported_world();
    let vol = w.volume_root();
    let cands = release_candidates(&w.lib, batch, &CLONE_CLASSES).unwrap();
    let cancel = std::sync::atomic::AtomicBool::new(false);

    // 1. Preparar y deshacer: todo vuelve a su lugar, bit a bit.
    let staged = release_stage(&w.lib, batch, &cands, &vol, &StdFs, &no_progress, &cancel).unwrap();
    assert_eq!(staged.staged, 8, "{:?}", staged.skipped);
    let mid = sources_snapshot(&w);
    for c in expected_clones() {
        assert!(!mid.contains_key(&c), "{c} debía trasladarse a la carpeta de preparación");
    }
    assert_eq!(mid.keys().filter(|k| k.contains(STAGING_DIR)).count(), 8);
    let undo = undo_batch(&w.lib, staged.release_batch_id, &StdFs, &no_progress).unwrap();
    assert!(undo.problems.is_empty(), "{:?}", undo.problems);
    assert_eq!(sources_snapshot(&w), before, "deshacer la preparación debía devolver todo");

    // 2. Preparar otra vez.
    let cands = release_candidates(&w.lib, batch, &CLONE_CLASSES).unwrap();
    assert_eq!(cands.len(), 8);
    let staged = release_stage(&w.lib, batch, &cands, &vol, &StdFs, &no_progress, &cancel).unwrap();
    assert_eq!(staged.staged, 8);

    // 3. Alterar: una copia preparada de A y el maestro de C1 en la biblioteca.
    let snap = sources_snapshot(&w);
    let tampered = snap
        .keys()
        .find(|k| k.contains(STAGING_DIR) && k.ends_with("IMG_0001.JPG"))
        .expect("copia de A preparada")
        .clone();
    append_byte(&w.tmp.path().join(&tampered));
    append_byte(&w.lib.root().join("2018/01/2018-01-01 09.00.00.arw"));
    let staged_before_delete = sources_snapshot(&w);
    let lib_before_delete = library_files(&w);

    // 4. Cantidad equivocada: no se elimina nada.
    assert!(release_delete(&w.lib, staged.release_batch_id, 7, &StdFs, &no_progress, &cancel).is_err()
        || sources_snapshot(&w) == staged_before_delete);
    assert_eq!(sources_snapshot(&w), staged_before_delete, "con cantidad equivocada no se elimina nada");

    // 5. Eliminar con la cantidad correcta.
    let del = release_delete(&w.lib, staged.release_batch_id, 8, &StdFs, &no_progress, &cancel).unwrap();
    assert_eq!(del.deleted, 6, "se omiten la copia alterada y el gemelo de C1: {:?}", del.skipped);
    assert_eq!(del.skipped.len(), 2, "{:?}", del.skipped);

    let after = sources_snapshot(&w);
    let gone: Vec<&String> = staged_before_delete.keys().filter(|k| !after.contains_key(*k)).collect();
    assert_eq!(gone.len(), 6);
    let lib_hashes: HashSet<Hash32> = lib_before_delete.values().copied().collect();
    for g in &gone {
        assert!(g.contains(STAGING_DIR), "se eliminó algo fuera de la preparación: {g}");
        assert_ne!(**g, tampered, "se eliminó la copia alterada");
        assert!(!g.ends_with("C1/_DSC0003.JPG"), "se eliminó un clon cuyo maestro cambió");
    }
    // Ninguna parte de la biblioteca cambió por la eliminación.
    assert_eq!(library_files(&w), lib_before_delete);
    // Todo contenido original que no era clon sigue existiendo; los clones eliminados tienen
    // su maestro en la biblioteca (duplicados: su mismo contenido).
    let now: HashSet<Hash32> = after.values().map(|v| v.0).chain(lib_hashes.iter().copied()).collect();
    let clones = expected_clones();
    for (rel, (h, _, _)) in &before {
        if !clones.contains(rel) {
            assert!(now.contains(h), "se perdió {rel}");
        }
    }
    // Los orígenes que no eran clones no se movieron.
    let untouched: BTreeMap<_, _> = before.iter().filter(|(k, _)| !clones.contains(*k)).collect();
    for (k, v) in untouched {
        assert_eq!(after.get(k), Some(v), "{k} cambió");
    }
}

#[test]
fn an_import_cannot_be_undone_while_its_clones_are_staged() {
    let (w, batch, _) = imported_world();
    let vol = w.volume_root();
    let cands = release_candidates(&w.lib, batch, &[ReleaseClass::Duplicates]).unwrap();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    release_stage(&w.lib, batch, &cands, &vol, &StdFs, &no_progress, &cancel).unwrap();
    let lib = library_files(&w);
    assert!(undo_batch(&w.lib, batch, &StdFs, &no_progress).is_err());
    assert_eq!(library_files(&w), lib);
}

#[test]
#[ignore = "bug: 10"]
fn rescanning_after_staging_ignores_the_staging_folder() {
    let (w, batch, _) = imported_world();
    let vol = w.volume_root();
    let cands = release_candidates(&w.lib, batch, &CLONE_CLASSES).unwrap();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    release_stage(&w.lib, batch, &cands, &vol, &StdFs, &no_progress, &cancel).unwrap();
    let roots = vec![w.disk("D1"), w.disk("D2"), w.disk("D3")];
    let opts = acervo_core::scan::ScanOptions { exclude_dirs: Vec::new(), library_root: Some(w.lib.root().to_path_buf()) };
    let scanned = acervo_core::scan::scan(&roots, &opts, &no_progress, &cancel);
    for f in &scanned.files {
        assert!(!f.path.to_string_lossy().contains(STAGING_DIR), "se escaneó {}", f.path.display());
    }
}
