//! `Platform` de producción: decodificación con WIC, vistas previas incrustadas de RAW,
//! miniaturas del Shell para video y zona horaria de Windows.

use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use acervo_core::faces::resize;
use acervo_core::model::{DateTime, MediaKind, MediaMeta, RgbImage};
use acervo_core::platform::{Platform, VideoFrame};
use acervo_meta::Preview;

use crate::orient::{already_rotated, apply_orientation};
use crate::wic::{self, fit};
use crate::{shell, tz, video};

/// Tope de lectura de una vista previa incrustada.
const MAX_PREVIEW_BYTES: u64 = 64 * 1024 * 1024;
/// Calidad JPEG de las miniaturas.
const THUMB_QUALITY: u8 = 85;

#[derive(Clone, Copy, Debug, Default)]
pub struct WinPlatform;

fn read_range(path: &Path, p: &Preview) -> io::Result<Vec<u8>> {
    if p.len == 0 || p.len > MAX_PREVIEW_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "vista previa de tamaño inválido",
        ));
    }
    let mut f = std::fs::File::open(path)?;
    let file_len = f.metadata()?.len();
    if p.offset.checked_add(p.len).is_none_or(|end| end > file_len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "vista previa fuera del archivo",
        ));
    }
    f.seek(SeekFrom::Start(p.offset))?;
    let mut buf = vec![0u8; p.len as usize];
    f.read_exact(&mut buf)?;
    Ok(buf)
}

/// Ajusta al lado mayor `max_px` si una fuente devolvió algo más grande (el Shell).
fn fit_image(img: RgbImage, max_px: u32) -> RgbImage {
    let (w, h) = fit(img.width, img.height, max_px);
    if (w, h) == (img.width, img.height) {
        img
    } else {
        resize(&img, w, h)
    }
}

/// Decodifica una imagen o RAW, orientada, con caída a las vistas previas y al Shell.
fn decode_still(path: &Path, previews: &[Preview], max_px: u32) -> io::Result<RgbImage> {
    // La orientación y las dimensiones sin orientar las declara el archivo; si el lector
    // de metadatos no puede, se usa lo que informe WIC.
    let meta = acervo_meta::read_meta(path).ok();
    let meta_orientation = meta.as_ref().and_then(|m| m.orientation);
    let declared = meta.as_ref().and_then(|m| Some((m.width?, m.height?)));
    let previews: Vec<Preview> = if previews.is_empty() {
        meta.as_ref()
            .map(|m| m.previews.clone())
            .unwrap_or_default()
    } else {
        previews.to_vec()
    };

    let orient = |d: wic::Decoded| {
        let o = meta_orientation.unwrap_or(d.orientation);
        if already_rotated(o, declared, (d.image.width, d.image.height)) {
            d.image
        } else {
            apply_orientation(d.image, o)
        }
    };

    let first_error = match wic::decode_file(path, max_px) {
        Ok(d) => return Ok(orient(d)),
        Err(e) => e,
    };
    for p in &previews {
        if let Ok(bytes) = read_range(path, p) {
            if let Ok(d) = wic::decode_memory(&bytes, max_px) {
                return Ok(orient(d));
            }
        }
    }
    // Último recurso: el Shell ya entrega la miniatura orientada.
    shell::thumbnail(path, max_px.min(1024))
        .map(|img| fit_image(img, max_px))
        .map_err(|_| first_error)
}

/// Rango de una vista previa dentro del contenido ya leído, validado.
fn preview_slice<'a>(bytes: &'a [u8], p: &Preview) -> Option<&'a [u8]> {
    if p.len == 0 || p.len > MAX_PREVIEW_BYTES {
        return None;
    }
    let start = usize::try_from(p.offset).ok()?;
    let end = start.checked_add(usize::try_from(p.len).ok()?)?;
    bytes.get(start..end)
}

