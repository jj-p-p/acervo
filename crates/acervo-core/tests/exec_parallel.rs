//! Importación en paralelo (ADR-0018): mismo resultado que de a un archivo, compañeros después
//! de su principal, fallas aisladas, cancelar y pausar a mitad con el diario consistente,
//! cortes recuperables, el origen nunca se elimina si la copia del disco difiere, avance que
//! no retrocede y turnos por disco. Solo carpetas temporales; toda espera está acotada.

mod exec_support;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use acervo_core::execute::{batches_list, execute_with_workers, undo_batch, ImportReport};
use acervo_core::model::*;
use acervo_core::platform::FsOps;
use exec_support::*;

const QUIET: Duration = Duration::from_millis(400);

fn img(i: usize) -> String {
    format!("IMG_{i:04}.JPG")
}

fn xmp(i: usize) -> String {
    format!("IMG_{i:04}.XMP")
}

/// `n` fotos (contenido distinto y de tamaño variable); las de `with_xmp` llevan un `.xmp`
/// compañero, y las dos primeras forman una familia (RAW maestro y su JPG).
fn photos(env: &Env, n: usize, with_xmp: &[usize]) -> PlanBuilder {
    let mut b = PlanBuilder::default();
    let mut primary = Vec::new();
    for i in 0..n {
        let data = format!("foto {i};").repeat(300 + i * 97);
        let p = env.file(&format!("tarjeta/{}", img(i)), data.as_bytes());
        let d = dt(2020, 1, 1, 10, (i / 60) as u8, (i % 60) as u8);
        let kind = if i == 0 { MediaKind::Raw } else { MediaKind::Image };
        primary.push(b.import(
            analyzed(&p, kind, Some(jpeg_meta(Some(d)))),
            &format!("2020/01/IMG_{i:04}.jpg"),
            Category::Dated,
            Some(d),
        ));
    }
    if n >= 2 {
        b.family(primary[0], 1, VersionKind::Raw, true);
        b.family(primary[1], 1, VersionKind::CameraJpeg, false);
    }
    for &i in with_xmp {
        let p = env.file(&format!("tarjeta/{}", xmp(i)), format!("<xmp {i}/>").as_bytes());
        b.companion(companion(&p, CompanionKind::Xmp), primary[i], CompanionKind::Xmp, &format!("2020/01/IMG_{i:04}.xmp"));
    }
    b
}

fn exec(env: &Env, b: &PlanBuilder, mode: ImportMode, fs: &dyn FsOps, workers: usize) -> ImportReport {
    execute_with_workers(&env.lib, &b.plan, &b.analyzed, mode, std::slice::from_ref(&env.src), fs, &no_progress, &not_cancelled(), workers)
        .unwrap()
}

fn count(env: &Env, sql: &str) -> i64 {
    env.lib.db().conn().query_row(sql, [], |r| r.get(0)).unwrap()
}

fn pending_ops(env: &Env) -> i64 {
    count(env, "SELECT COUNT(*) FROM ops WHERE state = 'pending'")
}

