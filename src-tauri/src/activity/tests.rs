use super::*;
use std::sync::mpsc::Receiver;

fn line(n: i64) -> LogLine {
    LogLine { t: n, level: LogLevel::Info, text: format!("línea {n}") }
}

#[test]
fn batches_wait_for_the_interval() {
    let t0 = Instant::now();
    let mut b = Batcher::new(Duration::from_millis(200), 100);
    assert_eq!(b.take_due(t0), None, "sin líneas no hay lote");
    b.push(line(1));
    assert_eq!(b.take_due(t0), Some(vec![line(1)]), "el primer lote sale enseguida");
    b.push(line(2));
    b.push(line(3));
    assert_eq!(b.take_due(t0 + Duration::from_millis(199)), None, "antes del intervalo no sale");
    assert_eq!(b.take_due(t0 + Duration::from_millis(200)), Some(vec![line(2), line(3)]));
    assert_eq!(b.take_due(t0 + Duration::from_secs(5)), None);
    b.push(line(4));
    assert_eq!(b.take_all(), Some(vec![line(4)]), "al terminar sale todo sin esperar");
    assert_eq!(b.take_all(), None);
}

#[test]
fn a_burst_keeps_only_the_newest_lines_and_says_how_many_were_left_out() {
    let mut b = Batcher::new(Duration::from_millis(200), 3);
    for n in 1..=10 {
        b.push(line(n));
    }
    let out = b.take_all().unwrap();
    assert_eq!(out.len(), 4);
    assert_eq!(out[0].level, LogLevel::Warn);
    assert!(out[0].text.starts_with("7 líneas no se muestran"), "{}", out[0].text);
    assert_eq!(&out[1..], &[line(8), line(9), line(10)]);
    // El conteo de omitidas se reinicia con cada lote.
    b.push(line(11));
    assert_eq!(b.take_all(), Some(vec![line(11)]));
}

#[test]
fn rotation_keeps_the_newest_logs_and_touches_nothing_else() {
    let t = tempfile::tempdir().unwrap();
    for d in 1..=25 {
        std::fs::write(t.path().join(format!("2026-10-{d:02} 10.00.00 analisis.log")), b"x").unwrap();
    }
    std::fs::write(t.path().join("notas.txt"), b"no es un registro").unwrap();
    std::fs::create_dir(t.path().join("carpeta.log")).unwrap();
    let removed = rotate(t.path(), 20);
    assert_eq!(removed.len(), 5);
    let mut left: Vec<String> =
        std::fs::read_dir(t.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left.len(), 22);
    assert_eq!(left[0], "2026-10-06 10.00.00 analisis.log", "se van los más viejos");
    assert!(left.contains(&"notas.txt".to_string()));
    assert!(left.contains(&"carpeta.log".to_string()));
    assert!(rotate(t.path(), 20).is_empty(), "nada más que rotar");
    assert!(rotate(&t.path().join("no-existe"), 1).is_empty());
}

#[test]
fn file_names_sort_by_date() {
    let a = file_name("analyze", DateTime::from_unix(1_700_000_000));
    let b = file_name("execute", DateTime::from_unix(1_700_000_001));
    assert!(a.ends_with(" analisis.log") && b.ends_with(" importacion.log"));
    assert!(a < b);
    assert_eq!(file_name("release", DateTime::from_unix(0)), "1970-01-01 00.00.00 eliminar-clones.log");
}

fn start(dir: &Path) -> (Arc<JobLog>, Receiver<LogBatch>) {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let log = JobLog::start(
        dir,
        "analyze",
        Box::new(move |b| {
            let _ = tx.lock().unwrap().send(b);
        }),
        Box::new(DateTime::from_unix),
    );
    (log, rx)
}

#[test]
fn a_job_log_writes_its_file_and_sends_batches() {
    let t = tempfile::tempdir().unwrap();
    let (log, rx) = start(t.path());
    log.line(LogLevel::Info, "Analizado D:\\Fotos\\a.jpg");
    let first = rx.recv_timeout(Duration::from_secs(10)).expect("el lote sale sin esperar a terminar");
    assert_eq!(first.job, "analyze");
    assert_eq!(first.lines[0].text, "Analizado D:\\Fotos\\a.jpg");
    for n in 0..500 {
        log.line(LogLevel::Error, &format!("No se pudo leer f{n}\nsegunda línea"));
    }
    log.finish();
    let mut got: Vec<LogLine> = Vec::new();
    while let Ok(b) = rx.recv_timeout(Duration::from_millis(500)) {
        got.extend(b.lines);
    }
    assert_eq!(got.len(), 500, "todo llega, en pocos lotes");
    let text = std::fs::read_to_string(log.path.as_ref().unwrap()).unwrap();
    assert_eq!(text.lines().count(), 501, "una línea de archivo por línea de registro");
    assert!(text.lines().nth(1).unwrap().contains("ERROR No se pudo leer f0 segunda línea"));
    // Terminar dos veces no falla ni duplica.
    log.finish();
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
}

#[test]
fn starting_a_job_log_rotates_old_files() {
    let t = tempfile::tempdir().unwrap();
    for d in 0..KEEP_FILES + 3 {
        std::fs::write(t.path().join(format!("1999-01-{:02} 00.00.00 analisis.log", d + 1)), b"x").unwrap();
    }
    let (log, _rx) = start(t.path());
    log.finish();
    let n = std::fs::read_dir(t.path()).unwrap().count();
    assert_eq!(n, KEEP_FILES);
    assert!(log.path.as_ref().unwrap().exists(), "el registro nuevo se conserva");
}
