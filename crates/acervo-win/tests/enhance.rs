//! Video enhancement with the D3D11 video processor (ADR-0022): a small textured video is generated with Media
//! Foundation (edges and noise, so that super resolution has
//! something to act on), it is enhanced and it is checked that the output is a readable MP4 of the requested size,
//! duration and codec, with audio, and that the original did not change. It reports whether
//! RTX super resolution acted on this machine. They need real hardware, so they are `#[ignore]`d
//! with the requirement in the reason: run them with `cargo test -p acervo-win --test enhance --
//! --include-ignored` on a machine with a GPU. Missing hardware makes them fail, never pass.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use acervo_core::enhance::{plan, Denoise, EnhanceCaps, EnhanceOptions, OutputCodec, OutputSize, Upscaler};
use acervo_core::video::{AudioCodec, VideoCodec};
use acervo_win::enhance::{capabilities, enhance, probe_source, EnhanceRunOptions};
use acervo_win::transcode::{probe, PROBE_TIMEOUT};
use windows::core::{GUID, HSTRING};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

const W: u32 = 320;
const H: u32 = 240;
const FRAMES: i64 = 50; // 2 s a 25 cuadros/s
const TEST_TIMEOUT: Duration = Duration::from_secs(180);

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
        t.SetUINT64(&MF_MT_FRAME_RATE, (25u64 << 32) | 1)?;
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

/// Test pixel: concentric circles (curved edges), fine-bar text and pseudorandom
/// noise, which shifts over time.
fn pixel(x: u32, y: u32, t: i64) -> [u8; 4] {
    let (fx, fy) = (x as f64 - 160.0 + t as f64, y as f64 - 120.0);
    let ring = (((fx * fx + fy * fy).sqrt() / 6.0) as i64 % 2) as u8 * 150;
    let bars = if (x / 3 + y / 7).is_multiple_of(2) { 60 } else { 0 };
    let mut n = (x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663) ^ (t as u32).wrapping_mul(83_492_791)) as u64;
    n = (n ^ (n >> 13)).wrapping_mul(0x5bd1_e995);
    let noise = (n % 40) as u8;
    let v = ring.saturating_add(bars).saturating_add(noise);
    [v, v / 2 + 40, 255 - v, 0]
}

fn make_video(path: &Path, video_out: &GUID) -> windows::core::Result<()> {
    mf_start();
    unsafe {
        let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path.as_os_str()), None, None)?;
        let out = video_type(video_out)?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, 3_000_000)?;
        let vs = writer.AddStream(&out)?;
        let input = video_type(&MFVideoFormat_RGB32)?;
        input.SetUINT32(&MF_MT_DEFAULT_STRIDE, W * 4)?;
        writer.SetInputMediaType(vs, &input, None)?;
        let a = writer.AddStream(&audio_type(&MFAudioFormat_AAC)?)?;
        writer.SetInputMediaType(a, &audio_type(&MFAudioFormat_PCM)?, None)?;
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
                    px[o..o + 4].copy_from_slice(&pixel(x, y, i));
                }
            }
            buffer.Unlock()?;
            buffer.SetCurrentLength(frame_len)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(i * 400_000)?;
            sample.SetSampleDuration(400_000)?;
            writer.WriteSample(vs, &sample)?;
            // 1/25 s of tone: 1920 16-bit stereo frames.
            let n = 1920u32;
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
            s.SetSampleTime(i * 400_000)?;
            s.SetSampleDuration(400_000)?;
            writer.WriteSample(a, &s)?;
        }
        writer.Finalize()?;
    }
    Ok(())
}

fn source(dir: &Path) -> PathBuf {
    let p = dir.join("viejo.mp4");
    let p2 = p.clone();
    if let Err(e) = within(TEST_TIMEOUT, move || make_video(&p2, &MFVideoFormat_H264).map_err(|e| e.to_string())) {
        panic!("this hardware test needs Media Foundation to generate the source video: {e}");
    }
    p
}

/// GPU turn: the driver applies RTX super resolution to a single video at a time, so
/// the tests that use it (and those that compete with them) run one at a time.
fn gpu_turn() -> std::sync::MutexGuard<'static, ()> {
    static GPU: Mutex<()> = Mutex::new(());
    GPU.lock().unwrap_or_else(|e| e.into_inner())
}

