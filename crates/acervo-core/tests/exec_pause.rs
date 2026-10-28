//! Pausa de la importación (ADR-0017): se detiene entre archivos, nunca a mitad de una copia,
//! reanuda donde quedó y cancelar en pausa termina limpio. Toda espera está acotada para que
//! una regresión haga fallar la prueba en vez de colgarla.

mod exec_support;

use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use acervo_core::execute::{batches_list, execute, ImportReport};
use acervo_core::model::*;
use acervo_core::platform::StdFs;
use exec_support::*;

const LIMIT: Duration = Duration::from_secs(30);
const QUIET: Duration = Duration::from_millis(400);

/// Cinco importaciones independientes.
fn five(env: &Env) -> PlanBuilder {
    let mut b = PlanBuilder::default();
    for i in 0..5u8 {
        let p = env.file(&format!("tarjeta/IMG_{i:04}.JPG"), &[b'j', i, i, i]);
        let d = dt(2020, 1, 1, 10, 0, i);
        b.import(
            analyzed(&p, MediaKind::Image, Some(jpeg_meta(Some(d)))),
            &format!("2020/01/2020-01-01 10.00.0{i}.jpg"),
            Category::Dated,
            Some(d),
        );
    }
    b
}

/// Corre la importación en otro hilo; `pause_at` pausa al recibir el aviso de ese archivo
/// (el aviso sale antes de empezarlo, así que ese archivo todavía se completa).
fn spawn(env: &Arc<Env>, b: &Arc<PlanBuilder>, cancel: &Arc<Cancel>, pause_at: Option<u64>) -> mpsc::Receiver<ImportReport> {
    let (tx, rx) = mpsc::channel();
    let (env, b, cancel) = (env.clone(), b.clone(), cancel.clone());
    std::thread::spawn(move || {
        let c2 = cancel.clone();
        let progress = move |p: Progress| {
            if p.detail.is_some() && Some(p.done) == pause_at {
                c2.set_paused(true);
            }
        };
        let r = execute(&env.lib, &b.plan, &b.analyzed, ImportMode::Copy, &[], &StdFs, &progress, &cancel).unwrap();
        let _ = tx.send(r);
    });
    rx
}

fn library_count(env: &Env) -> usize {
    snapshot(env.lib.root()).len()
}

#[test]
fn paused_before_start_copies_nothing_until_resumed() {
    let env = Arc::new(Env::new());
    let b = Arc::new(five(&env));
    let cancel = Arc::new(Cancel::new(false));
    cancel.set_paused(true);
    let rx = spawn(&env, &b, &cancel, None);
    assert!(rx.recv_timeout(QUIET).is_err(), "en pausa no termina");
    assert_eq!(library_count(&env), 0);
    cancel.set_paused(false);
    let r = rx.recv_timeout(LIMIT).expect("al reanudar termina");
    assert!(!r.cancelled);
    assert_eq!(r.imported, 5);
}

#[test]
fn pause_finishes_the_current_file_and_resume_continues_from_there() {
    let env = Arc::new(Env::new());
    let b = Arc::new(five(&env));
    let cancel = Arc::new(Cancel::new(false));
    let rx = spawn(&env, &b, &cancel, Some(2));
    assert!(rx.recv_timeout(QUIET).is_err(), "en pausa no termina");
    // Los archivos 0, 1 y 2 quedan completos y verificados; nada a medias.
    let snap = snapshot(env.lib.root());
    assert_eq!(snap.len(), 3, "{snap:?}");
    assert!(snap.keys().all(|k| !k.contains("parcial")), "{snap:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(library_count(&env), 3, "sigue copiando en pausa");
    cancel.set_paused(false);
    let r = rx.recv_timeout(LIMIT).expect("al reanudar termina");
    assert!(!r.cancelled);
    assert_eq!((r.imported, r.failed.len()), (5, 0));
    assert_eq!(batches_list(&env.lib).unwrap()[0].state, "done");
}

#[test]
fn cancel_while_paused_ends_cleanly() {
    let env = Arc::new(Env::new());
    let b = Arc::new(five(&env));
    let cancel = Arc::new(Cancel::new(false));
    let rx = spawn(&env, &b, &cancel, Some(1));
    assert!(rx.recv_timeout(QUIET).is_err());
    cancel.cancel();
    let r = rx.recv_timeout(LIMIT).expect("cancelar despierta la pausa");
    assert!(r.cancelled);
    assert_eq!(r.imported, 2);
    assert_eq!(library_count(&env), 2);
    assert_eq!(batches_list(&env.lib).unwrap()[0].state, "cancelled");
}

#[test]
fn the_activity_log_reports_each_copy_and_the_summary() {
    let env = Env::new();
    let b = five(&env);
    let cancel = Cancel::new(false);
    let lines = Arc::new(std::sync::Mutex::new(Vec::new()));
    let l2 = lines.clone();
    cancel.set_log_sink(Some(Arc::new(move |lvl, t: &str| l2.lock().unwrap().push((lvl, t.to_string())))));
    let r = execute(&env.lib, &b.plan, &b.analyzed, ImportMode::Copy, &[], &StdFs, &no_progress, &cancel).unwrap();
    assert_eq!(r.imported, 5);
    let lines = lines.lock().unwrap();
    assert_eq!(lines.iter().filter(|(_, t)| t.starts_with("Copiado y verificado")).count(), 5);
    assert!(lines.iter().any(|(_, t)| t.contains("Importación terminada: 5 importados")), "{lines:?}");
    assert!(lines.iter().all(|(l, _)| *l == LogLevel::Info));
}
