//! Operaciones de archivo seguras con Win32 (ADR-0007). Ninguna reemplaza un destino
//! existente: la garantía la da el sistema operativo, no una comprobación previa.

use std::io;
use std::path::{Path, PathBuf};

use acervo_core::model::Hash32;
use acervo_core::platform::FsOps;
use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    DeleteFileW, GetDiskFreeSpaceExW, GetFileAttributesW, GetVolumeNameForVolumeMountPointW,
    GetVolumePathNameW, MoveFileExW, SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN,
    FILE_FLAGS_AND_ATTRIBUTES, INVALID_FILE_ATTRIBUTES, MOVEFILE_WRITE_THROUGH,
};

use crate::util::{long_path, to_io, wide};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Ioctl::{
    PropertyStandardQuery, StorageDeviceSeekPenaltyProperty, DEVICE_SEEK_PENALTY_DESCRIPTOR,
    IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_PROPERTY_QUERY,
};
use windows::Win32::System::IO::DeviceIoControl;

/// `CTL_CODE(IOCTL_VOLUME_BASE = 'V', 0, METHOD_BUFFERED, FILE_ANY_ACCESS)`; el crate
/// `windows` no la exporta.
const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;

/// Manejador de un volumen abierto sin derechos de lectura ni escritura (solo consultas de
/// dispositivo; no hace falta ser administrador). Se cierra al soltarlo.
struct VolumeHandle(HANDLE);

impl VolumeHandle {
    /// Abre el volumen que contiene `path` (`\\?\Volume{GUID}` sin barra final).
    fn open(path: &Path) -> io::Result<Self> {
        let id = volume_id(path)?;
        let dev = id.trim_end_matches('\\');
        if !dev.starts_with(r"\\?\volume{") {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "el volumen no tiene nombre GUID"));
        }
        let w: Vec<u16> = dev.encode_utf16().chain(Some(0)).collect();
        let h = unsafe {
            CreateFileW(
                PCWSTR(w.as_ptr()),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        }
        .map_err(to_io)?;
        Ok(Self(h))
    }
}

impl Drop for VolumeHandle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Discos físicos que ocupa el volumen de `path` (uno, salvo volúmenes distribuidos).
fn disk_numbers(path: &Path) -> io::Result<Vec<u32>> {
    let vol = VolumeHandle::open(path)?;
    // Encabezado (8 bytes con relleno) + hasta 32 extensiones de 24 bytes.
    let mut buf = vec![0u64; (8 + 32 * 24) / 8];
    let mut returned = 0u32;
    unsafe {
        DeviceIoControl(
            vol.0,
            IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
            None,
            0,
            Some(buf.as_mut_ptr().cast()),
            (buf.len() * 8) as u32,
            Some(&mut returned),
            None,
        )
    }
    .map_err(to_io)?;
    let bytes: &[u8] = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast(), buf.len() * 8) };
    let count = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
    let mut disks: Vec<u32> = (0..count.min(32))
        .map(|i| u32::from_le_bytes(bytes[8 + i * 24..12 + i * 24].try_into().unwrap()))
        .collect();
    disks.sort_unstable();
    disks.dedup();
    if disks.is_empty() {
        return Err(io::Error::other("el volumen no informó discos"));
    }
    Ok(disks)
}

/// Clave de disco físico: `disk:N` (o `disk:N+M` si el volumen ocupa varios discos).
pub fn device_key(path: &Path) -> Option<String> {
    match disk_numbers(path) {
        Ok(d) => Some(format!("disk:{}", d.iter().map(u32::to_string).collect::<Vec<_>>().join("+"))),
        Err(_) => volume_id(path).ok().map(|v| format!("vol:{v}")),
    }
}

/// Penalización por búsqueda del disco que contiene `path` (`true` = mecánico).
pub fn is_rotational(path: &Path) -> Option<bool> {
    let vol = VolumeHandle::open(path).ok()?;
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut desc = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut returned = 0u32;
    unsafe {
        DeviceIoControl(
            vol.0,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&query as *const STORAGE_PROPERTY_QUERY).cast()),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some((&mut desc as *mut DEVICE_SEEK_PENALTY_DESCRIPTOR).cast()),
            std::mem::size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
            Some(&mut returned),
            None,
        )
    }
    .ok()?;
    (returned as usize >= std::mem::size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>()).then_some(desc.IncursSeekPenalty)
}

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
        // `CREATE_NEW` falla de forma atómica si el destino existe; se conserva la fecha de
        // modificación y los datos se llevan al disco físico (`FlushFileBuffers`) antes de
        // volver, para que nadie verifique una copia que todavía no está escrita (revisión,
        // hallazgo 2). Copia propia en bloques de 8 MiB en lugar de `CopyFileExW` (ADR-0018).
        acervo_core::hash::copy_new_file(src, dst, true)
    }

    fn copy_no_replace_unflushed(&self, src: &Path, dst: &Path) -> io::Result<()> {
        acervo_core::hash::copy_new_file(src, dst, false)
    }

    fn copy_no_replace_unflushed_hashed(&self, src: &Path, dst: &Path) -> io::Result<Hash32> {
        acervo_core::hash::copy_new_file_hashed(src, dst)
    }

    fn check_copy(&self, copy: &Path, original: &Path) -> io::Result<acervo_core::platform::CopyCheck> {
        acervo_core::hash::check_copy_uncached(copy, original)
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

    fn read_all(&self, path: &Path) -> io::Result<Vec<u8>> {
        use std::io::Read;
        use std::os::windows::fs::OpenOptionsExt;
        // Lectura secuencial: el sistema lee por adelantado en bloques grandes.
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN.0)
            .open(path)?;
        let len = f.metadata()?.len();
        let mut buf = Vec::with_capacity(len.min(acervo_core::pipeline::READ_ONCE_MAX) as usize);
        f.read_to_end(&mut buf)?;
        Ok(buf)
    }

    fn device_key(&self, path: &Path) -> Option<String> {
        device_key(path)
    }

    fn is_rotational(&self, path: &Path) -> Option<bool> {
        is_rotational(path)
    }
}
