//! Real videos: an H.264 MP4 is generated with Media Foundation in a temporary folder and the
//! Shell is asked for the thumbnail and frames to search for faces (ADR-0020) through
//! `Platform`. It is also checked that a damaged file fails fast and without hanging.

use std::path::Path;
use std::time::{Duration, Instant};

use acervo_core::model::{MediaKind, RgbImage};
use acervo_core::platform::Platform;
use acervo_win::WinPlatform;
use windows::core::HSTRING;
use windows::Win32::Media::MediaFoundation::{
    IMFMediaType, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFCreateSinkWriterFromURL, MFMediaType_Video, MFShutdown, MFStartup, MFVideoFormat_H264,
    MFVideoFormat_RGB32, MFVideoInterlace_Progressive, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_MT_VIDEO_ROTATION,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

const W: u32 = 320;
const H: u32 = 240;
/// `MF_VERSION` = (MF_SDK_VERSION << 16) | MF_API_VERSION.
const MF_VERSION: u32 = 0x0002_0070;

fn video_type(subtype: &windows::core::GUID) -> IMFMediaType {
    unsafe {
        let t = MFCreateMediaType().unwrap();
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
        t.SetGUID(&MF_MT_SUBTYPE, subtype).unwrap();
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .unwrap();
        t.SetUINT64(&MF_MT_FRAME_SIZE, ((W as u64) << 32) | H as u64)
            .unwrap();
        t.SetUINT64(&MF_MT_FRAME_RATE, (30u64 << 32) | 1).unwrap();
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)
            .unwrap();
        t
    }
}

/// MP4 of `frames` frames at 30 fps painted by `paint(frame, x, y) -> BGRX`. With
/// `rotation` the track's rotation is declared (`MF_MT_VIDEO_ROTATION`).
fn make_mp4_with(path: &Path, frames: i64, rotation: Option<u32>, paint: impl Fn(i64, u32, u32) -> [u8; 4]) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, 0).unwrap();
        let writer =
            MFCreateSinkWriterFromURL(&HSTRING::from(path.as_os_str()), None, None).unwrap();
        let out = video_type(&MFVideoFormat_H264);
        out.SetUINT32(&MF_MT_AVG_BITRATE, 2_000_000).unwrap();
        if let Some(r) = rotation {
            out.SetUINT32(&MF_MT_VIDEO_ROTATION, r).unwrap();
        }
        let stream = writer.AddStream(&out).unwrap();
        let input = video_type(&MFVideoFormat_RGB32);
        // Paso positivo: filas de arriba hacia abajo.
        input.SetUINT32(&MF_MT_DEFAULT_STRIDE, W * 4).unwrap();
        writer.SetInputMediaType(stream, &input, None).unwrap();
        writer.BeginWriting().unwrap();
        let frame_len = W * H * 4;
        for i in 0..frames {
            let buffer = MFCreateMemoryBuffer(frame_len).unwrap();
            let mut ptr = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None).unwrap();
            let px = std::slice::from_raw_parts_mut(ptr, frame_len as usize);
            for y in 0..H {
                for x in 0..W {
                    let o = ((y * W + x) * 4) as usize;
                    px[o..o + 4].copy_from_slice(&paint(i, x, y));
                }
            }
            buffer.Unlock().unwrap();
            buffer.SetCurrentLength(frame_len).unwrap();
            let sample = MFCreateSample().unwrap();
            sample.AddBuffer(&buffer).unwrap();
            sample.SetSampleTime(i * 333_333).unwrap();
            sample.SetSampleDuration(333_333).unwrap();
            writer.WriteSample(stream, &sample).unwrap();
        }
        writer.Finalize().unwrap();
        MFShutdown().unwrap();
    }
}

/// Mitad superior naranja y mitad inferior azul (BGRX).
fn halves(y: u32) -> [u8; 4] {
    if y < H / 2 {
        [20, 120, 240, 0]
    } else {
        [230, 60, 20, 0]
    }
}

/// 2 s MP4: top half orange and bottom half blue in all frames.
fn make_mp4(path: &Path) {
    make_mp4_with(path, 60, None, |_, _, y| halves(y));
}

fn px(img: &RgbImage, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * img.width + x) * 3) as usize;
    [img.data[i], img.data[i + 1], img.data[i + 2]]
}

