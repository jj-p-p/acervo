//! Resultados esperados del escenario 1, `FsOps` con fallas inyectadas e invariantes.

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use acervo_core::hash::hash_file;
use acervo_core::model::*;
use acervo_core::platform::{FsOps, StdFs};

use super::{library_files, sources_snapshot, World};

/// Biblioteca esperada del escenario 1 sin las familias B y C1: destino → origen.
pub fn expected_common() -> Vec<(&'static str, &'static str)> {
    vec![
        ("2016/07/2016-07-02 10.11.12.mts", "D1/PRIVATE/AVCHD/BDMV/STREAM/00001.MTS"),
        ("2016/07/2016-07-02 15.00.00.mp4", "D1/PRIVATE/M4ROOT/CLIP/C0001.MP4"),
        ("2016/07/2016-07-02 15.00.00.xml", "D1/PRIVATE/M4ROOT/CLIP/C0001M01.XML"),
        ("2017/08/2017-08-03 11.12.13.mts", "D2/tarjeta2/PRIVATE/AVCHD/BDMV/STREAM/00001.MTS"),
        ("2018/02/2018-02-02 09.00.00.arw", "D2/tarjetas/C2/_DSC0003.ARW"),
        ("2018/03/2018-03-03 09.00.00.arw", "D2/tarjetas/C3/_DSC0003.ARW"),
        ("2018/04/2018-04-04 09.00.00.arw", "D2/tarjetas/C4/_DSC0003.ARW"),
        // La copia conservada de A es la de ruta más corta (ADR-0004).
        ("2019/03/2019-03-12 18.42.07.jpg", "D3/varios/copia (2).jpg"),
        ("2020/06/2020-06-01 12.00.00.jpg", "D1/DCIM/100MSDCF/_DSC0100.JPG"),
        ("2020/06/2020-06-01 12.00.00_2.jpg", "D1/DCIM/100MSDCF/_DSC0101.JPG"),
        ("2020/06/2020-06-01 12.00.00_3.jpg", "D1/DCIM/100MSDCF/_DSC0102.JPG"),
        ("2022/02/2022-02-02 09.00.00.jpg", "D2/tarjetas/C2/_DSC0003.JPG"),
        ("2022/12/2022-12-24 20.00.00.jpg", "D3/iphone/IMG_1234.JPG"),
        ("2022/12/2022-12-24 20.00.00.mov", "D3/iphone/IMG_1234.MOV"),
        ("Capturas/2021/07/2021-07-01 10.00.00.png", "D3/Screenshots/Screenshot_20210701-100000.png"),
        ("Sin fecha/dibujo.png", "D3/varios/dibujo.png"),
    ]
}

pub const B_RAW: &str = "D1/DCIM/100MSDCF/_DSC0003.ARW";
pub const B_JPG: &str = "D1/DCIM/100MSDCF/_DSC0003.JPG";
pub const B_EXP1: &str = "D2/lightroom/_DSC0003-Edit-2.jpg";
pub const B_EXP2: &str = "D2/lightroom/_DSC0003-Edit.jpg";
pub const B_RES: &str = "D3/WhatsApp/Media/IMG-20200501-WA0007.jpg";
pub const C1_RAW: &str = "D2/tarjetas/C1/_DSC0003.ARW";
pub const C1_JPG: &str = "D2/tarjetas/C1/_DSC0003.JPG";

/// Biblioteca esperada de las familias B (2020-05-01) y C1 (2018-01-01) según el ajuste.
pub fn expected_families(preset_name: &str) -> Vec<(&'static str, &'static str)> {
    match preset_name {
        "mejor" => vec![("2020/05/2020-05-01 10.00.00.arw", B_RAW), ("2018/01/2018-01-01 09.00.00.arw", C1_RAW)],
        "raw_jpg" | "mejor_mas_1" => vec![
            ("2020/05/2020-05-01 10.00.00.arw", B_RAW),
            ("2020/05/2020-05-01 10.00.00 (jpg).jpg", B_JPG),
            ("2018/01/2018-01-01 09.00.00.arw", C1_RAW),
            ("2018/01/2018-01-01 09.00.00 (jpg).jpg", C1_JPG),
        ],
        "solo_jpg" => vec![("2020/05/2020-05-01 10.00.00.jpg", B_JPG), ("2018/01/2018-01-01 09.00.00.jpg", C1_JPG)],
        "todas" => vec![
            ("2020/05/2020-05-01 10.00.00.arw", B_RAW),
            ("2020/05/2020-05-01 10.00.00 (jpg).jpg", B_JPG),
            ("2020/05/2020-05-01 10.00.00 (export).jpg", B_EXP1),
            ("2020/05/2020-05-01 10.00.00 (export 2).jpg", B_EXP2),
            ("2020/05/2020-05-01 10.00.00 (reducida).jpg", B_RES),
            ("2018/01/2018-01-01 09.00.00.arw", C1_RAW),
            ("2018/01/2018-01-01 09.00.00 (jpg).jpg", C1_JPG),
        ],
        other => panic!("ajuste desconocido {other}"),
    }
}

pub const PRESETS: [&str; 5] = ["mejor", "raw_jpg", "mejor_mas_1", "solo_jpg", "todas"];

