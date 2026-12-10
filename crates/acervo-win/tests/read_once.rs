//! Thumbnails from already-read content (`thumbnail_from_bytes`), sequential read and
//! physical disk identity.

use acervo_core::model::{MediaKind, MediaMeta, RgbImage};
use acervo_core::platform::{FsOps, Platform};
use acervo_meta::{Format, Preview, RawKind};
use acervo_win::{wic, WinFs, WinPlatform};

fn solid(w: u32, h: u32, rgb: [u8; 3]) -> RgbImage {
    RgbImage { width: w, height: h, data: rgb.iter().copied().cycle().take((w * h * 3) as usize).collect() }
}

fn jpeg(img: &RgbImage) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("x.jpg");
    wic::encode_jpeg(img, &p, 95).unwrap();
    std::fs::read(p).unwrap()
}

/// Test "RAW": a decodable main image (blue) followed by an embedded preview
/// (red), with the metadata `acervo-meta` would deliver.
fn raw_with_preview(main: (u32, u32), preview: (u32, u32), orientation: Option<u16>) -> (Vec<u8>, MediaMeta) {
    let mut bytes = jpeg(&solid(main.0, main.1, [20, 40, 220]));
    let prev = jpeg(&solid(preview.0, preview.1, [230, 30, 30]));
    let offset = bytes.len() as u64;
    bytes.extend_from_slice(&prev);
    let mut meta = MediaMeta::empty(Format::Raw(RawKind::TiffBased));
    meta.width = Some(main.0);
    meta.height = Some(main.1);
    meta.orientation = orientation;
    meta.previews = vec![Preview { offset, len: prev.len() as u64, width: Some(preview.0), height: Some(preview.1) }];
    (bytes, meta)
}

fn is_red(img: &RgbImage) -> bool {
    let c = &img.data[(img.data.len() / 2 / 3) * 3..][..3];
    c[0] > 150 && c[2] < 100
}

#[test]
fn raw_thumbnail_comes_from_the_embedded_preview_without_decoding_the_raw() {
    let dir = tempfile::tempdir().unwrap();
    let (bytes, meta) = raw_with_preview((1200, 800), (600, 400), None);
    let path = dir.path().join("no-existe.arw");
    let out = dir.path().join("th").join("a.jpg");
    std::fs::create_dir_all(out.parent().unwrap()).unwrap();
    let img = WinPlatform.thumbnail_from_bytes(&bytes, &path, MediaKind::Raw, Some(&meta), &out, 320).unwrap();
    assert!(is_red(&img), "la miniatura de un RAW sale de su vista previa");
    assert_eq!((img.width, img.height), (320, 213));
    assert!(out.is_file());
    // A plain image with the same bytes is decoded whole (the main one, blue).
    let img = WinPlatform.thumbnail_from_bytes(&bytes, &path, MediaKind::Image, Some(&meta), &out, 320).unwrap();
    assert!(!is_red(&img));
}

#[test]
fn a_preview_smaller_than_the_thumbnail_falls_back_to_the_full_decode() {
    let dir = tempfile::tempdir().unwrap();
    let (bytes, meta) = raw_with_preview((1200, 800), (160, 120), None);
    let out = dir.path().join("a.jpg");
    let img = WinPlatform.thumbnail_from_bytes(&bytes, &dir.path().join("x.arw"), MediaKind::Raw, Some(&meta), &out, 320).unwrap();
    assert!(!is_red(&img), "una vista previa de 160 px no alcanza para 320: se usa el códec");
    assert_eq!(img.width, 320);
}

#[test]
fn the_raw_orientation_is_applied_to_the_preview() {
    let dir = tempfile::tempdir().unwrap();
    let (bytes, meta) = raw_with_preview((1200, 800), (600, 400), Some(6));
    let img = WinPlatform
        .thumbnail_from_bytes(&bytes, &dir.path().join("x.arw"), MediaKind::Raw, Some(&meta), &dir.path().join("a.jpg"), 320)
        .unwrap();
    assert!(is_red(&img));
    assert_eq!((img.width, img.height), (213, 320), "orientación 6: vertical");
}

#[test]
fn a_preview_outside_the_buffer_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let (bytes, mut meta) = raw_with_preview((1200, 800), (600, 400), None);
    meta.previews[0].offset = bytes.len() as u64 - 10;
    let img = WinPlatform
        .thumbnail_from_bytes(&bytes, &dir.path().join("x.arw"), MediaKind::Raw, Some(&meta), &dir.path().join("a.jpg"), 320)
        .unwrap();
    assert!(!is_red(&img), "rango inválido: se decodifica el archivo, sin pánico");
}

#[test]
fn bytes_and_path_thumbnails_agree_for_a_common_image() {
    let dir = tempfile::tempdir().unwrap();
    let mut data = Vec::new();
    for y in 0..600u32 {
        for x in 0..900u32 {
            data.extend_from_slice(&[(x % 256) as u8, (y % 256) as u8, ((x * y) % 256) as u8]);
        }
    }
    let p = dir.path().join("a.jpg");
    wic::encode_jpeg(&RgbImage { width: 900, height: 600, data }, &p, 90).unwrap();
    let bytes = WinFs.read_all(&p).unwrap();
    assert_eq!(bytes, std::fs::read(&p).unwrap());
    let meta = acervo_meta::read_meta(&p).ok();
    let a = WinPlatform.thumbnail_from_bytes(&bytes, &p, MediaKind::Image, meta.as_ref(), &dir.path().join("1.jpg"), 320).unwrap();
    let b = WinPlatform.thumbnail(&p, MediaKind::Image, &[], &dir.path().join("2.jpg"), 320).unwrap();
    assert_eq!(a, b, "desde memoria o desde el archivo, la misma miniatura");
}

#[test]
fn the_temp_folder_has_a_physical_disk_identity() {
    let tmp = std::env::temp_dir();
    let key = WinFs.device_key(&tmp).expect("el disco del sistema tiene identidad");
    assert!(key.starts_with("disk:") || key.starts_with("vol:"), "{key}");
    // The same key for two folders of the same volume.
    assert_eq!(WinFs.device_key(&tmp.join("..")), Some(key));
}

/// A physical disk reports whether it has a seek penalty. Virtual disks (cloud VMs, some
/// storage drivers) do not answer the query; Acervo then treats the disk as mechanical, the
/// cautious choice, so `None` is correct there and only real hardware can prove the query works.
#[test]
#[ignore = "hardware: needs the temp folder on a physical SSD or hard disk; run with --include-ignored"]
fn a_physical_disk_reports_whether_it_is_rotational() {
    assert!(WinFs.is_rotational(&std::env::temp_dir()).is_some(), "the disk did not answer the seek penalty query");
}