fn caps() -> EnhanceCaps {
    let c = within(TEST_TIMEOUT, capabilities).expect("el sondeo de capacidades no debe fallar");
    eprintln!("capacidades: {c:?}");
    assert!(c.video_processor, "this hardware test needs a D3D11 video processor");
    c
}

fn run(src: &Path, dst: &Path, opts: EnhanceOptions, caps: &EnhanceCaps) -> std::io::Result<acervo_win::enhance::EnhanceReport> {
    let s = probe_source(src, PROBE_TIMEOUT).unwrap();
    let p = plan(&s, caps, &opts).unwrap();
    let (src, dst) = (src.to_path_buf(), dst.to_path_buf());
    within(TEST_TIMEOUT, move || enhance(&src, &dst, &p, EnhanceRunOptions::default(), Arc::new(AtomicBool::new(false)), Arc::new(|_| {})))
}

#[test]
fn probe_reports_what_the_machine_can_do() {
    let c = within(TEST_TIMEOUT, capabilities).unwrap();
    eprintln!("capacidades: {c:?}");
    if c.video_processor {
        assert!(!c.gpu.is_empty());
        assert!(c.vendor.is_some());
        // Never both super resolutions at once: they depend on the vendor.
        assert!(!(c.rtx_vsr && c.intel_vsr));
    }
}

#[test]
#[ignore = "hardware: needs a GPU with a D3D11 video processor and Media Foundation encoders; run with --include-ignored"]
fn low_res_video_is_upscaled_to_1080p_with_audio_and_original_untouched() {
    let _gpu = gpu_turn();
    let dir = tempfile::tempdir().unwrap();
    let src = source(dir.path());
    let c = caps();
    let before = std::fs::read(&src).unwrap();
    let dst = dir.path().join("mejorada.mp4");
    let started = Instant::now();
    let r = run(&src, &dst, EnhanceOptions::default(), &c).unwrap();
    eprintln!("informe: {r:?} en {:?}", started.elapsed());
    eprintln!(
        "SUPERRESOLUCIÓN: extensión aceptada = {}, efecto medido = {:?}, actuó = {}",
        matches!(r.upscaler, Upscaler::RtxVsr | Upscaler::IntelVsr),
        r.super_resolution_effect,
        r.super_resolution_engaged()
    );
    assert_eq!((r.width, r.height), (1440, 1080));
    assert!(r.frames >= (FRAMES - 2) as u64, "cuadros: {}", r.frames);
    assert!(r.has_audio);
    let p = probe(&dst, PROBE_TIMEOUT).unwrap();
    assert_eq!(p.video, Some(VideoCodec::H264));
    assert_eq!(p.audio, Some(AudioCodec::Aac));
    assert_eq!((p.width, p.height), (1440, 1080));
    let secs = p.duration_100ns as f64 / 1e7;
    assert!((secs - 2.0).abs() < 0.3, "duración {secs}");
    assert_eq!(std::fs::read(&src).unwrap(), before, "el original no debe cambiar");
    if c.rtx_vsr {
        // Whether the driver really applied it is checked by
        // `rtx_super_resolution_acts_from_the_measured_minimum_input`: the driver serves one video at a
        // time system-wide, so another app playing video can take it, and that is not this code's fault.
        assert_eq!(r.upscaler, Upscaler::RtxVsr);
    }
}

#[test]
#[ignore = "hardware: needs a GPU with a D3D11 video processor and Media Foundation encoders; run with --include-ignored"]
fn super_resolution_off_uses_standard_scaling_and_no_measurement() {
    let _gpu = gpu_turn();
    let dir = tempfile::tempdir().unwrap();
    let src = source(dir.path());
    let c = caps();
    let dst = dir.path().join("comun.mp4");
    let opts = EnhanceOptions { super_resolution: false, size: OutputSize::Double, denoise: Denoise::High, ..EnhanceOptions::default() };
    let r = run(&src, &dst, opts, &c).unwrap();
    assert_eq!(r.upscaler, Upscaler::Standard);
    assert_eq!(r.super_resolution_effect, None);
    let p = probe(&dst, PROBE_TIMEOUT).unwrap();
    assert_eq!((p.width, p.height), (640, 480));
}