/// Biblioteca completa esperada (destino → hash del origen).
pub fn expected_library(w: &World, preset_name: &str) -> BTreeMap<String, Hash32> {
    expected_common()
        .into_iter()
        .chain(expected_families(preset_name))
        .map(|(dest, src)| (dest.to_string(), hash_file(&w.tmp.path().join(src)).unwrap()))
        .collect()
}

/// Ruta relativa al temporal con `/`.
pub fn rel_of(w: &World, p: &Path) -> String {
    p.strip_prefix(w.tmp.path()).unwrap().to_string_lossy().replace('\\', "/")
}

/// Motivo de exclusión de cada archivo de origen excluido del plan (ruta relativa → motivo).
pub fn exclusions(w: &World, plan: &Plan) -> BTreeMap<String, ExclusionReason> {
    plan.entries
        .iter()
        .filter_map(|e| match &e.action {
            PlanAction::Exclude { reason, .. } => Some((rel_of(w, &e.source), *reason)),
            _ => None,
        })
        .collect()
}

/// `FsOps` real (`StdFs`) con volúmenes simulados y fallas inyectadas en la N-ésima
/// operación que modifica el disco (copia, renombre o eliminación).
pub struct FaultFs {
    /// Cada raíz es un volumen distinto; lo demás es el volumen 0.
    pub volumes: Vec<PathBuf>,
    /// Número (desde 1) de la operación que falla.
    pub fail_at: Option<usize>,
    /// Si es `true`, la falla es un pánico (corte abrupto); si no, un error de E/S.
    pub panic: bool,
    pub ops: AtomicUsize,
    pub removed: Mutex<Vec<PathBuf>>,
    /// Número (desde 1) de la copia cuyo destino queda corrupto (un byte invertido), como un
    /// disco que escribe mal.
    pub corrupt_copy_at: Option<usize>,
    pub copies: AtomicUsize,
}

impl FaultFs {
    pub fn new(volumes: Vec<PathBuf>) -> FaultFs {
        FaultFs {
            volumes,
            fail_at: None,
            panic: false,
            ops: AtomicUsize::new(0),
            removed: Mutex::new(Vec::new()),
            corrupt_copy_at: None,
            copies: AtomicUsize::new(0),
        }
    }

    fn volume(&self, p: &Path) -> usize {
        self.volumes.iter().position(|v| p.starts_with(v)).map(|i| i + 1).unwrap_or(0)
    }

    fn tick(&self, what: &str) -> io::Result<()> {
        let n = self.ops.fetch_add(1, Ordering::SeqCst) + 1;
        if self.fail_at == Some(n) {
            if self.panic {
                panic!("corte inyectado en la operación {n} ({what})");
            }
            return Err(io::Error::other(format!("falla inyectada en la operación {n} ({what})")));
        }
        Ok(())
    }
}

impl FsOps for FaultFs {
    fn copy_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()> {
        self.tick("copia")?;
        StdFs.copy_no_replace(src, dst)?;
        let n = self.copies.fetch_add(1, Ordering::SeqCst) + 1;
        if self.corrupt_copy_at == Some(n) {
            let mut b = std::fs::read(dst)?;
            let last = b.len() - 1;
            b[last] ^= 0x01;
            std::fs::write(dst, b)?;
        }
        Ok(())
    }

    fn rename_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()> {
        self.tick("renombre")?;
        if self.volume(src) != self.volume(dst) {
            return Err(io::Error::other("no se puede renombrar entre volúmenes"));
        }
        StdFs.rename_no_replace(src, dst)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.tick("eliminación")?;
        self.removed.lock().unwrap().push(path.to_path_buf());
        StdFs.remove_file(path)
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        std::fs::create_dir_all(path)
    }

    fn same_volume(&self, a: &Path, b: &Path) -> io::Result<bool> {
        Ok(self.volume(a) == self.volume(b))
    }

    fn free_space(&self, _path: &Path) -> io::Result<u64> {
        Ok(u64::MAX / 4)
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn hash_file(&self, path: &Path) -> io::Result<Hash32> {
        hash_file(path)
    }

    fn files_equal(&self, a: &Path, b: &Path) -> io::Result<bool> {
        acervo_core::hash::files_equal(a, b)
    }
}

pub type Snap = BTreeMap<String, (Hash32, u64, std::time::SystemTime)>;

/// Invariante central: todo contenido distinto que había en los orígenes sigue existiendo en
/// algún lugar (orígenes o biblioteca), y no queda ningún parcial.
pub fn assert_no_content_lost(w: &World, before: &Snap) {
    let src_now = sources_snapshot(w);
    let lib_now = library_files(w);
    let mut now: HashSet<Hash32> = src_now.values().map(|v| v.0).collect();
    now.extend(lib_now.values().copied());
    for (rel, (h, _, _)) in before {
        assert!(now.contains(h), "se perdió el contenido de {rel}");
    }
    for rel in lib_now.keys().chain(src_now.keys()) {
        assert!(!rel.ends_with(acervo_core::library::PARTIAL_SUFFIX), "quedó un parcial: {rel}");
    }
}
