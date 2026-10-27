//! Pista G2: flujo completo con las piezas reales de Windows (`WinPlatform` con WIC y
//! `WinFs` con CopyFileExW/MoveFileExW). Los JPEG se codifican de verdad con WIC y se les
//! inyecta un EXIF construido a mano; el RAW es un TIFF con EXIF cuya vista previa es un
//! JPEG real, así que su miniatura sale por la caída a la vista previa incrustada. Así los
//! gemelos, las exportaciones y las reescaladas se detectan con decodificación y dHash
//! reales. Todo en carpetas temporales.

#[path = "../../acervo-core/tests/e2e_support/mod.rs"]
mod e2e_support;

use std::collections::BTreeMap;

use acervo_core::execute::undo_batch;
use acervo_core::model::*;
use acervo_core::platform::Platform;
use acervo_win::{WinFs, WinPlatform};
use e2e_support::*;

/// JPEG real (WIC) de la imagen de `seed` a `w`x`h`, con un píxel alterado según `variant`
/// para que dos fotos idénticas a la vista tengan bytes distintos.
fn real_jpeg(seed: u64, w: u32, h: u32, variant: u8) -> Vec<u8> {
    let mut img = render(seed, w, h);
    img.data[0] = img.data[0].wrapping_add(variant.wrapping_mul(40));
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("x.jpg");
    WinPlatform.encode_jpeg(&img, &out, 92).unwrap();
    std::fs::read(out).unwrap()
}

fn shot(capture: DateTime, seed: u64, w: u32, h: u32) -> Shot {
    let mut s = Shot::camera(capture, seed);
    s.width = w;
    s.height = h;
    s
}

/// Mundo con piezas reales: A dos veces, B en RAW + JPG + exportación + reescalada, y una
/// ráfaga de tres fotos idénticas a la vista.
fn build_real_world(w: &World) -> Vec<std::path::PathBuf> {
    let a = with_exif(&real_jpeg(101, 1500, 1000, 0), &shot(d_a(), 101, 1500, 1000));
    w.put("D1/DCIM/IMG_0001.JPG", &a);
    w.put("D2/respaldo/IMG-20190312-WA0001.jpg", &a);

    let b = shot(d_b(), 202, 1500, 1000);
    let b_jpg = with_exif(&real_jpeg(202, 1500, 1000, 0), &b);
    w.put("D1/DCIM/_DSC0003.ARW", &arw_with_preview(&b, &real_jpeg(202, 960, 640, 0)));
    w.put("D1/DCIM/_DSC0003.JPG", &b_jpg);
    let mut e = b.clone();
    e.software = Some("Adobe Photoshop Lightroom Classic 12.0 (Windows)");
    e.width = 750;
    e.height = 500;
    w.put("D2/lightroom/_DSC0003-Edit.jpg", &with_exif(&real_jpeg(202, 750, 500, 0), &e));
    w.put("D2/WhatsApp/IMG-20200501-WA0007.jpg", &real_jpeg(202, 600, 400, 0));

    for i in 0..3u8 {
        let mut s = shot(d_burst(), 300, 1500, 1000);
        s.variant = i as u32;
        w.put(&format!("D1/DCIM/_DSC010{i}.JPG"), &with_exif(&real_jpeg(300, 1500, 1000, i + 1), &s));
    }
    vec![w.disk("D1"), w.disk("D2")]
}

fn decisions(p: &str) -> PlanDecisions {
    PlanDecisions { policy: preset(p), ..Default::default() }
}

#[test]
fn real_windows_pipeline_detects_clones_moves_and_undoes() {
    let w = World::new();
    let roots = build_real_world(&w);
    let before = sources_snapshot(&w);
    let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, decisions("mejor"), &WinFs, &WinPlatform, None);
    assert!(flow.analysis.errors.is_empty(), "{:?}", flow.analysis.errors);
    for a in &flow.analysis.analyzed {
        assert!(a.dhash.is_some(), "sin dHash real: {}", a.file.path.display());
    }

    let ex = exclusions(&w, &flow.plan);
    let expect: BTreeMap<String, ExclusionReason> = [
        ("D1/DCIM/_DSC0003.JPG", ExclusionReason::RawTwin),
        ("D2/lightroom/_DSC0003-Edit.jpg", ExclusionReason::Export),
        ("D2/WhatsApp/IMG-20200501-WA0007.jpg", ExclusionReason::Resized),
        ("D2/respaldo/IMG-20190312-WA0001.jpg", ExclusionReason::Duplicate),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    assert_eq!(ex, expect, "{:#?}", flow.plan.entries);

    // Mover en el mismo volumen con las operaciones reales de Windows.
    let report = run(&w.lib, &flow, ImportMode::Move, &WinFs);
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    let lib: Vec<String> = library_files(&w).into_keys().collect();
    assert_eq!(
        lib,
        vec![
            "2019/03/2019-03-12 18.42.07.jpg",
            "2020/05/2020-05-01 10.00.00.arw",
            "2020/06/2020-06-01 12.00.00.jpg",
            "2020/06/2020-06-01 12.00.00_2.jpg",
            "2020/06/2020-06-01 12.00.00_3.jpg",
        ]
    );
    assert_no_content_lost(&w, &before);
    // Las miniaturas reales quedaron en la caché, direccionadas por hash.
    for a in &flow.analysis.analyzed {
        assert!(acervo_core::pipeline::thumb_path(&w.thumbs, &a.hash).is_file());
    }

    let undo = undo_batch(&w.lib, report.batch_id, &WinFs, &no_progress).unwrap();
    assert!(undo.problems.is_empty(), "{:?}", undo.problems);
    assert_eq!(sources_snapshot(&w), before, "deshacer con WinFs no dejó los orígenes bit a bit");
    assert!(library_files(&w).is_empty());
}

#[test]
fn real_windows_pipeline_keeps_every_version_with_all_versions_preset() {
    let w = World::new();
    let roots = build_real_world(&w);
    let flow = analyze_and_plan(&w.lib, &w.thumbs, &roots, decisions("todas"), &WinFs, &WinPlatform, None);
    let report = run(&w.lib, &flow, ImportMode::Copy, &WinFs);
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    let lib: Vec<String> = library_files(&w).into_keys().filter(|k| k.starts_with("2020/05")).collect();
    assert_eq!(
        lib,
        vec![
            "2020/05/2020-05-01 10.00.00 (export).jpg",
            "2020/05/2020-05-01 10.00.00 (jpg).jpg",
            "2020/05/2020-05-01 10.00.00 (reducida).jpg",
            "2020/05/2020-05-01 10.00.00.arw",
        ]
    );
}
