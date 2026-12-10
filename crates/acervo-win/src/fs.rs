//! Safe file operations with Win32 (ADR-0007). None replaces an existing
//! destination: the guarantee is given by the operating system, not by a prior check.

use std::io;
use std::path::{Path, PathBuf};

use acervo_core::model::Hash32;
use acervo_core::platform::FsOps;
use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    DeleteFileW, GetDiskFreeSpaceExW, GetFileAttributesW, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW, MoveFileExW,
    SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, FILE_FLAGS_AND_ATTRIBUTES, INVALID_FILE_ATTRIBUTES, MOVEFILE_WRITE_THROUGH,
};

use crate::util::{long_path, to_io, wide};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FileBasicInfo, GetFileInformationByHandle, GetFileInformationByHandleEx, BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Ioctl::{
    PropertyStandardQuery, StorageDeviceSeekPenaltyProperty, DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY,
    STORAGE_PROPERTY_QUERY,
};
use windows::Win32::System::IO::DeviceIoControl;

/// `CTL_CODE(IOCTL_VOLUME_BASE = 'V', 0, METHOD_BUFFERED, FILE_ANY_ACCESS)`; the `windows`
/// crate does not export it.
const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;

/// Handle of a volume opened without read or write rights (device queries only;
/// administrator is not needed). It is closed when dropped.
struct VolumeHandle(HANDLE);

impl VolumeHandle {
    /// Opens the volume containing `path` (`\\?\Volume{GUID}` without trailing slash).
    fn open(path: &Path) -> io::Result<Self> {
        let id = volume_id(path)?;
        let dev = id.trim_end_matches('\\');
        if !dev.starts_with(r"\\?\volume{") {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "el volumen no tiene nombre GUID"));
        }
        let w: Vec<u16> = dev.encode_utf16().chain(Some(0)).collect();
        // SAFETY: w is a NUL-terminated wide path alive for the call; the returned handle is owned by the VolumeHandle built from it and closed in Drop.
        let h = unsafe {
            CreateFileW(PCWSTR(w.as_ptr()), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None)
        }
        .map_err(to_io)?;
        Ok(Self(h))
    }
}

impl Drop for VolumeHandle {
    fn drop(&mut self) {
        // SAFETY: self.0 is the handle opened in open(); Drop runs once, so it is closed exactly once and not used afterwards.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Physical disks the volume of `path` occupies (one, except for spanned volumes).
fn disk_numbers(path: &Path) -> io::Result<Vec<u32>> {
    let vol = VolumeHandle::open(path)?;
    // Header (8 bytes with padding) + up to 32 extents of 24 bytes.
    let mut buf = vec![0u64; (8 + 32 * 24) / 8];
    let mut returned = 0u32;
    // SAFETY: vol.0 is an open handle; buf is a live buffer whose byte length is passed as the output size, and returned is a live out-parameter.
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
    // SAFETY: buf is a Vec<u64> of buf.len()*8 bytes, so viewing it as bytes stays inside the allocation and is only read after the IOCTL filled it.
    let bytes: &[u8] = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast(), buf.len() * 8) };
    let count = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
    let mut disks: Vec<u32> = (0..count.min(32)).map(|i| u32::from_le_bytes(bytes[8 + i * 24..12 + i * 24].try_into().unwrap())).collect();
    disks.sort_unstable();
    disks.dedup();
    if disks.is_empty() {
        return Err(io::Error::other("el volumen no informó discos"));
    }
    Ok(disks)
}

/// Physical disk key: `disk:N` (or `disk:N+M` if the volume occupies several disks).
pub fn device_key(path: &Path) -> Option<String> {
    match disk_numbers(path) {
        Ok(d) => Some(format!("disk:{}", d.iter().map(u32::to_string).collect::<Vec<_>>().join("+"))),
        Err(_) => volume_id(path).ok().map(|v| format!("vol:{v}")),
    }
}

