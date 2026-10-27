//! Utilidades comunes: cadenas anchas, rutas largas, errores y COM por hilo.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{CoIncrementMTAUsage, CoInitializeEx, COINIT_MULTITHREADED};

/// Cadena UTF-16 terminada en cero.
pub(crate) fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Ruta absoluta en forma "verbatim" (`\\?\C:\…` o `\\?\UNC\servidor\recurso\…`), para que
/// las APIs Win32 acepten rutas de más de 260 caracteres. `std::path::absolute` normaliza
/// separadores y `..` antes, porque la forma verbatim no los interpreta.
///
/// Se trabaja sobre las unidades UTF-16 de la ruta, sin pasar por `String`: un nombre que no
/// es Unicode válido (un surrogate suelto, posible en NTFS) se conserva tal cual y la llamada
/// apunta exactamente al mismo archivo que se comprobó (revisión independiente, hallazgo 9).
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

/// Convierte un error de `windows` en `io::Error` conservando el código Win32 cuando lo hay
/// (así `ERROR_FILE_EXISTS` se ve como `ErrorKind::AlreadyExists`).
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

/// Inicializa COM en modo MTA en el hilo actual una sola vez. Si el hilo ya estaba en otro
/// modo (STA de la interfaz), se usa tal cual: WIC y Windows ML funcionan en ambos.
///
/// Además mantiene vivo el MTA del proceso con `CoIncrementMTAUsage`: `windows-rs` guarda
/// en estáticos las fábricas de activación de WinRT, y si el último hilo del MTA termina, el
/// apartamento se destruye y esas fábricas quedan colgando (acceso inválido al crear un
/// motor de caras desde otro hilo después).
pub(crate) fn ensure_com() {
    MTA_KEEPALIVE.call_once(|| {
        // La cookie no se libera nunca: el MTA vive lo que vive el proceso.
        let _ = unsafe { CoIncrementMTAUsage() };
    });
    COM_READY.with(|ready| {
        if !ready.get() {
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            // S_OK y S_FALSE quedan inicializados; RPC_E_CHANGED_MODE significa que ya hay COM.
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
        assert_eq!(
            s(&long_path(Path::new(r"C:\a\b\..\c.jpg")).unwrap()),
            r"\\?\C:\a\c.jpg"
        );
        assert_eq!(
            s(&long_path(Path::new(r"C:/x/y.jpg")).unwrap()),
            r"\\?\C:\x\y.jpg"
        );
        assert_eq!(
            s(&long_path(Path::new(r"\\srv\fotos\a.jpg")).unwrap()),
            r"\\?\UNC\srv\fotos\a.jpg"
        );
        assert_eq!(
            s(&long_path(Path::new(r"\\?\D:\z.jpg")).unwrap()),
            r"\\?\D:\z.jpg"
        );
    }

    #[test]
    fn long_path_keeps_names_that_are_not_valid_unicode() {
        use std::os::windows::ffi::OsStringExt;
        // "C:\x<surrogate suelto>y.jpg": la versión con pérdida cambiaría el surrogate por U+FFFD.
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
        let e = to_io(windows::core::Error::from_hresult(windows::core::HRESULT(
            0x8007_0050u32 as i32,
        )));
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(e.raw_os_error(), Some(80));
    }
}
