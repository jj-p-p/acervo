//! Raíz de volumen y atributo oculto (los usa la integración: Eliminar clones y `.acervo`).

use std::os::windows::fs::MetadataExt;

use acervo_win::fs::strip_verbatim;
use acervo_win::{set_hidden, volume_root};

const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;

#[test]
fn volume_root_of_a_temp_path_is_its_drive_even_if_the_leaf_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("no").join("existe.jpg");
    let root = volume_root(&missing).expect("raíz");
    let drive = dir.path().to_string_lossy()[..3].to_uppercase();
    assert_eq!(root.to_string_lossy().to_uppercase(), drive, "{root:?}");
}

#[test]
fn strip_verbatim_handles_drive_and_unc() {
    assert_eq!(strip_verbatim(r"\\?\C:\"), r"C:\");
    assert_eq!(strip_verbatim(r"\\?\UNC\srv\rec\"), r"\\srv\rec\");
    assert_eq!(strip_verbatim(r"D:\"), r"D:\");
}

#[test]
fn set_hidden_adds_the_attribute_and_keeps_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let meta = dir.path().join(".acervo");
    std::fs::create_dir(&meta).unwrap();
    std::fs::write(meta.join("x"), b"1").unwrap();
    set_hidden(&meta).unwrap();
    let attrs = std::fs::metadata(&meta).unwrap().file_attributes();
    assert_ne!(attrs & FILE_ATTRIBUTE_HIDDEN, 0);
    assert!(meta.is_dir());
    assert_eq!(std::fs::read(meta.join("x")).unwrap(), b"1");
    assert!(set_hidden(&dir.path().join("falta")).is_err());
}