#[test]
#[ignore = "hardware: needs a GPU with a D3D11 video processor and Media Foundation encoders; run with --include-ignored"]
fn hevc_output_when_the_machine_has_an_encoder() {
    let _gpu = gpu_turn();
    let dir = tempfile::tempdir().unwrap();
    let src = source(dir.path());
    let c = caps();
    assert!(c.hevc_encoder, "this hardware test needs an HEVC encoder");
    let dst = dir.path().join("hevc.mp4");
    let opts = EnhanceOptions { codec: OutputCodec::Hevc, ..EnhanceOptions::default() };
    let r = run(&src, &dst, opts, &c).unwrap();
    eprintln!("HEVC: {r:?}");
    assert_eq!(r.codec, OutputCodec::Hevc);
    assert_eq!(probe(&dst, PROBE_TIMEOUT).unwrap().video, Some(VideoCodec::Hevc));
}

#[test]
#[ignore = "hardware: needs a GPU with a D3D11 video processor and Media Foundation encoders; run with --include-ignored"]
fn cancelling_stops_without_output_and_progress_grows() {
    let _gpu = gpu_turn();
    let dir = tempfile::tempdir().unwrap();
    let src = source(dir.path());
    let c = caps();
    let s = probe_source(&src, PROBE_TIMEOUT).unwrap();
    let p = plan(&s, &c, &EnhanceOptions::default()).unwrap();
    let dst = dir.path().join("cancelada.mp4");
    let cancel = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Mutex::new(Vec::<f64>::new()));
    let (c2, s2) = (cancel.clone(), seen.clone());
    let progress = Arc::new(move |f: f64| {
        s2.lock().unwrap().push(f);
        if f > 0.3 {
            c2.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    });
    let (src2, dst2) = (src.clone(), dst.clone());
    let r = within(TEST_TIMEOUT, move || enhance(&src2, &dst2, &p, EnhanceRunOptions::default(), cancel, progress));
    let e = r.unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::Interrupted, "{e}");
    assert!(!dst.exists(), "una mejora cancelada no deja salida");
    let seen = seen.lock().unwrap();
    assert!(seen.windows(2).all(|w| w[1] >= w[0]), "el avance no debe retroceder");
}

#[test]
#[ignore = "hardware: needs a GPU with a D3D11 video processor and Media Foundation encoders; run with --include-ignored"]
fn garbage_fails_fast_without_output() {
    let dir = tempfile::tempdir().unwrap();
    let c = caps();
    let src = dir.path().join("basura.mts");
    std::fs::write(&src, vec![0x5Au8; 50_000]).unwrap();
    assert!(probe_source(&src, PROBE_TIMEOUT).is_err());
    // Even if a plan is forced, the conversion fails fast.
    let fake = acervo_core::enhance::EnhanceSource {
        width: 320,
        height: 240,
        par_num: 1,
        par_den: 1,
        fps_num: 25,
        fps_den: 1,
        ..Default::default()
    };
    let p = plan(&fake, &c, &EnhanceOptions::default()).unwrap();
    let dst = dir.path().join("salida.mp4");
    let (s2, d2) = (src.clone(), dst.clone());
    let started = Instant::now();
    let r = within(TEST_TIMEOUT, move || {
        enhance(&s2, &d2, &p, EnhanceRunOptions::default(), Arc::new(AtomicBool::new(false)), Arc::new(|_| {}))
    });
    assert!(r.is_err());
    assert!(started.elapsed() < Duration::from_secs(30));
    assert!(!dst.exists());
}

/// Synthetic NV12 frame (rings and noise) directly on the GPU.
fn gpu_frame(gpu: &acervo_win::enhance::Gpu, w: u32, h: u32) -> acervo_win::enhance::GpuFrame {
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    let mut data = vec![128u8; (w * h * 3 / 2) as usize];
    for y in 0..h {
        for x in 0..w {
            data[(y * w + x) as usize] = pixel(x * W / w, y * H / h, 0)[0] / 2 + 40;
        }
    }
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let init = D3D11_SUBRESOURCE_DATA { pSysMem: data.as_ptr() as _, SysMemPitch: w, SysMemSlicePitch: 0 };
    let mut tex = None;
    unsafe { gpu.device.CreateTexture2D(&desc, Some(&init), Some(&mut tex)).unwrap() };
    acervo_win::enhance::GpuFrame {
        texture: tex.unwrap(),
        format: DXGI_FORMAT_NV12,
        width: w,
        height: h,
        fields: acervo_win::enhance::FieldOrder::Progressive,
    }
}

