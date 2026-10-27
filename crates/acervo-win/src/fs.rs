//! Operaciones de archivo seguras con Win32 (ADR-0007). Ninguna reemplaza un destino
//! existente: la garantía la da el sistema operativo, no una comprobación previa.

use std::io;
use std::path::{Path, PathBuf};

use acervo_core::model::Hash32;
use acervo_core::platform::FsOps;
use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    CopyFileExW, DeleteFileW, GetDiskFreeSpaceExW, GetFileAttributesW, GetVolumeNameForVolumeMountPointW,
    GetVolumePathNameW, MoveFileExW, SetFileAttributesW, COPY_FILE_FAIL_IF_EXISTS, FILE_ATTRIBUTE_HIDDEN,
    FILE_FLAGS_AND_ATTRIBUTES, INVALID_FILE_ATTRIBUTES, MOVEFILE_WRITE_THROUGH,
};

use crate::util::{long_path, to_io, wide};

/// `FsOps` de producción.
#[derive(Clone, Copy, Debug, Default)]
pub struct WinFs;

/// La carpeta existente más cercana a `path` (el propio `path` si existe).
fn nearest_existing(path: &Path) -> io::Result<PathBuf> {
    let abs = std::path::absolute(path)?;
    let mut cur: &Path = &abs;
    loop {
        if cur.exists() {
            return Ok(cur.to_path_buf());
        }
        cur = cur.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "ninguna carpeta de la ruta existe")
        })?;
    }
}

/// Identificador del volumen que contiene `path`: el nombre GUID (`\\?\Volume{…}\`) cuando
/// se puede obtener (resuelve unidades montadas en carpetas), y si no, la raíz del volumen.
fn volume_id(path: &Path) -> io::Result<String> {
    let existing = nearest_existing(path)?;
    let w = long_path(&existing)?;
    let mut root = vec![0u16; 1024];
    unsafe { GetVolumePathNameW(PCWSTR(w.as_ptr()), &mut root) }.map_err(to_io)?;
    let mut guid = vec![0u16; 64];
    if unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(root.as_ptr()), &mut guid) }.is_ok() {
        let end = guid.iter().position(|&c| c == 0).unwrap_or(guid.len());
        return Ok(String::from_utf16_lossy(&guid[..end]).to_lowercase());
    }
    let end = root.iter().position(|&c| c == 0).unwrap_or(root.len());
    Ok(String::from_utf16_lossy(&root[..end]).to_lowercase())
}

/// Quita el prefijo verbatim de una ruta devuelta por Win32 (`\\?\C:\` pasa a `C:\` y
/// `\\?\UNC\srv\rec\` pasa a `\\srv\rec\`).
pub fn strip_verbatim(s: &str) -> String {
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.to_string()
    }
}

/// Raíz del volumen que contiene `path` (`D:\`, o la carpeta de montaje si el volumen está
/// montado en una carpeta), según `GetVolumePathNameW`. La ruta no necesita existir entera.
pub fn volume_root(path: &Path) -> Option<PathBuf> {
    let existing = nearest_existing(path).ok()?;
    let w = long_path(&existing).ok()?;
    let mut root = vec![0u16; 1024];
    unsafe { GetVolumePathNameW(PCWSTR(w.as_ptr()), &mut root) }.ok()?;
    let end = root.iter().position(|&c| c == 0).unwrap_or(root.len());
    let s = strip_verbatim(&String::from_utf16_lossy(&root[..end]));
    (!s.is_empty()).then(|| PathBuf::from(s))
}

/// Agrega el atributo oculto a un archivo o carpeta existente, conservando los demás.
pub fn set_hidden(path: &Path) -> io::Result<()> {
    let w = long_path(path)?;
    let attrs = unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return Err(io::Error::last_os_error());
    }
    unsafe { SetFileAttributesW(PCWSTR(w.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(attrs | FILE_ATTRIBUTE_HIDDEN.0)) }
        .map_err(to_io)
}

impl FsOps for WinFs {
    fn copy_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()> {
        let s = long_path(src)?;
        let d = long_path(dst)?;
        // CopyFileExW conserva la fecha de modificación y, con FAIL_IF_EXISTS, falla de
        // forma atómica si el destino existe.
        unsafe {
            CopyFileExW(
                PCWSTR(s.as_ptr()),
                PCWSTR(d.as_ptr()),
                None,
                None,
                None,
                COPY_FILE_FAIL_IF_EXISTS,
            )
        }
        .map_err(to_io)?;
        // CopyFileExW deja los datos en la caché del sistema: se llevan al disco físico antes
        // de que alguien pueda verificar la copia y eliminar el origen (revisión, hallazgo 2).
        acervo_core::hash::flush_file(dst)
    }

    fn rename_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()> {
        let s = long_path(src)?;
        let d = long_path(dst)?;
        // Sin MOVEFILE_REPLACE_EXISTING: falla si el destino existe. Sin
        // MOVEFILE_COPY_ALLOWED: entre volúmenes falla (ERROR_NOT_SAME_DEVICE) en vez de
        // copiar y borrar el original por su cuenta.
        unsafe {
            MoveFileExW(
                PCWSTR(s.as_ptr()),
                PCWSTR(d.as_ptr()),
                MOVEFILE_WRITE_THROUGH,
            )
        }
        .map_err(to_io)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        // Un único archivo regular. Nunca una carpeta, nunca un enlace o punto de reparación
        // (borrar uno podría tocar lo que apunta), nunca a la papelera ni recursivo.
        let meta = std::fs::symlink_metadata(path)?;
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if !meta.file_type().is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "solo se elimina un archivo regular (no carpetas ni enlaces)",
            ));
        }
        let w = long_path(path)?;
        unsafe { DeleteFileW(PCWSTR(w.as_ptr())) }.map_err(to_io)
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        std::fs::create_dir_all(path)
    }

    fn same_volume(&self, a: &Path, b: &Path) -> io::Result<bool> {
        Ok(volume_id(a)? == volume_id(b)?)
    }

    fn free_space(&self, path: &Path) -> io::Result<u64> {
        let existing = nearest_existing(path)?;
        let dir = if existing.is_dir() {
            existing
        } else {
            existing.parent().map(Path::to_path_buf).unwrap_or(existing)
        };
        let w = wide(dir.as_os_str());
        let mut free = 0u64;
        unsafe { GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut free), None, None) }
            .map_err(to_io)?;
        Ok(free)
    }

    fn exists(&self, path: &Path) -> bool {
        std::fs::symlink_metadata(path).is_ok()
    }

    fn hash_file(&self, path: &Path) -> io::Result<Hash32> {
        acervo_core::hash::hash_file(path)
    }

    fn files_equal(&self, a: &Path, b: &Path) -> io::Result<bool> {
        acervo_core::hash::files_equal(a, b)
    }
}
