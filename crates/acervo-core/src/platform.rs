//! Servicios del sistema que el núcleo usa a través de traits, para poder probarlo con
//! dobles. `acervo-win` los implementa con APIs de Windows.
//!
//! CONTRATO: lo implementa la pista D y lo consumen las pistas B y C.

use std::io;
use std::path::Path;

pub use crate::hash::CopyCheck;
use crate::model::{DateTime, Hash32, MediaKind, MediaMeta, RgbImage};
use acervo_meta::Preview;

/// Decodificación de imágenes y conversión de zona horaria.
pub trait Platform: Send + Sync {
    /// Convierte un instante UTC (segundos Unix) a hora de pared local con las reglas de zona
    /// horaria vigentes en esa fecha.
    fn utc_to_local(&self, unix_secs: i64) -> DateTime;

    /// Genera la miniatura del medio en `out_jpeg` (JPEG, lado mayor `max_px`, orientación
    /// EXIF aplicada; crea la carpeta si falta; escribe en temporal y renombra) y devuelve la
    /// imagen reducida para calcular el dHash. Para RAW, si el códec falla usa `previews`.
    /// Para video devuelve el fotograma que entrega el Shell.
    fn thumbnail(
        &self,
        path: &Path,
        kind: MediaKind,
        previews: &[Preview],
        out_jpeg: &Path,
        max_px: u32,
    ) -> io::Result<RgbImage>;

    /// Decodifica la imagen completa (orientada) con el lado mayor limitado a `max_px`.
    fn decode(&self, path: &Path, kind: MediaKind, previews: &[Preview], max_px: u32) -> io::Result<RgbImage>;

    /// Codifica una imagen RGB como JPEG en `out` (calidad 0-100).
    fn encode_jpeg(&self, img: &RgbImage, out: &Path, quality: u8) -> io::Result<()>;

    /// Igual que [`Platform::thumbnail`], pero a partir del contenido completo del archivo ya
    /// leído a memoria (`bytes`), para no volver a leer el disco. `path` sirve para lo que no
    /// se puede decodificar desde memoria (video, Shell) y `meta` son los metadatos ya leídos
    /// de esos mismos bytes (orientación, dimensiones declaradas y vistas previas). Por
    /// defecto delega en `thumbnail` con la ruta.
    fn thumbnail_from_bytes(
        &self,
        bytes: &[u8],
        path: &Path,
        kind: MediaKind,
        meta: Option<&MediaMeta>,
        out_jpeg: &Path,
        max_px: u32,
    ) -> io::Result<RgbImage> {
        let _ = bytes;
        let previews = meta.map(|m| m.previews.as_slice()).unwrap_or(&[]);
        self.thumbnail(path, kind, previews, out_jpeg, max_px)
    }

    /// Fotogramas de un video para buscar caras (ADR-0020), orientados y con el lado mayor
    /// limitado a `max_px`. `pick` recibe la duración (si se conoce) y devuelve los instantes
    /// deseados en ms; cada fotograma entregado lleva su instante real, que puede quedar hasta
    /// `tolerance_ms` antes del pedido (para no decodificar de más tras un cuadro clave; con
    /// 0 se entrega el primer cuadro en o después del instante, que sirve para volver a
    /// obtener un fotograma ya visto). Un video ilegible devuelve error, nunca cuelga: las
    /// implementaciones acotan el tiempo total. Por defecto, no soportado.
    fn video_frames(
        &self,
        path: &Path,
        max_px: u32,
        tolerance_ms: u64,
        pick: &dyn Fn(Option<u64>) -> Vec<u64>,
    ) -> io::Result<Vec<VideoFrame>> {
        let _ = (path, max_px, tolerance_ms, pick);
        Err(io::Error::new(io::ErrorKind::Unsupported, "esta plataforma no extrae fotogramas de video"))
    }
}

/// Fotograma de un video y su instante real.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoFrame {
    pub ms: u64,
    pub image: RgbImage,
}

