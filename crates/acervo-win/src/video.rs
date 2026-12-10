//! Video frames with Media Foundation (`IMFSourceReader`), to search for faces in
//! videos (ADR-0020).
//!
//! The reader decodes and converts to RGB32 with its built-in video processor; each
//! frame is cropped to the visible aperture, the pixel aspect ratio is corrected,
//! it is reduced to `max_px` and rotated according to `MF_MT_VIDEO_ROTATION`. Everything runs in its own
//! thread with an overall time cap: a damaged file must not hang the worker.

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
    IMF2DBuffer, IMFMediaType, IMFSourceReader, MFCreateAttributes, MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Video,
    MFStartup, MFVideoFormat_RGB32, MFSTARTUP_LITE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
    MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_MT_VIDEO_ROTATION, MF_PD_DURATION,
    MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READER_MEDIASOURCE, MF_VERSION,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
use windows::Win32::System::Variant::{VT_I8, VT_UI8};

use crate::orient::apply_orientation;
use crate::util::{ensure_com, to_io};
use crate::wic::fit;

/// Time cap for a whole video (open, seek and decode all its frames).
pub const VIDEO_TIMEOUT: Duration = Duration::from_secs(90);
/// Samples decoded at most after each seek to get close to the requested
/// instant (the seek lands on the previous key frame).
const MAX_SAMPLES_PER_SEEK: u32 = 45;
/// Distance before the requested instant that is accepted when sampling a video to search for
/// faces: it saves decoding up to a second of frames after each key frame.
pub const SAMPLE_TOLERANCE_MS: u64 = 1_000;

const FIRST_VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

fn ensure_mf() -> io::Result<()> {
    static STARTED: OnceLock<Result<(), String>> = OnceLock::new();
    ensure_com();
    // Media Foundation stays started while the process lives (`MFStartup` counts
    // references; `MFShutdown` is not called so as not to cut off another user of the process).
    STARTED
        // SAFETY: MFStartup runs once per process (OnceLock); MFStartup with MFSTARTUP_LITE needs no shutdown for the process lifetime, and the result is cached.
        .get_or_init(|| unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }.map_err(|e| to_io(e).to_string()))
        .clone()
        .map_err(io::Error::other)
}

/// `MF_MT_VIDEO_ROTATION` rotation as the EXIF orientation that straightens the stored frame:
/// 90 is displayed rotating clockwise (like a vertical phone video). The direction
/// was checked against the Shell thumbnail of an MP4 written with that rotation
/// (`tests/video.rs`).
pub fn rotation_to_orientation(degrees: u32) -> u16 {
    match degrees % 360 {
        90 => 6,
        180 => 3,
        270 => 8,
        _ => 1,
    }
}

/// Visible crop and pixel aspect ratio of the current output type.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Format {
    width: u32,
    height: u32,
    /// Declared stride (bytes per row; negative if rows go bottom to top).
    stride: i32,
    aperture: (u32, u32, u32, u32),
    par: (u32, u32),
}

/// `MFVideoArea`: `OffsetX` and `OffsetY` (`MFOffset`: u16 fraction + i16 value) and `Area`
/// (`SIZE`: two i32).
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

/// # Safety
/// `t` must be a live media type of the source reader; it is only read during the call.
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

/// Final size: width corrected by the pixel aspect ratio and fitted to `max_px`.
fn display_size(w: u32, h: u32, par: (u32, u32), max_px: u32) -> (u32, u32) {
    let dw = ((w as u64 * par.0 as u64) / par.1 as u64).clamp(1, 16_384 * 4) as u32;
    fit(dw, h, max_px)
}

/// `true` if the aperture rows, read with `stride` from `scan0`, lie inside a buffer of `len` bytes
/// that holds a frame of `frame_height` rows of `frame_row_bytes` (the last row need not be padded).
/// The buffer starts at `scan0` for a top-down frame; for a bottom-up one (negative stride) it starts
/// `(frame_height - 1) * |stride|` bytes before `scan0`.
pub(crate) fn rows_fit(
    stride: isize,
    frame_height: u32,
    frame_row_bytes: u64,
    first_row: u32,
    rows: u32,
    row_bytes: u64,
    len: usize,
) -> bool {
    if rows == 0 || frame_height == 0 {
        return false;
    }
    let (s, h) = (stride as i128, frame_height as i128);
    let span = (h - 1) * s.abs() + frame_row_bytes as i128;
    let start = ((h - 1) * s).min(0);
    if span > len as i128 {
        return false;
    }
    let last = first_row as i128 + rows as i128 - 1;
    let lo = (first_row as i128 * s).min(last * s);
    let hi = (first_row as i128 * s).max(last * s) + row_bytes as i128;
    lo >= start && hi <= start + span
}