/// Seek penalty of the disk containing `path` (`true` = mechanical).
pub fn is_rotational(path: &Path) -> Option<bool> {
    let vol = VolumeHandle::open(path).ok()?;
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut desc = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut returned = 0u32;
    // SAFETY: query and desc are live #[repr(C)] values of the sizes passed; vol.0 is an open handle; the output is read only when the call succeeds.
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

/// Identity (volume serial and file index) and NTFS change time of the entry at `path`. It opens the
/// entry itself, not a link target, with no access rights: only metadata is read.
fn identity_and_change_time(path: &Path) -> io::Result<(acervo_core::platform::FileIdentity, u64)> {
    let w = long_path(path)?;
    // SAFETY: w is a NUL-terminated path alive for the call; the handle returned is owned by this function and closed on every path below.
    let h = unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(to_io)?;
    // The handle is closed on every path below.
    let read = || -> io::Result<(acervo_core::platform::FileIdentity, u64)> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: h is the handle opened above, alive until CloseHandle at the end; info is a live BY_HANDLE_FILE_INFORMATION out-parameter.
        unsafe { GetFileInformationByHandle(h, &mut info) }.map_err(to_io)?;
        let identity = acervo_core::platform::FileIdentity {
            volume: info.dwVolumeSerialNumber as u64,
            index: ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64,
        };
        let mut basic = FILE_BASIC_INFO::default();
        // SAFETY: h is still open; basic is a live FILE_BASIC_INFO and the size passed matches it, so the call writes only inside it.
        unsafe {
            GetFileInformationByHandleEx(
                h,
                FileBasicInfo,
                (&mut basic as *mut FILE_BASIC_INFO).cast(),
                std::mem::size_of::<FILE_BASIC_INFO>() as u32,
            )
        }
        .map_err(to_io)?;
        Ok((identity, basic.ChangeTime as u64))
    };
    let result = read();
    // SAFETY: h was opened above and is closed exactly once here, after the reads that use it.
    let _ = unsafe { CloseHandle(h) };
    result
}

/// Production `FsOps`.
#[derive(Clone, Copy, Debug, Default)]
pub struct WinFs;

/// The nearest existing folder to `path` (`path` itself if it exists).
fn nearest_existing(path: &Path) -> io::Result<PathBuf> {
    let abs = std::path::absolute(path)?;
    let mut cur: &Path = &abs;
    loop {
        if cur.exists() {
            return Ok(cur.to_path_buf());
        }
        cur = cur.parent().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "ninguna carpeta de la ruta existe"))?;
    }
}

/// Identifier of the volume containing `path`: the GUID name (`\\?\Volume{…}\`) when
/// it can be obtained (resolves drives mounted in folders), and otherwise, the volume root.
fn volume_id(path: &Path) -> io::Result<String> {
    let existing = nearest_existing(path)?;
    let w = long_path(&existing)?;
    let mut root = vec![0u16; 1024];
    // SAFETY: w is a NUL-terminated path alive for the call; root is a 1024-element buffer that the call fills and that is read up to its NUL.
    unsafe { GetVolumePathNameW(PCWSTR(w.as_ptr()), &mut root) }.map_err(to_io)?;
    let mut guid = vec![0u16; 64];
    // SAFETY: root holds the NUL-terminated volume root written by the previous call; guid is a live 64-element out-buffer.
    if unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(root.as_ptr()), &mut guid) }.is_ok() {
        let end = guid.iter().position(|&c| c == 0).unwrap_or(guid.len());
        return Ok(String::from_utf16_lossy(&guid[..end]).to_lowercase());
    }
    let end = root.iter().position(|&c| c == 0).unwrap_or(root.len());
    Ok(String::from_utf16_lossy(&root[..end]).to_lowercase())
}

/// Strips the verbatim prefix from a path returned by Win32 (`\\?\C:\` becomes `C:\` and
/// `\\?\UNC\srv\rec\` becomes `\\srv\rec\`).
pub fn strip_verbatim(s: &str) -> String {
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.to_string()
    }
}

