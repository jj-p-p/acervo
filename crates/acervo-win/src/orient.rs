//! Orientación EXIF 1-8 aplicada en Rust sobre `RgbImage`. Se hace aquí y no con
//! `IWICBitmapFlipRotator` porque el orden en que WIC combina giro y espejo no está bien
//! documentado; esta versión es explícita y está probada caso por caso.

use acervo_core::model::RgbImage;

/// Devuelve la imagen tal como debe verse según la orientación EXIF. Valores fuera de 2-8
/// (incluido 1) la dejan igual.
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
            // Posición de destino del píxel de origen (x, y) según la tabla EXIF.
            let (dx, dy) = match orientation {
                2 => (w - 1 - x, y),         // espejo horizontal
                3 => (w - 1 - x, h - 1 - y), // giro 180
                4 => (x, h - 1 - y),         // espejo vertical
                5 => (y, x),                 // transpuesta
                6 => (h - 1 - y, x),         // giro 90 horario
                7 => (h - 1 - y, w - 1 - x), // transversa
                _ => (y, w - 1 - x),         // 8: giro 90 antihorario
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

/// Algunos códecs (RAW de Microsoft, HEIF con `irot`) entregan la imagen ya girada. Si la
/// orientación implica girar 90° y las proporciones decodificadas ya están invertidas
/// respecto de las dimensiones sin orientar que declara el archivo, no se vuelve a girar.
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

    /// Imagen 3x2 con píxeles numerados 1..6 en el canal rojo:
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
        // Sensor 6000x4000, orientación 6, el códec entregó 4000x6000: ya girada.
        assert!(already_rotated(6, Some((6000, 4000)), (4000, 6000)));
        // Entregó 6000x4000 (o escalada 600x400): hay que girar.
        assert!(!already_rotated(6, Some((6000, 4000)), (600, 400)));
        // Sin giro de 90° no aplica.
        assert!(!already_rotated(3, Some((6000, 4000)), (4000, 6000)));
        // Sin dimensiones declaradas se asume sin girar.
        assert!(!already_rotated(8, None, (4000, 6000)));
    }
}
