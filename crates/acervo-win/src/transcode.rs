//! Videos with Media Foundation (ADR-0021): codec probing and compatible copy for the
//! viewer (H.264 + AAC in MP4, up to 1080p, upright even if the original carries a rotation).
//!
//! Everything that talks to Media Foundation runs in its own thread with a time limit: a
//! damaged file can leave `ReadSample` blocked, and the app must never hang because of that.
//! If the thread exceeds the deadline it is abandoned (it ends on its own when Media Foundation returns).

use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use acervo_core::video::{normalize_rotation, proxy_bitrate, proxy_size, rotated_size, AudioCodec, VideoCodec, VideoProbe};
use windows::core::{GUID, HSTRING};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Variant::{VARENUM, VT_UI8};

use crate::util::{ensure_com, to_io};

/// Deadline to open and probe a video.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// If the conversion does not advance in this time, it is considered hung.
pub const STALL_TIMEOUT: Duration = Duration::from_secs(60);

/// Media Foundation started in this thread; it is shut down when leaving scope. It must be declared
/// before any Media Foundation object so that it is dropped after them.
pub(crate) struct MfSession;

/// Live Media Foundation sessions. Media Foundation is started by the first and shut down by the
/// last, so a job that outlived its timeout (still holding its session) keeps it running.
static MF_SESSIONS: SessionCount = SessionCount::new();

/// Starts and stops a shared resource by reference count: `start` runs for the first holder and
/// `stop` for the last one.
#[derive(Default)]
pub(crate) struct SessionCount(Mutex<usize>);

impl SessionCount {
    pub(crate) const fn new() -> Self {
        SessionCount(Mutex::new(0))
    }

    pub(crate) fn enter(&self, start: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let mut n = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if *n == 0 {
            start()?;
        }
        *n += 1;
        Ok(())
    }

    pub(crate) fn leave(&self, stop: impl FnOnce()) {
        let mut n = self.0.lock().unwrap_or_else(|e| e.into_inner());
        *n = n.saturating_sub(1);
        if *n == 0 {
            stop();
        }
    }
}

impl MfSession {
    pub(crate) fn start() -> io::Result<Self> {
        ensure_com();
        // SAFETY: MFStartup is called by SessionCount only for the first session; the flags are constants and the error is mapped to io::Error.
        MF_SESSIONS.enter(|| unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.map_err(to_io))?;
        Ok(MfSession)
    }
}

impl Drop for MfSession {
    fn drop(&mut self) {
        // SAFETY: MFShutdown is called by SessionCount only when the last session ends, pairing each MFStartup with one MFShutdown.
        MF_SESSIONS.leave(|| unsafe {
            let _ = MFShutdown();
        });
    }
}

/// Jobs that may run at once. A job keeps its slot until its thread really ends, even after its
/// caller gave up on it: a hostile file cannot make threads pile up.
pub(crate) struct WorkerLimit {
    free: Mutex<usize>,
    freed: Condvar,
}

/// A held slot; it is returned when dropped, also if the job panics.
pub(crate) struct Slot(&'static WorkerLimit);

impl WorkerLimit {
    pub(crate) const fn new(n: usize) -> Self {
        WorkerLimit { free: Mutex::new(n), freed: Condvar::new() }
    }

    /// Waits up to `wait` for a free slot. `None` if none was freed in time.
    fn acquire(&'static self, wait: Duration) -> Option<Slot> {
        let deadline = Instant::now() + wait;
        let mut free = self.free.lock().unwrap_or_else(|e| e.into_inner());
        while *free == 0 {
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            free = self.freed.wait_timeout(free, deadline - now).unwrap_or_else(|e| e.into_inner()).0;
        }
        *free -= 1;
        Some(Slot(self))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut free = self.0.free.lock().unwrap_or_else(|e| e.into_inner());
        *free += 1;
        self.0.freed.notify_one();
    }
}

/// Runs `f` on the bytes that `Lock` reported and returns its result. A buffer without an address
/// or without bytes is an error: the slice is never built from a null pointer, and it does not
/// outlive `f`.
pub(crate) fn with_locked<R>(ptr: *const u8, len: u32, f: impl FnOnce(&[u8]) -> R) -> io::Result<R> {
    if ptr.is_null() || len == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "cuadro de tamaño inesperado"));
    }
    // SAFETY: ptr is non-null and Lock reported len readable bytes at it; they are valid until the caller unlocks the buffer, and the slice is used only inside f, before that.
    Ok(f(unsafe { std::slice::from_raw_parts(ptr, len as usize) }))
}

/// `true` if a frame of `w` x `h` pixels is within the decode budget (the same limit WIC applies).
pub(crate) fn frame_within_budget(w: u32, h: u32) -> bool {
    w as u64 * h as u64 <= crate::wic::MAX_DECODE_PIXELS
}

/// Slots for the Media Foundation and decoding jobs of the whole process.
static JOBS: WorkerLimit = WorkerLimit::new(4);

/// Runs `f` in its own thread and waits at most `timeout`. A panic inside becomes
/// an error.
pub(crate) fn with_timeout<T: Send + 'static>(
    timeout: Duration,
    what: &'static str,
    f: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    with_timeout_in(&JOBS, timeout, what, f)
}

/// [`with_timeout`] with its own slots. The job waits for a slot (up to `timeout`) and holds it
/// until its thread ends; when none is free the job is refused without starting a thread.
pub(crate) fn with_timeout_in<T: Send + 'static>(
    limit: &'static WorkerLimit,
    timeout: Duration,
    what: &'static str,
    f: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let slot = limit
        .acquire(timeout)
        .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "hay demasiados trabajos de video en curso; espera a que terminen"))?;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new().name(format!("acervo-{what}")).spawn(move || {
        let _slot = slot;
        let r = catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err(io::Error::other("fallo interno de Media Foundation")));
        let _ = tx.send(r);
    })?;
    match rx.recv_timeout(timeout) {
        Ok(r) => r,
        Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, format!("Windows tardó más de {} s en leer el video", timeout.as_secs()))),
    }
}

/// Four-letter code of a Media Foundation format GUID (those derived from a
/// FourCC or a WAVE tag: `XXXXXXXX-0000-0010-8000-00AA00389B71`).
fn fourcc_of(g: &GUID) -> Option<u32> {
    (g.data2 == 0 && g.data3 == 0x0010 && g.data4 == [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]).then_some(g.data1)
}

