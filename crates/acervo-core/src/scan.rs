//! Escaneo de las carpetas de origen (docs/01-arquitectura.md, paso 1).
//!
//! Recorre en profundidad sin seguir enlaces simbólicos ni uniones (en Windows
//! `FileType::is_symlink` es verdadero para todo punto de reanálisis "sustituto de nombre":
//! enlaces simbólicos y uniones). Los demás puntos de reanálisis, como los archivos de
//! OneDrive disponibles en local, sí se recorren; los que solo existen en la nube se
//! informan como error en vez de leerse, porque leerlos dispararía la descarga.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::model::{Cancel, CompanionKind, FileClass, MediaKind, Progress, SourceFile};

#[derive(Clone, Debug, Default)]
pub struct ScanOptions {
    /// Carpetas que no se recorren (además de las excluidas por nombre).
    pub exclude_dirs: Vec<PathBuf>,
    /// La biblioteca de destino nunca se escanea como origen.
    pub library_root: Option<PathBuf>,
}

#[derive(Clone, Debug, Default)]
pub struct ScanResult {
    /// Archivos encontrados, ordenados por ruta.
    pub files: Vec<SourceFile>,
    pub errors: Vec<(PathBuf, String)>,
}

pub const IMAGE_EXTS: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "gif", "bmp", "dib", "tif", "tiff", "webp", "heic", "heif",
    "hif", "avif", "jxl",
];

pub const RAW_EXTS: &[&str] = &[
    "arw", "srf", "sr2", "cr2", "cr3", "crw", "nef", "nrw", "dng", "orf", "rw2", "raf", "pef", "srw",
    "x3f", "3fr", "iiq", "mrw", "mos", "erf", "kdc", "dcr", "rwl", "mef", "raw", "gpr",
];

pub const VIDEO_EXTS: &[&str] = &[
    "mp4", "m4v", "mov", "qt", "mts", "m2ts", "m2t", "avi", "mkv", "wmv", "asf", "3gp", "3g2", "mpg",
    "mpeg", "mpe", "webm", "flv", "mod", "tod",
];

/// Clasificación por extensión (sin punto, cualquier caja).
pub fn classify(ext: &str) -> FileClass {
    let e = ext.to_ascii_lowercase();
    let e = e.as_str();
    if IMAGE_EXTS.contains(&e) {
        FileClass::Media(MediaKind::Image)
    } else if RAW_EXTS.contains(&e) {
        FileClass::Media(MediaKind::Raw)
    } else if VIDEO_EXTS.contains(&e) {
        FileClass::Media(MediaKind::Video)
    } else {
        match e {
            "xml" => FileClass::Companion(CompanionKind::SonyXml),
            "thm" => FileClass::Companion(CompanionKind::Thm),
            "aae" => FileClass::Companion(CompanionKind::Aae),
            "xmp" => FileClass::Companion(CompanionKind::Xmp),
            "srt" => FileClass::Companion(CompanionKind::Srt),
            _ => FileClass::Other,
        }
    }
}

/// Nombres de carpeta que nunca se recorren, estén donde estén (sin distinguir mayúsculas).
const EXCLUDED_NAMES: &[&str] = &[
    "$recycle.bin",
    "system volume information",
    ".acervo",
    "appdata",
    "node_modules",
    ".git",
    // Preparación de "Eliminar clones" (y su nombre anterior): lo que hay ahí ya se decidió
    // eliminar y no debe volver a entrar a la biblioteca (revisión, hallazgo 10).
    "acervo - clones por eliminar",
    "acervo - para liberar",
];

/// Carpetas del sistema: se saltan solo en la raíz de un disco (`C:\Windows`). Más abajo son
/// carpetas del usuario, como un respaldo de fondos de pantalla en `...\Fondos\windows`.
const SYSTEM_ROOT_NAMES: &[&str] = &["windows", "programdata"];

/// `true` si la carpeta `dir` no se recorre por su nombre.
fn excluded_dir(dir: &Path) -> bool {
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else { return false };
    let n = name.to_lowercase();
    if EXCLUDED_NAMES.contains(&n.as_str()) {
        return true;
    }
    let at_volume_root = dir.parent().is_some_and(|p| p.parent().is_none());
    at_volume_root && (SYSTEM_ROOT_NAMES.contains(&n.as_str()) || n.starts_with("program files"))
}

