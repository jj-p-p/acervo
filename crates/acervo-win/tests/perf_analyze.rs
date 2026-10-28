//! Medición del análisis completo (`pipeline::analyze`) con WIC y Win32 reales, en disco y
//! no en la caché del sistema. No es una prueba de corrección; se ejecuta a mano:
//!
//! ```text
//! $env:ACERVO_PERF_DIRS = "E:\;G:\"   # opcional: discos donde crear carpetas temporales
//! cargo test -p acervo-win --release --test perf_analyze -- --ignored --nocapture
//! ```
//!
//! En cada base de `ACERVO_PERF_DIRS` (por defecto, solo la carpeta temporal del sistema) se
//! crea una carpeta nueva `acervo-perf-tmp-<aleatorio>`, se llena con JPEG generados, se
//! sacan de la caché del sistema y se analiza. Al final se elimina exactamente esa carpeta:
//! nunca se lee ni se toca nada más de esos discos.

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use acervo_core::model::{Cancel, LibraryIndex, RgbImage, SourceFile};
use acervo_core::pipeline::{analyze, AnalyzeContext};
use acervo_win::{wic, WinFs, WinPlatform};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GENERIC_WRITE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, WriteFile, FILE_FLAG_NO_BUFFERING, FILE_FLAG_WRITE_THROUGH, FILE_SHARE_READ,
    OPEN_EXISTING,
};

const PREFIX: &str = "acervo-perf-tmp-";

/// Imagen de prueba con detalle (para que el JPEG pese como una foto real).
fn base_jpeg(dir: &Path) -> Vec<u8> {
    let (w, h) = (4000u32, 3000u32);
    let mut data = Vec::with_capacity((w * h * 3) as usize);
    let mut s = 0x2545_f491_u32;
    for y in 0..h {
        for x in 0..w {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            let n = (s & 0x1f) as u8;
            data.extend_from_slice(&[(x / 16) as u8 ^ n, (y / 12) as u8 ^ n, ((x + y) / 20) as u8]);
        }
    }
    let p = dir.join("base.jpg");
    wic::encode_jpeg(&RgbImage { width: w, height: h, data }, &p, 92).unwrap();
    std::fs::read(&p).unwrap()
}

/// Reescribe el archivo con E/S sin caché: el sistema descarta las páginas que tenía en
/// memoria, así la lectura siguiente va al disco de verdad. El contenido no cambia.
fn purge_from_cache(path: &Path) {
    let bytes = std::fs::read(path).unwrap();
    let aligned_len = bytes.len() / 4096 * 4096;
    if aligned_len == 0 {
        return;
    }
    let mut raw = vec![0u8; aligned_len + 4096];
    let off = raw.as_ptr().align_offset(4096);
    raw[off..off + aligned_len].copy_from_slice(&bytes[..aligned_len]);
    let w: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        let h = CreateFileW(
            PCWSTR(w.as_ptr()),
            GENERIC_WRITE.0,
            FILE_SHARE_READ,
            None,
            OPEN_EXISTING,
            FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH,
            None,
        )
        .unwrap();
        let mut written = 0u32;
        WriteFile(h, Some(&raw[off..off + aligned_len]), Some(&mut written), None).unwrap();
        let _ = CloseHandle(h);
        assert_eq!(written as usize, aligned_len);
    }
}

fn bases() -> Vec<PathBuf> {
    match std::env::var("ACERVO_PERF_DIRS") {
        Ok(v) if !v.trim().is_empty() => v.split(';').filter(|s| !s.is_empty()).map(PathBuf::from).collect(),
        _ => vec![std::env::temp_dir()],
    }
}

fn per_disk() -> usize {
    std::env::var("ACERVO_PERF_FILES").ok().and_then(|v| v.parse().ok()).unwrap_or(80)
}

/// Borra la carpeta creada por esta medición, y solo esa.
fn remove_own(dir: &Path) {
    let name = dir.file_name().unwrap().to_string_lossy();
    assert!(name.starts_with(PREFIX), "negarse a borrar {dir:?}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "medición manual de rendimiento"]
fn analyze_throughput() {
    let work = tempfile::tempdir().unwrap();
    let base = base_jpeg(work.path());
    let n = per_disk();
    let mut created = Vec::new();
    let mut files = Vec::new();
    let mut bytes = 0u64;
    for b in bases() {
        let dir = b.join(format!("{PREFIX}{:08x}", std::process::id() ^ (Instant::now().elapsed().as_nanos() as u32)));
        std::fs::create_dir(&dir).unwrap();
        created.push(dir.clone());
        for i in 0..n {
            let p = dir.join(format!("DSC{i:05}.JPG"));
            // Bytes finales distintos tras el EOI: contenido único, misma imagen.
            let mut data = base.clone();
            data.extend_from_slice(format!("acervo-perf-{i}-{}", dir.display()).as_bytes());
            std::fs::write(&p, &data).unwrap();
            bytes += data.len() as u64;
            files.push(SourceFile {
                path: p,
                size: data.len() as u64,
                mtime: Some(1_600_000_000),
                ext: "jpg".into(),
                class: acervo_core::scan::classify("jpg"),
            });
        }
    }
    for f in &files {
        purge_from_cache(&f.path);
    }
    let thumbs = work.path().join("thumbs");
    let lib = LibraryIndex::default();
    let ctx = AnalyzeContext {
        platform: &WinPlatform,
        fs: &WinFs,
        library: &lib,
        library_root: Path::new("Z:\\no-existe"),
        thumbs_dir: &thumbs,
        threads: 0,
        max_in_flight: 0,
        cache: None,
    };
    let t = Instant::now();
    let a = analyze(files.clone(), &ctx, &|_| {}, &Cancel::new(false));
    let secs = t.elapsed().as_secs_f64();
    for d in &created {
        remove_own(d);
    }
    assert_eq!(a.analyzed.len(), files.len(), "{:?}", a.errors);
    eprintln!(
        "{} archivos, {:.0} MB en {:?}: {:.1} archivos/s, {:.1} MB/s",
        files.len(),
        bytes as f64 / 1e6,
        bases(),
        files.len() as f64 / secs,
        bytes as f64 / 1e6 / secs
    );
}