fn guid_label(g: &GUID) -> String {
    match fourcc_of(g) {
        Some(cc) if cc > 0xFFFF => {
            let b = cc.to_le_bytes();
            if b.iter().all(|c| c.is_ascii_graphic() || *c == b' ') {
                String::from_utf8_lossy(&b).trim().to_string()
            } else {
                format!("0x{cc:08X}")
            }
        }
        Some(tag) => format!("formato 0x{tag:04X}"),
        None => format!("{g:?}"),
    }
}

/// Video codec from the Media Foundation subtype.
pub fn video_codec(subtype: &GUID) -> VideoCodec {
    let s = *subtype;
    if s == MFVideoFormat_H264 || s == MFVideoFormat_H264_ES {
        return VideoCodec::H264;
    }
    if s == MFVideoFormat_HEVC || s == MFVideoFormat_H265 || s == MFVideoFormat_HEVC_ES {
        return VideoCodec::Hevc;
    }
    if s == MFVideoFormat_MPEG2 {
        return VideoCodec::Mpeg2;
    }
    if s == MFVideoFormat_MPG1 {
        return VideoCodec::Mpeg1;
    }
    if s == MFVideoFormat_MJPG {
        return VideoCodec::Mjpeg;
    }
    if s == MFVideoFormat_H263 {
        return VideoCodec::H263;
    }
    if [MFVideoFormat_WMV1, MFVideoFormat_WMV2, MFVideoFormat_WMV3, MFVideoFormat_WVC1].contains(&s) {
        return VideoCodec::Wmv;
    }
    if s == MFVideoFormat_VP80 {
        return VideoCodec::Vp8;
    }
    if s == MFVideoFormat_VP90 {
        return VideoCodec::Vp9;
    }
    if s == MFVideoFormat_AV1 {
        return VideoCodec::Av1;
    }
    if [MFVideoFormat_DVSD, MFVideoFormat_DV25, MFVideoFormat_DV50, MFVideoFormat_DVH1, MFVideoFormat_DVHD, MFVideoFormat_DVSL].contains(&s)
    {
        return VideoCodec::Dv;
    }
    if [MFVideoFormat_MP4V, MFVideoFormat_M4S2, MFVideoFormat_MP4S, MFVideoFormat_MP43].contains(&s) {
        return VideoCodec::Mpeg4Part2;
    }
    // DivX and Xvid arrive with their own FourCC.
    if let Some(cc) = fourcc_of(&s) {
        let up = cc.to_le_bytes().map(|c| c.to_ascii_uppercase());
        if [b"XVID", b"DIVX", b"DX50", b"FMP4"].iter().any(|k| up == **k) {
            return VideoCodec::Mpeg4Part2;
        }
        if [b"AVC1", b"X264"].iter().any(|k| up == **k) {
            return VideoCodec::H264;
        }
        if [b"HVC1", b"HEV1"].iter().any(|k| up == **k) {
            return VideoCodec::Hevc;
        }
    }
    VideoCodec::Other(guid_label(&s))
}

/// Audio codec from the Media Foundation subtype.
pub fn audio_codec(subtype: &GUID) -> AudioCodec {
    let s = *subtype;
    if s == MFAudioFormat_AAC || s == MFAudioFormat_ADTS {
        AudioCodec::Aac
    } else if s == MFAudioFormat_MP3 {
        AudioCodec::Mp3
    } else if s == MFAudioFormat_MPEG {
        AudioCodec::Mpeg
    } else if s == MFAudioFormat_PCM || s == MFAudioFormat_Float || s == MFAudioFormat_LPCM {
        AudioCodec::Pcm
    } else if s == MFAudioFormat_Dolby_AC3 || s == MFAudioFormat_Dolby_AC3_SPDIF {
        AudioCodec::Ac3
    } else if s == MFAudioFormat_Dolby_DDPlus {
        AudioCodec::Eac3
    } else if s == MFAudioFormat_AMR_NB || s == MFAudioFormat_AMR_WB || s == MFAudioFormat_AMR_WP {
        AudioCodec::Amr
    } else if s == MFAudioFormat_WMAudioV8 || s == MFAudioFormat_WMAudioV9 || s == MFAudioFormat_WMAudio_Lossless {
        AudioCodec::Wma
    } else if s == MFAudioFormat_Opus {
        AudioCodec::Opus
    } else if s == MFAudioFormat_Vorbis {
        AudioCodec::Vorbis
    } else if s == MFAudioFormat_FLAC {
        AudioCodec::Flac
    } else if s == MFAudioFormat_ALAC {
        AudioCodec::Alac
    } else {
        AudioCodec::Other(guid_label(&s))
    }
}

pub(crate) fn hi_lo(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

pub(crate) fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

pub(crate) fn open_reader(path: &Path, attrs: Option<&IMFAttributes>) -> io::Result<IMFSourceReader> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no es un archivo"));
    }
    if meta.len() == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "el archivo está vacío"));
    }
    let abs = std::path::absolute(path)?;
    let url = HSTRING::from(abs.as_os_str());
    // SAFETY: url is a live HSTRING with the absolute path and attrs is a live attribute object borrowed for the call; the returned reader is owned by the caller.
    unsafe { MFCreateSourceReaderFromURL(&url, attrs) }.map_err(|e| {
        if e.code() == MF_E_UNSUPPORTED_BYTESTREAM_TYPE {
            io::Error::new(io::ErrorKind::InvalidData, "Windows no reconoce el formato del archivo")
        } else {
            io::Error::new(io::ErrorKind::InvalidData, format!("Windows no pudo abrir el video: {}", to_io(e)))
        }
    })
}

/// Indexes of the first video and audio tracks.
pub(crate) fn find_streams(reader: &IMFSourceReader) -> (Option<u32>, Option<u32>) {
    let (mut video, mut audio) = (None, None);
    for i in 0..64u32 {
        // SAFETY: reader is the live source reader of this function; the media type returned is owned by the binding t, dropped at the end of the iteration.
        let Ok(t) = (unsafe { reader.GetNativeMediaType(i, 0) }) else { break };
        // SAFETY: t is the live media type obtained just above; MF_MT_MAJOR_TYPE is a static key and the GUID is read only on success.
        let Ok(major) = (unsafe { t.GetGUID(&MF_MT_MAJOR_TYPE) }) else { continue };
        if major == MFMediaType_Video && video.is_none() {
            video = Some(i);
        } else if major == MFMediaType_Audio && audio.is_none() {
            audio = Some(i);
        }
    }
    (video, audio)
}

