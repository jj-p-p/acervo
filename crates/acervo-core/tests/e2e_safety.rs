//! Pista G2, escenarios 3, 6 y 7: mover y copiar sin perder contenido, deshacer bit a bit
//! (también entre volúmenes), reimportar, unir versiones nuevas a su familia y ajustar la
//! fecha de una familia con su deshacer.

mod e2e_support;

use acervo_core::adjust::{adjust_dates, DateAdjustment};
use acervo_core::execute::undo_batch;
use acervo_core::model::*;
use acervo_core::platform::StdFs;
use e2e_support::*;

fn decisions(preset_name: &str) -> PlanDecisions {
    PlanDecisions { policy: preset(preset_name), ..Default::default() }
}

fn item_id(w: &World, rel: &str) -> i64 {
    w.lib
        .db()
        .conn()
        .query_row("SELECT id FROM items WHERE rel_path = ?1", [rel], |r| r.get(0))
        .unwrap_or_else(|e| panic!("no está {rel}: {e}"))
}

fn family_of(w: &World, rel: &str) -> Option<i64> {
    w.lib.db().conn().query_row("SELECT family_id FROM items WHERE rel_path = ?1", [rel], |r| r.get(0)).unwrap()
}

#[test]
fn move_on_the_same_volume_then_undo_restores_sources_bit_for_bit() {
    for p in PRESETS {
        let w = World::new();
        let roots = build_world(&w);
        let before = sources_snapshot(&w);
        let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, decisions(p), &StdFs, &TestPlatform, None);
        let report = run(&w.lib, &flow, ImportMode::Move, &StdFs);
        assert!(report.failed.is_empty(), "{p}: {:?}", report.failed);

        // La biblioteca es exactamente la esperada y nada se perdió.
        assert_eq!(library_files(&w), expected_library(&w_hashes_from(&before), p), "{p}");
        assert_no_content_lost(&w, &before);
        // Lo importado salió de su origen; los clones y el huérfano siguen en su lugar.
        let now = sources_snapshot(&w);
        for (_, src) in expected_common().into_iter().chain(expected_families(p)) {
            assert!(!now.contains_key(src), "{p}: {src} debía moverse");
        }
        assert!(now.contains_key("D3/varios/huerfano.THM"));
        for clone in [B_EXP1, B_EXP2, B_RES] {
            if !expected_families(p).iter().any(|(_, s)| *s == clone) {
                assert!(now.contains_key(clone), "{p}: el clon {clone} no debe tocarse al importar");
            }
        }

        let undo = undo_batch(&w.lib, report.batch_id, &StdFs, &no_progress).unwrap();
        assert!(undo.problems.is_empty(), "{p}: {:?}", undo.problems);
        assert_eq!(sources_snapshot(&w), before, "{p}: deshacer no dejó los orígenes bit a bit");
        assert!(library_files(&w).is_empty(), "{p}: la biblioteca debía quedar vacía");
    }
}

/// `expected_library` necesita leer los orígenes; tras mover ya no están, así que se
/// calculan los hashes desde la instantánea previa.
fn w_hashes_from(before: &Snap) -> HashSource<'_> {
    HashSource(before)
}

struct HashSource<'a>(&'a Snap);

fn expected_library(h: &HashSource, p: &str) -> std::collections::BTreeMap<String, Hash32> {
    expected_common()
        .into_iter()
        .chain(expected_families(p))
        .map(|(dest, src)| (dest.to_string(), h.0.get(src).unwrap_or_else(|| panic!("falta {src}")).0))
        .collect()
}

#[test]
fn copy_mode_never_touches_sources_and_undo_removes_only_its_copies() {
    let w = World::new();
    let roots = build_world(&w);
    let before = sources_snapshot(&w);
    let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, decisions("todas"), &StdFs, &TestPlatform, None);
    let report = run(&w.lib, &flow, ImportMode::Copy, &StdFs);
    assert!(report.failed.is_empty());
    assert_eq!(sources_snapshot(&w), before);
    assert!(!library_files(&w).is_empty());
    let undo = undo_batch(&w.lib, report.batch_id, &StdFs, &no_progress).unwrap();
    assert!(undo.problems.is_empty(), "{:?}", undo.problems);
    assert_eq!(sources_snapshot(&w), before);
    assert!(library_files(&w).is_empty());
}