#[test]
fn shell_thumbnail_of_a_real_mp4_is_upright() {
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("C0001.MP4");
    make_mp4(&video);
    assert!(std::fs::metadata(&video).unwrap().len() > 1000);
    let out = dir.path().join("cache/c0/c0001.jpg");
    let img = WinPlatform
        .thumbnail(&video, MediaKind::Video, &[], &out, 160)
        .unwrap();
    assert!(out.is_file());
    assert_eq!(img.width.max(img.height), 160);
    // The Shell may add bands when framing: the central column is examined, at a quarter and
    // three quarters of the height of the non-black content.
    let cx = img.width / 2;
    let rows: Vec<u32> = (0..img.height)
        .filter(|&y| px(&img, cx, y).iter().map(|&v| v as u32).sum::<u32>() > 60)
        .collect();
    let (top, bottom) = (rows[0], *rows.last().unwrap());
    let quarter = px(&img, cx, top + (bottom - top) / 4);
    let three = px(&img, cx, top + 3 * (bottom - top) / 4);
    // Orange on top (high red, low blue) and blue at the bottom: if the DIB rows were read
    // inverted, it would come out the other way around.
    assert!(quarter[0] > 180 && quarter[2] < 100, "arriba {quarter:?}");
    assert!(three[2] > 160 && three[0] < 100, "abajo {three:?}");
}

/// Frame `i`: orange/blue halves and, in the left quarter, a gray that encodes the
/// frame number (2 levels per frame) to check the delivered instant.
fn timed(i: i64, x: u32, y: u32) -> [u8; 4] {
    if x < W / 4 {
        let g = (i * 2).min(255) as u8;
        [g, g, g, 0]
    } else {
        halves(y)
    }
}

fn gray_to_ms(g: u8) -> f64 {
    g as f64 / 2.0 * 1000.0 / 30.0
}

#[test]
fn frames_of_a_real_mp4_come_at_the_requested_times_upright() {
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("clip.mp4");
    // 4 s a 30 fps.
    make_mp4_with(&video, 120, None, timed);
    let seen = std::sync::Mutex::new(None);
    let frames = WinPlatform
        .video_frames(&video, 160, 1_000, &|d| {
            *seen.lock().unwrap() = Some(d);
            vec![500, 2_000, 3_500]
        })
        .unwrap();
    let d = seen.lock().unwrap().unwrap().expect("duración conocida");
    assert!((3_900..=4_100).contains(&d), "duración {d}");
    assert_eq!(frames.len(), 3);
    for (f, want) in frames.iter().zip([500u64, 2_000, 3_500]) {
        assert_eq!((f.image.width, f.image.height), (160, 120), "reducido a max_px");
        assert!(f.ms + 1_000 >= want && f.ms <= want + 500, "pedido {want}, entregado {}", f.ms);
        // The frame's gray matches the reported instant.
        let g = px(&f.image, 10, 60)[0];
        let ms = gray_to_ms(g);
        assert!((ms - f.ms as f64).abs() < 200.0, "gris {g} = {ms} ms, informado {}", f.ms);
        let top = px(&f.image, 120, 30);
        let bottom = px(&f.image, 120, 90);
        assert!(top[0] > 180 && top[2] < 100, "arriba {top:?}");
        assert!(bottom[2] > 160 && bottom[0] < 100, "abajo {bottom:?}");
    }
    assert!(frames.windows(2).all(|w| w[0].ms < w[1].ms), "en orden y sin repetir");
}

#[test]
fn a_frame_seen_once_can_be_fetched_again_exactly() {
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("clip.mp4");
    make_mp4_with(&video, 120, None, timed);
    let first = WinPlatform.video_frames(&video, 160, 1_000, &|_| vec![2_500]).unwrap();
    let ms = first[0].ms;
    // With tolerance 0 it goes back exactly to the same frame (this is how a crop is regenerated).
    let again = WinPlatform.video_frames(&video, 160, 0, &|_| vec![ms]).unwrap();
    assert_eq!(again[0].ms, ms);
    assert_eq!(again[0].image, first[0].image);
    // And with tolerance 0 a frame earlier than the requested one is never delivered.
    let later = WinPlatform.video_frames(&video, 160, 0, &|_| vec![3_100]).unwrap();
    assert!(later[0].ms >= 3_100 && later[0].ms < 3_200, "{}", later[0].ms);
}