/// The duration in 100 ns units, read only from an unsigned 64-bit variant: the union member is
/// meaningless for any other type.
fn duration_from_variant(vt: VARENUM, value: u64) -> u64 {
    if vt == VT_UI8 {
        value
    } else {
        0
    }
}

pub(crate) fn duration_of(reader: &IMFSourceReader) -> u64 {
    // SAFETY: reader is borrowed for the call; pv is a PROPVARIANT that PropVariantClear releases after its value is copied out.
    unsafe {
        let Ok(mut pv) = reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION) else {
            return 0;
        };
        let d = duration_from_variant(pv.Anonymous.Anonymous.vt, pv.Anonymous.Anonymous.Anonymous.uhVal);
        let _ = PropVariantClear(&mut pv);
        d
    }
}

/// Rotation to display upright, in clockwise degrees. Media Foundation exposes it as
/// `MF_MT_VIDEO_ROTATION` from the MP4/MOV `tkhd` matrix; the documentation
/// describes it as the counterclockwise rotation the content has, which is the clockwise turn
/// that must be applied to see it upright (a phone held vertically gives 90). The test
/// `rotated_phone_video_comes_out_upright` pins this direction with a real file.
pub(crate) fn rotation_of(t: &IMFMediaType) -> u32 {
    // SAFETY: t is the live IMFMediaType passed by the caller; MF_MT_VIDEO_ROTATION is a static key and the value is read only on success.
    normalize_rotation(unsafe { t.GetUINT32(&MF_MT_VIDEO_ROTATION) }.unwrap_or(0) as i64)
}

fn probe_now(path: &Path) -> io::Result<VideoProbe> {
    let _mf = MfSession::start()?;
    let reader = open_reader(path, None)?;
    let (v, a) = find_streams(&reader);
    let mut out = VideoProbe { duration_100ns: duration_of(&reader), ..Default::default() };
    if let Some(i) = v {
        // SAFETY: reader is the live source reader of this function; the media type returned is owned by t.
        let t = unsafe { reader.GetNativeMediaType(i, 0) }.map_err(to_io)?;
        // SAFETY: t is the live media type obtained just above; the key is a static GUID and the value is read only on success.
        let sub = unsafe { t.GetGUID(&MF_MT_SUBTYPE) }.map_err(to_io)?;
        out.video = Some(video_codec(&sub));
        // SAFETY: t is the live media type obtained just above; the key is a static UINT64 attribute and unwrap_or covers failure.
        let (w, h) = hi_lo(unsafe { t.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0));
        out.width = w;
        out.height = h;
        out.rotation = rotation_of(&t);
    }
    if let Some(i) = a {
        // SAFETY: reader is the live source reader of this function; the media type returned is owned by t.
        let t = unsafe { reader.GetNativeMediaType(i, 0) }.map_err(to_io)?;
        // SAFETY: t is the live media type obtained just above; the key is a static GUID and the value is read only on success.
        let sub = unsafe { t.GetGUID(&MF_MT_SUBTYPE) }.map_err(to_io)?;
        out.audio = Some(audio_codec(&sub));
    }
    Ok(out)
}

/// Opens the video with Media Foundation and says which codecs, size, rotation and duration it has.
/// It never takes more than `timeout`.
pub fn probe(path: &Path, timeout: Duration) -> io::Result<VideoProbe> {
    let p = path.to_path_buf();
    with_timeout(timeout, "sondeo-video", move || probe_now(&p))
}

/// Packed copy (stride = width) of an NV12 frame of `w`x`h` with stride `stride` and the UV
/// plane in `uv`.
pub fn compact_nv12(data: &[u8], w: usize, h: usize, stride: usize, uv: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h * 3 / 2);
    for y in 0..h {
        out.extend_from_slice(&data[y * stride..y * stride + w]);
    }
    for y in 0..h / 2 {
        out.extend_from_slice(&data[uv + y * stride..uv + y * stride + w]);
    }
    out
}

/// Locates the planes of an NV12 frame of `w`x`h` in a buffer of `len` bytes. Returns
/// `(stride, offset of the UV plane)`. The buffer may carry padded rows (stride
/// greater than the width) or extra alignment rows at the end of the Y plane.
pub fn nv12_layout(len: usize, w: usize, h: usize, stride_hint: usize) -> Option<(usize, usize)> {
    if w == 0 || h == 0 {
        return None;
    }
    let stride = if len == w * h * 3 / 2 { w } else { stride_hint.max(w) };
    // Real height of the Y plane (with alignment rows): len = stride * height * 3 / 2.
    let rows = len * 2 / (3 * stride);
    if rows < h || stride * rows + stride * (h / 2) > len {
        return None;
    }
    Some((stride, stride * rows))
}

/// Options of the compatible copy.
#[derive(Clone, Copy, Debug)]
pub struct TranscodeOptions {
    /// Ask for hardware encoders (if they fail, it is retried in software).
    pub hardware: bool,
    /// With no progress during this time, it is considered hung.
    pub stall_timeout: Duration,
    /// Run with background priority (CPU and disk), so as not to compete with the rest.
    pub low_priority: bool,
}

impl Default for TranscodeOptions {
    fn default() -> Self {
        Self { hardware: true, stall_timeout: STALL_TIMEOUT, low_priority: false }
    }
}

/// Result of the conversion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscodeReport {
    /// Size of the copy (already rotated).
    pub width: u32,
    pub height: u32,
    pub rotation: u32,
    pub duration_100ns: u64,
    pub has_audio: bool,
    pub hardware: bool,
}

/// Error with the stage where it happened: only the preparation ones are retried with another
/// configuration (retrying midway through a long video would double the time).
struct Failure {
    setup: bool,
    error: io::Error,
}

fn setup<T>(r: windows::core::Result<T>, what: &str) -> Result<T, Failure> {
    r.map_err(|e| Failure { setup: true, error: io::Error::other(format!("{what}: {}", to_io(e))) })
}