/// Espera (acotado) a que se cumpla `cond`.
fn wait_until(what: &str, cond: impl Fn() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(start.elapsed() < LIMIT, "no se cumplió a tiempo: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn no_partials(env: &Env) -> bool {
    snapshot(env.lib.root()).keys().all(|k| !k.contains("parcial")) && snapshot(&env.src).keys().all(|k| !k.contains("parcial"))
}

/// Todo lo observable de una importación, con las rutas relativas a la carpeta temporal
/// (para comparar dos entornos) y sin identificadores de fila.
type Problems = Vec<(String, String)>;
type ReportRow = (u64, u64, u64, Problems, bool, u64, Problems);
type ItemRow = (String, String, Option<i64>, Option<String>, i64, i64, String);
type CompanionRow = (String, String, String, i64);
type OpRow = (i64, String, String, String, String, Option<String>);
type Rows = (Vec<ItemRow>, Vec<CompanionRow>, Vec<OpRow>);

#[derive(Debug, PartialEq)]
struct Observed {
    report: ReportRow,
    items: Vec<ItemRow>,
    companions: Vec<CompanionRow>,
    ops: Vec<OpRow>,
    library: BTreeMap<String, Hash32>,
    sources: BTreeMap<String, Hash32>,
}

fn observe(env: &Env, r: &ImportReport) -> Observed {
    let base = env.dir.path().display().to_string();
    let rel = |s: &str| s.strip_prefix(&base).unwrap_or(s).replace('\\', "/");
    let probs = |v: &[acervo_core::execute::Problem]| v.iter().map(|p| (rel(&p.path), p.error.clone())).collect::<Vec<_>>();
    let (items, companions, ops) = db_rows(env, r.batch_id, &rel);
    Observed {
        report: (r.imported, r.companions, r.bytes, probs(&r.failed), r.cancelled, r.sources_removed, probs(&r.sources_kept)),
        items,
        companions,
        ops,
        library: snapshot(env.lib.root()),
        sources: snapshot(&env.src),
    }
}

fn db_rows(env: &Env, batch: i64, rel: &dyn Fn(&str) -> String) -> Rows {
    let conn = env.lib.db().conn();
    let mut st = conn
        .prepare(
            "SELECT rel_path, hex(hash), family_id, version_kind, is_master, pending, original_name
             FROM items ORDER BY rel_path",
        )
        .unwrap();
    let items = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut st = conn
        .prepare(
            "SELECT c.rel_path, i.rel_path, c.kind, c.pending FROM companions c JOIN items i ON i.id = c.item_id
             ORDER BY c.rel_path",
        )
        .unwrap();
    let companions = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut st = conn
        .prepare("SELECT seq, kind, src, dst, state, error FROM ops WHERE batch_id = ?1 ORDER BY seq, kind")
        .unwrap();
    let ops = st
        .query_map([batch], |r| Ok((r.get(0)?, r.get(1)?, rel(&r.get::<_, String>(2)?), r.get(3)?, r.get(4)?, r.get(5)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    (items, companions, ops)
}

#[test]
fn parallel_results_are_identical_to_one_file_at_a_time() {
    // Copiar, mover en el mismo volumen y mover entre volúmenes, con fallas incluidas: una
    // copia que falla, una que queda dañada y un principal con compañero que falla.
    for (mode, cross) in [(ImportMode::Copy, false), (ImportMode::Move, false), (ImportMode::Move, true)] {
        let run_with = |workers: usize| {
            let env = Env::new();
            let b = photos(&env, 12, &[1, 4, 7, 9]);
            let fs = ParFs {
                other_volumes: if cross { vec![env.src.clone()] } else { Vec::new() },
                fail_copy: vec![img(3), img(7)],
                corrupt_copy: vec![img(10)],
                copy_delay: Duration::from_millis(2),
                ..Default::default()
            };
            let r = exec(&env, &b, mode, &fs, workers);
            let o = observe(&env, &r);
            (env, o)
        };
        let (_e1, one) = run_with(1);
        let (_e4, four) = run_with(4);
        let ctx = format!("{mode:?} entre volúmenes={cross}");
        assert_eq!(one, four, "{ctx}");
        if mode == ImportMode::Copy {
            // En copia, el fallo de 3, 10 y 7 (y del compañero de 7) lo dejan todo como
            // estaba; en mover se ve en el informe y en las mismas filas.
            assert_eq!(one.report.0, 9, "{ctx}");
            assert_eq!(one.report.1, 3, "{ctx}");
            let failed: Vec<&str> = one.report.3.iter().map(|(p, _)| p.rsplit('/').next().unwrap()).collect();
            assert_eq!(failed, ["IMG_0003.JPG", "IMG_0007.JPG", "IMG_0010.JPG", "IMG_0007.XMP"], "{ctx}: en orden del diario");
        }
    }
}

#[test]
fn a_companion_is_handled_after_its_primary_succeeded() {
    let env = Env::new();
    let b = photos(&env, 10, &[0, 2, 5, 8, 9]);
    let fs = ParFs { copy_delay: Duration::from_millis(3), fail_copy: vec![img(5)], ..Default::default() };
    let r = exec(&env, &b, ImportMode::Copy, &fs, 4);
    assert!(fs.max_in_flight.load(Ordering::SeqCst) >= 2, "las copias se superpusieron");
    let ev = fs.events();
    let at = |e: &str| ev.iter().position(|x| x == e);
    for i in [0, 2, 8, 9] {
        let primary_done = at(&format!("copia- {}", img(i))).unwrap();
        let comp_start = at(&format!("copia+ {}", xmp(i))).unwrap_or_else(|| panic!("no se copió {}", xmp(i)));
        assert!(primary_done < comp_start, "{} empezó antes de que terminara su principal: {ev:?}", xmp(i));
    }
    // El principal 5 falló: su compañero no se toca y queda informado.
    assert!(at(&format!("copia+ {}", xmp(5))).is_none(), "{ev:?}");
    assert_eq!(r.imported, 9);
    assert_eq!(r.companions, 4);
    let failed: Vec<(String, String)> = r.failed.iter().map(|p| (name_of(Path::new(&p.path)), p.error.clone())).collect();
    assert_eq!(failed.len(), 2, "{failed:?}");
    assert_eq!(failed[0].0, img(5));
    assert_eq!(failed[1], (xmp(5), "no se importó porque su archivo principal falló".to_string()));
}

#[test]
fn one_failing_entry_does_not_affect_the_others() {
    let env = Env::new();
    let b = photos(&env, 8, &[6]);
    let before = snapshot(&env.src);
    let fs = ParFs {
        other_volumes: vec![env.src.clone()],
        fail_copy: vec![img(2), img(6)],
        corrupt_copy: vec![img(5)],
        copy_delay: Duration::from_millis(2),
        ..Default::default()
    };
    let r = exec(&env, &b, ImportMode::Move, &fs, 4);
    assert_eq!((r.imported, r.companions, r.sources_removed), (5, 0, 5), "{r:?}");
    assert!(r.sources_kept.is_empty());
    let failed: Vec<String> = r.failed.iter().map(|p| name_of(Path::new(&p.path))).collect();
    assert_eq!(failed, [img(2), img(5), img(6), xmp(6)]);
    // Los que fallaron siguen intactos en su lugar; los demás se movieron enteros.
    let after = snapshot(&env.src);
    for i in [2, 5, 6] {
        let k = format!("tarjeta/{}", img(i));
        assert_eq!(after.get(&k), before.get(&k), "{k}");
    }
    assert_eq!(after.get(&format!("tarjeta/{}", xmp(6))), before.get(&format!("tarjeta/{}", xmp(6))));
    let lib = snapshot(env.lib.root());
    assert_eq!(lib.len(), 5);
    for i in [0, 1, 3, 4, 7] {
        assert_eq!(lib[&format!("2020/01/IMG_{i:04}.jpg")], before[&format!("tarjeta/{}", img(i))]);
        assert!(!after.contains_key(&format!("tarjeta/{}", img(i))));
    }
    assert!(no_partials(&env));
    assert_eq!(count(&env, "SELECT COUNT(*) FROM items"), 5);
    assert_eq!(count(&env, "SELECT COUNT(*) FROM ops WHERE kind = 'copy' AND state = 'failed'"), 3);
    assert_eq!(count(&env, "SELECT COUNT(*) FROM ops WHERE kind = 'remove_source' AND state = 'done'"), 5);
    assert_eq!(pending_ops(&env), 0);
}

#[test]
fn the_source_is_never_removed_when_the_copy_on_disk_differs() {
    let env = Env::new();
    let b = photos(&env, 8, &[]);
    let before = snapshot(&env.src);
    let fs = ParFs {
        other_volumes: vec![env.src.clone()],
        corrupt_on_disk: vec![img(1), img(6)],
        copy_delay: Duration::from_millis(2),
        ..Default::default()
    };
    let r = exec(&env, &b, ImportMode::Move, &fs, 4);
    assert_eq!(r.sources_removed, 6);
    let kept: Vec<String> = r.sources_kept.iter().map(|p| name_of(Path::new(&p.path))).collect();
    assert_eq!(kept, [img(1), img(6)]);
    assert!(r.sources_kept.iter().all(|p| p.error.contains("no coincide con el diario")), "{:?}", r.sources_kept);
    let removed = fs.removed.lock().unwrap().clone();
    assert_eq!(removed.len(), 6);
    let after = snapshot(&env.src);
    for i in [1, 6] {
        let k = format!("tarjeta/{}", img(i));
        assert!(!removed.iter().any(|p| name_of(p) == img(i)), "se eliminó {k}");
        assert_eq!(after.get(&k), before.get(&k), "{k} sigue intacto");
    }
    assert_eq!(count(&env, "SELECT COUNT(*) FROM ops WHERE kind = 'remove_source' AND state = 'failed'"), 2);
    assert_eq!(pending_ops(&env), 0);
}

/// Corre la importación en otro hilo y devuelve el canal del informe y el hilo.
fn spawn(
    env: &Arc<Env>,
    b: &Arc<PlanBuilder>,
    fs: &Arc<ParFs>,
    cancel: &Arc<Cancel>,
    mode: ImportMode,
) -> (mpsc::Receiver<ImportReport>, std::thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let (env, b, fs, cancel) = (env.clone(), b.clone(), fs.clone(), cancel.clone());
    let h = std::thread::spawn(move || {
        let r = execute_with_workers(&env.lib, &b.plan, &b.analyzed, mode, std::slice::from_ref(&env.src), &*fs, &no_progress, &cancel, 4)
            .unwrap();
        let _ = tx.send(r);
    });
    (rx, h)
}

#[test]
fn cancel_mid_run_finishes_what_started_and_leaves_a_consistent_journal() {
    let env = Arc::new(Env::new());
    let b = Arc::new(photos(&env, 10, &[]));
    let before = snapshot(&env.src);
    let fs = Arc::new(ParFs { other_volumes: vec![env.src.clone()], gate: Gate::new(false), ..Default::default() });
    let cancel = Arc::new(Cancel::new(false));
    let (rx, h) = spawn(&env, &b, &fs, &cancel, ImportMode::Move);
    // Cuatro hilos, cada uno con su archivo pendiente en el diario y su copia en curso.
    wait_until("cuatro copias en curso", || pending_ops(&env) == 4 && fs.in_flight.load(Ordering::SeqCst) == 4);
    cancel.cancel();
    fs.gate.open();
    let r = rx.recv_timeout(LIMIT).expect("cancelar termina");
    h.join().unwrap();
    assert!(r.cancelled);
    assert_eq!((r.imported, r.sources_removed), (4, 4), "lo que estaba en curso termina, verificado");
    assert!(r.failed.is_empty());
    assert_eq!(pending_ops(&env), 0, "nada quedó a medias en el diario");
    assert!(no_partials(&env));
    assert_eq!(batches_list(&env.lib).unwrap()[0].state, "cancelled");
    assert_eq!(snapshot(env.lib.root()).len(), 4);
    assert_eq!(snapshot(&env.src).len(), 6, "lo que no empezó sigue en su lugar");

    let mut env = Arc::try_unwrap(env).unwrap_or_else(|_| panic!("el entorno sigue compartido"));
    let rec = env.reopen(&*fs);
    assert_eq!(rec.completed + rec.failed + rec.reverted + rec.postponed, 0, "{rec:?}");
    assert!(rec.alerts.is_empty());
    let u = undo_batch(&env.lib, r.batch_id, &*fs, &no_progress).unwrap();
    assert!(u.problems.is_empty(), "{:?}", u.problems);
    assert_eq!((u.restored, u.removed), (4, 4));
    assert_eq!(snapshot(&env.src), before, "deshacer devuelve todo bit a bit");
    assert!(snapshot(env.lib.root()).is_empty());
}

#[test]
fn pause_mid_run_starts_nothing_new_until_resumed() {
    let env = Arc::new(Env::new());
    let b = Arc::new(photos(&env, 10, &[]));
    let fs = Arc::new(ParFs { gate: Gate::new(false), ..Default::default() });
    let cancel = Arc::new(Cancel::new(false));
    let (rx, h) = spawn(&env, &b, &fs, &cancel, ImportMode::Copy);
    wait_until("cuatro copias en curso", || pending_ops(&env) == 4 && fs.in_flight.load(Ordering::SeqCst) == 4);
    cancel.set_paused(true);
    fs.gate.open();
    wait_until("las cuatro en curso terminan", || list_files(env.lib.root()).len() == 4 && pending_ops(&env) == 0);
    std::thread::sleep(QUIET);
    assert_eq!(snapshot(env.lib.root()).len(), 4, "en pausa no empieza nada nuevo");
    assert_eq!(pending_ops(&env), 0);
    assert!(no_partials(&env));
    assert!(rx.try_recv().is_err(), "en pausa no termina");
    cancel.set_paused(false);
    let r = rx.recv_timeout(LIMIT).expect("al reanudar termina");
    h.join().unwrap();
    assert!(!r.cancelled);
    assert_eq!((r.imported, r.failed.len()), (10, 0));
    assert_eq!(batches_list(&env.lib).unwrap()[0].state, "done");
}

#[test]
fn a_crash_mid_run_is_recovered_and_undo_restores_every_source() {
    let mut env = Env::new();
    let b = photos(&env, 8, &[2]);
    let before = snapshot(&env.src);
    let fs = ParFs {
        other_volumes: vec![env.src.clone()],
        panic_on_check: vec![img(3)],
        copy_delay: Duration::from_millis(3),
        ..Default::default()
    };
    let outcome = catch_unwind(AssertUnwindSafe(|| exec(&env, &b, ImportMode::Move, &fs, 4)));
    assert!(outcome.is_err(), "el pánico de un hilo llega a quien llamó");
    // Ningún contenido se perdió: cada original está en su lugar o en la biblioteca.
    let lib: Vec<Hash32> = snapshot(env.lib.root()).into_values().collect();
    let src = snapshot(&env.src);
    for (k, h) in &before {
        assert!(src.get(k) == Some(h) || lib.contains(h), "se perdió {k}");
    }
    let rec = env.reopen(&fs);
    assert!(rec.alerts.is_empty(), "{rec:?}");
    assert_eq!(pending_ops(&env), 0);
    assert!(no_partials(&env));
    assert!(env.src.join("tarjeta").join(img(3)).exists(), "el origen del corte se conserva");
    let batch = batches_list(&env.lib).unwrap()[0].clone();
    assert_eq!(batch.state, "done");
    let u = undo_batch(&env.lib, batch.id, &fs, &no_progress).unwrap();
    assert!(u.problems.is_empty(), "{:?}", u.problems);
    assert_eq!(snapshot(&env.src), before);
    assert!(snapshot(env.lib.root()).is_empty());
}

#[test]
fn progress_never_goes_back_and_comes_from_the_calling_thread() {
    let env = Env::new();
    let b = photos(&env, 12, &[0, 5, 11]);
    let fs = ParFs { copy_delay: Duration::from_millis(2), fail_copy: vec![img(4)], ..Default::default() };
    let me = std::thread::current().id();
    let events = RefCell::new(Vec::new());
    let rec = |p: Progress| {
        assert_eq!(std::thread::current().id(), me, "el avance sale del hilo que llamó");
        events.borrow_mut().push(p);
    };
    let r = execute_with_workers(&env.lib, &b.plan, &b.analyzed, ImportMode::Copy, &[], &fs, &rec, &not_cancelled(), 4).unwrap();
    assert_eq!(r.imported, 11);
    let ev = events.into_inner();
    let total = 15u64;
    let bytes_total: u64 = b.plan.entries.iter().map(|e| e.size).sum();
    let (mut done, mut bytes) = (0, 0);
    for p in &ev {
        assert_eq!((p.stage, p.total, p.bytes_total), ("execute", total, bytes_total));
        assert!(p.done >= done && p.bytes_done >= bytes, "retrocede: {ev:?}");
        assert!(p.done <= total && p.bytes_done <= bytes_total);
        (done, bytes) = (p.done, p.bytes_done);
    }
    assert_eq!((done, bytes), (total, bytes_total));
    // Uno al empezar, uno por archivo terminado (con su ruta) y uno al final.
    assert_eq!(ev.iter().filter(|p| p.detail.is_some()).count() as u64, total);
    assert_eq!(ev.len() as u64, total + 2);
}

#[test]
fn a_rotational_disk_does_one_heavy_operation_at_a_time() {
    // Origen y biblioteca en el mismo disco mecánico: copiar y releer nunca se superponen.
    let env = Env::new();
    let b = photos(&env, 6, &[]);
    let fs = ParFs {
        other_volumes: vec![env.src.clone()],
        rotational: Some(true),
        copy_delay: Duration::from_millis(10),
        ..Default::default()
    };
    let r = exec(&env, &b, ImportMode::Move, &fs, 4);
    assert_eq!((r.imported, r.sources_removed), (6, 6));
    assert_eq!(fs.max_in_flight.load(Ordering::SeqCst), 1, "{:?}", fs.events());
}

#[test]
fn an_ssd_does_several_heavy_operations_at_once() {
    let env = Arc::new(Env::new());
    let b = Arc::new(photos(&env, 6, &[]));
    let fs = Arc::new(ParFs { rotational: Some(false), gate: Gate::new(false), ..Default::default() });
    let cancel = Arc::new(Cancel::new(false));
    let (rx, h) = spawn(&env, &b, &fs, &cancel, ImportMode::Copy);
    wait_until("varias copias a la vez", || fs.in_flight.load(Ordering::SeqCst) >= 2);
    fs.gate.open();
    let r = rx.recv_timeout(LIMIT).expect("termina");
    h.join().unwrap();
    assert_eq!(r.imported, 6);
    assert!(fs.max_in_flight.load(Ordering::SeqCst) >= 2);
}