/// Tamaño y fecha de modificación (segundos Unix, como [`crate::model::SourceFile`]) de un
/// archivo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    pub size: u64,
    pub mtime: Option<i64>,
}

/// Operaciones de archivo seguras (ADR-0007). Ninguna reemplaza un destino existente.
pub trait FsOps: Send + Sync {
    /// Copia preservando la fecha de modificación. Falla con `AlreadyExists` si `dst` existe.
    fn copy_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()>;
    /// Renombra dentro del mismo volumen (sin copiar). Falla con `AlreadyExists` si `dst`
    /// existe y con error si los volúmenes difieren: mover entre volúmenes lo hace `execute`
    /// como copia verificada + eliminación del origen (ADR-0007).
    fn rename_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()>;
    /// Elimina un archivo. Solo se usa sobre copias propias verificadas o parciales propios.
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    fn create_dir_all(&self, path: &Path) -> io::Result<()>;
    /// `true` si ambas rutas existentes (o sus carpetas más cercanas existentes) están en el
    /// mismo volumen.
    fn same_volume(&self, a: &Path, b: &Path) -> io::Result<bool>;
    /// Bytes libres disponibles para el usuario en el volumen de `path`.
    fn free_space(&self, path: &Path) -> io::Result<u64>;
    fn exists(&self, path: &Path) -> bool;
    /// BLAKE3 del archivo completo.
    fn hash_file(&self, path: &Path) -> io::Result<Hash32>;
    /// Comparación byte a byte.
    fn files_equal(&self, a: &Path, b: &Path) -> io::Result<bool>;

    /// Lleva al disco físico los datos de un archivo (`FlushFileBuffers`). Por defecto usa
    /// `crate::hash::flush_file`.
    fn flush_file(&self, path: &Path) -> io::Result<()> {
        crate::hash::flush_file(path)
    }
    /// Lleva al disco físico las entradas de una carpeta (un renombre recién hecho). Por
    /// defecto usa `crate::hash::flush_dir`.
    fn flush_dir(&self, dir: &Path) -> io::Result<()> {
        crate::hash::flush_dir(dir)
    }
    /// BLAKE3 leyendo del disco y no de la caché del sistema. Se usa justo antes de eliminar
    /// un origen, para no confiar en datos que podrían no estar escritos todavía. Por defecto
    /// usa `crate::hash::hash_file_uncached`.
    fn hash_file_uncached(&self, path: &Path) -> io::Result<Hash32> {
        crate::hash::hash_file_uncached(path)
    }

    /// Como [`FsOps::copy_no_replace`], pero sin llevar los datos al disco: quien llama DEBE
    /// llamar a [`FsOps::flush_file`] sobre `dst` antes de verificar la copia. Sirve para que
    /// la importación suelte el disco de origen mientras el de destino termina de escribir
    /// (ADR-0018). Por defecto, `copy_no_replace` (que ya los lleva).
    fn copy_no_replace_unflushed(&self, src: &Path, dst: &Path) -> io::Result<()> {
        self.copy_no_replace(src, dst)
    }

    /// Como [`FsOps::copy_no_replace_unflushed`], y además devuelve el BLAKE3 del contenido
    /// de la copia. Las implementaciones reales lo calculan con los bytes que leen del origen
    /// y escriben, mientras copian ([`crate::hash::copy_new_file_hashed`]), sin releer la
    /// copia (ADR-0023). Por defecto, copia y luego `hash_file(dst)`.
    fn copy_no_replace_unflushed_hashed(&self, src: &Path, dst: &Path) -> io::Result<Hash32> {
        self.copy_no_replace_unflushed(src, dst)?;
        self.hash_file(dst)
    }

    /// Relee `copy` del disco físico (sin caché) y la compara byte a byte con `original`.
    /// Por defecto, `hash_file_uncached(copy)` más `files_equal(original, copy)`; las
    /// implementaciones reales lo hacen en una sola pasada
    /// ([`crate::hash::check_copy_uncached`]).
    fn check_copy(&self, copy: &Path, original: &Path) -> io::Result<CopyCheck> {
        Ok(CopyCheck { hash: self.hash_file_uncached(copy)?, equal: self.files_equal(original, copy)? })
    }