fn streaming<T>(r: windows::core::Result<T>, what: &str) -> Result<T, Failure> {
    r.map_err(|e| Failure { setup: false, error: io::Error::new(io::ErrorKind::InvalidData, format!("{what}: {}", to_io(e))) })
}

struct Plan {
    reader: IMFSourceReader,
    v_index: u32,
    a_index: Option<u32>,
    /// Decoded size (before rotating) and suggested stride.
    dw: u32,
    dh: u32,
    stride: u32,
    rotation: u32,
    fps: (u32, u32),
    duration: u64,
    audio_in: Option<IMFMediaType>,
}

pub(crate) fn attributes(n: u32) -> windows::core::Result<IMFAttributes> {
    let mut a = None;
    // SAFETY: a is a local Option that the call fills in; n is a plain count and the result is propagated with ?.
    unsafe { MFCreateAttributes(&mut a, n)? };
    a.ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_POINTER))
}

pub(crate) fn pcm_type(rate: u32, channels: u32) -> windows::core::Result<IMFMediaType> {
    // SAFETY: t is created here and owned by this block; the SetGUID and SetUINT32 calls use static keys and plain values, and each result is propagated with ?.
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels)?;
        t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, channels * 2)?;
        t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, rate * channels * 2)?;
        Ok(t)
    }
}

/// Configures the reader: NV12 video at the copy's size (Media Foundation's video processor
/// scales, deinterlaces and corrects the aspect ratio) and 16-bit PCM audio
/// accepted by the AAC encoder (44.1 or 48 kHz, mono or stereo). If the audio cannot be
/// converted, the copy is left without audio.
fn plan(src: &Path, want_audio: bool) -> Result<Plan, Failure> {
    let attrs = setup(attributes(2), "atributos del lector")?;
    // SAFETY: attrs is a live attribute object owned by the caller; the key is a static GUID and the value a plain u32.
    setup(unsafe { attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1) }, "procesador de video")?;
    let reader = open_reader(src, Some(&attrs)).map_err(|error| Failure { setup: false, error })?;
    let (v, a) = find_streams(&reader);
    let Some(v_index) = v else {
        return Err(Failure { setup: false, error: io::Error::new(io::ErrorKind::InvalidData, "el archivo no tiene pista de video") });
    };
    // SAFETY: reader is the live source reader of this function; the stream selection takes plain values and the video result is propagated.
    unsafe {
        let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
        setup(reader.SetStreamSelection(v_index, true), "pista de video")?;
    }
    // SAFETY: reader is the live source reader of this function; v_index is an index returned by the stream scan above; the media type is owned by native.
    let native = setup(unsafe { reader.GetNativeMediaType(v_index, 0) }, "tipo de video")?;
    // SAFETY: native is the live media type obtained above; the key is a static UINT64 attribute and unwrap_or covers failure.
    let (w, h) = hi_lo(unsafe { native.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0));
    if w == 0 || h == 0 || w > 16384 || h > 16384 {
        return Err(Failure { setup: false, error: io::Error::new(io::ErrorKind::InvalidData, "el video no declara un tamaño válido") });
    }
    // SAFETY: native is the live media type obtained above; the key is a static UINT64 attribute and unwrap_or covers failure.
    let (pn, pd) = hi_lo(unsafe { native.GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO) }.unwrap_or(pack(1, 1)));
    // SAFETY: native is the live media type obtained above; the key is a static UINT64 attribute and unwrap_or covers failure.
    let fps = match hi_lo(unsafe { native.GetUINT64(&MF_MT_FRAME_RATE) }.unwrap_or(0)) {
        (n, d) if n > 0 && d > 0 && (n as f64 / d as f64) <= 240.0 => (n, d),
        _ => (30, 1),
    };
    let rotation = rotation_of(&native);
    let (tw, th) = proxy_size(w, h, pn, pd);
    let (tw, th) = rotated_size(tw, th, rotation);
    // SAFETY: the NV12 media type is built in the closure below and owned by it; the closure's result is converted to a Result, so nothing escapes the block.
    let out = unsafe {
        setup(
            (|| -> windows::core::Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, pack(tw, th))?;
                t.SetUINT64(&MF_MT_FRAME_RATE, pack(fps.0, fps.1))?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                // The reader's video processor rotates the frame according to the input's
                // rotation: it is asked for the already-rotated size and no pending rotation. (Tested:
                // even if the output declares the same rotation as the input, it rotates anyway.)
                t.SetUINT32(&MF_MT_VIDEO_ROTATION, 0)?;
                Ok(t)
            })(),
            "tipo de salida de video",
        )?
    };
    // SAFETY: reader is the live source reader of this function; out is the owned media type built above, passed by reference for the call.
    unsafe { reader.SetCurrentMediaType(v_index, None, &out) }.map_err(|e| Failure {
        setup: false,
        error: io::Error::new(io::ErrorKind::Unsupported, format!("Windows no tiene un decodificador para este video: {}", to_io(e))),
    })?;
    // SAFETY: reader is the live source reader of this function; the current media type returned is owned by cur.
    let cur = setup(unsafe { reader.GetCurrentMediaType(v_index) }, "tipo de video actual")?;
    // SAFETY: cur is the live current media type obtained above; the key is a static UINT64 attribute and unwrap_or covers failure.
    let (dw, dh) = hi_lo(unsafe { cur.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(pack(tw, th)));
    // SAFETY: cur is the live current media type obtained above; the key is a static UINT32 attribute and unwrap_or covers failure.
    let stride = (unsafe { cur.GetUINT32(&MF_MT_DEFAULT_STRIDE) }.unwrap_or(dw) as i32).unsigned_abs();

    let mut a_index = None;
    let mut audio_in = None;
    if let (Some(ai), true) = (a, want_audio) {
        // SAFETY: reader is the live source reader of this function; ai is an audio stream index found above; the media type returned is owned by native.
        let native = unsafe { reader.GetNativeMediaType(ai, 0) }.ok();
        // SAFETY: native is the live media type obtained above (if any); the key is a static UINT32 attribute and the value is read only on success.
        let rate = native.as_ref().and_then(|t| unsafe { t.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }.ok()).unwrap_or(48_000);
        // SAFETY: native is the live media type obtained above (if any); the key is a static UINT32 attribute and the value is read only on success.
        let ch = native.as_ref().and_then(|t| unsafe { t.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }.ok()).unwrap_or(2);
        let rate = if rate == 44_100 || rate == 48_000 { rate } else { 48_000 };
        let ch = if ch == 1 { 1 } else { 2 };
        // SAFETY: the stream selection is changed on the reader owned by this function; the result is ignored because the audio stream is optional.
        unsafe {
            let _ = reader.SetStreamSelection(ai, true);
        }
        for (r, c) in [(rate, ch), (48_000, 2), (44_100, 2)] {
            // SAFETY: reader is the live source reader; the media type t comes from pcm_type and is borrowed for the call; the result is checked with is_ok.
            let ok = pcm_type(r, c).and_then(|t| unsafe { reader.SetCurrentMediaType(ai, None, &t) });
            if ok.is_ok() {
                // SAFETY: reader is the live source reader; the media type returned is owned by t and kept only if the call succeeded.
                if let Ok(t) = unsafe { reader.GetCurrentMediaType(ai) } {
                    a_index = Some(ai);
                    audio_in = Some(t);
                    break;
                }
            }
        }
        if a_index.is_none() {
            // SAFETY: the stream selection is changed on the reader owned by this function; the result is ignored because the audio stream is optional.
            unsafe {
                let _ = reader.SetStreamSelection(ai, false);
            }
        }
    }
    Ok(Plan { duration: duration_of(&reader), reader, v_index, a_index, dw, dh, stride, rotation, fps, audio_in })
}

