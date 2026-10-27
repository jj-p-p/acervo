//! Pista G2, escenarios 1, 2 y 8: el flujo completo scan → analyze → plan → execute sobre
//! tres "discos" realistas, con los cinco ajustes rápidos de ADR-0016 y determinismo.

mod e2e_support;

use std::collections::BTreeMap;

use acervo_core::model::*;
use acervo_core::platform::StdFs;
use e2e_support::*;

fn decisions(preset_name: &str) -> PlanDecisions {
    PlanDecisions { policy: preset(preset_name), ..Default::default() }
}

/// Importa en modo copiar con el ajuste dado y compara la biblioteca exacta (rutas y
/// hashes) con lo esperado; los orígenes deben quedar intactos.
fn check_preset(preset_name: &str) {
    let w = World::new();
    let roots = build_world(&w);
    let before = sources_snapshot(&w);
    let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, decisions(preset_name), &StdFs, &TestPlatform, None);
    assert!(flow.analysis.errors.is_empty(), "{:?}", flow.analysis.errors);
    let report = run(&w.lib, &flow, ImportMode::Copy, &StdFs);
    assert!(report.failed.is_empty(), "{preset_name}: {:?}", report.failed);

    let expected = expected_library(&w, preset_name);
    let got = library_files(&w);
    assert_eq!(got.keys().collect::<Vec<_>>(), expected.keys().collect::<Vec<_>>(), "{preset_name}: rutas");
    assert_eq!(got, expected, "{preset_name}: contenido");
    assert_eq!(sources_snapshot(&w), before, "{preset_name}: los orígenes cambiaron en modo copiar");
    assert_eq!(report.imported + report.companions, expected.len() as u64);
}

#[test]
fn preset_best_only_keeps_raw_masters() {
    check_preset("mejor");
}

#[test]
fn preset_raw_and_camera_jpeg() {
    check_preset("raw_jpg");
}

#[test]
fn preset_best_plus_one_extra() {
    check_preset("mejor_mas_1");
}

#[test]
fn preset_jpeg_only_turns_raws_into_clones() {
    check_preset("solo_jpg");
}

#[test]
fn preset_all_versions_only_drops_exact_duplicates() {
    check_preset("todas");
}

#[test]
fn clone_classes_and_summary_with_best_only() {
    let w = World::new();
    let roots = build_world(&w);
    let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, decisions("mejor"), &StdFs, &TestPlatform, None);
    let expect: BTreeMap<String, ExclusionReason> = [
        (B_JPG, ExclusionReason::RawTwin),
        (C1_JPG, ExclusionReason::RawTwin),
        (B_EXP1, ExclusionReason::Export),
        (B_EXP2, ExclusionReason::Export),
        (B_RES, ExclusionReason::Resized),
        // Tres de las cuatro copias de A: se conserva la de ruta más corta.
        ("D1/DCIM/100MSDCF/IMG_0001.JPG", ExclusionReason::Duplicate),
        ("D2/respaldo/fotos viejas/foto.jpg", ExclusionReason::Duplicate),
        ("D3/WhatsApp/Media/IMG-20190312-WA0001.jpg", ExclusionReason::Duplicate),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    assert_eq!(exclusions(&w, &flow.plan), expect);

    let s = &flow.plan.summary;
    assert_eq!(s.scanned, 27);
    assert_eq!(s.to_import, 16);
    assert_eq!(s.companions, 2, "XML de Sony y video de Live Photo");
    assert_eq!(s.duplicates, 3);
    assert_eq!(s.raw_twins, 2);
    assert_eq!(s.exports, 2);
    assert_eq!(s.resized, 1);
    assert_eq!(s.undated, 1);
    assert_eq!(s.screenshots, 1);
    assert_eq!(s.other_files, 1, "el .THM huérfano");
    assert_eq!(s.near_groups, 1, "la ráfaga queda para revisión manual, no como clon");
    assert_eq!(s.raws, 5);
    assert_eq!(s.videos, 3);
    let clone_bytes: u64 = flow
        .plan
        .entries
        .iter()
        .filter(|e| matches!(&e.action, PlanAction::Exclude { reason, .. } if acervo_core::plan::is_clone_reason(*reason)))
        .map(|e| e.size)
        .sum();
    assert_eq!(s.clone_bytes, clone_bytes);

    // El huérfano nunca se importa.
    for e in &flow.plan.entries {
        if rel_of(&w, &e.source).ends_with("huerfano.THM") {
            assert!(matches!(e.action, PlanAction::Exclude { .. }), "{:?}", e.action);
        }
    }

    // Familias: B con 5 miembros y C1 con 2; maestro RAW primero; solo la mejor versión.
    let fams = acervo_core::plan::families(&flow.plan, &flow.analysis.analyzed, &flow.decisions);
    let mut sizes: Vec<usize> = fams.iter().map(|f| f.members.len()).collect();
    sizes.sort();
    assert_eq!(sizes, vec![2, 5]);
    for f in &fams {
        assert!(f.members[0].master && f.members[0].kept && f.members[0].kind == VersionKind::Raw);
        assert_eq!(f.members.iter().filter(|m| m.kept).count(), 1);
    }
}

