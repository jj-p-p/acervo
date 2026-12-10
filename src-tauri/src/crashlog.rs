//! Diagnostic log in `%LOCALAPPDATA%\com.kakas.acervo\registro.log`: startup, normal
//! shutdown, any panic with its trace and native crashes (a codec that corrupts memory).
//! Without it, an unexpected close leaves no trace, because a panic in Rust ends the process without
//! going through the Windows error report.

use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// File cap: when exceeded it is renamed to `registro.old.log` and another is started.
const MAX_BYTES: u64 = 2 * 1024 * 1024;

fn path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("com.kakas.acervo").join("registro.log"))
}

/// Adds a line with a timestamp (Unix seconds, UTC). It never fails outwardly.
pub fn line(msg: &str) {
    // The tests do not write to the user's real log.
    if cfg!(test) {
        return;
    }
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

/// Installs the panic hook: writes thread, message, location and trace, and then lets the
/// default hook act.
pub fn install() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("sin nombre");
        let trace = std::backtrace::Backtrace::force_capture();
        line(&format!("PANICO en el hilo '{name}': {info}\n{trace}"));
        default(info);
    }));
    #[cfg(windows)]
    native::install();
    line(&format!("inicio de Acervo {}", env!("CARGO_PKG_VERSION")));
}

/// Text of a native exception: code with its known name, address and, in an
/// access violation, the operation and the address that was being accessed.
pub fn describe_exception(code: u32, address: usize, module: Option<(&str, usize)>, params: &[usize]) -> String {
    let name = match code {
        0xC000_0005 => " (violación de acceso)",
        0xC000_001D => " (instrucción ilegal)",
        0xC000_00FD => " (desbordamiento de pila)",
        0xC000_0374 => " (montículo dañado)",
        0xC000_0409 => " (comprobación de pila fallida)",
        0xC000_0094 => " (división entera por cero)",
        _ => "",
    };
    let mut out = format!("excepción 0x{code:08X}{name} en 0x{address:X}");
    if let Some((m, base)) = module {
        out.push_str(&format!(" ({m}+0x{:X})", address.wrapping_sub(base)));
    }
    if code == 0xC000_0005 && params.len() >= 2 {
        let op = match params[0] {
            0 => "leer",
            1 => "escribir",
            8 => "ejecutar",
            _ => "acceder a",
        };
        out.push_str(&format!(" al intentar {op} 0x{:X}", params[1]));
    }
    out
}

/// Unhandled exception filter: a crash inside a system codec (WIC, Media
/// Foundation, the Shell) is not a Rust panic and used to leave no trace. It writes the code, the
/// address and the module to the log and lets Windows' handling continue (ADR-0024).
#[cfg(windows)]
mod native {
    use std::ffi::c_void;
    use std::sync::OnceLock;

    #[repr(C)]
    struct ExceptionRecord {
        code: u32,
        flags: u32,
        record: *mut ExceptionRecord,
        address: *mut c_void,
        params_len: u32,
        params: [usize; 15],
    }

    #[repr(C)]
    struct ExceptionPointers {
        record: *mut ExceptionRecord,
        context: *mut c_void,
    }

    type Filter = unsafe extern "system" fn(*const ExceptionPointers) -> i32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetUnhandledExceptionFilter(filter: Option<Filter>) -> Option<Filter>;
        fn GetModuleHandleExW(flags: u32, address: *const c_void, module: *mut *mut c_void) -> i32;
        fn GetModuleFileNameW(module: *mut c_void, name: *mut u16, size: u32) -> u32;
    }

    const FROM_ADDRESS: u32 = 0x4;
    const UNCHANGED_REFCOUNT: u32 = 0x2;
    /// `EXCEPTION_CONTINUE_SEARCH`: let normal handling continue (Windows error report).
    const CONTINUE_SEARCH: i32 = 0;

    static PREVIOUS: OnceLock<Option<Filter>> = OnceLock::new();

    /// Module (file name) and base containing `address`.
    /// # Safety
    /// `address` is only looked up by GetModuleHandleExW, never dereferenced; any value is accepted.
    unsafe fn module_of(address: *const c_void) -> Option<(String, usize)> {
        let mut module: *mut c_void = std::ptr::null_mut();
        // SAFETY: address is only passed to GetModuleHandleExW with FROM_ADDRESS, which looks the module up and never dereferences it; module is a local out-parameter.
        if unsafe { GetModuleHandleExW(FROM_ADDRESS | UNCHANGED_REFCOUNT, address, &mut module) } == 0 {
            return None;
        }
        let mut buf = [0u16; 260];
        // SAFETY: module is the handle just returned by GetModuleHandleExW (not null, not refcounted); buf is a live 260-element buffer whose length is passed.
        let n = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) } as usize;
        let full = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
        let name = full.rsplit(['\\', '/']).next().unwrap_or(&full).to_string();
        Some((name, module as usize))
    }

    unsafe extern "system" fn filter(info: *const ExceptionPointers) -> i32 {
        // SAFETY: Windows hands over valid pointers during the filter; they are read without writing.
        let record = unsafe { info.as_ref().and_then(|p| p.record.as_ref()) };
        if let Some(r) = record {
            let n = (r.params_len as usize).min(r.params.len());
            // SAFETY: r is the record Windows passed to this filter, valid during the call; module_of only looks the address up.
            let module = unsafe { module_of(r.address) };
            let thread = std::thread::current();
            super::line(&format!(
                "CAIDA NATIVA en el hilo '{}': {}",
                thread.name().unwrap_or("sin nombre"),
                super::describe_exception(r.code, r.address as usize, module.as_ref().map(|(m, b)| (m.as_str(), *b)), &r.params[..n])
            ));
        }
        match PREVIOUS.get().copied().flatten() {
            // SAFETY: prev is the filter that SetUnhandledExceptionFilter returned when it was installed; it is called with the same pointers Windows gave us.
            Some(prev) => unsafe { prev(info) },
            None => CONTINUE_SEARCH,
        }
    }

    pub fn install() {
        // SAFETY: registers an `extern "system"` function with the signature Windows expects.
        let prev = unsafe { SetUnhandledExceptionFilter(Some(filter)) };
        let _ = PREVIOUS.set(prev);
    }
}

#[cfg(test)]
mod tests {
    use super::describe_exception;

    #[test]
    fn native_exceptions_are_described_with_module_offset_and_access() {
        let s = describe_exception(0xC000_0005, 0x7FF0_1234, Some(("WindowsCodecsRaw.dll", 0x7FF0_0000)), &[1, 0x10]);
        assert_eq!(s, "excepción 0xC0000005 (violación de acceso) en 0x7FF01234 (WindowsCodecsRaw.dll+0x1234) al intentar escribir 0x10");
        let s = describe_exception(0xE06D_7363, 0x10, None, &[]);
        assert_eq!(s, "excepción 0xE06D7363 en 0x10");
        assert_eq!(describe_exception(0xC000_0005, 1, None, &[0]), "excepción 0xC0000005 (violación de acceso) en 0x1");
    }
}
