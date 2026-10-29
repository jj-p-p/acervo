//! Fotogramas de video con Media Foundation (`IMFSourceReader`), para buscar caras en
//! videos (ADR-0020).
//!
//! El lector decodifica y convierte a RGB32 con su procesador de video integrado; cada
//! fotograma se recorta a la apertura visible, se corrige la relación de aspecto del píxel,
//! se reduce a `max_px` y se gira según `MF_MT_VIDEO_ROTATION`. Todo corre en un hilo
//! propio con un tope de tiempo total: un archivo dañado no debe colgar al trabajador.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use acervo_core::faces::resize;
use acervo_core::model::RgbImage;
use acervo_core::platform::VideoFrame;
use windows::core::{Interface, GUID, HSTRING};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMFMediaType, IMFSourceReader, MFCreateAttributes, MFCreateMediaType,
    MFCreateSourceReaderFromURL, MFMediaType_Video, MFStartup, MFVideoFormat_RGB32, MFSTARTUP_LITE,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_MT_VIDEO_ROTATION, MF_PD_DURATION,
    MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR,
    MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READER_MEDIASOURCE, MF_VERSION,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
use windows::Win32::System::Variant::{VT_I8, VT_UI8};

use crate::orient::apply_orientation;
use crate::util::{ensure_com, to_io};
use crate::wic::fit;

/// Tope de tiempo para todo un video (abrir, buscar y decodificar todos sus fotogramas).
pub const VIDEO_TIMEOUT: Duration = Duration::from_secs(90);
/// Muestras que se decodifican como máximo tras cada búsqueda para acercarse al instante
/// pedido (la búsqueda cae en el cuadro clave anterior).
const MAX_SAMPLES_PER_SEEK: u32 = 45;
/// Distancia antes del instante pedido que se acepta al muestrear un video para buscar
/// caras: ahorra decodificar hasta un segundo de cuadros tras cada cuadro clave.
pub const SAMPLE_TOLERANCE_MS: u64 = 1_000;

const FIRST_VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

fn ensure_mf() -> io::Result<()> {
    static STARTED: OnceLock<Result<(), String>> = OnceLock::new();
    ensure_com();
    // Media Foundation queda iniciado mientras viva el proceso (`MFStartup` cuenta
    // referencias; no se llama a `MFShutdown` para no cortar a otro usuario del proceso).
    STARTED
        .get_or_init(|| unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }.map_err(|e| to_io(e).to_string()))
        .clone()
        .map_err(io::Error::other)
}

/// Rotación de `MF_MT_VIDEO_ROTATION` como orientación EXIF que endereza el cuadro guardado:
/// 90 se muestra girando en sentido horario (como un video vertical de teléfono). El sentido
/// se comprobó contra la miniatura del Shell de un MP4 escrito con esa rotación
/// (`tests/video.rs`).
pub fn rotation_to_orientation(degrees: u32) -> u16 {
    match degrees % 360 {
        90 => 6,
        180 => 3,
        270 => 8,
        _ => 1,
    }
}

/// Recorte visible y relación de aspecto del píxel del tipo actual de salida.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Format {
    width: u32,
    height: u32,
    /// Paso declarado (bytes por fila; negativo si las filas van de abajo hacia arriba).
    stride: i32,
    aperture: (u32, u32, u32, u32),
    par: (u32, u32),
}

/// `MFVideoArea`: `OffsetX` y `OffsetY` (`MFOffset`: fracción u16 + valor i16) y `Area`
/// (`SIZE`: dos i32).
fn parse_area(b: &[u8; 16], w: u32, h: u32) -> Option<(u32, u32, u32, u32)> {
    let ox = i16::from_le_bytes([b[2], b[3]]);
    let oy = i16::from_le_bytes([b[6], b[7]]);
    let cx = i32::from_le_bytes([b[8], b[9], b[10], b[11]]);
    let cy = i32::from_le_bytes([b[12], b[13], b[14], b[15]]);
    if ox < 0 || oy < 0 || cx <= 0 || cy <= 0 {
        return None;
    }
    let (ox, oy, cx, cy) = (ox as u32, oy as u32, cx as u32, cy as u32);
    (ox.checked_add(cx)? <= w && oy.checked_add(cy)? <= h).then_some((ox, oy, cx, cy))
}

unsafe fn read_format(t: &IMFMediaType) -> io::Result<Format> {
    let size = t.GetUINT64(&MF_MT_FRAME_SIZE).map_err(to_io)?;
    let (width, height) = ((size >> 32) as u32, size as u32);
    if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "tamaño de fotograma inválido"));
    }
    let stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|v| v as i32).unwrap_or((width * 4) as i32);
    let mut blob = [0u8; 16];
    let aperture = t
        .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut blob, None)
        .ok()
        .and_then(|_| parse_area(&blob, width, height))
        .unwrap_or((0, 0, width, height));
    let par = t
        .GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO)
        .ok()
        .map(|v| ((v >> 32) as u32, v as u32))
        .filter(|&(n, d)| n > 0 && d > 0)
        .unwrap_or((1, 1));
    Ok(Format { width, height, stride, aperture, par })
}

