//! Registro de actividad de los trabajos largos (ADR-0017): análisis, importación y Eliminar
//! clones.
//!
//! Cada línea va a dos lugares:
//! - Un archivo de texto por trabajo en `%LOCALAPPDATA%\com.kakas.acervo\registros\`, junto al
//!   registro de diagnóstico. Se conservan los últimos [`KEEP_FILES`].
//! - La interfaz, por el evento `job-log`, en lotes cada [`EMIT_EVERY`] para que 95 000
//!   archivos no saturen el canal. Si en un intervalo llegan más de [`MAX_PENDING`] líneas, a
//!   la interfaz solo van las últimas y una línea que dice cuántas se omitieron (en el archivo
//!   están todas).
//!
//! Nunca se registra el contenido de un archivo: solo rutas, cantidades y motivos.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acervo_core::model::{DateTime, LogLevel};
use serde::Serialize;

/// Intervalo mínimo entre lotes enviados a la interfaz.
pub const EMIT_EVERY: Duration = Duration::from_millis(200);
/// Líneas que esperan su lote como mucho; las más viejas se omiten en la interfaz.
pub const MAX_PENDING: usize = 2000;
/// Archivos de registro que se conservan.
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

/// Agrupa líneas en lotes por tiempo, con tope de memoria. Lógica pura: el reloj se inyecta.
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

    /// El lote a enviar si ya pasó el intervalo desde el anterior (o si es el primero).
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

    /// Todo lo pendiente, sin mirar el reloj (al terminar el trabajo).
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

/// Deja en `dir` solo los `keep` registros más recientes (`*.log`, por nombre, que empieza
/// con la fecha). Devuelve los eliminados. Solo toca archivos `.log` de esa carpeta.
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

/// Nombre del archivo de un trabajo: `2026-10-28 14.03.12 analisis.log`.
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

/// Registro de un trabajo en curso. Un hilo envía los lotes a la interfaz; [`JobLog::finish`]
/// lo detiene y envía lo que quede.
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
    /// Crea el archivo en `dir` (si se puede: sin archivo, el registro sigue en la interfaz),
    /// rota los viejos y arranca el envío por lotes.
    pub fn start(dir: &Path, job: &'static str, emit: Emit, to_local: ToLocal) -> Arc<Self> {
        let local = to_local(now_ms() / 1000);
        let path = std::fs::create_dir_all(dir).ok().map(|_| dir.join(file_name(job, local)));
        let file = path.as_ref().and_then(|p| {
            std::fs::OpenOptions::new().create(true).append(true).open(p).ok().map(std::io::BufWriter::new)
        });
        // Rotar después de crear el nuevo: quedan los últimos KEEP_FILES contando este.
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
                    // Un fallo al enviar a la interfaz no detiene el registro.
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

    /// Detiene el envío por lotes, envía lo pendiente y cierra el archivo. Idempotente.
    pub fn finish(&self) {
        let tx = self.stop.lock().unwrap_or_else(|e| e.into_inner()).take();
        let handle = self.flusher.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(tx);
        match handle {
            Some(h) => {
                let _ = h.join();
            }
            None => {
                // Sin hilo (no se pudo crear): se envía aquí.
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
