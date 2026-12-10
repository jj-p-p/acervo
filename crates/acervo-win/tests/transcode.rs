//! Compatible video copy with Media Foundation (ADR-0021): real videos are generated in
//! a temporary folder (H.264 + AAC in MP4, with and without rotation, and WMV), converted, and it is
//! checked that the copy is a readable H.264 MP4 with the expected duration, size and orientation.
//! Damaged files must fail fast. Generating the test videos needs the Media Foundation encoders,
//! so those tests are `#[ignore]`d with the requirement in the reason (run them with
//! `--include-ignored`); missing encoders make them fail, never pass.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use acervo_core::video::{decide, AudioCodec, Playback, VideoCodec};
use acervo_win::transcode::{nv12_layout, probe, transcode, TranscodeOptions, TranscodeReport, PROBE_TIMEOUT};
use windows::core::{GUID, HSTRING};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

const W: u32 = 320;
const H: u32 = 240;
const FRAMES: i64 = 60; // 2 s a 30 cuadros/s
const TEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Runs `f` with a time limit: a hung test fails instead of blocking the suite.
fn within<T: Send + 'static>(limit: Duration, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(limit).expect("la prueba superó su límite de tiempo")
}

fn mf_start() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).unwrap();
    }
}

fn video_type(subtype: &GUID) -> windows::core::Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, ((W as u64) << 32) | H as u64)?;
        t.SetUINT64(&MF_MT_FRAME_RATE, (30u64 << 32) | 1)?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
        Ok(t)
    }
}

fn audio_type(subtype: &GUID) -> windows::core::Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        if *subtype == MFAudioFormat_PCM {
            t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
            t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 48_000 * 4)?;
        } else {
            t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16_000)?;
        }
        Ok(t)
    }
}

/// Writes a 2 s video: top half orange (light) and bottom half blue (dark),
/// with stereo audio if requested. `Err` if this machine does not have the encoder.
fn make_video(path: &Path, video_out: &GUID, audio_out: Option<&GUID>) -> windows::core::Result<()> {
    mf_start();
    unsafe {
        let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path.as_os_str()), None, None)?;
        let out = video_type(video_out)?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, 2_000_000)?;
        let vs = writer.AddStream(&out)?;
        let input = video_type(&MFVideoFormat_RGB32)?;
        input.SetUINT32(&MF_MT_DEFAULT_STRIDE, W * 4)?;
        writer.SetInputMediaType(vs, &input, None)?;
        let mut audio = None;
        if let Some(sub) = audio_out {
            let a = writer.AddStream(&audio_type(sub)?)?;
            writer.SetInputMediaType(a, &audio_type(&MFAudioFormat_PCM)?, None)?;
            audio = Some(a);
        }
        writer.BeginWriting()?;
        let frame_len = W * H * 4;
        for i in 0..FRAMES {
            let buffer = MFCreateMemoryBuffer(frame_len)?;
            let mut ptr = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            let px = std::slice::from_raw_parts_mut(ptr, frame_len as usize);
            for y in 0..H {
                for x in 0..W {
                    let o = ((y * W + x) * 4) as usize;
                    let c: [u8; 4] = if y < H / 2 { [20, 120, 240, 0] } else { [230, 60, 20, 0] };
                    px[o..o + 4].copy_from_slice(&c);
                }
            }
            buffer.Unlock()?;
            buffer.SetCurrentLength(frame_len)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(i * 333_333)?;
            sample.SetSampleDuration(333_333)?;
            writer.WriteSample(vs, &sample)?;
            if let Some(a) = audio {
                // 1/30 s of a 440 Hz tone: 1600 16-bit stereo frames.
                let n = 1600u32;
                let buf = MFCreateMemoryBuffer(n * 4)?;
                let mut ptr = std::ptr::null_mut();
                buf.Lock(&mut ptr, None, None)?;
                let pcm = std::slice::from_raw_parts_mut(ptr as *mut i16, (n * 2) as usize);
                for k in 0..n {
                    let t = (i as f64 * n as f64 + k as f64) / 48_000.0;
                    let v = ((t * 440.0 * std::f64::consts::TAU).sin() * 8000.0) as i16;
                    pcm[(k * 2) as usize] = v;
                    pcm[(k * 2 + 1) as usize] = v;
                }
                buf.Unlock()?;
                buf.SetCurrentLength(n * 4)?;
                let s = MFCreateSample()?;
                s.AddBuffer(&buf)?;
                s.SetSampleTime(i * 333_333)?;
                s.SetSampleDuration(333_333)?;
                writer.WriteSample(a, &s)?;
            }
        }
        writer.Finalize()?;
    }
    Ok(())
}