pub(crate) fn video_type(subtype: &GUID, w: u32, h: u32, fps: (u32, u32)) -> windows::core::Result<IMFMediaType> {
    // SAFETY: t is created here and owned by this block; the SetGUID, SetUINT32 and SetUINT64 calls use static keys and plain values, and each result is propagated with ?.
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pack(fps.0, fps.1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        Ok(t)
    }
}

struct Writer {
    writer: IMFSinkWriter,
    /// Output file: closed explicitly to release it before renaming.
    file: IMFByteStream,
    video: u32,
    audio: Option<u32>,
}

impl Drop for Writer {
    fn drop(&mut self) {
        // SAFETY: the byte stream is owned by Writer and closed once, in Drop, before the writer's other interfaces are released.
        unsafe {
            let _ = self.file.Close();
        }
    }
}

fn make_writer(dst: &Path, p: &Plan, hardware: bool) -> Result<Writer, Failure> {
    let (ow, oh) = (p.dw, p.dh);
    let attrs = setup(attributes(3), "atributos del escritor")?;
    // SAFETY: attrs is a live attribute object owned by make_writer; the keys are static GUIDs and the values are plain.
    unsafe {
        setup(attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4), "contenedor MP4")?;
        setup(attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, hardware as u32), "hardware")?;
    }
    // The file is opened separately so it can be closed before renaming. (MF_MPEG4SINK_MOOV_BEFORE_MDAT
    // is not used: in tests it left copies without readable frames.)
    let url = HSTRING::from(dst.as_os_str());
    let file = setup(
        // SAFETY: url is a live HSTRING of the destination path and MFCreateFile only reads the flags; the returned byte stream is owned by the caller.
        unsafe { MFCreateFile(MF_ACCESSMODE_READWRITE, MF_OPENMODE_DELETE_IF_EXIST, MF_FILEFLAGS_NONE, &url) },
        "no se pudo crear la copia",
    )?;
    // SAFETY: url is the destination HSTRING; file and attrs are live objects borrowed for the call; the returned sink writer is owned by the caller.
    let writer = setup(unsafe { MFCreateSinkWriterFromURL(None, &file, &attrs) }, "no se pudo crear la copia")?;
    let fps = p.fps.0 as f64 / p.fps.1.max(1) as f64;
    let out = setup(video_type(&MFVideoFormat_H264, ow, oh, p.fps), "tipo H.264")?;
    // SAFETY: out is the live output media type built above; the key is a static UINT32 and proxy_bitrate returns a plain value.
    setup(unsafe { out.SetUINT32(&MF_MT_AVG_BITRATE, proxy_bitrate(ow, oh, fps)) }, "tasa de bits")?;
    // SAFETY: writer is the live sink writer of this function; out is a live media type passed by reference; the returned stream index is owned by the caller.
    let video = setup(unsafe { writer.AddStream(&out) }, "pista H.264")?;
    let input = setup(video_type(&MFVideoFormat_NV12, ow, oh, p.fps), "tipo NV12")?;
    // SAFETY: input is the live NV12 media type built above; the key is a static UINT32 and ow is a plain value.
    setup(unsafe { input.SetUINT32(&MF_MT_DEFAULT_STRIDE, ow) }, "paso")?;
    // SAFETY: writer is the live sink writer; the input media type is live for the call; the result is propagated with ?.
    setup(unsafe { writer.SetInputMediaType(video, &input, None) }, "codificador H.264")?;
    let mut audio = None;
    if let Some(ain) = &p.audio_in {
        // SAFETY: ain is the live audio media type from the reader; the key is a static UINT32 and the value is read only on success.
        let rate = unsafe { ain.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }.unwrap_or(48_000);
        // SAFETY: ain is the live audio media type from the reader; the key is a static UINT32 and the value is read only on success.
        let ch = unsafe { ain.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }.unwrap_or(2);
        // SAFETY: the AAC media type is built in the closure below and owned by it; the closure's result is converted to a Result, so nothing escapes the block.
        let aac = unsafe {
            setup(
                (|| -> windows::core::Result<IMFMediaType> {
                    let t = MFCreateMediaType()?;
                    t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                    t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
                    t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                    t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
                    t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, ch)?;
                    // 128 kb/s in stereo, 96 kb/s in mono (values the encoder accepts).
                    t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, if ch == 1 { 12_000 } else { 16_000 })?;
                    t.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
                    Ok(t)
                })(),
                "tipo AAC",
            )?
        };
        // SAFETY: writer is the live sink writer; aac is the live output type built above and is passed by reference for the call; the stream index is owned by the caller.
        let a = setup(unsafe { writer.AddStream(&aac) }, "pista AAC")?;
        // SAFETY: writer is the live sink writer; ain is the live audio input type borrowed for the call.
        setup(unsafe { writer.SetInputMediaType(a, ain, None) }, "codificador AAC")?;
        audio = Some(a);
    }
    // SAFETY: writer is the live sink writer of this function; BeginWriting takes no pointers and the result is propagated with ?.
    setup(unsafe { writer.BeginWriting() }, "inicio de la escritura")?;
    Ok(Writer { writer, file, video, audio })
}

