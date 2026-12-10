//! WIC end to end: encode, decode, scale, orient, thumbnails and the fallback to
//! the embedded preview of a RAW. All in temporary folders.

use std::path::Path;

use acervo_core::model::{MediaKind, RgbImage};
use acervo_core::platform::Platform;
use acervo_meta::Preview;
use acervo_win::{wic, WinPlatform};

/// Mitad izquierda roja y mitad derecha azul.
fn halves(w: u32, h: u32) -> RgbImage {
    let mut data = Vec::new();
    for _ in 0..h {
        for x in 0..w {
            data.extend_from_slice(if x < w / 2 {
                &[220, 20, 20]
            } else {
                &[20, 20, 220]
            });
        }
    }
    RgbImage {
        width: w,
        height: h,
        data,
    }
}

fn px(img: &RgbImage, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * img.width + x) * 3) as usize;
    [img.data[i], img.data[i + 1], img.data[i + 2]]
}

fn is_red(p: [u8; 3]) -> bool {
    p[0] > 150 && p[2] < 90
}

fn is_blue(p: [u8; 3]) -> bool {
    p[2] > 150 && p[0] < 90
}

/// APP1 segment with a minimal EXIF (little endian TIFF, IFD0 with only Orientation).
fn exif_app1(orientation: u16) -> Vec<u8> {
    let mut tiff = vec![b'I', b'I', 0x2A, 0, 8, 0, 0, 0];
    tiff.extend_from_slice(&1u16.to_le_bytes());
    tiff.extend_from_slice(&0x0112u16.to_le_bytes());
    tiff.extend_from_slice(&3u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&orientation.to_le_bytes());
    tiff.extend_from_slice(&[0, 0]);
    tiff.extend_from_slice(&0u32.to_le_bytes());
    let mut seg = vec![0xFF, 0xE1];
    let len = (2 + 6 + tiff.len()) as u16;
    seg.extend_from_slice(&len.to_be_bytes());
    seg.extend_from_slice(b"Exif\0\0");
    seg.extend_from_slice(&tiff);
    seg
}

/// JPEG encoded by WIC with an APP1 EXIF inserted right after the SOI.
fn jpeg_with_orientation(dir: &Path, img: &RgbImage, orientation: u16) -> std::path::PathBuf {
    let plain = dir.join("plano.jpg");
    wic::encode_jpeg(img, &plain, 95).unwrap();
    let bytes = std::fs::read(&plain).unwrap();
    assert_eq!(&bytes[..2], &[0xFF, 0xD8]);
    let mut out = bytes[..2].to_vec();
    out.extend(exif_app1(orientation));
    out.extend_from_slice(&bytes[2..]);
    let p = dir.join(format!("orientada-{orientation}.jpg"));
    std::fs::write(&p, out).unwrap();
    p
}

#[test]
fn jpeg_round_trip_keeps_size_and_colors() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("cache/ab/x.jpg");
    let img = halves(64, 48);
    wic::encode_jpeg(&img, &out, 90).unwrap();
    assert!(out.is_file());
    // No quedan temporales al lado.
    assert_eq!(std::fs::read_dir(out.parent().unwrap()).unwrap().count(), 1);
    let d = wic::decode_file(&out, 4096).unwrap();
    assert_eq!((d.image.width, d.image.height), (64, 48));
    assert_eq!(d.orientation, 1);
    assert!(is_red(px(&d.image, 5, 5)) && is_blue(px(&d.image, 58, 40)));
    assert!(wic::encode_jpeg(
        &RgbImage {
            width: 2,
            height: 2,
            data: vec![0; 5]
        },
        &out,
        90
    )
    .is_err());
}

#[test]
fn decode_scales_to_the_longest_side() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("grande.jpg");
    wic::encode_jpeg(&halves(1600, 1000), &p, 90).unwrap();
    for max in [320u32, 200, 1000, 64] {
        let d = wic::decode_file(&p, max).unwrap();
        assert_eq!(d.image.width.max(d.image.height), max, "max {max}");
        let ratio = d.image.width as f32 / d.image.height as f32;
        assert!((ratio - 1.6).abs() < 0.02, "{ratio}");
        assert!(
            is_red(px(&d.image, 2, 2))
                && is_blue(px(&d.image, d.image.width - 3, d.image.height - 3))
        );
    }
    // It never enlarges.
    let d = wic::decode_file(&p, 5000).unwrap();
    assert_eq!((d.image.width, d.image.height), (1600, 1000));
}