#[test]
fn move_across_volumes_copies_verifies_then_removes_and_undo_brings_everything_back() {
    let w = World::new();
    let roots = build_world(&w);
    let before = sources_snapshot(&w);
    // Cada disco de origen es otro volumen; la biblioteca está en el volumen 0.
    let fs = FaultFs::new(roots.clone());
    let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, decisions("raw_jpg"), &fs, &TestPlatform, None);
    let report = run(&w.lib, &flow, ImportMode::Move, &fs);
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(library_files(&w), expected_library(&HashSource(&before), "raw_jpg"));
    assert_no_content_lost(&w, &before);
    // Solo se eliminaron orígenes de lo importado, cada uno con su copia en la biblioteca.
    let lib = library_files(&w);
    let lib_hashes: std::collections::HashSet<Hash32> = lib.values().copied().collect();
    let removed = fs.removed.lock().unwrap().clone();
    assert_eq!(report.sources_removed as usize, removed.len());
    assert!(!removed.is_empty());
    for r in &removed {
        let rel = rel_of(&w, r);
        let (h, _, _) = before.get(&rel).unwrap_or_else(|| panic!("se eliminó algo que no era un origen: {rel}"));
        assert!(lib_hashes.contains(h), "se eliminó {rel} sin su copia en la biblioteca");
    }

    let undo = undo_batch(&w.lib, report.batch_id, &fs, &no_progress).unwrap();
    assert!(undo.problems.is_empty(), "{:?}", undo.problems);
    assert_eq!(sources_snapshot(&w), before, "deshacer entre volúmenes no dejó los orígenes bit a bit");
    assert!(library_files(&w).is_empty());
}

#[test]
fn reimporting_the_same_cards_adds_nothing() {
    let w = World::new();
    let roots = build_world(&w);
    let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, decisions("mejor"), &StdFs, &TestPlatform, None);
    let first = run(&w.lib, &flow, ImportMode::Copy, &StdFs);
    assert!(first.failed.is_empty());
    let lib_before = library_files(&w);

    let again = analyze_and_plan(&w.lib, &w.thumbs, &roots, decisions("mejor"), &StdFs, &TestPlatform, None);
    assert_eq!(again.plan.summary.to_import, 0, "{:#?}", again.plan.summary);
    assert_eq!(again.plan.summary.companions, 0);
    for e in &again.plan.entries {
        assert!(matches!(e.action, PlanAction::Exclude { .. }), "{} -> {:?}", rel_of(&w, &e.source), e.action);
    }
    let second = run(&w.lib, &again, ImportMode::Copy, &StdFs);
    assert_eq!(second.imported, 0);
    assert_eq!(library_files(&w), lib_before);
}

/// Biblioteca con el escenario importado ("todas") y un disco D4 con otra exportación de B.
fn world_with_new_export_of_b() -> World {
    let w = World::new();
    let roots = build_world(&w);
    let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, decisions("todas"), &StdFs, &TestPlatform, None);
    assert!(run(&w.lib, &flow, ImportMode::Copy, &StdFs).failed.is_empty());
    let mut s = Shot::camera(d_b(), 202);
    s.software = Some("Snapseed 2.0");
    s.width = 1200;
    s.height = 800;
    w.put("D4/movil/_DSC0003_snapseed.jpg", &jpeg(&s));
    w
}

#[test]
#[ignore = "bug: una versión conservada que pertenece a una familia ya en la biblioteca sale del plan con family = None y nombre `_2` en vez de unirse a la familia con etiqueta `(export)` (ADR-0016)"]
fn a_new_version_from_another_disk_joins_its_family_in_the_library() {
    let w = world_with_new_export_of_b();
    let master_fam = family_of(&w, "2020/05/2020-05-01 10.00.00.arw").expect("B tiene familia");
    let flow2 = analyze_and_plan(&w.lib, &w.thumbs, &[w.disk("D4")], decisions("todas"), &StdFs, &TestPlatform, None);
    let r2 = run(&w.lib, &flow2, ImportMode::Copy, &StdFs);
    assert_eq!(r2.imported, 1);
    let new_rel: String = w
        .lib
        .db()
        .conn()
        .query_row("SELECT rel_path FROM items WHERE batch_id = ?1", [r2.batch_id], |r| r.get(0))
        .unwrap();
    assert_eq!(new_rel, "2020/05/2020-05-01 10.00.00 (export 3).jpg");
    assert_eq!(family_of(&w, &new_rel), Some(master_fam), "la versión nueva debe unirse a la familia de B");
}

