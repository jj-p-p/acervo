//! "Fuzz" determinista: miles de mutaciones de muestras válidas de cada formato. Ningún
//! parser puede entrar en pánico, colgarse ni reservar memoria desmedida.

use crate::bmff::build as bm;
use crate::dispatch::read_src;
use crate::reader::{Endian, SliceSrc};
use crate::tiff::build::{camera_ifd0, tiff};

struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn samples() -> Vec<(&'static str, Vec<u8>)> {
    let exif = tiff(Endian::Big, &camera_ifd0());
    let unix = crate::DateTime::new(2019, 3, 12, 21, 42, 7).unwrap().to_unix();
    let mp4 = [
        bm::ftyp(b"isom", &[b"mp42"]),
        bm::bx(
            b"moov",
            &[
                bm::mvhd_v0((unix + crate::bmff::EPOCH_1904) as u32, 600, 6000),
                bm::bx(b"trak", &bm::tkhd_v0(1920, 1080)),
                bm::bx(b"udta", &bm::qt_text(b"\xa9xyz", "+40.4168-003.7038/")),
                bm::apple_meta(&[("com.apple.quicktime.creationdate", "2019-03-12T18:42:07-0300")]),
            ]
            .concat(),
        ),
    ]
    .concat();
    let sei = crate::mts::build::mdpm_sei(0x06, 2016, 7, 2, 10, 11, 12);
    vec![
        ("jpg", crate::jpeg::build::jpeg_with_exif(&camera_ifd0(), 6000, 4000)),
        ("arw", crate::tiff::tests::raw_sample(Endian::Little)),
        ("nef", crate::tiff::tests::raw_sample(Endian::Big)),
        ("png", crate::simple::build::png(10, 10, Some(&camera_ifd0()))),
        ("webp", crate::simple::build::webp_vp8x(10, 10, Some(&camera_ifd0()))),
        ("heic", bm::heic(&exif, 4032, 3024, false)),
        ("mp4", mp4),
        ("raf", crate::raf::build::raf(&camera_ifd0())),
        ("mts", crate::mts::build::ts(&sei, 100, false)),
    ]
}

#[test]
fn mutated_samples_never_panic() {
    let mut rng = XorShift(0x9e37_79b9_7f4a_7c15);
    for (ext, sample) in samples() {
        // Primero confirma que la muestra original se lee.
        assert!(read_src(&mut SliceSrc(&sample), ext).is_ok(), "{ext}");
        for _ in 0..1500 {
            let mut b = sample.clone();
            for _ in 0..1 + rng.below(8) {
                let i = rng.below(b.len());
                match rng.below(5) {
                    0 => b[i] ^= 1 << rng.below(8),
                    1 => b[i] = 0xff,
                    2 => b[i] = 0x00,
                    3 => {
                        // Valor de 32 bits arbitrario (offsets y tamaños enormes).
                        let v = (rng.next() as u32).to_be_bytes();
                        for (k, x) in v.iter().enumerate() {
                            if let Some(slot) = b.get_mut(i + k) {
                                *slot = *x;
                            }
                        }
                    }
                    _ => b.truncate(i),
                }
                if b.is_empty() {
                    break;
                }
            }
            let _ = read_src(&mut SliceSrc(&b), ext);
        }
    }
}

#[test]
fn every_prefix_of_small_samples_is_handled() {
    for (ext, sample) in samples() {
        if sample.len() > 4000 {
            continue;
        }
        for n in 0..sample.len() {
            let _ = read_src(&mut SliceSrc(&sample[..n]), ext);
        }
    }
}