/// Tamaño final: ancho corregido por la relación de aspecto del píxel y ajuste a `max_px`.
fn display_size(w: u32, h: u32, par: (u32, u32), max_px: u32) -> (u32, u32) {
    let dw = ((w as u64 * par.0 as u64) / par.1 as u64).clamp(1, 16_384 * 4) as u32;
    fit(dw, h, max_px)
}

/// BGRX con filas de `stride` bytes desde `scan0` → RGB del recorte `aperture`.
unsafe fn copy_rgb(scan0: *const u8, stride: isize, len: Option<usize>, f: &Format) -> io::Result<RgbImage> {
    let (ax, ay, aw, ah) = f.aperture;
    if let Some(len) = len {
        // Con un búfer contiguo de paso positivo se comprueba que alcance.
        let need = (ay + ah - 1) as usize * stride.unsigned_abs() + ((ax + aw) * 4) as usize;
        if stride < 0 || need > len {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "búfer de fotograma corto"));
        }
    }
    let mut data = Vec::with_capacity((aw * ah * 3) as usize);
    for y in ay..ay + ah {
        let row = scan0.offset(y as isize * stride);
        let px = std::slice::from_raw_parts(row.add((ax * 4) as usize), (aw * 4) as usize);
        for c in px.chunks_exact(4) {
            data.extend_from_slice(&[c[2], c[1], c[0]]);
        }
    }
    Ok(RgbImage { width: aw, height: ah, data })
}

struct Reader {
    reader: IMFSourceReader,
    format: Format,
    orientation: u16,
}

impl Reader {
    unsafe fn open(path: &Path) -> io::Result<Self> {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1).map_err(to_io)?;
        let attrs = attrs.ok_or_else(|| io::Error::other("sin atributos de Media Foundation"))?;
        attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1).map_err(to_io)?;
        let abs = std::path::absolute(path)?;
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(abs.as_os_str()), &attrs).map_err(to_io)?;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false).map_err(to_io)?;
        reader
            .SetStreamSelection(FIRST_VIDEO, true)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "el archivo no tiene pista de video"))?;
        let rotation = reader
            .GetNativeMediaType(FIRST_VIDEO, 0)
            .and_then(|t| t.GetUINT32(&MF_MT_VIDEO_ROTATION))
            .unwrap_or(0);
        let want = MFCreateMediaType().map_err(to_io)?;
        want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(to_io)?;
        want.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).map_err(to_io)?;
        reader.SetCurrentMediaType(FIRST_VIDEO, None, &want).map_err(to_io)?;
        let format = read_format(&reader.GetCurrentMediaType(FIRST_VIDEO).map_err(to_io)?)?;
        Ok(Self { reader, format, orientation: rotation_to_orientation(rotation) })
    }

    unsafe fn duration_ms(&self) -> Option<u64> {
        let pv = self
            .reader
            .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
            .ok()?;
        let inner = &pv.Anonymous.Anonymous;
        (inner.vt == VT_UI8).then(|| inner.Anonymous.uhVal / 10_000).filter(|&d| d > 0)
    }

    /// Fotograma cercano a `ms`: busca, decodifica hacia adelante hasta acercarse y lo
    /// convierte. `None` si el video termina antes. Salta instantes ya entregados.
    unsafe fn frame_at(
        &mut self,
        ms: u64,
        max_px: u32,
        tolerance_ms: u64,
        taken: &[u64],
        cancel: &AtomicBool,
    ) -> io::Result<Option<VideoFrame>> {
        let mut pv = PROPVARIANT::default();
        {
            let inner = &mut *pv.Anonymous.Anonymous;
            inner.vt = VT_I8;
            inner.Anonymous.hVal = (ms.min(i64::MAX as u64 / 10_000) * 10_000) as i64;
        }
        self.reader.SetCurrentPosition(&GUID::zeroed(), &pv).map_err(to_io)?;
        let mut chosen = None;
        for i in 0..MAX_SAMPLES_PER_SEEK {
            if cancel.load(Ordering::Relaxed) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelado"));
            }
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample = None;
            self.reader
                .ReadSample(FIRST_VIDEO, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))
                .map_err(to_io)?;
            if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "error al leer el video"));
            }
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                self.format = read_format(&self.reader.GetCurrentMediaType(FIRST_VIDEO).map_err(to_io)?)?;
            }
            let Some(sample) = sample else {
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
                continue;
            };
            let at = (ts.max(0) / 10_000) as u64;
            let close = at + tolerance_ms >= ms;
            let last = i + 1 == MAX_SAMPLES_PER_SEEK || flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0;
            if !taken.contains(&at) && (close || last) {
                chosen = Some((at, sample));
                break;
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                break;
            }
        }
        let Some((at, sample)) = chosen else { return Ok(None) };
        let buffer = sample.ConvertToContiguousBuffer().map_err(to_io)?;
        let f = self.format;
        let raw = if let Ok(b2) = buffer.cast::<IMF2DBuffer>() {
            let mut scan0 = std::ptr::null_mut();
            let mut pitch = 0i32;
            b2.Lock2D(&mut scan0, &mut pitch).map_err(to_io)?;
            let r = if scan0.is_null() || pitch.unsigned_abs() < f.width * 4 {
                Err(io::Error::new(io::ErrorKind::InvalidData, "búfer de fotograma inválido"))
            } else {
                copy_rgb(scan0, pitch as isize, None, &f)
            };
            let _ = b2.Unlock2D();
            r?
        } else {
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            buffer.Lock(&mut ptr, None, Some(&mut len)).map_err(to_io)?;
            let r = if ptr.is_null() || f.stride.unsigned_abs() < f.width * 4 {
                Err(io::Error::new(io::ErrorKind::InvalidData, "búfer de fotograma inválido"))
            } else {
                copy_rgb(ptr, f.stride.unsigned_abs() as isize, Some(len as usize), &f)
            };
            let _ = buffer.Unlock();
            let mut img = r?;
            if f.stride < 0 {
                // Filas de abajo hacia arriba en un búfer sin interfaz 2D: se invierten.
                let row = (img.width * 3) as usize;
                let flipped: Vec<u8> = img.data.chunks_exact(row).rev().flatten().copied().collect();
                img.data = flipped;
            }
            img
        };
        let (tw, th) = display_size(raw.width, raw.height, f.par, max_px);
        let sized = if (tw, th) == (raw.width, raw.height) { raw } else { resize(&raw, tw, th) };
        Ok(Some(VideoFrame { ms: at, image: apply_orientation(sized, self.orientation) }))
    }
}

