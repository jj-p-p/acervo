//! Activity log of long jobs (ADR-0017): analysis, import and Delete
//! clones.
//!
//! Each line goes to two places:
//! - A text file per job in `%LOCALAPPDATA%\com.kakas.acervo\registros\`, next to the
//!   diagnostic log. The last [`KEEP_FILES`] are kept.
//! - The interface, through the `job-log` event, in batches every [`EMIT_EVERY`] so that 95,000
//!   files do not saturate the channel. If more than [`MAX_PENDING`] lines arrive in an interval,
//!   only the last ones go to the interface plus a line saying how many were omitted (the file
//!   has them all).
//!
//! The content of a file is never logged: only paths, counts and reasons.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acervo_core::model::{DateTime, LogLevel};
use serde::Serialize;

/// Minimum interval between batches sent to the interface.
pub const EMIT_EVERY: Duration = Duration::from_millis(200);
/// Lines waiting for their batch at most; the oldest are omitted in the interface.
pub const MAX_PENDING: usize = 2000;
/// Log files that are kept.
pub const KEEP_FILES: usize = 20;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogLine {
    /// Milisegundos Unix (UTC).
    pub t: i64,
    pub level: LogLevel,
    pub text: String,
}

/// Evento `job-log`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogBatch {
    pub job: &'static str,
    pub lines: Vec<LogLine>,
}

/// Groups lines into batches by time, with a memory cap. Pure logic: the clock is injected.
#[derive(Debug)]
pub struct Batcher {
    pending: std::collections::VecDeque<LogLine>,
    dropped: u64,
    last_emit: Option<Instant>,
    every: Duration,
    cap: usize,
}

impl Batcher {
    pub fn new(every: Duration, cap: usize) -> Self {
        Self { pending: Default::default(), dropped: 0, last_emit: None, every, cap: cap.max(1) }
    }

    pub fn push(&mut self, line: LogLine) {
        if self.pending.len() >= self.cap {
            self.pending.pop_front();
            self.dropped += 1;
        }
        self.pending.push_back(line);
    }

    /// The batch to send if the interval since the previous one has passed (or if it is the first).
    pub fn take_due(&mut self, now: Instant) -> Option<Vec<LogLine>> {
        if self.pending.is_empty() {
            return None;
        }
        if self.last_emit.is_some_and(|t| now.duration_since(t) < self.every) {
            return None;
        }
        self.last_emit = Some(now);
        Some(self.drain())
    }

    /// Everything pending, without looking at the clock (when the job ends).
    pub fn take_all(&mut self) -> Option<Vec<LogLine>> {
        (!self.pending.is_empty()).then(|| self.drain())
    }

    fn drain(&mut self) -> Vec<LogLine> {
        let mut out: Vec<LogLine> = Vec::with_capacity(self.pending.len() + 1);
        if self.dropped > 0 {
            let t = self.pending.front().map(|l| l.t).unwrap_or(0);
            out.push(LogLine {
                t,
                level: LogLevel::Warn,
                text: format!("{} líneas no se muestran aquí por volumen; están en el archivo de registro", self.dropped),
            });
            self.dropped = 0;
        }
        out.extend(self.pending.drain(..));
        out
    }
}

/// Leaves in `dir` only the `keep` most recent logs (`*.log`, by name, which starts
/// with the date). Returns the deleted ones. It only touches `.log` files in that folder.
pub fn rotate(dir: &Path, keep: usize) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut logs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("log")))
        .collect();
    logs.sort();
    let excess = logs.len().saturating_sub(keep);
    let mut removed = Vec::new();
    for p in logs.into_iter().take(excess) {
        if std::fs::remove_file(&p).is_ok() {
            removed.push(p);
        }
    }
    removed
}

/// Name of a job's file: `2026-10-28 14.03.12 analisis.log`.
pub fn file_name(job: &str, local: DateTime) -> String {
    let label = match job {
        "analyze" => "analisis",
        "execute" => "importacion",
        "release" => "eliminar-clones",
        "verify" => "verificar-biblioteca",
        other => other,
    };
    format!(
        "{:04}-{:02}-{:02} {:02}.{:02}.{:02} {label}.log",
        local.year, local.month, local.day, local.hour, local.minute, local.second
    )
}