/// Igual que `decode_still`, pero desde el contenido completo ya leído (sin volver a leer el
/// disco) y con los metadatos ya leídos de esos bytes. En un RAW se prueba primero la vista
/// previa JPEG incrustada si alcanza el tamaño pedido: decodificar el RAW completo con el
/// códec cuesta mucho más y para una miniatura no aporta nada.
fn decode_still_bytes(
    bytes: &[u8],
    path: &Path,
    kind: MediaKind,
    meta: Option<&MediaMeta>,
    max_px: u32,
) -> io::Result<RgbImage> {
    let meta_orientation = meta.and_then(|m| m.orientation);
    let declared = meta.and_then(|m| Some((m.width?, m.height?)));
    let previews: &[Preview] = meta.map(|m| m.previews.as_slice()).unwrap_or(&[]);
    let orient = |d: wic::Decoded| {
        let o = meta_orientation.unwrap_or(d.orientation);
        if already_rotated(o, declared, (d.image.width, d.image.height)) {
            d.image
        } else {
            apply_orientation(d.image, o)
        }
    };
    let decode_preview = |p: &Preview| preview_slice(bytes, p).and_then(|s| wic::decode_memory(s, max_px).ok());

    if kind == MediaKind::Raw {
        for p in previews {
            if let Some(d) = decode_preview(p) {
                if d.image.width.max(d.image.height) >= max_px {
                    return Ok(orient(d));
                }
            }
        }
    }
    let first_error = match wic::decode_memory(bytes, max_px) {
        Ok(d) => return Ok(orient(d)),
        Err(e) => e,
    };
    // Vistas previas de cualquier tamaño (en un RAW sin códec, mejor chica que nada).
    for p in previews {
        if let Some(d) = decode_preview(p) {
            return Ok(orient(d));
        }
    }
    shell::thumbnail(path, max_px.min(1024))
        .map(|img| fit_image(img, max_px))
        .map_err(|_| first_error)
}

impl Platform for WinPlatform {
    fn thumbnail_from_bytes(
        &self,
        bytes: &[u8],
        path: &Path,
        kind: MediaKind,
        meta: Option<&MediaMeta>,
        out_jpeg: &Path,
        max_px: u32,
    ) -> io::Result<RgbImage> {
        if kind == MediaKind::Video {
            let previews = meta.map(|m| m.previews.as_slice()).unwrap_or(&[]);
            return self.thumbnail(path, kind, previews, out_jpeg, max_px);
        }
        let img = decode_still_bytes(bytes, path, kind, meta, max_px)?;
        wic::encode_jpeg(&img, out_jpeg, THUMB_QUALITY)?;
        Ok(img)
    }

    fn utc_to_local(&self, unix_secs: i64) -> DateTime {
        tz::utc_to_local(unix_secs)
    }

    fn thumbnail(
        &self,
        path: &Path,
        kind: MediaKind,
        previews: &[Preview],
        out_jpeg: &Path,
        max_px: u32,
    ) -> io::Result<RgbImage> {
        let img = self.decode(path, kind, previews, max_px)?;
        wic::encode_jpeg(&img, out_jpeg, THUMB_QUALITY)?;
        Ok(img)
    }

    fn decode(
        &self,
        path: &Path,
        kind: MediaKind,
        previews: &[Preview],
        max_px: u32,
    ) -> io::Result<RgbImage> {
        match kind {
            MediaKind::Video => {
                shell::thumbnail(path, max_px.clamp(16, 1024)).map(|img| fit_image(img, max_px))
            }
            MediaKind::Image | MediaKind::Raw => decode_still(path, previews, max_px),
        }
    }

    fn encode_jpeg(&self, img: &RgbImage, out: &Path, quality: u8) -> io::Result<()> {
        wic::encode_jpeg(img, out, quality)
    }

    fn video_frames(
        &self,
        path: &Path,
        max_px: u32,
        tolerance_ms: u64,
        pick: &dyn Fn(Option<u64>) -> Vec<u64>,
    ) -> io::Result<Vec<VideoFrame>> {
        video::video_frames(path, max_px, tolerance_ms, pick)
    }
}