/// Packed copy of the frame's NV12.
fn frame_bytes(sample: &IMFSample, p: &Plan) -> Result<Vec<u8>, Failure> {
    // SAFETY: sample is a live IMFSample borrowed from the caller; the contiguous buffer returned is owned by this function and released when it goes out of scope.
    let buf = streaming(unsafe { sample.ConvertToContiguousBuffer() }, "cuadro")?;
    let (w, h) = (p.dw as usize, p.dh as usize);
    // SAFETY: buf is the live contiguous buffer above; ptr and len are out-parameters of Lock, valid until the matching Unlock; with_locked builds the slice only for a non-null pointer and uses it before Unlock.
    unsafe {
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        streaming(buf.Lock(&mut ptr, None, Some(&mut len)), "cuadro")?;
        let locked = with_locked(ptr, len, |data| {
            nv12_layout(data.len(), w, h, p.stride as usize).map(|(stride, uv)| compact_nv12(data, w, h, stride, uv))
        });
        let _ = buf.Unlock();
        let out = locked.map_err(|error| Failure { setup: false, error })?;
        out.ok_or_else(|| Failure { setup: false, error: io::Error::new(io::ErrorKind::InvalidData, "cuadro de tamaño inesperado") })
    }
}

pub(crate) fn nv12_sample(bytes: &[u8], time: i64, duration: i64) -> windows::core::Result<IMFSample> {
    // SAFETY: buffer is the live buffer created above and the copy writes exactly bytes.len() bytes, the size it was allocated with; Unlock runs before the length is set.
    unsafe {
        let buffer = MFCreateMemoryBuffer(bytes.len() as u32)?;
        let mut ptr = std::ptr::null_mut();
        buffer.Lock(&mut ptr, None, None)?;
        if ptr.is_null() {
            return Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_POINTER));
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(bytes.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(time)?;
        sample.SetSampleDuration(duration)?;
        Ok(sample)
    }
}

fn interrupted() -> Failure {
    Failure { setup: false, error: io::Error::new(io::ErrorKind::Interrupted, "conversión cancelada") }
}

fn run(
    src: &Path,
    dst: &Path,
    hardware: bool,
    want_audio: bool,
    cancel: &AtomicBool,
    tick: &dyn Fn(f64),
) -> Result<TranscodeReport, Failure> {
    let p = plan(src, want_audio)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(interrupted());
    }
    let w = make_writer(dst, &p, hardware)?;
    let frame_100ns = (10_000_000u64 * p.fps.1 as u64 / p.fps.0.max(1) as u64) as i64;
    let mut base: Option<i64> = None;
    let mut video_done = false;
    let mut audio_done = w.audio.is_none();
    let mut frames = 0u64;
    let mut last_pct = -1i64;
    while !(video_done && audio_done) {
        if cancel.load(Ordering::Relaxed) {
            return Err(interrupted());
        }
        let (mut index, mut flags, mut ts) = (0u32, 0u32, 0i64);
        let mut sample: Option<IMFSample> = None;
        streaming(
            // SAFETY: p.reader is the live source reader of the surrounding plan; index, flags and ts are out-parameters of this function; sample is taken only if the call succeeded.
            unsafe {
                p.reader.ReadSample(
                    MF_SOURCE_READER_ANY_STREAM.0 as u32,
                    0,
                    Some(&mut index),
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample),
                )
            },
            "lectura del video",
        )?;
        if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            return Err(Failure { setup: false, error: io::Error::new(io::ErrorKind::InvalidData, "el video está dañado") });
        }
        let is_video = index == p.v_index;
        let out_stream = if is_video {
            Some(w.video)
        } else if Some(index) == p.a_index {
            w.audio
        } else {
            None
        };
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 && is_video {
            // SAFETY: p.reader is the live source reader of the surrounding plan; the media type returned is owned by cur and read only on success.
            let cur = streaming(unsafe { p.reader.GetCurrentMediaType(index) }, "tipo de video")?;
            // SAFETY: cur is the live current media type obtained just above; the key is a static UINT64 attribute and unwrap_or covers failure.
            if hi_lo(unsafe { cur.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0)) != (p.dw, p.dh) {
                return Err(Failure {
                    setup: false,
                    error: io::Error::new(io::ErrorKind::Unsupported, "el video cambia de tamaño a mitad"),
                });
            }
        }
        if let (Some(s), Some(out)) = (sample, out_stream) {
            // SAFETY: s is the live sample borrowed from the caller; GetSampleTime writes into a plain value and unwrap_or covers failure.
            let t = unsafe { s.GetSampleTime() }.unwrap_or(ts);
            let b = *base.get_or_insert(t);
            let rel = (t - b).max(0);
            if is_video {
                // SAFETY: s is the live sample borrowed from the caller; GetSampleDuration writes into a plain value and the result is filtered before use.
                let d = unsafe { s.GetSampleDuration() }.ok().filter(|d| *d > 0).unwrap_or(frame_100ns);
                let bytes = frame_bytes(&s, &p)?;
                let ns = streaming(nv12_sample(&bytes, rel, d), "cuadro")?;
                // An encoder (hardware) that fails on the first frame counts as a
                // preparation error: it is retried in software.
                // SAFETY: w.writer is the live sink writer and ns the sample built above, both borrowed for the call; the result is mapped to a Failure.
                unsafe { w.writer.WriteSample(out, &ns) }.map_err(|e| Failure {
                    setup: frames == 0,
                    error: io::Error::new(io::ErrorKind::InvalidData, format!("codificación H.264: {}", to_io(e))),
                })?;
                frames += 1;
            } else {
                // SAFETY: s is the live sample borrowed from the caller; SetSampleTime takes a plain value and the result is propagated with ?.
                streaming(unsafe { s.SetSampleTime(rel) }, "audio")?;
                // SAFETY: w.writer is the live sink writer and s the live audio sample borrowed for the call; the result is propagated with ?.
                streaming(unsafe { w.writer.WriteSample(out, &s) }, "codificación AAC")?;
            }
            if p.duration > 0 {
                let pct = ((rel as f64 / p.duration as f64) * 100.0).clamp(0.0, 99.0) as i64;
                if pct != last_pct {
                    last_pct = pct;
                    tick(pct as f64 / 100.0);
                }
            } else {
                tick(-1.0);
            }
        } else if flags & MF_SOURCE_READERF_STREAMTICK.0 as u32 != 0 {
            if let (Some(out), Some(b)) = (out_stream, base) {
                // SAFETY: w.writer is the live sink writer; SendStreamTick takes plain values and its result is ignored because the tick is advisory.
                let _ = unsafe { w.writer.SendStreamTick(out, (ts - b).max(0)) };
            }
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            if is_video {
                video_done = true;
            } else if Some(index) == p.a_index {
                audio_done = true;
            }
        }
    }
    if frames == 0 {
        return Err(Failure { setup: false, error: io::Error::new(io::ErrorKind::InvalidData, "el video no tiene cuadros legibles") });
    }
    // SAFETY: w.writer is the live sink writer of this function; Finalize takes no pointers and the result is propagated with ?.
    streaming(unsafe { w.writer.Finalize() }, "cierre de la copia")?;
    let has_audio = w.audio.is_some();
    drop(w);
    Ok(TranscodeReport { width: p.dw, height: p.dh, rotation: p.rotation, duration_100ns: p.duration, has_audio, hardware })
}

