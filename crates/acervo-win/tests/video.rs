//! Miniatura de un video real: se genera un MP4 H.264 con Media Foundation en una carpeta
//! temporal y se le pide la miniatura al Shell a través de `Platform`.

use std::path::Path;

use acervo_core::model::{MediaKind, RgbImage};
use acervo_core::platform::Platform;
use acervo_win::WinPlatform;
use windows::core::HSTRING;
use windows::Win32::Media::MediaFoundation::{
    IMFMediaType, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFCreateSinkWriterFromURL, MFMediaType_Video, MFShutdown, MFStartup, MFVideoFormat_H264,
    MFVideoFormat_RGB32, MFVideoInterlace_Progressive, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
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

/// MP4 de 2 s: mitad superior naranja y mitad inferior azul en todos los cuadros.
fn make_mp4(path: &Path) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, 0).unwrap();
        let writer =
            MFCreateSinkWriterFromURL(&HSTRING::from(path.as_os_str()), None, None).unwrap();
        let out = video_type(&MFVideoFormat_H264);
        out.SetUINT32(&MF_MT_AVG_BITRATE, 2_000_000).unwrap();
        let stream = writer.AddStream(&out).unwrap();
        let input = video_type(&MFVideoFormat_RGB32);
        // Paso positivo: filas de arriba hacia abajo.
        input.SetUINT32(&MF_MT_DEFAULT_STRIDE, W * 4).unwrap();
        writer.SetInputMediaType(stream, &input, None).unwrap();
        writer.BeginWriting().unwrap();
        let frame_len = W * H * 4;
        for i in 0..60i64 {
            let buffer = MFCreateMemoryBuffer(frame_len).unwrap();
            let mut ptr = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None).unwrap();
            let px = std::slice::from_raw_parts_mut(ptr, frame_len as usize);
            for y in 0..H {
                for x in 0..W {
                    let o = ((y * W + x) * 4) as usize;
                    // BGRX
                    let c: [u8; 4] = if y < H / 2 {
                        [20, 120, 240, 0]
                    } else {
                        [230, 60, 20, 0]
                    };
                    px[o..o + 4].copy_from_slice(&c);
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
    // El Shell puede agregar bandas al encuadrar: se mira la columna central, a un cuarto y
    // a tres cuartos del alto del contenido no negro.
    let cx = img.width / 2;
    let rows: Vec<u32> = (0..img.height)
        .filter(|&y| px(&img, cx, y).iter().map(|&v| v as u32).sum::<u32>() > 60)
        .collect();
    let (top, bottom) = (rows[0], *rows.last().unwrap());
    let quarter = px(&img, cx, top + (bottom - top) / 4);
    let three = px(&img, cx, top + 3 * (bottom - top) / 4);
    // Naranja arriba (rojo alto, azul bajo) y azul abajo: si las filas del DIB se leyeran
    // invertidas, saldría al revés.
    assert!(quarter[0] > 180 && quarter[2] < 100, "arriba {quarter:?}");
    assert!(three[2] > 160 && three[0] < 100, "abajo {three:?}");
}
