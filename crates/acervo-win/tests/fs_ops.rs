//! Safe file operations on the real system. Everything happens in temporary folders.

use std::io::ErrorKind;
use std::path::Path;
use std::time::{Duration, SystemTime};

use acervo_core::platform::FsOps;
use acervo_win::WinFs;

fn write(p: &Path, data: &[u8]) {
    std::fs::write(p, data).unwrap();
}

#[test]
fn copy_fails_if_destination_exists_and_leaves_it_intact() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("a.jpg");
    let dst = dir.path().join("b.jpg");
    write(&src, b"nuevo");
    write(&dst, b"existente");
    let err = WinFs.copy_no_replace(&src, &dst).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::AlreadyExists, "{err}");
    assert_eq!(std::fs::read(&dst).unwrap(), b"existente");
    assert_eq!(std::fs::read(&src).unwrap(), b"nuevo");
}

#[test]
fn copy_preserves_content_and_modification_time() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("a.arw");
    let dst = dir.path().join("copia.arw");
    let data: Vec<u8> = (0..300_000u32).map(|i| (i % 253) as u8).collect();
    write(&src, &data);
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_552_416_127);
    std::fs::File::options()
        .write(true)
        .open(&src)
        .unwrap()
        .set_modified(old)
        .unwrap();
    WinFs.copy_no_replace(&src, &dst).unwrap();
    assert_eq!(std::fs::read(&dst).unwrap(), data);
    assert_eq!(std::fs::metadata(&dst).unwrap().modified().unwrap(), old);
}

#[test]
fn rename_fails_if_destination_exists_and_moves_otherwise() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("00001.MTS");
    let dst = dir.path().join("2019-03-12 18.42.07.mts");
    write(&src, b"video");
    write(&dst, b"otro video");
    let err = WinFs.rename_no_replace(&src, &dst).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::AlreadyExists, "{err}");
    assert_eq!(std::fs::read(&dst).unwrap(), b"otro video");
    assert!(src.exists());

    let free = dir.path().join("libre.mts");
    WinFs.rename_no_replace(&src, &free).unwrap();
    assert!(!src.exists());
    assert_eq!(std::fs::read(&free).unwrap(), b"video");
}

#[test]
fn works_with_paths_longer_than_max_path() {
    let dir = tempfile::tempdir().unwrap();
    let mut deep = dir.path().to_path_buf();
    while deep.as_os_str().len() < 300 {
        deep.push("carpeta con un nombre bastante largo");
    }
    WinFs.create_dir_all(&deep).unwrap();
    let src = dir.path().join("foto.jpg");
    write(&src, b"contenido");
    let dst = deep.join("2019-03-12 18.42.07.jpg");
    assert!(dst.as_os_str().len() > 260);
    WinFs.copy_no_replace(&src, &dst).unwrap();
    assert!(WinFs.exists(&dst));
    assert!(WinFs.files_equal(&src, &dst).unwrap());
    assert_eq!(
        WinFs.copy_no_replace(&src, &dst).unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    let moved = deep.join("movida.jpg");
    WinFs.rename_no_replace(&dst, &moved).unwrap();
    assert_eq!(
        WinFs.hash_file(&moved).unwrap(),
        WinFs.hash_file(&src).unwrap()
    );
    WinFs.remove_file(&moved).unwrap();
    assert!(!WinFs.exists(&moved));
}

#[test]
fn remove_file_refuses_directories_and_deletes_only_one_file() {
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    write(&sub.join("dentro.jpg"), b"x");
    let err = WinFs.remove_file(&sub).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidInput, "{err}");
    assert!(sub.join("dentro.jpg").exists());

    let a = dir.path().join("a.acervo-parcial");
    let b = dir.path().join("b.jpg");
    write(&a, b"parcial");
    write(&b, b"vecino");
    WinFs.remove_file(&a).unwrap();
    assert!(!a.exists());
    assert!(b.exists());
    assert_eq!(
        WinFs.remove_file(&a).unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

#[test]
fn remove_file_refuses_symbolic_links() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("original.jpg");
    write(&target, b"original");
    let link = dir.path().join("enlace.jpg");
    // Creating symbolic links requires developer mode or privileges; without them
    // the safeguard cannot be exercised here and is covered in the manual verification.
    if std::os::windows::fs::symlink_file(&target, &link).is_err() {
        eprintln!("sin permiso para crear enlaces simbólicos: se omite esta comprobación");
        return;
    }
    assert_eq!(
        WinFs.remove_file(&link).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    assert!(link.exists() && target.exists());
}

#[test]
fn volume_and_free_space() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a");
    let not_yet = dir.path().join("no/existe/aun.jpg");
    std::fs::create_dir(&a).unwrap();
    assert!(WinFs.same_volume(&a, &not_yet).unwrap());
    assert!(WinFs
        .same_volume(dir.path(), &std::env::temp_dir())
        .unwrap());
    assert!(WinFs.free_space(&not_yet).unwrap() > 0);
    // A different volume, if one exists on this machine (drive of another letter).
    let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    for letter in b'D'..=b'Z' {
        let root = format!("{}:\\", letter as char);
        let drive = format!("{}:", letter as char);
        if drive.eq_ignore_ascii_case(&system) || !Path::new(&root).exists() {
            continue;
        }
        if std::path::absolute(dir.path())
            .unwrap()
            .to_string_lossy()
            .to_uppercase()
            .starts_with(&drive.to_uppercase())
        {
            continue;
        }
        assert!(
            !WinFs.same_volume(dir.path(), Path::new(&root)).unwrap(),
            "{root}"
        );
        break;
    }
}

/// Sets or removes on `path` a reparse point with a custom tag (not Microsoft's,
/// with GUID). Unlike a symbolic link, it requires no privileges, and it is enough to
/// exercise the `remove_file` safeguard against reparse points.
fn set_custom_reparse_point(path: &Path, set: bool) {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{CloseHandle, GENERIC_WRITE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        OPEN_EXISTING,
    };
    use windows::Win32::System::Ioctl::{FSCTL_DELETE_REPARSE_POINT, FSCTL_SET_REPARSE_POINT};
    use windows::Win32::System::IO::DeviceIoControl;

    const TAG: u32 = 0x0000_7A11; // without the Microsoft bit: requires GUID
    const GUID: [u8; 16] = *b"AcervoPruebaRP01";
    let payload: &[u8] = if set { b"datos de prueba" } else { b"" };
    // REPARSE_GUID_DATA_BUFFER: tag, data length, reserved, GUID, data.
    let mut buf = Vec::new();
    buf.extend_from_slice(&TAG.to_le_bytes());
    buf.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&GUID);
    buf.extend_from_slice(payload);
    unsafe {
        let h = CreateFileW(
            &HSTRING::from(path.as_os_str()),
            GENERIC_WRITE.0,
            FILE_SHARE_READ,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
        .unwrap();
        let code = if set {
            FSCTL_SET_REPARSE_POINT
        } else {
            FSCTL_DELETE_REPARSE_POINT
        };
        let r = DeviceIoControl(
            h,
            code,
            Some(buf.as_ptr() as *const _),
            buf.len() as u32,
            None,
            0,
            None,
            None,
        );
        let _ = CloseHandle(h);
        r.unwrap();
    }
}

#[test]
fn remove_file_refuses_reparse_points() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("con-reparacion.jpg");
    write(&p, b"contenido");
    set_custom_reparse_point(&p, true);
    use std::os::windows::fs::MetadataExt;
    assert_ne!(
        std::fs::symlink_metadata(&p).unwrap().file_attributes() & 0x400,
        0
    );
    let err = WinFs.remove_file(&p).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidInput, "{err}");
    assert!(WinFs.exists(&p));
    // Cleanup: the reparse point is removed and the file becomes normal again.
    set_custom_reparse_point(&p, false);
    WinFs.remove_file(&p).unwrap();
}