#[test]
fn burst_frames_are_never_clones_even_with_identical_pictures() {
    let w = World::new();
    let roots = build_world(&w);
    for p in PRESETS {
        let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, decisions(p), &StdFs, &TestPlatform, None);
        let burst: Vec<_> = flow.plan.entries.iter().filter(|e| rel_of(&w, &e.source).contains("_DSC010")).collect();
        assert_eq!(burst.len(), 3);
        for e in burst {
            assert!(matches!(e.action, PlanAction::Import { .. }), "{p}: {:?}", e.action);
            assert!(e.family.is_none(), "{p}: una ráfaga no forma familia");
        }
    }
}

#[test]
fn plan_is_identical_whatever_the_scan_order() {
    let w = World::new();
    let roots = build_world(&w);
    let render = |flow: &Flow| -> Vec<String> {
        let mut v: Vec<String> = flow
            .plan
            .entries
            .iter()
            .map(|e| {
                let action = match &e.action {
                    PlanAction::Import { dest_rel, .. } => format!("import {dest_rel}"),
                    PlanAction::Companion { dest_rel, kind, .. } => format!("companion {kind:?} {dest_rel}"),
                    PlanAction::Exclude { reason, keeper, .. } => format!(
                        "exclude {reason:?} keeper={}",
                        keeper.map(|k| rel_of(&w, &flow.plan.entries[k].source)).unwrap_or_default()
                    ),
                };
                let fam = e.family.map(|f| format!("{:?} master={}", f.kind, f.master)).unwrap_or_default();
                format!("{} => {action} {fam}", rel_of(&w, &e.source))
            })
            .collect();
        v.sort();
        v
    };
    for p in PRESETS {
        let base = analyze_and_plan(&w.lib, &w.thumbs, &roots, decisions(p), &StdFs, &TestPlatform, None);
        for seed in [1u64, 7, 42, 1_234_567, 987_654_321] {
            let other = analyze_and_plan(&w.lib, &w.thumbs, &roots, decisions(p), &StdFs, &TestPlatform, Some(seed));
            assert_eq!(render(&base), render(&other), "{p}: el plan depende del orden (semilla {seed})");
            assert_eq!(base.plan.summary, other.plan.summary);
        }
    }
}

#[test]
#[ignore = "bug: 4"]
fn a_burst_jpeg_of_another_shot_is_not_an_export_of_the_neighbouring_raw() {
    // Dos tomas de una ráfaga en el mismo segundo y con la misma imagen a la vista: la
    // primera en RAW + JPG, la segunda solo en JPG. La segunda es otra foto y debe entrar.
    let w = World::new();
    let mut s1 = Shot::camera(d_burst(), 300);
    s1.variant = 1;
    w.put("D1/DCIM/_DSC0200.ARW", &arw(&s1));
    w.put("D1/DCIM/_DSC0200.JPG", &jpeg(&s1));
    let mut s2 = Shot::camera(d_burst(), 300);
    s2.variant = 2;
    w.put("D1/DCIM/_DSC0201.JPG", &jpeg(&s2));
    for p in PRESETS {
        let flow = analyze_and_plan(&w.lib, &w.thumbs, &[w.disk("D1")], decisions(p), &StdFs, &TestPlatform, None);
        let e = flow.plan.entries.iter().find(|e| rel_of(&w, &e.source) == "D1/DCIM/_DSC0201.JPG").unwrap();
        assert!(matches!(e.action, PlanAction::Import { .. }), "{p}: {:?}", e.action);
    }
}

#[test]
fn forcing_the_only_kept_version_to_be_a_clone_is_ignored() {
    // Con "solo la mejor", el RAW es lo único que se conserva de B: marcarlo a mano como clon
    // dejaría la foto sin ninguna versión, así que el plan lo ignora (ADR-0016).
    let w = World::new();
    let roots = build_world(&w);
    let base = analyze_and_plan(&w.lib, &w.thumbs, &roots, decisions("mejor"), &StdFs, &TestPlatform, None);
    let raw = base.analysis.analyzed.iter().position(|a| rel_of(&w, &a.file.path) == B_RAW).unwrap();
    let mut d = decisions("mejor");
    d.force_clone.insert(raw);
    let plan = replan(&w.lib, &base.analysis, &d, &TestPlatform);
    let e = plan.entries.iter().find(|e| e.source_index == raw).unwrap();
    assert!(matches!(&e.action, PlanAction::Import { dest_rel, .. } if dest_rel == "2020/05/2020-05-01 10.00.00.arw"), "{:?}", e.action);
    let fams = acervo_core::plan::families(&plan, &base.analysis.analyzed, &d);
    for f in fams {
        assert!(f.members.iter().any(|m| m.kept), "una familia quedó sin versiones");
    }
}
