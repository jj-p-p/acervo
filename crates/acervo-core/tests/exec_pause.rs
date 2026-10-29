//! Pausa de la importación (ADR-0017, ADR-0018): se detiene entre unidades, nunca a mitad de
//! una copia; lo que estaba en curso termina con su verificación, reanuda donde quedó y
//! cancelar en pausa termina limpio. Toda espera está acotada para que una regresión haga
//! fallar la prueba en vez de colgarla.

mod exec_support;

use std::sync::mpsc;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use acervo_core::execute::{batches_list, execute, ImportReport};
use acervo_core::model::*;
use acervo_core::platform::{FsOps, StdFs};
use exec_support::*;

const QUIET: Duration = Duration::from_millis(400);

/// Diez importaciones independientes.
fn ten(env: &Env) -> PlanBuilder {
    let mut b = PlanBuilder::default();
    for i in 0..10u8 {
        let p = env.file(&format!("tarjeta/IMG_{i:04}.JPG"), &[b'j', i, i, i]);
        let d = dt(2020, 1, 1, 10, 0, i);
        b.import(
            analyzed(&p, MediaKind::Image, Some(jpeg_meta(Some(d)))),
            &format!("2020/01/2020-01-01 10.00.{i:02}.jpg"),
            Category::Dated,
            Some(d),
        );
    }
    b
}

/// Corre la importación (con los hilos por defecto) en otro hilo.
fn spawn<F: FsOps + 'static>(env: &Arc<Env>, b: &Arc<PlanBuilder>, fs: &Arc<F>, cancel: &Arc<Cancel>) -> mpsc::Receiver<ImportReport> {
    let (tx, rx) = mpsc::channel();
    let (env, b, fs, cancel) = (env.clone(), b.clone(), fs.clone(), cancel.clone());
    std::thread::spawn(move || {
        let r = execute(&env.lib, &b.plan, &b.analyzed, ImportMode::Copy, &[], &*fs, &no_progress, &cancel).unwrap();
        let _ = tx.send(r);
    });
    rx
}

fn library_count(env: &Env) -> usize {
    snapshot(env.lib.root()).len()
}

fn pending_ops(env: &Env) -> i64 {
    env.lib.db().conn().query_row("SELECT COUNT(*) FROM ops WHERE state = 'pending'", [], |r| r.get(0)).unwrap()
}

fn wait_until(what: &str, cond: impl Fn() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(start.elapsed() < LIMIT, "no se cumplió a tiempo: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Arranca con la compuerta cerrada, espera a que los cuatro hilos tengan su copia en curso
/// (pendiente en el diario), pausa y abre la compuerta: esas cuatro terminan.
fn start_and_pause_with_four_in_flight(env: &Arc<Env>, cancel: &Arc<Cancel>) -> mpsc::Receiver<ImportReport> {
    let b = Arc::new(ten(env));
    let fs = Arc::new(ParFs { gate: Gate::new(false), ..Default::default() });
    let rx = spawn(env, &b, &fs, cancel);
    wait_until("cuatro copias en curso", || pending_ops(env) == 4 && fs.in_flight.load(Ordering::SeqCst) == 4);
    cancel.set_paused(true);
    fs.gate.open();
    wait_until("las cuatro en curso terminan", || list_files(env.lib.root()).len() == 4 && pending_ops(env) == 0);
    rx
}

#[test]
fn paused_before_start_copies_nothing_until_resumed() {
    let env = Arc::new(Env::new());
    let b = Arc::new(ten(&env));
    let cancel = Arc::new(Cancel::new(false));
    cancel.set_paused(true);
    let rx = spawn(&env, &b, &Arc::new(StdFs), &cancel);
    assert!(rx.recv_timeout(QUIET).is_err(), "en pausa no termina");
    assert_eq!(library_count(&env), 0);
    assert_eq!(pending_ops(&env), 0, "ni siquiera se anota nada en el diario");
    cancel.set_paused(false);
    let r = rx.recv_timeout(LIMIT).expect("al reanudar termina");
    assert!(!r.cancelled);
    assert_eq!(r.imported, 10);
}

#[test]
fn pause_finishes_what_is_in_progress_and_resume_continues_from_there() {
    let env = Arc::new(Env::new());
    let cancel = Arc::new(Cancel::new(false));
    let rx = start_and_pause_with_four_in_flight(&env, &cancel);
    // Lo que estaba en curso quedó completo y verificado; nada a medias, nada nuevo.
    let snap = snapshot(env.lib.root());
    assert!(snap.keys().all(|k| !k.contains("parcial")), "{snap:?}");
    std::thread::sleep(QUIET);
    assert_eq!(library_count(&env), 4, "sigue copiando en pausa");
    assert_eq!(pending_ops(&env), 0);
    assert!(rx.try_recv().is_err(), "en pausa no termina");
    cancel.set_paused(false);
    let r = rx.recv_timeout(LIMIT).expect("al reanudar termina");
    assert!(!r.cancelled);
    assert_eq!((r.imported, r.failed.len()), (10, 0));
    assert_eq!(batches_list(&env.lib).unwrap()[0].state, "done");
}

#[test]
fn cancel_while_paused_ends_cleanly() {
    let env = Arc::new(Env::new());
    let cancel = Arc::new(Cancel::new(false));
    let rx = start_and_pause_with_four_in_flight(&env, &cancel);
    assert!(rx.recv_timeout(QUIET).is_err());
    cancel.cancel();
    let r = rx.recv_timeout(LIMIT).expect("cancelar despierta la pausa");
    assert!(r.cancelled);
    assert_eq!(r.imported, 4);
    assert_eq!(library_count(&env), 4);
    assert_eq!(pending_ops(&env), 0);
    assert_eq!(batches_list(&env.lib).unwrap()[0].state, "cancelled");
}

#[test]
fn the_activity_log_reports_each_copy_and_the_summary() {
    let env = Env::new();
    let b = ten(&env);
    let cancel = Cancel::new(false);
    let lines = Arc::new(std::sync::Mutex::new(Vec::new()));
    let l2 = lines.clone();
    cancel.set_log_sink(Some(Arc::new(move |lvl, t: &str| l2.lock().unwrap().push((lvl, t.to_string())))));
    let r = execute(&env.lib, &b.plan, &b.analyzed, ImportMode::Copy, &[], &StdFs, &no_progress, &cancel).unwrap();
    assert_eq!(r.imported, 10);
    let lines = lines.lock().unwrap();
    assert_eq!(lines.iter().filter(|(_, t)| t.starts_with("Copiado y verificado")).count(), 10);
    assert!(lines.iter().any(|(_, t)| t.contains("Importación terminada: 10 importados")), "{lines:?}");
    assert!(lines.iter().any(|(_, t)| t.starts_with("Importación con 4 hilos; discos: ")), "{lines:?}");
    assert!(lines.iter().all(|(l, _)| *l == LogLevel::Info));
}