#[test]
fn exif_orientation_is_applied() {
    let dir = tempfile::tempdir().unwrap();
    // Saved in landscape (40x20, red on the left) with orientation 6 (rotate 90°
    // clockwise to view it): it must look 20x40 with the red on top.
    let p = jpeg_with_orientation(dir.path(), &halves(40, 20), 6);
    assert_eq!(wic::decode_file(&p, 1000).unwrap().orientation, 6);
    let img = WinPlatform.decode(&p, MediaKind::Image, &[], 1000).unwrap();
    assert_eq!((img.width, img.height), (20, 40));
    assert!(is_red(px(&img, 10, 3)), "{:?}", px(&img, 10, 3));
    assert!(is_blue(px(&img, 10, 36)), "{:?}", px(&img, 10, 36));

    // Orientation 8 (90° counterclockwise): the red ends up at the bottom.
    let p = jpeg_with_orientation(dir.path(), &halves(40, 20), 8);
    let img = WinPlatform.decode(&p, MediaKind::Image, &[], 1000).unwrap();
    assert_eq!((img.width, img.height), (20, 40));
    assert!(is_red(px(&img, 10, 36)) && is_blue(px(&img, 10, 3)));

    // Orientation 3: rotated 180°, the red on the right.
    let p = jpeg_with_orientation(dir.path(), &halves(40, 20), 3);
    let img = WinPlatform.decode(&p, MediaKind::Image, &[], 1000).unwrap();
    assert_eq!((img.width, img.height), (40, 20));
    assert!(is_red(px(&img, 36, 10)) && is_blue(px(&img, 3, 10)));
}

#[test]
fn thumbnail_writes_a_jpeg_and_returns_the_small_image() {
    let dir = tempfile::tempdir().unwrap();
    let src = jpeg_with_orientation(dir.path(), &halves(800, 400), 6);
    let out = dir.path().join("miniaturas/3f/3fabc.jpg");
    let img = WinPlatform
        .thumbnail(&src, MediaKind::Image, &[], &out, 320)
        .unwrap();
    assert_eq!((img.width, img.height), (160, 320));
    let back = wic::decode_file(&out, 1000).unwrap();
    assert_eq!((back.image.width, back.image.height), (160, 320));
    // The thumbnail is already oriented and declares no orientation.
    assert_eq!(back.orientation, 1);
    assert!(is_red(px(&back.image, 80, 10)));
}

#[test]
fn raw_without_codec_falls_back_to_embedded_preview() {
    let dir = tempfile::tempdir().unwrap();
    let jpeg_path = dir.path().join("vista.jpg");
    wic::encode_jpeg(&halves(300, 200), &jpeg_path, 90).unwrap();
    let jpeg = std::fs::read(&jpeg_path).unwrap();
    // "RAW" that no codec recognizes, with the preview starting at byte 4096.
    let mut raw = b"NOTARAW!".repeat(512);
    let offset = raw.len() as u64;
    raw.extend_from_slice(&jpeg);
    raw.extend_from_slice(&[0u8; 1000]);
    let raw_path = dir.path().join("DSC01234.ARW");
    std::fs::write(&raw_path, &raw).unwrap();
    let preview = Preview {
        offset,
        len: jpeg.len() as u64,
        width: Some(300),
        height: Some(200),
    };
    let bad = Preview {
        offset: 10,
        len: 100,
        width: None,
        height: None,
    };
    let beyond = Preview {
        offset: raw.len() as u64 - 10,
        len: 100,
        width: None,
        height: None,
    };

    let img = WinPlatform
        .decode(&raw_path, MediaKind::Raw, &[beyond, bad, preview], 150)
        .unwrap();
    assert_eq!((img.width, img.height), (150, 100));
    assert!(is_red(px(&img, 5, 50)) && is_blue(px(&img, 145, 50)));

    // Without valid previews, it fails: it does not invent an image or use the file type's icon.
    assert!(wic::decode_file(&raw_path, 150).is_err());
    assert!(WinPlatform
        .decode(&raw_path, MediaKind::Raw, &[bad, beyond], 150)
        .is_err());
    let out = dir.path().join("m.jpg");
    assert!(WinPlatform
        .thumbnail(&raw_path, MediaKind::Raw, &[bad], &out, 150)
        .is_err());
    assert!(!out.exists());
}

#[test]
fn corrupt_image_is_an_error_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("rota.jpg");
    let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE0];
    bytes.extend(std::iter::repeat_n(0x55u8, 500));
    std::fs::write(&p, bytes).unwrap();
    assert!(wic::decode_file(&p, 100).is_err());
    assert!(wic::decode_file(&dir.path().join("no-existe.jpg"), 100).is_err());
}

#[test]
fn decoding_from_many_threads_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("compartida.jpg");
    wic::encode_jpeg(&halves(400, 300), &p, 90).unwrap();
    std::thread::scope(|s| {
        for i in 0..8 {
            let p = p.clone();
            let out = dir.path().join(format!("m{i}.jpg"));
            s.spawn(move || {
                for _ in 0..5 {
                    let img = WinPlatform
                        .thumbnail(&p, MediaKind::Image, &[], &out, 100)
                        .unwrap();
                    assert_eq!((img.width, img.height), (100, 75));
                }
            });
        }
    });
}

#[test]
fn images_over_the_pixel_budget_are_refused_before_a_full_decode() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("a.jpg");
    wic::encode_jpeg(&halves(400, 300), &out, 90).unwrap();
    let bytes = std::fs::read(&out).unwrap();
    // Whole: 120,000 pixels. With a lower cap it is rejected without decoding.
    let e = wic::decode_memory_limited(&bytes, 4000, 100_000).err().expect("supera el tope");
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
    assert!(wic::decode_memory_limited(&bytes, 4000, 120_000).is_ok(), "justo en el tope");
    // Reduced by the codec itself (JPEG): the whole image is not needed.
    let d = wic::decode_memory_limited(&bytes, 100, 100_000).unwrap();
    assert_eq!((d.image.width, d.image.height), (100, 75));
}
