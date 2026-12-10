//! EXIF orientation 1-8 applied in Rust on `RgbImage`. It is done here and not with
//! `IWICBitmapFlipRotator` because the order in which WIC combines rotation and mirroring is not well
//! documented; this version is explicit and tested case by case.

use acervo_core::model::RgbImage;

/// Returns the image as it should look according to the EXIF orientation. Values outside 2-8
/// (including 1) leave it unchanged.
pub fn apply_orientation(img: RgbImage, orientation: u16) -> RgbImage {
    if !(2..=8).contains(&orientation) {
        return img;
    }
    let (w, h) = (img.width as usize, img.height as usize);
    let swap = orientation >= 5;
    let (ow, oh) = if swap { (h, w) } else { (w, h) };
    let mut out = vec![0u8; img.data.len()];
    for y in 0..h {
        for x in 0..w {
            // Destination position of the source pixel (x, y) according to the EXIF table.
            let (dx, dy) = match orientation {
                2 => (w - 1 - x, y),         // horizontal mirror
                3 => (w - 1 - x, h - 1 - y), // 180 rotation
                4 => (x, h - 1 - y),         // vertical mirror
                5 => (y, x),                 // transpose
                6 => (h - 1 - y, x),         // 90 clockwise rotation
                7 => (h - 1 - y, w - 1 - x), // transverse
                _ => (y, w - 1 - x),         // 8: 90 counterclockwise rotation
            };
            let s = (y * w + x) * 3;
            let d = (dy * ow + dx) * 3;
            out[d..d + 3].copy_from_slice(&img.data[s..s + 3]);
        }
    }
    RgbImage {
        width: ow as u32,
        height: oh as u32,
        data: out,
    }
}

/// Some codecs (Microsoft RAW, HEIF with `irot`) deliver the image already rotated. If the
/// orientation implies a 90° rotation and the decoded proportions are already inverted
/// with respect to the unoriented dimensions the file declares, it is not rotated again.
pub fn already_rotated(
    orientation: u16,
    declared: Option<(u32, u32)>,
    decoded: (u32, u32),
) -> bool {
    let Some((dw, dh)) = declared else {
        return false;
    };
    if !(5..=8).contains(&orientation) || dw == dh || decoded.0 == decoded.1 {
        return false;
    }
    (dw > dh) != (decoded.0 > decoded.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 3x2 image with pixels numbered 1..6 in the red channel:
    ///   1 2 3
    ///   4 5 6
    fn sample() -> RgbImage {
        let data = (1..=6u8).flat_map(|v| [v, 0, 0]).collect();
        RgbImage {
            width: 3,
            height: 2,
            data,
        }
    }

    fn reds(img: &RgbImage) -> Vec<u8> {
        img.data.chunks(3).map(|p| p[0]).collect()
    }

    #[test]
    fn every_exif_orientation() {
        let cases: [(u16, (u32, u32), [u8; 6]); 8] = [
            (1, (3, 2), [1, 2, 3, 4, 5, 6]),
            (2, (3, 2), [3, 2, 1, 6, 5, 4]),
            (3, (3, 2), [6, 5, 4, 3, 2, 1]),
            (4, (3, 2), [4, 5, 6, 1, 2, 3]),
            (5, (2, 3), [1, 4, 2, 5, 3, 6]),
            (6, (2, 3), [4, 1, 5, 2, 6, 3]),
            (7, (2, 3), [6, 3, 5, 2, 4, 1]),
            (8, (2, 3), [3, 6, 2, 5, 1, 4]),
        ];
        for (o, dims, expected) in cases {
            let r = apply_orientation(sample(), o);
            assert_eq!((r.width, r.height), dims, "orientación {o}");
            assert_eq!(reds(&r), expected, "orientación {o}");
        }
        assert_eq!(reds(&apply_orientation(sample(), 0)), [1, 2, 3, 4, 5, 6]);
        assert_eq!(reds(&apply_orientation(sample(), 9)), [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn detects_codec_that_already_rotated() {
        // 6000x4000 sensor, orientation 6, the codec delivered 4000x6000: already rotated.
        assert!(already_rotated(6, Some((6000, 4000)), (4000, 6000)));
        // It delivered 6000x4000 (or scaled 600x400): it must be rotated.
        assert!(!already_rotated(6, Some((6000, 4000)), (600, 400)));
        // Without a 90° rotation it does not apply.
        assert!(!already_rotated(3, Some((6000, 4000)), (4000, 6000)));
        // Without declared dimensions it is assumed not rotated.
        assert!(!already_rotated(8, None, (4000, 6000)));
    }
}