/// Clave de comparación de rutas: absoluta, separador `\`, minúsculas, sin separador final.
pub fn path_key(p: &Path) -> String {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut s = abs.to_string_lossy().replace('/', "\\").to_lowercase();
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s
}

/// `true` si `path` es `dir` o está debajo de `dir` (por componentes, sin distinguir
/// mayúsculas).
pub fn is_under(path: &Path, dir: &Path) -> bool {
    let p = path_key(path);
    let d = path_key(dir);
    p == d || (p.starts_with(&d) && (d.ends_with('\\') || p[d.len()..].starts_with('\\')))
}

#[cfg(windows)]
fn attributes(meta: &std::fs::Metadata) -> u32 {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes()
}

#[cfg(not(windows))]
fn attributes(_meta: &std::fs::Metadata) -> u32 {
    0
}

const ATTR_HIDDEN: u32 = 0x2;
const ATTR_SYSTEM: u32 = 0x4;
const ATTR_RECALL_ON_OPEN: u32 = 0x4_0000;
const ATTR_RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;

fn mtime_unix(meta: &std::fs::Metadata) -> Option<i64> {
    let t = meta.modified().ok()?;
    match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => Some(d.as_secs() as i64),
        Err(e) => Some(-(e.duration().as_secs() as i64)),
    }
}

/// Tamaño y fecha de modificación de un archivo regular, sin leer su contenido y con la misma
/// fecha (segundos Unix) que guarda el escaneo. No sigue enlaces: un enlace o una carpeta es
/// un error (ADR-0019).
pub fn file_stamp(path: &Path) -> std::io::Result<crate::platform::FileStamp> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "no es un archivo regular"));
    }
    Ok(crate::platform::FileStamp { size: meta.len(), mtime: mtime_unix(&meta) })
}

