//! Registro de diagnóstico en `%LOCALAPPDATA%\com.kakas.acervo\registro.log`: inicio, cierre
//! normal y cualquier pánico con su traza. Sin él, un cierre inesperado no deja rastro, porque
//! un pánico en Rust termina el proceso sin pasar por el informe de errores de Windows.

use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// Tope del archivo: al superarlo se renombra a `registro.old.log` y se empieza otro.
const MAX_BYTES: u64 = 2 * 1024 * 1024;

fn path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("com.kakas.acervo").join("registro.log"))
}

/// Agrega una línea con marca de tiempo (segundos Unix, UTC). Nunca falla hacia afuera.
pub fn line(msg: &str) {
    let Some(p) = path() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::metadata(&p).map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
        let _ = std::fs::rename(&p, p.with_file_name("registro.old.log"));
    }
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "[{secs}] {msg}");
        let _ = f.sync_all();
    }
}

/// Instala el gancho de pánico: escribe hilo, mensaje, ubicación y traza, y luego deja actuar
/// al gancho por defecto.
pub fn install() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("sin nombre");
        let trace = std::backtrace::Backtrace::force_capture();
        line(&format!("PANICO en el hilo '{name}': {info}\n{trace}"));
        default(info);
    }));
    line(&format!("inicio de Acervo {}", env!("CARGO_PKG_VERSION")));
}