    /// Tamaño y fecha de modificación de un archivo regular, sin leer su contenido (mover en
    /// el mismo volumen, ADR-0019). Por defecto, [`crate::scan::file_stamp`].
    fn file_stamp(&self, path: &Path) -> io::Result<FileStamp> {
        crate::scan::file_stamp(path)
    }

    /// Lee el archivo completo a memoria (el análisis lo hace una sola vez por archivo y de
    /// ese búfer saca hash, metadatos y miniatura). Por defecto, `std::fs::read`.
    fn read_all(&self, path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }
    /// Identidad del disco físico que contiene `path`, para leer cada disco con sus propios
    /// hilos. `None` si no se puede saber (el análisis agrupa entonces por unidad).
    fn device_key(&self, path: &Path) -> Option<String> {
        let _ = path;
        None
    }
    /// `Some(true)` si el disco tiene penalización por búsqueda (mecánico), `Some(false)` si
    /// no (SSD), `None` si no se sabe (se trata como mecánico: un solo lector).
    fn is_rotational(&self, path: &Path) -> Option<bool> {
        let _ = path;
        None
    }
}

/// Inferencia de los modelos de caras (ADR-0010). La preparación de tensores y la
/// interpretación de salidas es matemática pura en `crate::faces`.
pub trait FaceEngine: Send + Sync {
    /// Ejecuta YuNet sobre un tensor 1x3x640x640 (BGR, 0-255, NCHW). Devuelve las 12 salidas
    /// en el orden `cls_8, cls_16, cls_32, obj_8, obj_16, obj_32, bbox_8, bbox_16, bbox_32,
    /// kps_8, kps_16, kps_32`, cada una aplanada.
    fn detect(&self, input: &[f32]) -> io::Result<Vec<Vec<f32>>>;
    /// Ejecuta SFace sobre un tensor 1x3x112x112 (RGB, 0-255, NCHW) y devuelve 128 valores
    /// sin normalizar.
    fn embed(&self, input: &[f32]) -> io::Result<Vec<f32>>;
    /// Descripción del dispositivo en uso ("GPU: NVIDIA GeForce RTX 5060" o "CPU").
    fn device(&self) -> String;
}

/// Implementación de `FsOps` portable con `std`, para pruebas y como referencia. NO es
/// segura frente a carreras (comprueba existencia y luego actúa); en producción se usa la de
/// `acervo-win`, que delega la garantía en el sistema operativo.
pub struct StdFs;

impl FsOps for StdFs {
    fn copy_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()> {
        crate::hash::copy_new_file(src, dst, true)
    }

    fn copy_no_replace_unflushed(&self, src: &Path, dst: &Path) -> io::Result<()> {
        crate::hash::copy_new_file(src, dst, false)
    }

    fn copy_no_replace_unflushed_hashed(&self, src: &Path, dst: &Path) -> io::Result<Hash32> {
        crate::hash::copy_new_file_hashed(src, dst)
    }

    fn check_copy(&self, copy: &Path, original: &Path) -> io::Result<CopyCheck> {
        crate::hash::check_copy_uncached(copy, original)
    }

    fn rename_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()> {
        if dst.exists() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "el destino ya existe"));
        }
        std::fs::rename(src, dst)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        std::fs::create_dir_all(path)
    }

    fn same_volume(&self, a: &Path, b: &Path) -> io::Result<bool> {
        fn root(p: &Path) -> Option<std::path::Component<'_>> {
            p.components().next()
        }
        Ok(root(a) == root(b))
    }

    fn free_space(&self, _path: &Path) -> io::Result<u64> {
        Ok(u64::MAX)
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn hash_file(&self, path: &Path) -> io::Result<Hash32> {
        crate::hash::hash_file(path)
    }

    fn files_equal(&self, a: &Path, b: &Path) -> io::Result<bool> {
        crate::hash::files_equal(a, b)
    }
}