/// Generates the test video; without the encoders the (hardware) test fails.
fn source(dir: &Path, name: &str, video_out: GUID, audio_out: Option<GUID>) -> PathBuf {
    let p = dir.join(name);
    let p2 = p.clone();
    if let Err(e) = within(TEST_TIMEOUT, move || make_video(&p2, &video_out, audio_out.as_ref()).map_err(|e| e.to_string())) {
        panic!("this hardware test needs Media Foundation to generate {name}: {e}");
    }
    p
}

/// Sets in the `tkhd` matrix the rotation of `deg` clockwise degrees with which
/// players must display the video, like the one a phone records (vertical, 90:
/// matrix [0 1; -1 0]).
fn set_rotation(path: &Path, deg: u32) {
    const ONE: u32 = 0x0001_0000;
    const MINUS_ONE: u32 = 0xFFFF_0000;
    let (a, b, c, d, tx, ty) = match deg {
        90 => (0, ONE, MINUS_ONE, 0, H << 16, 0),
        180 => (MINUS_ONE, 0, 0, MINUS_ONE, W << 16, H << 16),
        270 => (0, MINUS_ONE, ONE, 0, 0, W << 16),
        _ => unreachable!(),
    };
    let mut bytes = std::fs::read(path).unwrap();
    let pos = bytes.windows(4).position(|w| w == b"tkhd").expect("sin tkhd");
    let m = pos + if bytes[pos + 4] == 1 { 56 } else { 44 };
    for (k, v) in [a, b, 0, c, d, 0, tx, ty, 0x4000_0000].iter().enumerate() {
        bytes[m + k * 4..m + k * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    std::fs::write(path, bytes).unwrap();
}

fn run_transcode(src: &Path, dst: &Path) -> std::io::Result<TranscodeReport> {
    let (src, dst) = (src.to_path_buf(), dst.to_path_buf());
    within(TEST_TIMEOUT, move || transcode(&src, &dst, TranscodeOptions::default(), Arc::new(AtomicBool::new(false)), Arc::new(|_| {})))
}

/// Mean luma of the copy's first frame in four zones: (top, bottom, left,
/// right).
fn first_frame_luma(path: &Path) -> (u32, u32, f64, f64, f64, f64) {
    mf_start();
    unsafe {
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None).unwrap();
        let native = reader.GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0).unwrap();
        let fs = native.GetUINT64(&MF_MT_FRAME_SIZE).unwrap();
        let (w, h) = ((fs >> 32) as u32, fs as u32);
        let t = MFCreateMediaType().unwrap();
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).unwrap();
        reader.SetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, None, &t).unwrap();
        let cur = reader.GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32).unwrap();
        let stride = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).unwrap_or(w) as usize;
        loop {
            let mut flags = 0u32;
            let mut sample = None;
            reader.ReadSample(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0, None, Some(&mut flags), None, Some(&mut sample)).unwrap();
            assert_eq!(flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32, 0, "la copia no tiene cuadros");
            let Some(s) = sample else { continue };
            let buf = s.ConvertToContiguousBuffer().unwrap();
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            buf.Lock(&mut ptr, None, Some(&mut len)).unwrap();
            let data = std::slice::from_raw_parts(ptr, len as usize);
            let (stride, _) = nv12_layout(data.len(), w as usize, h as usize, stride).expect("cuadro NV12 inesperado");
            let mean = |x0: u32, x1: u32, y0: u32, y1: u32| {
                let mut sum = 0f64;
                for y in y0..y1 {
                    for x in x0..x1 {
                        sum += data[y as usize * stride + x as usize] as f64;
                    }
                }
                sum / ((x1 - x0) * (y1 - y0)) as f64
            };
            // Margins are left so as not to measure the edge between colors.
            let r = (
                w,
                h,
                mean(w / 4, 3 * w / 4, h / 16, 7 * h / 16),
                mean(w / 4, 3 * w / 4, 9 * h / 16, 15 * h / 16),
                mean(w / 16, 7 * w / 16, h / 4, 3 * h / 4),
                mean(9 * w / 16, 15 * w / 16, h / 4, 3 * h / 4),
            );
            buf.Unlock().unwrap();
            return r;
        }
    }
}