/// Recorre las raíces. Raíces superpuestas no duplican archivos. Las raíces mismas no se
/// descartan por oculto ni por nombre (el usuario las eligió), pero sí si están debajo de la
/// biblioteca o de una carpeta excluida.
pub fn scan(roots: &[PathBuf], opts: &ScanOptions, progress: &dyn Fn(Progress), cancel: &Cancel) -> ScanResult {
    let mut result = ScanResult::default();
    let mut seen_files: HashSet<String> = HashSet::new();
    let mut seen_dirs: HashSet<String> = HashSet::new();
    let mut excluded: Vec<PathBuf> = opts.exclude_dirs.clone();
    if let Some(lib) = &opts.library_root {
        excluded.push(lib.clone());
    }

    let mut stack: Vec<(PathBuf, bool)> = roots.iter().rev().map(|r| (r.clone(), true)).collect();
    let mut count: u64 = 0;
    while let Some((dir, is_root)) = stack.pop() {
        if !cancel.wait_if_paused() {
            break;
        }
        if excluded.iter().any(|e| is_under(&dir, e)) {
            continue;
        }
        if !seen_dirs.insert(path_key(&dir)) {
            continue;
        }
        if is_root {
            match std::fs::symlink_metadata(&dir) {
                Ok(m) if m.is_dir() => {}
                Ok(_) => {
                    result.errors.push((dir.clone(), "no es una carpeta".into()));
                    continue;
                }
                Err(e) => {
                    result.errors.push((dir.clone(), e.to_string()));
                    continue;
                }
            }
        } else if excluded_dir(&dir) {
            continue;
        }
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) => {
                result.errors.push((dir.clone(), e.to_string()));
                continue;
            }
        };
        let mut subdirs = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    result.errors.push((dir.clone(), e.to_string()));
                    continue;
                }
            };
            let path = entry.path();
            let meta = match std::fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(e) => {
                    result.errors.push((path, e.to_string()));
                    continue;
                }
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            // Un nombre que no es Unicode válido no se puede guardar en el diario ni en la base
            // sin perder información: se informa y no se importa (revisión, hallazgo 9).
            if path.to_str().is_none() {
                result.errors.push((
                    path,
                    "el nombre tiene caracteres no válidos; renómbralo para poder importarlo".into(),
                ));
                continue;
            }
            let attrs = attributes(&meta);
            if attrs & (ATTR_HIDDEN | ATTR_SYSTEM) != 0 {
                continue;
            }
            if meta.is_dir() {
                subdirs.push(path);
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            if attrs & (ATTR_RECALL_ON_DATA_ACCESS | ATTR_RECALL_ON_OPEN) != 0 {
                result.errors.push((path, "solo está en la nube; descárgalo primero".into()));
                continue;
            }
            if !seen_files.insert(path_key(&path)) {
                continue;
            }
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .unwrap_or_default();
            let class = classify(&ext);
            result.files.push(SourceFile { path, size: meta.len(), mtime: mtime_unix(&meta), ext, class });
            count += 1;
            if count.is_multiple_of(500) {
                progress(Progress {
                    stage: "scan",
                    done: count,
                    total: 0,
                    detail: Some(dir.to_string_lossy().into_owned()),
                    ..Default::default()
                });
            }
        }
        subdirs.sort();
        for d in subdirs.into_iter().rev() {
            stack.push((d, false));
        }
    }
    result.files.sort_by(|a, b| a.path.cmp(&b.path));
    progress(Progress { stage: "scan", done: count, total: count, ..Default::default() });
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn touch(p: &Path) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b"x").unwrap();
    }

    fn names(r: &ScanResult, root: &Path) -> Vec<String> {
        r.files
            .iter()
            .map(|f| f.path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"))
            .collect()
    }

    fn run(roots: &[PathBuf], opts: &ScanOptions) -> ScanResult {
        scan(roots, opts, &|_| {}, &Cancel::new(false))
    }

    #[test]
    fn classifies_by_extension_case_insensitive() {
        assert_eq!(classify("ARW"), FileClass::Media(MediaKind::Raw));
        assert_eq!(classify("jpg"), FileClass::Media(MediaKind::Image));
        assert_eq!(classify("HEIC"), FileClass::Media(MediaKind::Image));
        assert_eq!(classify("MTS"), FileClass::Media(MediaKind::Video));
        assert_eq!(classify("mov"), FileClass::Media(MediaKind::Video));
        assert_eq!(classify("XML"), FileClass::Companion(CompanionKind::SonyXml));
        assert_eq!(classify("thm"), FileClass::Companion(CompanionKind::Thm));
        assert_eq!(classify("AAE"), FileClass::Companion(CompanionKind::Aae));
        assert_eq!(classify("xmp"), FileClass::Companion(CompanionKind::Xmp));
        assert_eq!(classify("srt"), FileClass::Companion(CompanionKind::Srt));
        assert_eq!(classify("txt"), FileClass::Other);
        assert_eq!(classify(""), FileClass::Other);
    }

    #[test]
    fn walks_tree_and_skips_excluded_names() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        touch(&r.join("a/1.jpg"));
        touch(&r.join("a/b/2.ARW"));
        touch(&r.join("node_modules/x.png"));
        touch(&r.join("AppData/y.png"));
        touch(&r.join(".acervo/z.jpg"));
        touch(&r.join("$RECYCLE.BIN/v.jpg"));
        touch(&r.join("c/notes.txt"));
        // Debajo de una carpeta del usuario, "windows" es una carpeta más.
        touch(&r.join("Fondos/windows/w.png"));
        let res = run(&[r.to_path_buf()], &ScanOptions::default());
        assert_eq!(names(&res, r), vec!["Fondos/windows/w.png", "a/1.jpg", "a/b/2.ARW", "c/notes.txt"]);
        assert_eq!(res.files[2].ext, "arw");
        assert_eq!(res.files[2].class, FileClass::Media(MediaKind::Raw));
        assert_eq!(res.files[3].class, FileClass::Other);
        assert!(res.files[1].mtime.is_some());
        assert_eq!(res.files[1].size, 1);
    }

    #[test]
    fn system_folders_are_skipped_only_at_a_volume_root() {
        for p in [r"C:\Windows", r"D:\Program Files", r"D:\Program Files (x86)", r"E:\ProgramData", r"E:\x\AppData"] {
            assert!(excluded_dir(Path::new(p)), "{p}");
        }
        for p in [r"E:\RESP\Fondos\windows", r"E:\Respaldo\Program Files", r"E:\a\programdata", r"E:\Fotos"] {
            assert!(!excluded_dir(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn skips_library_and_explicit_exclusions() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        touch(&r.join("lib/2019/03/a.jpg"));
        touch(&r.join("skip/b.jpg"));
        touch(&r.join("skipped-not/c.jpg"));
        touch(&r.join("keep/d.jpg"));
        let opts = ScanOptions { exclude_dirs: vec![r.join("SKIP")], library_root: Some(r.join("lib")) };
        let res = run(&[r.to_path_buf()], &opts);
        assert_eq!(names(&res, r), vec!["keep/d.jpg", "skipped-not/c.jpg"]);
    }

    #[test]
    fn overlapping_roots_do_not_duplicate() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        touch(&r.join("a/1.jpg"));
        touch(&r.join("a/b/2.jpg"));
        let res = run(&[r.to_path_buf(), r.join("a"), r.join("a/b")], &ScanOptions::default());
        assert_eq!(names(&res, r), vec!["a/1.jpg", "a/b/2.jpg"]);
    }

    #[test]
    fn missing_root_is_an_error_not_a_panic() {
        let t = tempfile::tempdir().unwrap();
        let res = run(&[t.path().join("nope")], &ScanOptions::default());
        assert!(res.files.is_empty());
        assert_eq!(res.errors.len(), 1);
    }

    #[test]
    fn cancel_stops_early() {
        let t = tempfile::tempdir().unwrap();
        touch(&t.path().join("a/1.jpg"));
        let res = scan(&[t.path().to_path_buf()], &ScanOptions::default(), &|_| {}, &Cancel::new(true));
        assert!(res.files.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn skips_hidden_files_and_dirs() {
        use std::process::Command;
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        touch(&r.join("h/1.jpg"));
        touch(&r.join("v/2.jpg"));
        touch(&r.join("v/3.jpg"));
        assert!(Command::new("attrib").arg("+h").arg(r.join("h")).status().unwrap().success());
        assert!(Command::new("attrib").arg("+h").arg(r.join("v").join("3.jpg")).status().unwrap().success());
        let res = run(&[r.to_path_buf()], &ScanOptions::default());
        assert_eq!(names(&res, r), vec!["v/2.jpg"]);
    }

    #[cfg(windows)]
    #[test]
    fn does_not_follow_junctions() {
        use std::process::Command;
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        touch(&r.join("real/1.jpg"));
        fs::create_dir_all(r.join("src")).unwrap();
        let st = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(r.join("src").join("junction"))
            .arg(r.join("real"))
            .output()
            .unwrap();
        assert!(st.status.success(), "{}", String::from_utf8_lossy(&st.stderr));
        assert!(r.join("src/junction/1.jpg").exists());
        let res = run(&[r.join("src")], &ScanOptions::default());
        assert!(res.files.is_empty(), "siguió la unión: {:?}", res.files);
    }

    #[test]
    fn is_under_respects_component_boundaries() {
        assert!(is_under(Path::new("C:\\Fotos\\a\\b.jpg"), Path::new("c:\\fotos")));
        assert!(is_under(Path::new("C:\\Fotos"), Path::new("C:\\Fotos\\")));
        assert!(!is_under(Path::new("C:\\Fotos2\\b.jpg"), Path::new("C:\\Fotos")));
    }

    #[test]
    fn skips_the_clone_staging_folders() {
        // Revisión, hallazgo 10: lo preparado para eliminar no vuelve a entrar.
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        touch(&r.join("Acervo - clones por eliminar/7/duplicados/Fotos/a.jpg"));
        touch(&r.join("ACERVO - PARA LIBERAR/1/b.jpg"));
        touch(&r.join("Fotos/c.jpg"));
        let res = run(&[r.to_path_buf()], &ScanOptions::default());
        assert_eq!(names(&res, r), vec!["Fotos/c.jpg"]);
    }

    #[cfg(windows)]
    #[test]
    fn names_that_are_not_valid_unicode_are_reported_and_not_imported() {
        // Revisión, hallazgo 9: un surrogate suelto en el nombre (NTFS lo permite).
        use std::os::windows::ffi::OsStringExt;
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        let mut units: Vec<u16> = "foto".encode_utf16().collect();
        units.push(0xD800);
        units.extend(".jpg".encode_utf16());
        let bad = r.join(std::ffi::OsString::from_wide(&units));
        fs::write(&bad, b"x").unwrap();
        let mut dunits: Vec<u16> = "carpeta".encode_utf16().collect();
        dunits.push(0xDC00);
        let bad_dir = r.join(std::ffi::OsString::from_wide(&dunits));
        touch(&bad_dir.join("dentro.jpg"));
        touch(&r.join("buena.jpg"));
        let res = run(&[r.to_path_buf()], &ScanOptions::default());
        assert_eq!(names(&res, r), vec!["buena.jpg"]);
        assert_eq!(res.errors.len(), 2, "{:?}", res.errors);
        assert!(res.errors.iter().all(|(_, e)| e.contains("caracteres no válidos")));
        assert!(bad.exists(), "el escaneo no toca nada");
    }
}