/// Pins what was measured about RTX super resolution (ADR-0022): from 480x360 it acts (the frame
/// comes out different from common scaling) and below `RTX_VSR_MIN_PIXELS` it does not. If a new
/// driver changes the minimum, this test warns about it.
#[test]
#[ignore = "hardware: NVIDIA RTX GPU with Video Super Resolution, and no other app playing video; run with --include-ignored"]
fn rtx_super_resolution_acts_from_the_measured_minimum_input() {
    let _gpu = gpu_turn();
    use acervo_core::enhance::{GpuVendor, RTX_VSR_MIN_PIXELS};
    use acervo_win::enhance::{EnhanceStage, Gpu, VideoProcessorStage, VpConfig};
    use windows::Win32::Graphics::Dxgi::Common::*;
    let effect = |w: u32, h: u32| {
        within(TEST_TIMEOUT, move || {
            let gpu = Gpu::new().ok()?;
            if gpu.vendor != GpuVendor::Nvidia {
                return None;
            }
            let config = VpConfig {
                in_width: w,
                in_height: h,
                in_format: DXGI_FORMAT_NV12,
                in_color: DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
                out_width: w * 2,
                out_height: h * 2,
                out_format: DXGI_FORMAT_NV12,
                out_color: DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
                fps: (30, 1),
                deinterlace: false,
                denoise: Denoise::Off,
                super_resolution: Some(GpuVendor::Nvidia),
            };
            let mut stage = VideoProcessorStage::new(&gpu, config).ok()?;
            if stage.super_resolution_accepted() != Some(true) {
                return None;
            }
            stage.process(&gpu_frame(&gpu, w, h)).unwrap();
            Some(stage.super_resolution_effect().unwrap().unwrap())
        })
    };
    let big = effect(480, 360).expect("this hardware test needs an NVIDIA GPU with RTX Video Super Resolution");
    const { assert!(480 * 360 >= RTX_VSR_MIN_PIXELS) };
    assert!(big > acervo_core::enhance::ENGAGED_DIFF, "480x360: efecto {big}");
    let small = effect(320, 240).unwrap();
    eprintln!("efecto RTX VSR: 480x360 = {big:.3}, 320x240 = {small:.3}");
    assert!(small <= acervo_core::enhance::ENGAGED_DIFF, "320x240 ahora actúa ({small}): revisar RTX_VSR_MIN_PIXELS");
}

/// Deinterlacing: a frame with extreme combing (even lines dark, odd lines light, like
/// two very different fields) comes out without combing if marked interlaced and deinterlaced, and with
/// combing if not.
#[test]
#[ignore = "hardware: needs a GPU with a D3D11 video processor and Media Foundation encoders; run with --include-ignored"]
fn deinterlacing_removes_combing() {
    let _gpu = gpu_turn();
    use acervo_win::enhance::{read_texture, EnhanceStage, FieldOrder, Gpu, GpuFrame, VideoProcessorStage, VpConfig};
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    let comb = |deinterlace: bool| {
        within(TEST_TIMEOUT, move || {
            let gpu = Gpu::new().ok()?;
            let (w, h) = (720u32, 576u32);
            let mut data = vec![128u8; (w * h * 3 / 2) as usize];
            for y in 0..h {
                for x in 0..w {
                    data[(y * w + x) as usize] = if y % 2 == 0 { 40 } else { 200 };
                }
            }
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let init = D3D11_SUBRESOURCE_DATA { pSysMem: data.as_ptr() as _, SysMemPitch: w, SysMemSlicePitch: 0 };
            let mut tex = None;
            unsafe { gpu.device.CreateTexture2D(&desc, Some(&init), Some(&mut tex)).unwrap() };
            let config = VpConfig {
                in_width: w,
                in_height: h,
                in_format: DXGI_FORMAT_NV12,
                in_color: DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601,
                out_width: w,
                out_height: h,
                out_format: DXGI_FORMAT_NV12,
                out_color: DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
                fps: (25, 1),
                deinterlace,
                denoise: Denoise::Off,
                super_resolution: None,
            };
            let mut stage = VideoProcessorStage::new(&gpu, config).ok()?;
            let frame = GpuFrame { texture: tex.unwrap(), format: DXGI_FORMAT_NV12, width: w, height: h, fields: FieldOrder::TopFirst };
            let mut out = None;
            for _ in 0..3 {
                out = Some(stage.process(&frame).unwrap());
            }
            let bytes = read_texture(&gpu, &out.unwrap().texture).unwrap();
            // Mean difference between neighboring rows at the center of the frame.
            let mut sum = 0f64;
            let mut n = 0f64;
            for y in h / 4..3 * h / 4 {
                for x in w / 4..3 * w / 4 {
                    let a = bytes[(y * w + x) as usize] as f64;
                    let b = bytes[((y + 1) * w + x) as usize] as f64;
                    sum += (a - b).abs();
                    n += 1.0;
                }
            }
            Some(sum / n)
        })
    };
    let with = comb(true).expect("this hardware test needs a D3D11 video processor");
    let without = comb(false).unwrap();
    eprintln!("peine: desentrelazado = {with:.1}, sin desentrelazar = {without:.1}");
    assert!(without > 100.0, "sin desentrelazar el peine debe seguir: {without}");
    assert!(with < 20.0, "desentrelazado no debe quedar peine: {with}");
}