/// Root of the volume containing `path` (`D:\`, or the mount folder if the volume is
/// mounted in a folder), according to `GetVolumePathNameW`. The path need not exist in full.
pub fn volume_root(path: &Path) -> Option<PathBuf> {
    let existing = nearest_existing(path).ok()?;
    let w = long_path(&existing).ok()?;
    let mut root = vec![0u16; 1024];
    // SAFETY: w is a NUL-terminated path alive for the call; root is a live 1024-element out-buffer.
    unsafe { GetVolumePathNameW(PCWSTR(w.as_ptr()), &mut root) }.ok()?;
    let end = root.iter().position(|&c| c == 0).unwrap_or(root.len());
    let s = strip_verbatim(&String::from_utf16_lossy(&root[..end]));
    (!s.is_empty()).then(|| PathBuf::from(s))
}

/// Adds the hidden attribute to an existing file or folder, keeping the others.
pub fn set_hidden(path: &Path) -> io::Result<()> {
    let w = long_path(path)?;
    // SAFETY: w is a NUL-terminated path alive for the call; the call only reads it and returns attributes.
    let attrs = unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: w is a NUL-terminated path alive for the call; the new attribute value is a plain u32 combining the read attributes with HIDDEN.
    unsafe { SetFileAttributesW(PCWSTR(w.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(attrs | FILE_ATTRIBUTE_HIDDEN.0)) }.map_err(to_io)
}

impl FsOps for WinFs {
    fn copy_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()> {
        // `CREATE_NEW` fails atomically if the destination exists; the modification date is kept
        // and the data is brought to the physical disk (`FlushFileBuffers`) before
        // returning, so nobody verifies a copy that is not yet written (review,
        // finding 2). Own copy in 8 MiB blocks instead of `CopyFileExW` (ADR-0018).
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
        // Without MOVEFILE_REPLACE_EXISTING: fails if the destination exists. Without
        // MOVEFILE_COPY_ALLOWED: across volumes it fails (ERROR_NOT_SAME_DEVICE) instead of
        // copying and deleting the original on its own.
        // SAFETY: s and d are NUL-terminated wide paths alive for the call; no REPLACE_EXISTING flag is passed, so an existing destination is not replaced.
        unsafe { MoveFileExW(PCWSTR(s.as_ptr()), PCWSTR(d.as_ptr()), MOVEFILE_WRITE_THROUGH) }.map_err(to_io)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        // A single regular file. Never a folder, never a link or reparse point
        // (deleting one could touch what it points to), never to the recycle bin or recursive.
        let meta = std::fs::symlink_metadata(path)?;
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if !meta.file_type().is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "solo se elimina un archivo regular (no carpetas ni enlaces)"));
        }
        let w = long_path(path)?;
        // SAFETY: w is a NUL-terminated wide path alive for the call; the call deletes one entry (never recursive); the entry was checked as a regular file just above, so this is not a race-free guarantee.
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
        let dir = if existing.is_dir() { existing } else { existing.parent().map(Path::to_path_buf).unwrap_or(existing) };
        let w = wide(dir.as_os_str());
        let mut free = 0u64;
        // SAFETY: w is a NUL-terminated path alive for the call; the free-bytes out-parameter is a live u64, the others are optional and left None.
        unsafe { GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut free), None, None) }.map_err(to_io)?;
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
        // Sequential read: the system reads ahead in large blocks.
        let mut f = std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_SEQUENTIAL_SCAN.0).open(path)?;
        let len = f.metadata()?.len();
        let mut buf = Vec::with_capacity(len.min(acervo_core::pipeline::READ_ONCE_MAX) as usize);
        f.read_to_end(&mut buf)?;
        Ok(buf)
    }

    fn file_identity(&self, path: &Path) -> io::Result<acervo_core::platform::FileIdentity> {
        identity_and_change_time(path).map(|(id, _)| id)
    }

    fn file_stamp(&self, path: &Path) -> io::Result<acervo_core::platform::FileStamp> {
        let base = acervo_core::scan::file_stamp(path)?;
        let (identity, change) = identity_and_change_time(path)?;
        Ok(acervo_core::platform::FileStamp { identity: Some(identity), change_time: Some(change), ..base })
    }

    fn device_key(&self, path: &Path) -> Option<String> {
        device_key(path)
    }

    fn is_rotational(&self, path: &Path) -> Option<bool> {
        is_rotational(path)
    }
}