enum Msg {
    Duration(Option<u64>),
    Frame(VideoFrame),
    Done(io::Result<()>),
}

/// Extrae los fotogramas que elija `pick` (según la duración) con el tope de
/// [`VIDEO_TIMEOUT`].
pub fn video_frames(
    path: &Path,
    max_px: u32,
    tolerance_ms: u64,
    pick: &dyn Fn(Option<u64>) -> Vec<u64>,
) -> io::Result<Vec<VideoFrame>> {
    video_frames_with_timeout(path, max_px, tolerance_ms, pick, VIDEO_TIMEOUT)
}

/// Igual que [`video_frames`] con un tope de tiempo explícito. La extracción corre en un hilo
/// propio de prioridad de fondo; si se pasa del tope, se le pide que se detenga, se devuelve
/// `TimedOut` y el hilo termina por su cuenta (Media Foundation no se puede abortar desde
/// afuera). Si el video falla a mitad de camino se devuelven los fotogramas ya obtenidos.
pub fn video_frames_with_timeout(
    path: &Path,
    max_px: u32,
    tolerance_ms: u64,
    pick: &dyn Fn(Option<u64>) -> Vec<u64>,
    timeout: Duration,
) -> io::Result<Vec<VideoFrame>> {
    let deadline = Instant::now() + timeout;
    let (to_main, from_worker) = mpsc::channel::<Msg>();
    let (to_worker, from_main) = mpsc::channel::<Vec<u64>>();
    let cancel = Arc::new(AtomicBool::new(false));
    let path: PathBuf = path.to_path_buf();
    let worker_cancel = cancel.clone();
    std::thread::Builder::new().name("acervo-video".into()).spawn(move || {
        // Prioridad de fondo (CPU y disco) para no competir con la interfaz.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
        let result = (|| -> io::Result<()> {
            ensure_mf()?;
            let mut reader = unsafe { Reader::open(&path)? };
            if to_main.send(Msg::Duration(unsafe { reader.duration_ms() })).is_err() {
                return Ok(());
            }
            let Ok(times) = from_main.recv() else { return Ok(()) };
            let mut taken = Vec::with_capacity(times.len());
            for t in times {
                if worker_cancel.load(Ordering::Relaxed) {
                    break;
                }
                if let Some(frame) = unsafe { reader.frame_at(t, max_px, tolerance_ms, &taken, &worker_cancel)? } {
                    taken.push(frame.ms);
                    if to_main.send(Msg::Frame(frame)).is_err() {
                        break;
                    }
                }
            }
            Ok(())
        })();
        let _ = to_main.send(Msg::Done(result));
    })?;

    let timed_out = || io::Error::new(io::ErrorKind::TimedOut, "el video tardó demasiado en leerse");
    let recv = |cancel: &AtomicBool| -> io::Result<Msg> {
        let left = deadline.saturating_duration_since(Instant::now());
        match from_worker.recv_timeout(left) {
            Ok(m) => Ok(m),
            Err(RecvTimeoutError::Timeout) => {
                cancel.store(true, Ordering::Relaxed);
                Err(timed_out())
            }
            Err(RecvTimeoutError::Disconnected) => Err(io::Error::other("el lector de video terminó sin responder")),
        }
    };
    let duration = match recv(&cancel)? {
        Msg::Duration(d) => d,
        Msg::Done(Err(e)) => return Err(e),
        _ => return Err(io::Error::other("respuesta inesperada del lector de video")),
    };
    let _ = to_worker.send(pick(duration));
    let mut frames = Vec::new();
    loop {
        match recv(&cancel) {
            Ok(Msg::Frame(f)) => frames.push(f),
            Ok(Msg::Done(Ok(()))) => break,
            Ok(Msg::Done(Err(e))) => {
                if frames.is_empty() {
                    return Err(e);
                }
                break;
            }
            Ok(Msg::Duration(_)) => {}
            Err(e) => {
                if frames.is_empty() || e.kind() != io::ErrorKind::TimedOut {
                    return Err(e);
                }
                break;
            }
        }
    }
    if frames.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "no se pudo leer ningún fotograma del video"));
    }
    frames.sort_by_key(|f| f.ms);
    Ok(frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_maps_to_the_exif_turn_that_straightens_it() {
        assert_eq!(rotation_to_orientation(0), 1);
        assert_eq!(rotation_to_orientation(90), 6);
        assert_eq!(rotation_to_orientation(180), 3);
        assert_eq!(rotation_to_orientation(270), 8);
        assert_eq!(rotation_to_orientation(450), 6);
        assert_eq!(rotation_to_orientation(45), 1);
    }

    fn area(ox: i16, oy: i16, cx: i32, cy: i32) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[2..4].copy_from_slice(&ox.to_le_bytes());
        b[6..8].copy_from_slice(&oy.to_le_bytes());
        b[8..12].copy_from_slice(&cx.to_le_bytes());
        b[12..16].copy_from_slice(&cy.to_le_bytes());
        b
    }

    #[test]
    fn aperture_is_parsed_and_must_fit_the_frame() {
        assert_eq!(parse_area(&area(0, 0, 1920, 1080), 1920, 1088), Some((0, 0, 1920, 1080)));
        assert_eq!(parse_area(&area(8, 4, 100, 50), 200, 100), Some((8, 4, 100, 50)));
        assert_eq!(parse_area(&area(0, 0, 1920, 1090), 1920, 1088), None);
        assert_eq!(parse_area(&area(-1, 0, 10, 10), 100, 100), None);
        assert_eq!(parse_area(&area(0, 0, 0, 10), 100, 100), None);
    }

    #[test]
    fn anamorphic_pixels_are_widened_before_fitting() {
        // HDV 1440x1080 con píxel 4:3 se ve 1920x1080.
        assert_eq!(display_size(1440, 1080, (4, 3), 4096), (1920, 1080));
        assert_eq!(display_size(1440, 1080, (4, 3), 1280), (1280, 720));
        assert_eq!(display_size(1920, 1080, (1, 1), 1280), (1280, 720));
        assert_eq!(display_size(640, 480, (1, 1), 1280), (640, 480), "no se agranda");
    }

    #[test]
    fn copy_converts_bgrx_crops_and_respects_bottom_up_rows() {
        // 3x2 BGRX: fila 0 roja, fila 1 azul.
        let mut buf = Vec::new();
        for _ in 0..3 {
            buf.extend_from_slice(&[0, 0, 255, 0]);
        }
        for _ in 0..3 {
            buf.extend_from_slice(&[255, 0, 0, 0]);
        }
        let f = Format { width: 3, height: 2, stride: 12, aperture: (1, 0, 2, 2), par: (1, 1) };
        let img = unsafe { copy_rgb(buf.as_ptr(), 12, Some(buf.len()), &f) }.unwrap();
        assert_eq!((img.width, img.height), (2, 2));
        assert_eq!(&img.data[..3], &[255, 0, 0]);
        assert_eq!(&img.data[6..9], &[0, 0, 255]);
        // Paso negativo desde la última fila (como entrega Lock2D un DIB de abajo hacia arriba).
        let up = unsafe { copy_rgb(buf.as_ptr().add(12), -12, None, &f) }.unwrap();
        assert_eq!(&up.data[..3], &[0, 0, 255], "la primera fila es la de scan0");
        // Un búfer que no alcanza es un error, no una lectura fuera de rango.
        assert!(unsafe { copy_rgb(buf.as_ptr(), 12, Some(buf.len() - 1), &f) }.is_err());
    }
}