#[test]
fn copy_of_a_read_only_source_can_be_flushed_and_checked_without_cache() {
    // Cameras mark protected photos as read-only. The own copy (ADR-0018)
    // does not inherit that attribute, so it can be brought to disk; the uncached reread sees the
    // same content and the comparison detects any difference from the original.
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("DSC00001.ARW");
    let data: Vec<u8> = (0..9_000_001u32).map(|i| (i % 251) as u8).collect();
    write(&src, &data);
    let mut perm = std::fs::metadata(&src).unwrap().permissions();
    perm.set_readonly(true);
    std::fs::set_permissions(&src, perm.clone()).unwrap();
    let dst = dir.path().join("copia.arw.acervo-parcial");
    WinFs.copy_no_replace_unflushed(&src, &dst).unwrap();
    WinFs.flush_file(&dst).unwrap();
    let c = WinFs.check_copy(&dst, &src).unwrap();
    assert!(c.equal);
    assert_eq!(c.hash, acervo_core::hash::hash_bytes(&data));
    assert_eq!(c.hash, WinFs.hash_file_uncached(&dst).unwrap());
    let other = dir.path().join("otro.arw");
    let mut changed = data.clone();
    changed[4_500_000] ^= 1;
    write(&other, &changed);
    assert!(!WinFs.check_copy(&dst, &other).unwrap().equal);
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(false);
    std::fs::set_permissions(&src, perm).unwrap();
}

#[test]
fn file_identity_is_shared_by_hard_links_and_differs_between_files() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.jpg");
    let link = dir.path().join("alias.jpg");
    let other = dir.path().join("b.jpg");
    write(&a, b"uno");
    write(&other, b"uno");
    std::fs::hard_link(&a, &link).unwrap();
    let id = |p: &Path| WinFs.file_identity(p).unwrap();
    assert_eq!(id(&a), id(&link), "un enlace duro es el mismo archivo");
    assert_ne!(id(&a), id(&other), "dos archivos iguales no son el mismo archivo");
}

#[test]
fn change_time_moves_when_an_edit_restores_the_modification_date() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.jpg");
    write(&p, b"original");
    let before = WinFs.file_stamp(&p).unwrap();
    let date = std::fs::metadata(&p).unwrap().modified().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    // Same size, same modification date: only the change time can tell.
    write(&p, b"EDITADO!");
    std::fs::File::options().write(true).open(&p).unwrap().set_modified(date).unwrap();
    let after = WinFs.file_stamp(&p).unwrap();
    assert_eq!((before.size, before.mtime), (after.size, after.mtime));
    assert_ne!(before.change_time, after.change_time, "el cambio de estado lo delata");
    assert_eq!(before.identity, after.identity);
    assert!(before.change_time.is_some() && before.identity.is_some());
}