fn transcode_now(src: &Path, dst: &Path, opts: TranscodeOptions, cancel: &AtomicBool, tick: &dyn Fn(f64)) -> io::Result<TranscodeReport> {
    let _mf = MfSession::start()?;
    let attempts: &[(bool, bool)] =
        if opts.hardware { &[(true, true), (false, true), (false, false)] } else { &[(false, true), (false, false)] };
    let mut last = io::Error::other("sin intentos");
    for &(hw, audio) in attempts {
        let _ = std::fs::remove_file(dst);
        match run(src, dst, hw, audio, cancel, tick) {
            Ok(r) => return Ok(r),
            Err(f) => {
                let _ = std::fs::remove_file(dst);
                if !f.setup {
                    return Err(f.error);
                }
                last = f.error;
            }
        }
    }
    Err(last)
}

/// Converts `src` into an H.264 + AAC copy in MP4 written to `dst` (which is overwritten; the
/// caller writes it to a temporary and renames it). `progress` receives the fraction done
/// (0..1, or negative if the duration is unknown). It stops with `cancel` and fails if
/// `opts.stall_timeout` passes without advancing. It never modifies `src`.
pub fn transcode(
    src: &Path,
    dst: &Path,
    opts: TranscodeOptions,
    cancel: Arc<AtomicBool>,
    progress: Arc<dyn Fn(f64) + Send + Sync>,
) -> io::Result<TranscodeReport> {
    let (src, dst) = (src.to_path_buf(), dst.to_path_buf());
    let c = cancel.clone();
    watched("acervo-conversion-video", opts.stall_timeout, opts.low_priority, cancel, progress, move |tick| {
        transcode_now(&src, &dst, opts, &c, tick)
    })
}

/// Runs `work` in its own thread and watches that it advances: `work` receives the progress function, and
/// each call counts as a heartbeat. If `stall` passes without heartbeats, it cancels and returns an error without
/// waiting for the thread (Media Foundation may stay blocked with a damaged file); if
/// cancelled and the thread does not return in 5 s, it is not awaited either. A panic becomes an error.
pub(crate) fn watched<T: Send + 'static>(
    name: &str,
    stall: Duration,
    low_priority: bool,
    cancel: Arc<AtomicBool>,
    progress: Arc<dyn Fn(f64) + Send + Sync>,
    work: impl FnOnce(&dyn Fn(f64)) -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let start = Instant::now();
    let beat = Arc::new(AtomicU64::new(0));
    let (tx, rx) = mpsc::channel();
    {
        let beat = beat.clone();
        std::thread::Builder::new().name(name.into()).spawn(move || {
            if low_priority {
                background_priority();
            }
            let tick = |f: f64| {
                beat.store(start.elapsed().as_millis() as u64, Ordering::Relaxed);
                progress(f);
            };
            let r = catch_unwind(AssertUnwindSafe(|| work(&tick)))
                .unwrap_or_else(|_| Err(io::Error::other("fallo interno de Media Foundation")));
            let _ = tx.send(r);
        })?;
    }
    loop {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(r) => return r,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(io::Error::other("la conversión terminó de forma inesperada")),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let idle = start.elapsed().saturating_sub(Duration::from_millis(beat.load(Ordering::Relaxed)));
                if idle > stall {
                    cancel.store(true, Ordering::Relaxed);
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("la conversión no avanzó en {} s; el archivo puede estar dañado", stall.as_secs()),
                    ));
                }
                if cancel.load(Ordering::Relaxed) && idle > Duration::from_secs(5) {
                    // Cancelled and Media Foundation does not return: it is not awaited any longer.
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "conversión cancelada"));
                }
            }
        }
    }
}

