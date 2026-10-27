//! Operaciones de archivo seguras sobre el sistema real. Todo ocurre en carpetas temporales.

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
    // Crear enlaces simbólicos requiere el modo de desarrollador o privilegios; sin ellos
    // la salvaguarda no se puede ejercitar aquí y se cubre en la verificación manual.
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
    // Un volumen distinto, si existe en esta máquina (unidad de otra letra).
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