fn level_tag(l: LogLevel) -> &'static str {
    match l {
        LogLevel::Info => "INFO ",
        LogLevel::Warn => "AVISO",
        LogLevel::Error => "ERROR",
    }
}

pub type Emit = Box<dyn Fn(LogBatch) + Send + Sync>;
pub type ToLocal = Box<dyn Fn(i64) -> DateTime + Send + Sync>;

struct Inner {
    file: Option<std::io::BufWriter<std::fs::File>>,
    batcher: Batcher,
}

/// Log of a job in progress. A thread sends the batches to the interface; [`JobLog::finish`]
/// stops it and sends what remains.
pub struct JobLog {
    job: &'static str,
    inner: Arc<Mutex<Inner>>,
    emit: Arc<Emit>,
    to_local: ToLocal,
    stop: Mutex<Option<mpsc::Sender<()>>>,
    flusher: Mutex<Option<std::thread::JoinHandle<()>>>,
    pub path: Option<PathBuf>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

impl JobLog {
    /// Creates the file in `dir` (if possible: without a file, the log continues in the interface),
    /// rotates the old ones and starts the batched sending.
    pub fn start(dir: &Path, job: &'static str, emit: Emit, to_local: ToLocal) -> Arc<Self> {
        let local = to_local(now_ms() / 1000);
        let path = std::fs::create_dir_all(dir).ok().map(|_| dir.join(file_name(job, local)));
        let file = path.as_ref().and_then(|p| {
            std::fs::OpenOptions::new().create(true).append(true).open(p).ok().map(std::io::BufWriter::new)
        });
        // Rotate after creating the new one: the last KEEP_FILES remain counting this one.
        rotate(dir, KEEP_FILES);
        let inner = Arc::new(Mutex::new(Inner { file, batcher: Batcher::new(EMIT_EVERY, MAX_PENDING) }));
        let emit = Arc::new(emit);
        let (tx, rx) = mpsc::channel::<()>();
        let (i2, e2) = (inner.clone(), emit.clone());
        let flusher = std::thread::Builder::new()
            .name("acervo-registro".into())
            .spawn(move || loop {
                let stop = !matches!(rx.recv_timeout(EMIT_EVERY), Err(mpsc::RecvTimeoutError::Timeout));
                let batch = {
                    let mut g = i2.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(f) = g.file.as_mut() {
                        let _ = f.flush();
                    }
                    if stop {
                        g.batcher.take_all()
                    } else {
                        g.batcher.take_due(Instant::now())
                    }
                };
                if let Some(lines) = batch {
                    // A failure sending to the interface does not stop the log.
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| e2(LogBatch { job, lines })));
                }
                if stop {
                    break;
                }
            })
            .ok();
        Arc::new(Self {
            job,
            inner,
            emit,
            to_local,
            stop: Mutex::new(Some(tx)),
            flusher: Mutex::new(flusher),
            path,
        })
    }

    pub fn job(&self) -> &'static str {
        self.job
    }

    pub fn line(&self, level: LogLevel, text: &str) {
        let t = now_ms();
        let local = (self.to_local)(t / 1000);
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(f) = g.file.as_mut() {
            let _ = writeln!(
                f,
                "[{:02}:{:02}:{:02}] {} {}",
                local.hour,
                local.minute,
                local.second,
                level_tag(level),
                text.replace(['\r', '\n'], " ")
            );
        }
        g.batcher.push(LogLine { t, level, text: text.to_string() });
    }

    /// Stops the batched sending, sends what is pending and closes the file. Idempotent.
    pub fn finish(&self) {
        let tx = self.stop.lock().unwrap_or_else(|e| e.into_inner()).take();
        let handle = self.flusher.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(tx);
        match handle {
            Some(h) => {
                let _ = h.join();
            }
            None => {
                // Without a thread (it could not be created): it is sent here.
                let lines = self.inner.lock().unwrap_or_else(|e| e.into_inner()).batcher.take_all();
                if let Some(lines) = lines {
                    (self.emit)(LogBatch { job: self.job, lines });
                }
            }
        }
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut f) = g.file.take() {
            let _ = f.flush();
        }
    }
}

impl Drop for JobLog {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests;