fn assert_seconds(d_100ns: u64, expected: f64) {
    let s = d_100ns as f64 / 1e7;
    assert!((s - expected).abs() < 0.25, "duración {s} s, se esperaban {expected} s");
}

#[test]
#[ignore = "hardware: needs the Media Foundation H.264, AAC and WMV encoders; run with --include-ignored"]
fn h264_aac_mp4_converts_to_a_readable_h264_aac_copy() {
    let dir = tempfile::tempdir().unwrap();
    let src = source(dir.path(), "clip.mp4", MFVideoFormat_H264, Some(MFAudioFormat_AAC));
    let before = std::fs::read(&src).unwrap();

    let p = probe(&src, PROBE_TIMEOUT).unwrap();
    assert_eq!(p.video, Some(VideoCodec::H264));
    assert_eq!(p.audio, Some(AudioCodec::Aac));
    assert_eq!((p.width, p.height, p.rotation), (W, H, 0));
    assert_seconds(p.duration_100ns, 2.0);
    assert_eq!(decide("mp4", &p), Playback::Direct);

    let dst = dir.path().join("copia.mp4.tmp");
    let r = run_transcode(&src, &dst).unwrap();
    assert_eq!((r.width, r.height, r.rotation), (W, H, 0));
    assert!(r.has_audio);

    let out = probe(&dst, PROBE_TIMEOUT).unwrap();
    assert_eq!(out.video, Some(VideoCodec::H264));
    assert_eq!(out.audio, Some(AudioCodec::Aac));
    assert_eq!((out.width, out.height), (W, H));
    assert_seconds(out.duration_100ns, 2.0);
    let (_, _, top, bottom, _, _) = first_frame_luma(&dst);
    assert!(top > bottom + 40.0, "naranja (claro) arriba y azul abajo: {top} / {bottom}");
    assert_eq!(std::fs::read(&src).unwrap(), before, "el original no se toca");
}

#[test]
#[ignore = "hardware: needs the Media Foundation H.264, AAC and WMV encoders; run with --include-ignored"]
fn rotated_phone_videos_come_out_upright() {
    let dir = tempfile::tempdir().unwrap();
    let base = source(dir.path(), "base.mov", MFVideoFormat_H264, None);
    for deg in [90, 180, 270] {
        let src = dir.path().join(format!("girado-{deg}.mov"));
        std::fs::copy(&base, &src).unwrap();
        set_rotation(&src, deg);
        let p = probe(&src, PROBE_TIMEOUT).unwrap();
        assert_eq!(p.rotation, deg, "la rotación del contenedor se lee en grados horarios");

        let dst = dir.path().join(format!("girado-{deg}.mp4"));
        let r = run_transcode(&src, &dst).unwrap();
        let (ew, eh) = if deg == 180 { (W, H) } else { (H, W) };
        assert_eq!((r.width, r.height, r.rotation), (ew, eh, deg));
        let out = probe(&dst, PROBE_TIMEOUT).unwrap();
        assert_eq!((out.width, out.height, out.rotation), (ew, eh, 0), "{deg}: la copia ya está girada");
        let (w, h, top, bottom, left, right) = first_frame_luma(&dst);
        assert_eq!((w, h), (ew, eh));
        // What was on top (orange, light) ends up on the right when rotating 90 degrees
        // clockwise, at the bottom with 180 and on the left with 270.
        match deg {
            90 => assert!(right > left + 40.0, "90: derecha {right} / izquierda {left}"),
            180 => assert!(bottom > top + 40.0, "180: abajo {bottom} / arriba {top}"),
            _ => assert!(left > right + 40.0, "270: izquierda {left} / derecha {right}"),
        }
    }
}