#[test]
fn the_same_keyframe_is_not_returned_twice() {
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("clip.mp4");
    make_mp4_with(&video, 60, None, timed);
    let frames = WinPlatform.video_frames(&video, 160, 1_000, &|_| vec![1_000, 1_000, 1_010]).unwrap();
    let mut ms: Vec<u64> = frames.iter().map(|f| f.ms).collect();
    ms.dedup();
    assert_eq!(ms.len(), frames.len(), "{ms:?}");
}

#[test]
fn rotated_video_frames_match_the_shell_thumbnail() {
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("vertical.mp4");
    // Green stripe in the left quarter of the stored frame.
    make_mp4_with(&video, 30, Some(90), |_, x, y| if x < W / 4 { [0, 200, 0, 0] } else { halves(y) });
    let shell = WinPlatform
        .thumbnail(&video, MediaKind::Video, &[], &dir.path().join("t.jpg"), 160)
        .unwrap();
    let frames = WinPlatform.video_frames(&video, 160, 1_000, &|_| vec![500]).unwrap();
    let f = &frames[0].image;
    // If the container stored the rotation, the Shell delivers the video vertical; the
    // frames must look the same as its thumbnail (same shape and the green stripe on the same
    // side). If it did not store it, both stay horizontal.
    assert_eq!(f.width > f.height, shell.width > shell.height, "misma forma que el Shell");
    if f.height > f.width {
        let gray = |img: &RgbImage, x: u32, y: u32| {
            let p = px(img, x, y);
            p[1] > 150 && p[0] < 80 && p[2] < 80
        };
        // The green stripe ends up on top or at the bottom.
        let top = gray(f, f.width / 2, 4);
        let bottom = gray(f, f.width / 2, f.height - 5);
        assert!(top != bottom, "la franja debe estar en un extremo");
        let cx = shell.width / 2;
        let rows: Vec<u32> = (0..shell.height)
            .filter(|&y| px(&shell, cx, y).iter().map(|&v| v as u32).sum::<u32>() > 30)
            .collect();
        let (st, sb) = (rows[0], *rows.last().unwrap());
        assert_eq!(top, gray(&shell, cx, st + 3), "la franja verde debe quedar del mismo lado que en el Shell");
        assert_eq!(bottom, gray(&shell, cx, sb - 3));
    }
}

#[test]
fn garbage_and_truncated_videos_fail_fast() {
    let dir = tempfile::tempdir().unwrap();
    let garbage = dir.path().join("basura.mp4");
    let noise: Vec<u8> = (0..200_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    std::fs::write(&garbage, noise).unwrap();
    // Media Foundation's MP4 puts the `moov` at the end: cut in half it is left without it,
    // like the damaged videos in the user's library.
    let full = dir.path().join("entero.mp4");
    make_mp4_with(&full, 60, None, timed);
    let bytes = std::fs::read(&full).unwrap();
    let cut = dir.path().join("cortado.mp4");
    std::fs::write(&cut, &bytes[..bytes.len() / 2]).unwrap();
    let empty = dir.path().join("vacio.mov");
    std::fs::write(&empty, b"").unwrap();
    let missing = dir.path().join("no-existe.mp4");
    for p in [&garbage, &cut, &empty, &missing] {
        let t = Instant::now();
        let r = WinPlatform.video_frames(p, 160, 1_000, &|_| vec![0, 1_000]);
        assert!(r.is_err(), "{} debía fallar", p.display());
        assert!(t.elapsed() < Duration::from_secs(10), "{} tardó {:?}", p.display(), t.elapsed());
    }
}

#[test]
fn a_tiny_timeout_gives_up_instead_of_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("clip.mp4");
    make_mp4_with(&video, 60, None, timed);
    let t = Instant::now();
    let r = acervo_win::video::video_frames_with_timeout(
        &video,
        160,
        1_000,
        &|_| vec![0, 500, 1_000, 1_500],
        Duration::from_millis(1),
    );
    assert!(t.elapsed() < Duration::from_secs(2));
    let e = r.unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::TimedOut, "{e}");
}
