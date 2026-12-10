//! Common utilities: wide strings, long paths, errors and per-thread COM.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{CoIncrementMTAUsage, CoInitializeEx, COINIT_MULTITHREADED};

/// Zero-terminated UTF-16 string.
pub(crate) fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Absolute path in "verbatim" form (`\\?\C:\…` or `\\?\UNC\server\share\…`), so that
/// Win32 APIs accept paths longer than 260 characters. `std::path::absolute` normalizes
/// separators and `..` first, because the verbatim form does not interpret them.
///
/// It works on the path's UTF-16 units, without going through `String`: a name that is not
/// valid Unicode (a lone surrogate, possible on NTFS) is kept as is and the call
/// points to exactly the same file that was checked (independent review, finding 9).
pub(crate) fn long_path(path: &Path) -> io::Result<Vec<u16>> {
    let abs = std::path::absolute(path)?;
    let w: Vec<u16> = abs.as_os_str().encode_wide().collect();
    let units = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    let mut out: Vec<u16> = if w.starts_with(&units(r"\\?\")) || w.starts_with(&units(r"\\.\")) {
        w
    } else if w.starts_with(&units(r"\\")) {
        let mut v = units(r"\\?\UNC\");
        v.extend_from_slice(&w[2..]);
        v
    } else {
        let mut v = units(r"\\?\");
        v.extend_from_slice(&w);
        v
    };
    out.push(0);
    Ok(out)
}

/// Converts a `windows` error into `io::Error` keeping the Win32 code when there is one
/// (so `ERROR_FILE_EXISTS` is seen as `ErrorKind::AlreadyExists`).
pub(crate) fn to_io(e: windows::core::Error) -> io::Error {
    let hr = e.code().0 as u32;
    if hr & 0xFFFF_0000 == 0x8007_0000 {
        io::Error::from_raw_os_error((hr & 0xFFFF) as i32)
    } else {
        io::Error::other(format!("{} (0x{hr:08X})", e.message()))
    }
}

thread_local! {
    static COM_READY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

static MTA_KEEPALIVE: std::sync::Once = std::sync::Once::new();

/// Initializes COM in MTA mode on the current thread just once. If the thread was already in another
/// mode (the interface's STA), it is used as is: WIC and Windows ML work in both.
///
/// It also keeps the process's MTA alive with `CoIncrementMTAUsage`: `windows-rs` stores
/// the WinRT activation factories in statics, and if the last MTA thread ends, the
/// apartment is destroyed and those factories are left dangling (invalid access when creating a
/// face engine from another thread afterwards).
pub(crate) fn ensure_com() {
    MTA_KEEPALIVE.call_once(|| {
        // The cookie is never released: the MTA lives as long as the process.
        // SAFETY: COM_READY is per thread and CoIncrementMTAUsage has no preconditions; the cookie it returns is intentionally never released, which keeps the MTA alive for the process.
        let _ = unsafe { CoIncrementMTAUsage() };
    });
    COM_READY.with(|ready| {
        if !ready.get() {
            // SAFETY: the thread-local flag guards this call, so it runs once per thread; the result is only checked against the initialized and changed-mode codes.
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            // S_OK and S_FALSE are left initialized; RPC_E_CHANGED_MODE means COM is already there.
            if hr.is_ok() || hr == RPC_E_CHANGED_MODE {
                ready.set(true);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[u16]) -> String {
        String::from_utf16_lossy(&v[..v.len() - 1])
    }

    #[test]
    fn long_path_forms() {
        assert_eq!(s(&long_path(Path::new(r"C:\a\b\..\c.jpg")).unwrap()), r"\\?\C:\a\c.jpg");
        assert_eq!(s(&long_path(Path::new(r"C:/x/y.jpg")).unwrap()), r"\\?\C:\x\y.jpg");
        assert_eq!(s(&long_path(Path::new(r"\\srv\fotos\a.jpg")).unwrap()), r"\\?\UNC\srv\fotos\a.jpg");
        assert_eq!(s(&long_path(Path::new(r"\\?\D:\z.jpg")).unwrap()), r"\\?\D:\z.jpg");
    }

    #[test]
    fn long_path_keeps_names_that_are_not_valid_unicode() {
        use std::os::windows::ffi::OsStringExt;
        // "C:\x<lone surrogate>y.jpg": the lossy version would replace the surrogate with U+FFFD.
        let mut units: Vec<u16> = r"C:\x".encode_utf16().collect();
        units.push(0xD800);
        units.extend("y.jpg".encode_utf16());
        let p = std::path::PathBuf::from(std::ffi::OsString::from_wide(&units));
        let w = long_path(&p).unwrap();
        let mut expected: Vec<u16> = r"\\?\".encode_utf16().collect();
        expected.extend_from_slice(&units);
        expected.push(0);
        assert_eq!(w, expected);
        assert!(!w.contains(&0xFFFD));
    }

    #[test]
    fn win32_errors_keep_their_kind() {
        let e = to_io(windows::core::Error::from_hresult(windows::core::HRESULT(0x8007_0050u32 as i32)));
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(e.raw_os_error(), Some(80));
    }
}
