//! Avance por bytes de punta a punta: ejecutar, deshacer, preparar y eliminar clones
//! informan bytes que nunca retroceden y terminan exactamente en el total.

mod e2e_support;

use std::cell::RefCell;

use acervo_core::execute::{execute, undo_batch};
use acervo_core::model::*;
use acervo_core::platform::StdFs;
use acervo_core::release::{release_candidates, release_delete, release_stage, ReleaseClass};
use e2e_support::*;

/// Revisa los eventos de una etapa y devuelve su total de bytes.
fn check(events: &[Progress], stage: &str) -> u64 {
    let ev: Vec<&Progress> = events.iter().filter(|p| p.stage == stage).collect();
    assert!(!ev.is_empty(), "sin eventos de {stage}");
    let total = ev[0].bytes_total;
    assert!(total > 0, "{stage}: sin total de bytes");
    let mut last = 0;
    for p in &ev {
        assert_eq!(p.bytes_total, total, "{stage}: el total cambió");
        assert!(p.bytes_done >= last, "{stage}: retrocede {last} -> {}", p.bytes_done);
        assert!(p.bytes_done <= total, "{stage}: supera el total");
        last = p.bytes_done;
    }
    assert_eq!(last, total, "{stage}: no termina en el total");
    total
}

#[test]
fn every_long_job_reports_bytes_up_to_its_total() {
    let w = World::new();
    let roots = build_world(&w);
    let d = PlanDecisions { policy: preset("mejor"), ..Default::default() };
    let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, d, &StdFs, &TestPlatform, None);
    let cancel = std::sync::atomic::AtomicBool::new(false);

    let events = RefCell::new(Vec::new());
    let rec = |p: Progress| events.borrow_mut().push(p);
    let report = execute(&w.lib, &flow.plan, &flow.analysis.analyzed, ImportMode::Copy, &flow.roots, &StdFs, &rec, &cancel).unwrap();
    assert!(report.failed.is_empty());
    let expected: u64 = flow
        .plan
        .entries
        .iter()
        .filter(|e| matches!(e.action, PlanAction::Import { .. } | PlanAction::Companion { .. }))
        .map(|e| e.size)
        .sum();
    assert_eq!(check(&events.borrow(), "execute"), expected, "execute cuenta los bytes de lo que entra");

    let cands = release_candidates(&w.lib, report.batch_id, &[ReleaseClass::Duplicates, ReleaseClass::Exports]).unwrap();
    let cand_bytes: u64 = cands.iter().map(|c| c.size).sum();
    events.borrow_mut().clear();
    let vol = w.volume_root();
    let staged = release_stage(&w.lib, report.batch_id, &cands, &vol, &StdFs, &rec, &cancel).unwrap();
    assert_eq!(check(&events.borrow(), "stage"), cand_bytes);

    events.borrow_mut().clear();
    release_delete(&w.lib, staged.release_batch_id, staged.staged, &StdFs, &rec, &cancel).unwrap();
    assert_eq!(check(&events.borrow(), "delete"), cand_bytes);

    // Deshacer una importación nueva (sin clones preparados) también informa bytes.
    let w2 = World::new();
    let roots2 = build_world(&w2);
    let d2 = PlanDecisions { policy: preset("mejor"), ..Default::default() };
    let flow2 = analyze_and_plan(&w2.lib, &w2.thumbs, &roots2, d2, &StdFs, &TestPlatform, None);
    let r2 = run(&w2.lib, &flow2, ImportMode::Copy, &StdFs);
    events.borrow_mut().clear();
    undo_batch(&w2.lib, r2.batch_id, &StdFs, &rec).unwrap();
    assert!(check(&events.borrow(), "undo") >= r2.bytes);
}