/// End to end: a video from a temporary library is really enhanced, enters as a
/// "(mejorada)" version of its original, and undoing removes it leaving the original identical.
#[test]
#[ignore = "hardware: needs a GPU with a D3D11 video processor and Media Foundation encoders; run with --include-ignored"]
fn enhanced_video_is_stored_as_a_version_and_undo_removes_it() {
    let _gpu = gpu_turn();
    use acervo_core::derived::{begin_batch, commit, finish_batch, reserve, GeneratedMeta};
    use acervo_core::execute::undo_batch;
    use acervo_core::library::Library;
    use acervo_core::platform::StdFs;

    let dir = tempfile::tempdir().unwrap();
    let made = source(dir.path());
    let c = caps();
    let lib = Library::create(&dir.path().join("Biblioteca")).unwrap();
    let rel = "2008/05/2008-05-10 14.00.00.mp4";
    std::fs::create_dir_all(lib.abs("2008/05")).unwrap();
    std::fs::copy(&made, lib.abs(rel)).unwrap();
    let original = std::fs::read(lib.abs(rel)).unwrap();
    lib.db()
        .conn()
        .execute(
            "INSERT INTO items (rel_path, hash, size, kind, format, category, capture, original_path, original_name, added_at)
             VALUES (?1, ?2, ?3, 'video', 'mp4', 'dated', '2008-05-10 14:00:00', 'C:/camara/MOV001.MP4', 'MOV001.MP4', 'ahora')",
            (rel, vec![7u8; 32], original.len() as i64),
        )
        .unwrap();
    let source_id: i64 = lib.db().conn().query_row("SELECT id FROM items", [], |r| r.get(0)).unwrap();

    let s = probe_source(&lib.abs(rel), PROBE_TIMEOUT).unwrap();
    let p = plan(&s, &c, &EnhanceOptions::default()).unwrap();
    let batch = begin_batch(&lib, &[lib.abs(rel).display().to_string()]).unwrap();
    let res = reserve(&lib, &StdFs, batch, source_id).unwrap();
    let (src, partial) = (lib.abs(rel), res.partial.clone());
    let r = within(TEST_TIMEOUT, move || {
        enhance(&src, &partial, &p, EnhanceRunOptions::default(), Arc::new(AtomicBool::new(false)), Arc::new(|_| {}))
    })
    .unwrap();
    let item =
        commit(&lib, &StdFs, &res, GeneratedMeta { width: r.width, height: r.height, duration_ms: r.duration_100ns / 10_000 }).unwrap();
    finish_batch(&lib, batch).unwrap();
    assert_eq!(res.rel, "2008/05/2008-05-10 14.00.00 (mejorada).mp4");
    let out = probe(&lib.abs(&res.rel), PROBE_TIMEOUT).unwrap();
    assert_eq!((out.width, out.height), (1440, 1080));
    let kind: String = lib.db().conn().query_row("SELECT version_kind FROM items WHERE id = ?1", [item], |r| r.get(0)).unwrap();
    assert_eq!(kind, "enhanced");

    let undo = undo_batch(&lib, batch, &StdFs, &|_| {}).unwrap();
    assert!(undo.problems.is_empty(), "{:?}", undo.problems);
    assert!(!lib.abs(&res.rel).exists());
    assert_eq!(std::fs::read(lib.abs(rel)).unwrap(), original, "el original queda byte a byte igual");
}