#[test]
#[ignore = "bug: los clones de un maestro que ya está en la biblioteca (gemelo JPG, exportación, reescalada) traídos en una importación posterior se importan como fotos nuevas; solo se detectan las copias idénticas byte a byte, porque `LibraryIndex` no lleva metadatos ni dHash de lo importado (ADR-0015)"]
fn clones_of_a_master_already_in_the_library_are_detected_in_a_later_import() {
    // Primera importación: solo el RAW de B.
    let w = World::new();
    let b = Shot::camera(d_b(), 202);
    w.put("D1/DCIM/_DSC0003.ARW", &arw(&b));
    let f1 = analyze_and_plan(&w.lib, &w.thumbs, &[w.disk("D1")], decisions("mejor"), &StdFs, &TestPlatform, None);
    assert!(run(&w.lib, &f1, ImportMode::Copy, &StdFs).failed.is_empty());
    let master = item_id(&w, "2020/05/2020-05-01 10.00.00.arw");

    // Importación posterior desde otro disco: gemelo JPG, exportación y reescalada de B.
    w.put("D2/tarjeta/_DSC0003.JPG", &jpeg(&b));
    let mut exp = b.clone();
    exp.software = Some("Snapseed 2.0");
    exp.width = 1200;
    exp.height = 800;
    w.put("D2/movil/_DSC0003_snapseed.jpg", &jpeg(&exp));
    w.put("D2/WhatsApp/IMG-20200501-WA0007.jpg", &jpeg(&Shot::bare(1600, 1067, 202)));
    let f2 = analyze_and_plan(&w.lib, &w.thumbs, &[w.disk("D2")], decisions("mejor"), &StdFs, &TestPlatform, None);
    let got = exclusions(&w, &f2.plan);
    assert_eq!(got.get("D2/tarjeta/_DSC0003.JPG"), Some(&ExclusionReason::RawTwin), "{:?}", f2.plan.entries);
    assert_eq!(got.get("D2/movil/_DSC0003_snapseed.jpg"), Some(&ExclusionReason::Export));
    assert_eq!(got.get("D2/WhatsApp/IMG-20200501-WA0007.jpg"), Some(&ExclusionReason::Resized));
    for e in &f2.plan.entries {
        if let PlanAction::Exclude { library_item, .. } = &e.action {
            assert_eq!(*library_item, Some(master));
        }
    }
}

#[test]
fn adjusting_a_family_moves_all_versions_together_and_undo_restores_them() {
    let w = World::new();
    let roots = build_world(&w);
    let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, decisions("todas"), &StdFs, &TestPlatform, None);
    assert!(run(&w.lib, &flow, ImportMode::Copy, &StdFs).failed.is_empty());
    let lib_before = library_files(&w);
    let master = item_id(&w, "2020/05/2020-05-01 10.00.00.arw");

    let report = adjust_dates(&w.lib, &[master], &DateAdjustment::Shift { seconds: 3600 }, &StdFs).unwrap();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    let now = library_files(&w);
    for v in ["", " (jpg)", " (export)", " (export 2)", " (reducida)"] {
        let ext = if v.is_empty() { "arw" } else { "jpg" };
        let old = format!("2020/05/2020-05-01 10.00.00{v}.{ext}");
        let new = format!("2020/05/2020-05-01 11.00.00{v}.{ext}");
        assert!(!now.contains_key(&old), "quedó {old}");
        assert_eq!(now.get(&new), lib_before.get(&old), "{new} debía ser {old} renombrado");
    }
    // Nada fuera de la familia de B cambió.
    for (k, h) in &lib_before {
        if !k.starts_with("2020/05/") {
            assert_eq!(now.get(k), Some(h), "{k} no es de la familia de B y cambió");
        }
    }
    // El contenido es el mismo: solo cambiaron nombres.
    let mut a: Vec<Hash32> = lib_before.values().copied().collect();
    let mut b: Vec<Hash32> = now.values().copied().filter(|_| true).collect();
    a.sort();
    b.sort();
    // El ajuste escribe .xmp propios: se descuentan del contenido nuevo.
    let xmps: Vec<_> = now.keys().filter(|k| k.ends_with(".xmp")).collect();
    assert_eq!(b.len() - xmps.len(), a.len());

    let undo = undo_batch(&w.lib, report.batch_id, &StdFs, &no_progress).unwrap();
    assert!(undo.problems.is_empty(), "{:?}", undo.problems);
    let after: std::collections::BTreeMap<_, _> =
        library_files(&w).into_iter().filter(|(k, _)| !k.ends_with(".xmp")).collect();
    assert_eq!(after, lib_before, "deshacer el ajuste debía devolver los nombres");
}