/// BGRX with rows of `stride` bytes from `scan0` → RGB of the `aperture` crop. `len` is the size of
/// the buffer that `scan0` belongs to (see [`rows_fit`]); the rows are read only if they fit in it.
/// # Safety
/// `scan0` must point to a buffer of `len` bytes that stays valid for the call, laid out with `f`'s rows.
/// `rows_fit` checks that every aperture row lies inside those `len` bytes before any read.
unsafe fn copy_rgb(scan0: *const u8, stride: isize, len: usize, f: &Format) -> io::Result<RgbImage> {
    let (ax, ay, aw, ah) = f.aperture;
    if scan0.is_null() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "búfer de fotograma sin dirección"));
    }
    // The copy is the whole aperture: a frame over the decode budget is refused before it is allocated.
    if !crate::transcode::frame_within_budget(aw, ah) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "cuadro de video demasiado grande"));
    }
    if !rows_fit(stride, f.height, f.width as u64 * 4, ay, ah, (ax + aw) as u64 * 4, len) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "búfer de fotograma corto"));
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
    /// # Safety
    /// Must be called on a thread where Media Foundation is started (MfSession); the reader is then used only on this thread.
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
        let rotation = reader.GetNativeMediaType(FIRST_VIDEO, 0).and_then(|t| t.GetUINT32(&MF_MT_VIDEO_ROTATION)).unwrap_or(0);
        let want = MFCreateMediaType().map_err(to_io)?;
        want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(to_io)?;
        want.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).map_err(to_io)?;
        reader.SetCurrentMediaType(FIRST_VIDEO, None, &want).map_err(to_io)?;
        let format = read_format(&reader.GetCurrentMediaType(FIRST_VIDEO).map_err(to_io)?)?;
        Ok(Self { reader, format, orientation: rotation_to_orientation(rotation) })
    }

    /// # Safety
    /// `self.reader` must be a live source reader created on the current thread.
    unsafe fn duration_ms(&self) -> Option<u64> {
        let pv = self.reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION).ok()?;
        let inner = &pv.Anonymous.Anonymous;
        (inner.vt == VT_UI8).then(|| inner.Anonymous.uhVal / 10_000).filter(|&d| d > 0)
    }

    /// Frame near `ms`: seeks, decodes forward until close and converts it.
    /// `None` if the video ends first. Skips instants already delivered.
    /// # Safety
    /// `self.reader` must be a live source reader created on the current thread; `taken` and `cancel` are borrowed for the call only.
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
            self.reader.ReadSample(FIRST_VIDEO, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample)).map_err(to_io)?;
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
                // The 2D buffer's contiguous length bounds the rows, as the 1D one does.
                match b2.GetContiguousLength() {
                    Ok(len) => copy_rgb(scan0, pitch as isize, len as usize, &f),
                    Err(e) => Err(to_io(e)),
                }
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
                copy_rgb(ptr, f.stride.unsigned_abs() as isize, len as usize, &f)
            };
            let _ = buffer.Unlock();
            let mut img = r?;
            if f.stride < 0 {
                // Rows bottom to top in a buffer without a 2D interface: they are flipped.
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

/// Extracts the frames `pick` chooses (according to the duration) with the cap of
/// [`VIDEO_TIMEOUT`].
pub fn video_frames(path: &Path, max_px: u32, tolerance_ms: u64, pick: &dyn Fn(Option<u64>) -> Vec<u64>) -> io::Result<Vec<VideoFrame>> {
    video_frames_with_timeout(path, max_px, tolerance_ms, pick, VIDEO_TIMEOUT)
}

/// Same as [`video_frames`] with an explicit time cap. The extraction runs in its own thread
/// of background priority; if the cap is exceeded, it is asked to stop, `TimedOut` is returned
/// and the thread ends on its own (Media Foundation cannot be aborted from
/// outside). If the video fails midway, the frames already obtained are returned.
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
        // Background priority (CPU and disk) so as not to compete with the interface.
        // SAFETY: GetCurrentThread returns a pseudo-handle that is always valid for this thread; the priority change is advisory and its result is ignored.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
        let result = (|| -> io::Result<()> {
            ensure_mf()?;
            // SAFETY: the reader is opened and used only on this thread, after MF was started by the caller's MfSession; the Reader is not sent elsewhere.
            let mut reader = unsafe { Reader::open(&path)? };
            // SAFETY: reader was opened above on this same thread and is still live; duration_ms has no other preconditions.
            if to_main.send(Msg::Duration(unsafe { reader.duration_ms() })).is_err() {
                return Ok(());
            }
            let Ok(times) = from_main.recv() else { return Ok(()) };
            let mut taken = Vec::with_capacity(times.len());
            for t in times {
                if worker_cancel.load(Ordering::Relaxed) {
                    break;
                }
                // SAFETY: reader was opened above on this same thread and is still live; taken and the cancel flag are borrowed for the call only.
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
        // HDV 1440x1080 with 4:3 pixel looks like 1920x1080.
        assert_eq!(display_size(1440, 1080, (4, 3), 4096), (1920, 1080));
        assert_eq!(display_size(1440, 1080, (4, 3), 1280), (1280, 720));
        assert_eq!(display_size(1920, 1080, (1, 1), 1280), (1280, 720));
        assert_eq!(display_size(640, 480, (1, 1), 1280), (640, 480), "no se agranda");
    }

    #[test]
    fn copy_converts_bgrx_crops_and_respects_bottom_up_rows() {
        // 3x2 BGRX: row 0 red, row 1 blue.
        let mut buf = Vec::new();
        for _ in 0..3 {
            buf.extend_from_slice(&[0, 0, 255, 0]);
        }
        for _ in 0..3 {
            buf.extend_from_slice(&[255, 0, 0, 0]);
        }
        let f = Format { width: 3, height: 2, stride: 12, aperture: (1, 0, 2, 2), par: (1, 1) };
        // SAFETY: buf is a live Vec of 3x2 BGRX pixels (24 bytes) and buf.len() is its exact length, so every row read stays inside it.
        let img = unsafe { copy_rgb(buf.as_ptr(), 12, buf.len(), &f) }.unwrap();
        assert_eq!((img.width, img.height), (2, 2));
        assert_eq!(&img.data[..3], &[255, 0, 0]);
        assert_eq!(&img.data[6..9], &[0, 0, 255]);
        // Negative stride from the last row (as Lock2D delivers a bottom-up DIB).
        // The bottom-up buffer is the 24 bytes that start 12 bytes before scan0.
        // SAFETY: the bottom-up buffer is the 24 bytes starting 12 bytes before buf.add(12), i.e. the whole vector; the length passed is 24.
        let up = unsafe { copy_rgb(buf.as_ptr().add(12), -12, 24, &f) }.unwrap();
        assert_eq!(&up.data[..3], &[0, 0, 255], "la primera fila es la de scan0");
        // A buffer that is not enough is an error, not an out-of-range read.
        // SAFETY: buf.len()-1 is passed as the buffer length: the call must refuse the frame instead of reading past the vector.
        assert!(unsafe { copy_rgb(buf.as_ptr(), 12, buf.len() - 1, &f) }.is_err());
        // A 2D buffer whose contiguous length does not cover the frame: an error, not a read past its end.
        // SAFETY: 12 bytes are passed for a frame of 2 rows: the length check must refuse it before any row is read.
        assert!(unsafe { copy_rgb(buf.as_ptr(), 12, 12, &f) }.is_err());
    }

    #[test]
    fn rows_must_lie_inside_the_buffer() {
        // Frame of 4 rows of 12 bytes, aperture rows 1..3 with 8 bytes each.
        assert!(rows_fit(12, 4, 12, 1, 2, 8, 48));
        assert!(!rows_fit(12, 4, 12, 1, 2, 8, 47), "un byte menos del cuadro completo");
        assert!(!rows_fit(12, 4, 12, 1, 2, 8, 0));
        assert!(!rows_fit(12, 4, 12, 3, 2, 8, 48), "la última fila del recorte se sale del cuadro");
        // Padded stride: the frame is stride * (h - 1) plus one unpadded row.
        assert!(rows_fit(64, 4, 12, 0, 4, 12, 204));
        assert!(!rows_fit(64, 4, 12, 0, 4, 12, 203));
        // Bottom-up (negative stride): the buffer starts (h-1) rows before scan0.
        assert!(rows_fit(-12, 4, 12, 0, 4, 8, 48));
        assert!(!rows_fit(-12, 4, 12, 0, 4, 8, 47));
        // Degenerate frames are refused.
        assert!(!rows_fit(12, 0, 12, 0, 1, 4, 48));
        assert!(!rows_fit(12, 4, 12, 0, 0, 4, 48));
    }
}

#[cfg(test)]
mod null_tests {
    use super::*;

    #[test]
    fn a_null_scan_line_is_refused_before_any_read() {
        let f = Format { width: 3, height: 2, stride: 12, aperture: (0, 0, 3, 2), par: (1, 1) };
        // SAFETY: copy_rgb refuses a null scan line before any read, so the null pointer is never dereferenced.
        assert!(unsafe { copy_rgb(std::ptr::null(), 12, 24, &f) }.is_err());
    }
}
