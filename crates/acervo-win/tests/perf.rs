//! Mediciones de rendimiento para el informe (no son pruebas de corrección). Se ejecutan a
//! mano: `cargo test -p acervo-win --release --test perf -- --ignored --nocapture`.

use std::time::Instant;

use acervo_core::faces::{detect_faces, FaceParams};
use acervo_core::model::{MediaKind, RgbImage};
use acervo_core::platform::{FaceEngine, Platform};
use acervo_win::{wic, WinFaceEngine, WinPlatform};

#[test]
#[ignore = "medición manual de rendimiento"]
fn measure() {
    let dir = tempfile::tempdir().unwrap();
    let (w, h) = (6000u32, 4000u32);
    let mut data = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            data.extend_from_slice(&[(x % 256) as u8, (y % 256) as u8, ((x ^ y) % 256) as u8]);
        }
    }
    let big = dir.path().join("24mp.jpg");
    wic::encode_jpeg(
        &RgbImage {
            width: w,
            height: h,
            data,
        },
        &big,
        92,
    )
    .unwrap();
    let out = dir.path().join("t.jpg");
    WinPlatform
        .thumbnail(&big, MediaKind::Image, &[], &out, 320)
        .unwrap();
    let t = Instant::now();
    for _ in 0..10 {
        WinPlatform
            .thumbnail(&big, MediaKind::Image, &[], &out, 320)
            .unwrap();
    }
    eprintln!("miniatura 320 px de JPEG 24 MP: {:?}", t.elapsed() / 10);
    let t = Instant::now();
    WinPlatform
        .decode(&big, MediaKind::Image, &[], 1280)
        .unwrap();
    eprintln!("decodificación a 1280 px: {:?}", t.elapsed());

    let models =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../resources/models");
    let portrait = WinPlatform
        .decode(
            &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/portrait.jpg"),
            MediaKind::Image,
            &[],
            4096,
        )
        .unwrap();
    for gpu in [true, false] {
        let e = WinFaceEngine::new(&models, gpu).unwrap();
        detect_faces(&portrait, &e, &FaceParams::default()).unwrap();
        let t = Instant::now();
        for _ in 0..20 {
            detect_faces(&portrait, &e, &FaceParams::default()).unwrap();
        }
        eprintln!("caras por imagen ({}): {:?}", e.device(), t.elapsed() / 20);
    }
}