#[test]
#[ignore = "hardware: needs the Media Foundation H.264, AAC and WMV encoders; run with --include-ignored"]
fn wmv_needs_a_proxy_and_converts() {
    let dir = tempfile::tempdir().unwrap();
    let src = source(dir.path(), "viejo.wmv", MFVideoFormat_WMV3, None);
    let p = probe(&src, PROBE_TIMEOUT).unwrap();
    assert_eq!(p.video, Some(VideoCodec::Wmv));
    assert!(matches!(decide("wmv", &p), Playback::Proxy { .. }));
    let dst = dir.path().join("viejo.mp4");
    let r = run_transcode(&src, &dst).unwrap();
    assert_eq!((r.width, r.height), (W, H));
    let out = probe(&dst, PROBE_TIMEOUT).unwrap();
    assert_eq!(out.video, Some(VideoCodec::H264));
    assert_seconds(out.duration_100ns, 2.0);
}

#[test]
fn garbage_and_empty_files_fail_quickly() {
    let dir = tempfile::tempdir().unwrap();
    let garbage = dir.path().join("basura.mp4");
    let bytes: Vec<u8> = (0..2_000_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    std::fs::write(&garbage, &bytes).unwrap();
    let empty = dir.path().join("vacio.mov");
    std::fs::write(&empty, b"").unwrap();
    assert_fail_quickly(dir.path(), vec![garbage, empty]);
}

#[test]
#[ignore = "hardware: needs the Media Foundation H.264, AAC and WMV encoders; run with --include-ignored"]
fn a_truncated_video_fails_quickly() {
    let dir = tempfile::tempdir().unwrap();
    let src = source(dir.path(), "entero.mp4", MFVideoFormat_H264, None);
    // Without the end (where the moov box goes): a cut-off copy.
    let full = std::fs::read(&src).unwrap();
    let cut = dir.path().join("cortado.mp4");
    std::fs::write(&cut, &full[..full.len() / 2]).unwrap();
    assert_fail_quickly(dir.path(), vec![cut]);
}

/// Every file must fail fast, without leaving a partial copy and with a message.
fn assert_fail_quickly(dir: &Path, files: Vec<PathBuf>) {
    for f in files {
        let t = Instant::now();
        let dst = dir.join("salida.mp4");
        let r = run_transcode(&f, &dst);
        assert!(r.is_err(), "{}: debió fallar", f.display());
        assert!(t.elapsed() < Duration::from_secs(30), "{}: tardó {:?}", f.display(), t.elapsed());
        assert!(!dst.exists(), "no queda una copia a medias");
        assert!(!r.unwrap_err().to_string().is_empty());
    }
}

#[test]
#[ignore = "hardware: needs the Media Foundation H.264, AAC and WMV encoders; run with --include-ignored"]
fn a_cancelled_conversion_stops_without_output() {
    let dir = tempfile::tempdir().unwrap();
    let src = source(dir.path(), "c.mp4", MFVideoFormat_H264, None);
    let dst = dir.path().join("c-copia.mp4");
    let d2 = dst.clone();
    let r =
        within(TEST_TIMEOUT, move || transcode(&src, &d2, TranscodeOptions::default(), Arc::new(AtomicBool::new(true)), Arc::new(|_| {})));
    assert_eq!(r.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
    assert!(!dst.exists());
}

#[test]
#[ignore = "hardware: needs the Media Foundation H.264, AAC and WMV encoders; run with --include-ignored"]
fn progress_is_reported_and_increasing() {
    let dir = tempfile::tempdir().unwrap();
    let src = source(dir.path(), "p.mp4", MFVideoFormat_H264, None);
    let dst = dir.path().join("p-copia.mp4");
    let seen = Arc::new(std::sync::Mutex::new(Vec::<f64>::new()));
    let s2 = seen.clone();
    within(TEST_TIMEOUT, move || {
        transcode(&src, &dst, TranscodeOptions::default(), Arc::new(AtomicBool::new(false)), Arc::new(move |f| s2.lock().unwrap().push(f)))
    })
    .unwrap();
    let v = seen.lock().unwrap().clone();
    assert!(v.len() >= 2, "{v:?}");
    assert!(v.windows(2).all(|w| w[1] >= w[0]), "{v:?}");
    assert!(v.iter().all(|f| (0.0..1.0).contains(f)), "{v:?}");
    assert!(*v.last().unwrap() > 0.8, "{v:?}");
}
