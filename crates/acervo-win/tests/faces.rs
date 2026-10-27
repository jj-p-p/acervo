//! Windows ML con los modelos reales (YuNet + SFace) sobre un retrato de dominio público.
//! Los modelos se buscan en `ACERVO_MODELS` o en `resources/models/`; si faltan, la prueba
//! FALLA indicando cómo descargarlos (no se salta en silencio).

use std::path::PathBuf;
use std::time::Instant;

use acervo_core::faces::{cosine, detect_faces, resize, FaceParams};
use acervo_core::model::{MediaKind, RgbImage};
use acervo_core::platform::{FaceEngine, Platform};
use acervo_win::{WinFaceEngine, WinPlatform};

fn models_dir() -> PathBuf {
    let dir = std::env::var_os("ACERVO_MODELS")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../resources/models")
        });
    assert!(
        dir.join(acervo_win::ml::DETECTOR_FILE).is_file()
            && dir.join(acervo_win::ml::EMBEDDER_FILE).is_file(),
        "faltan los modelos en {}: ejecuta `python scripts/fetch-models.py`",
        dir.display()
    );
    dir
}

fn portrait() -> RgbImage {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/portrait.jpg");
    WinPlatform.decode(&p, MediaKind::Image, &[], 4096).unwrap()
}

fn crop(img: &RgbImage, x0: u32, y0: u32, w: u32, h: u32) -> RgbImage {
    let mut data = Vec::with_capacity((w * h * 3) as usize);
    for y in y0..y0 + h {
        let i = ((y * img.width + x0) * 3) as usize;
        data.extend_from_slice(&img.data[i..i + (w * 3) as usize]);
    }
    RgbImage {
        width: w,
        height: h,
        data,
    }
}

#[test]
fn finds_exactly_one_face_with_plausible_landmarks() {
    let engine = WinFaceEngine::new(&models_dir(), true).unwrap();
    eprintln!("dispositivo: {}", engine.device());
    let img = portrait();
    assert_eq!((img.width, img.height), (500, 625));
    let t = Instant::now();
    let faces = detect_faces(&img, &engine, &FaceParams::default()).unwrap();
    eprintln!("detección + vector: {:?}", t.elapsed());
    assert_eq!(faces.len(), 1, "{faces:?}");
    let f = &faces[0];
    // La cara de Armstrong ocupa aproximadamente x 255-360, y 95-215 de 500x625.
    let [x, y, w, h] = f.bbox;
    assert!(
        x > 0.45 && x + w < 0.78 && y > 0.1 && y + h < 0.4,
        "caja {:?}",
        f.bbox
    );
    let [re, le, nose, rm, lm] = f.landmarks;
    // Ojos a la misma altura aproximada, el "derecho" de la persona a la izquierda de la imagen.
    assert!(
        re[0] < le[0] && (re[1] - le[1]).abs() < 0.03,
        "{re:?} {le:?}"
    );
    assert!(re[1] > 0.2 && re[1] < 0.3, "{re:?}");
    // Nariz debajo de los ojos y boca debajo de la nariz.
    assert!(nose[1] > re[1] && rm[1] > nose[1] && lm[1] > nose[1]);
    assert!(rm[0] < lm[0]);
    let norm: f32 = f.embedding.iter().map(|v| v * v).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 1e-4);
}

#[test]
fn same_person_is_similar_across_crops_and_devices() {
    let gpu = WinFaceEngine::new(&models_dir(), true).unwrap();
    let cpu = WinFaceEngine::new(&models_dir(), false).unwrap();
    assert_eq!(cpu.device(), "CPU");
    let img = portrait();
    let a = detect_faces(&img, &gpu, &FaceParams::default()).unwrap();
    // Recorte desplazado y reducido al 80 %.
    let c = crop(&img, 120, 20, 380, 420);
    let c = resize(&c, 304, 336);
    let b = detect_faces(&c, &gpu, &FaceParams::default()).unwrap();
    assert_eq!((a.len(), b.len()), (1, 1));
    let s = cosine(&a[0].embedding, &b[0].embedding);
    eprintln!("coseno entre recortes: {s}");
    assert!(s > 0.6, "{s}");
    // El mismo cálculo en CPU da prácticamente el mismo vector.
    let a_cpu = detect_faces(&img, &cpu, &FaceParams::default()).unwrap();
    let s = cosine(&a[0].embedding, &a_cpu[0].embedding);
    assert!(s > 0.99, "GPU vs CPU {s}");
}

#[test]
fn image_without_faces_gives_no_detections() {
    let engine = WinFaceEngine::new(&models_dir(), true).unwrap();
    // Degradado con ruido determinista.
    let mut seed = 0x2545F4914F6CDD1Du64;
    let mut data = Vec::new();
    for y in 0..480u32 {
        for x in 0..640u32 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let n = (seed % 24) as u32;
            data.extend_from_slice(&[
                (x * 255 / 640 + n).min(255) as u8,
                (y * 255 / 480) as u8,
                (90 + n) as u8,
            ]);
        }
    }
    let img = RgbImage {
        width: 640,
        height: 480,
        data,
    };
    assert!(detect_faces(&img, &engine, &FaceParams::default())
        .unwrap()
        .is_empty());
    // Y la luna del propio retrato tampoco es una cara.
    let moon = crop(&portrait(), 0, 40, 240, 300);
    assert!(detect_faces(&moon, &engine, &FaceParams::default())
        .unwrap()
        .is_empty());
}

#[test]
fn missing_models_are_a_clear_error() {
    let dir = tempfile::tempdir().unwrap();
    let err = WinFaceEngine::new(dir.path(), true).err().unwrap();
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    assert!(err.to_string().contains("fetch-models"), "{err}");
}

#[test]
fn engine_rejects_wrong_tensor_sizes() {
    let engine = WinFaceEngine::new(&models_dir(), false).unwrap();
    assert!(engine.detect(&[0.0; 10]).is_err());
    assert!(engine.embed(&[0.0; 10]).is_err());
    let out = engine.detect(&vec![0.0; 3 * 640 * 640]).unwrap();
    let sizes: Vec<usize> = out.iter().map(Vec::len).collect();
    assert_eq!(
        sizes,
        vec![6400, 1600, 400, 6400, 1600, 400, 25600, 6400, 1600, 64000, 16000, 4000]
    );
    assert_eq!(engine.embed(&vec![0.0; 3 * 112 * 112]).unwrap().len(), 128);
}

#[test]
fn engines_survive_the_threads_that_created_them_ending() {
    // Regresión: un motor creado y destruido en un hilo que termina no debe dejar colgadas
    // las fábricas de WinRT para el siguiente motor creado en otro hilo.
    let dir = models_dir();
    let d1 = dir.clone();
    std::thread::spawn(move || {
        let e = WinFaceEngine::new(&d1, false).unwrap();
        e.embed(&vec![0.0; 3 * 112 * 112]).unwrap();
    })
    .join()
    .unwrap();
    std::thread::spawn(move || {
        let e = WinFaceEngine::new(&dir, true).unwrap();
        e.detect(&vec![0.0; 3 * 640 * 640]).unwrap();
    })
    .join()
    .unwrap();
}