/// Lowers the I/O and CPU priority of the current thread (Windows background mode) so
/// a background conversion does not compete with the import or the interface.
pub fn background_priority() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
    // SAFETY: SetThreadPriority is applied to this thread's pseudo-handle from GetCurrentThread, which is always valid; the priority change is advisory.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codecs_from_media_foundation_subtypes() {
        assert_eq!(video_codec(&MFVideoFormat_H264), VideoCodec::H264);
        assert_eq!(video_codec(&MFVideoFormat_HEVC), VideoCodec::Hevc);
        assert_eq!(video_codec(&MFVideoFormat_MPEG2), VideoCodec::Mpeg2);
        assert_eq!(video_codec(&MFVideoFormat_MJPG), VideoCodec::Mjpeg);
        assert_eq!(video_codec(&MFVideoFormat_WVC1), VideoCodec::Wmv);
        assert_eq!(video_codec(&MFVideoFormat_MP4V), VideoCodec::Mpeg4Part2);
        assert_eq!(video_codec(&MFVideoFormat_DVSD), VideoCodec::Dv);
        // Xvid by FourCC, without its own constant.
        let xvid = GUID::from_u128(0x44495658_0000_0010_8000_00aa00389b71);
        assert_eq!(video_codec(&xvid), VideoCodec::Mpeg4Part2);
        let raro = GUID::from_u128(0x5a595858_0000_0010_8000_00aa00389b71);
        assert_eq!(video_codec(&raro), VideoCodec::Other("XXYZ".into()));
        assert_eq!(audio_codec(&MFAudioFormat_AAC), AudioCodec::Aac);
        assert_eq!(audio_codec(&MFAudioFormat_Dolby_AC3), AudioCodec::Ac3);
        assert_eq!(audio_codec(&MFAudioFormat_LPCM), AudioCodec::Pcm);
        assert_eq!(audio_codec(&MFAudioFormat_AMR_NB), AudioCodec::Amr);
        assert_eq!(audio_codec(&MFAudioFormat_MPEG), AudioCodec::Mpeg);
        assert_eq!(audio_codec(&GUID::from_u128(0x00001234_0000_0010_8000_00aa00389b71)), AudioCodec::Other("formato 0x1234".into()));
    }

    #[test]
    fn nv12_frames_are_compacted() {
        // 4x2 with stride 6: Y in two rows and UV in one, with two padding bytes per row.
        let data = b"abcd__efgh__UVuv__";
        assert_eq!(compact_nv12(data, 4, 2, 6, 12), b"abcdefghUVuv");
        // With alignment rows between the planes.
        let data = b"abcdefgh????UVuv";
        assert_eq!(compact_nv12(data, 4, 2, 4, 12), b"abcdefghUVuv");
    }

    #[test]
    fn nv12_layout_handles_padding() {
        // Packed.
        assert_eq!(nv12_layout(4 * 2 * 3 / 2, 4, 2, 4), Some((4, 8)));
        // Stride with padding.
        assert_eq!(nv12_layout(8 * 2 * 3 / 2, 4, 2, 8), Some((8, 16)));
        // Alignment rows: 1088 instead of 1080.
        assert_eq!(nv12_layout(1920 * 1088 * 3 / 2, 1920, 1080, 1920), Some((1920, 1920 * 1088)));
        // Short.
        assert_eq!(nv12_layout(10, 4, 4, 4), None);
        assert_eq!(nv12_layout(10, 0, 4, 4), None);
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;

    static LIMIT: WorkerLimit = WorkerLimit::new(1);

    #[test]
    fn a_job_that_outlives_its_timeout_keeps_its_slot_and_no_new_thread_is_started() {
        let (release_tx, release_rx) = mpsc::channel::<()>();
        // Hangs until the test releases it: its timeout passes first.
        let first = with_timeout_in(&LIMIT, Duration::from_millis(50), "bloqueado", move || {
            let _ = release_rx.recv();
            Ok(1u8)
        });
        assert_eq!(first.unwrap_err().kind(), io::ErrorKind::TimedOut);
        // The orphan still holds the only slot: a new job is refused at once and never runs.
        let ran = Arc::new(AtomicBool::new(false));
        let flag = ran.clone();
        let started = Instant::now();
        let second = with_timeout_in(&LIMIT, Duration::from_millis(50), "nuevo", move || {
            flag.store(true, Ordering::SeqCst);
            Ok(2u8)
        });
        assert_eq!(second.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(!ran.load(Ordering::SeqCst), "no se crea un hilo más mientras el anterior sigue");
        // When the orphan ends, its slot is free again.
        release_tx.send(()).unwrap();
        let mut ok = Err(io::Error::other("no liberado"));
        for _ in 0..100 {
            ok = with_timeout_in(&LIMIT, Duration::from_millis(50), "tercero", || Ok(3u8));
            if ok.is_ok() {
                break;
            }
        }
        assert_eq!(ok.unwrap(), 3);
    }

    #[test]
    fn media_foundation_stays_started_while_any_session_is_alive() {
        let count = SessionCount::default();
        let starts = std::cell::Cell::new(0);
        let stops = std::cell::Cell::new(0);
        let start = || {
            starts.set(starts.get() + 1);
            Ok(())
        };
        let stop = || stops.set(stops.get() + 1);
        count.enter(start).unwrap();
        count.enter(start).unwrap();
        assert_eq!(starts.get(), 1, "una sola puesta en marcha");
        count.leave(stop);
        assert_eq!(stops.get(), 0, "el orphan sigue usando Media Foundation");
        count.leave(stop);
        assert_eq!(stops.get(), 1, "la última sesión la apaga");
    }

    #[test]
    fn frames_over_the_decode_budget_are_refused() {
        assert!(frame_within_budget(15_000, 15_000));
        assert!(!frame_within_budget(16_384, 16_384), "268 MP supera el presupuesto de WIC");
        assert!(frame_within_budget(16_384, 1_000));
        assert!(!frame_within_budget(u32::MAX, 2));
    }
}

#[cfg(test)]
mod duration_tests {
    use super::*;
    use windows::Win32::System::Variant::{VT_EMPTY, VT_I8, VT_UI8};

    #[test]
    fn duration_is_taken_only_from_an_unsigned_64_bit_variant() {
        assert_eq!(duration_from_variant(VT_UI8, 123), 123);
        assert_eq!(duration_from_variant(VT_EMPTY, 123), 0, "otro tipo de valor no es una duración");
        assert_eq!(duration_from_variant(VT_I8, 123), 0);
    }
}

#[cfg(test)]
mod lock_tests {
    use super::*;

    #[test]
    fn a_locked_buffer_without_address_or_bytes_is_an_error_not_a_slice() {
        let null = with_locked(std::ptr::null(), 16, |d| d.len());
        assert_eq!(null.unwrap_err().kind(), io::ErrorKind::InvalidData);
        let empty = [0u8; 4];
        assert_eq!(with_locked(empty.as_ptr(), 0, |d| d.len()).unwrap_err().kind(), io::ErrorKind::InvalidData);
        let data = [7u8, 8, 9, 10];
        assert_eq!(with_locked(data.as_ptr(), 3, |d| d.to_vec()).unwrap(), vec![7, 8, 9]);
    }
}
