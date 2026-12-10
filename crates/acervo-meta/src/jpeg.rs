//! JPEG: APP1 Exif segment and SOF dimensions.

use crate::reader::{be16, read_vec, Src, SubSrc};
use crate::tiff::{self, Opts, Role};
use crate::{MediaMeta, MetaError};

const MAX_SEGMENTS: usize = 1000;

enum Seg {
    /// APP1 with Exif signature: absolute position of the TIFF header and available length.
    Exif(u64, u64),
    Sof(u32, u32),
}

/// Walks the markers up to SOS or EOI and hands over the segments of interest.
fn walk(src: &mut dyn Src, mut visit: impl FnMut(Seg) -> bool) -> Result<(), MetaError> {
    let soi = read_vec(src, 0, 2, 2).ok_or_else(|| MetaError::Corrupt("JPEG truncado".into()))?;
    if soi != [0xff, 0xd8] {
        return Err(MetaError::Corrupt("falta SOI".into()));
    }
    let size = src.size();
    let mut pos: u64 = 2;
    for _ in 0..MAX_SEGMENTS {
        // Skips 0xFF padding bytes up to the marker code.
        let Some(b) = read_vec(src, pos, 2, 2) else { return Ok(()) };
        if b[0] != 0xff {
            return Ok(());
        }
        let mut marker = b[1];
        let mut mpos = pos + 1;
        let mut fills = 0;
        while marker == 0xff && fills < 64 {
            mpos += 1;
            fills += 1;
            match read_vec(src, mpos, 1, 1) {
                Some(m) => marker = m[0],
                None => return Ok(()),
            }
        }
        pos = mpos + 1;
        match marker {
            0xd9 | 0xda => return Ok(()),
            0x01 | 0xd0..=0xd7 => continue,
            _ => {}
        }
        let Some(lb) = read_vec(src, pos, 2, 2) else { return Ok(()) };
        let len = be16(&lb, 0).unwrap_or(0) as u64;
        if len < 2 || pos + len > size {
            return Ok(());
        }
        let body = pos + 2;
        let body_len = len - 2;
        let keep_going = match marker {
            0xe1 if body_len >= 14 => {
                let head = read_vec(src, body, 6, 6).unwrap_or_default();
                if head == b"Exif\0\0" {
                    visit(Seg::Exif(body + 6, body_len - 6))
                } else {
                    true
                }
            }
            0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) && body_len >= 5 => {
                let d = read_vec(src, body, 5, 5).unwrap_or_default();
                match (be16(&d, 1), be16(&d, 3)) {
                    (Some(h), Some(w)) if w > 0 && h > 0 => visit(Seg::Sof(w as u32, h as u32)),
                    _ => true,
                }
            }
            _ => true,
        };
        if !keep_going {
            return Ok(());
        }
        pos += len;
    }
    Ok(())
}

/// Dimensiones del primer SOF.
pub(crate) fn sof_dims(src: &mut dyn Src) -> Option<(u32, u32)> {
    let mut out = None;
    walk(src, |s| match s {
        Seg::Sof(w, h) => {
            out = Some((w, h));
            false
        }
        _ => true,
    })
    .ok()?;
    out
}

/// Metadata of a JPEG that starts at byte 0 of `src`.
pub(crate) fn parse(src: &mut dyn Src, meta: &mut MediaMeta) -> Result<(), MetaError> {
    let mut exif: Option<(u64, u64)> = None;
    let mut sof: Option<(u32, u32)> = None;
    walk(src, |s| {
        match s {
            Seg::Exif(o, l) => {
                if exif.is_none() {
                    exif = Some((o, l));
                }
            }
            Seg::Sof(w, h) => sof = Some((w, h)),
        }
        sof.is_none()
    })?;
    if let Some((off, len)) = exif {
        let mut sub = SubSrc { inner: src, base: off, len };
        // A broken EXIF does not invalidate the image: the dimensions are kept.
        let _ = tiff::parse(&mut sub, 0, Role::Main, Opts { previews: false, dims: false }, meta);
    }
    if let Some((w, h)) = sof {
        meta.width = Some(w);
        meta.height = Some(h);
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod build {
    use crate::reader::Endian;
    use crate::tiff::build::{tiff, Ifd};

    /// JPEG with APP0, APP1 Exif and SOF.
    pub fn jpeg_with_exif(ifd0: &Ifd, w: u16, h: u16) -> Vec<u8> {
        let t = tiff(Endian::Big, ifd0);
        let mut j = vec![0xff, 0xd8];
        j.extend_from_slice(&[0xff, 0xe0, 0x00, 0x10]);
        j.extend_from_slice(b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        let app1_len = (2 + 6 + t.len()) as u16;
        j.extend_from_slice(&[0xff, 0xe1]);
        j.extend_from_slice(&app1_len.to_be_bytes());
        j.extend_from_slice(b"Exif\0\0");
        j.extend_from_slice(&t);
        let rest = crate::tiff::build::tiny_jpeg(w, h, 64);
        j.extend_from_slice(&rest[2..]);
        j
    }
}

#[cfg(test)]
mod tests {
    use super::build::*;
    use super::*;
    use crate::reader::SliceSrc;
    use crate::tiff::build::{camera_ifd0, tiny_jpeg};
    use crate::{DateTime, Format};

    #[test]
    fn exif_and_sof_dimensions() {
        let j = jpeg_with_exif(&camera_ifd0(), 6000, 4000);
        let mut m = MediaMeta::empty(Format::Jpeg);
        parse(&mut SliceSrc(&j), &mut m).unwrap();
        assert_eq!(m.capture.unwrap().dt, DateTime::new(2019, 3, 12, 18, 42, 7).unwrap());
        assert_eq!(m.make.as_deref(), Some("SONY"));
        assert_eq!((m.width, m.height), (Some(6000), Some(4000)));
        assert!(m.previews.is_empty());
    }

    #[test]
    fn sof_wins_over_exif_pixel_dimensions() {
        // camera_ifd0 declara 6000x4000; la imagen real (redimensionada) mide 1200x800.
        let j = jpeg_with_exif(&camera_ifd0(), 1200, 800);
        let mut m = MediaMeta::empty(Format::Jpeg);
        parse(&mut SliceSrc(&j), &mut m).unwrap();
        assert_eq!((m.width, m.height), (Some(1200), Some(800)));
    }

    #[test]
    fn plain_jpeg_without_exif() {
        let j = tiny_jpeg(640, 480, 10);
        let mut m = MediaMeta::empty(Format::Jpeg);
        parse(&mut SliceSrc(&j), &mut m).unwrap();
        assert_eq!((m.width, m.height), (Some(640), Some(480)));
        assert!(m.capture.is_none());
        assert_eq!(sof_dims(&mut SliceSrc(&j)), Some((640, 480)));
    }

    #[test]
    fn fill_bytes_and_dht_are_skipped() {
        let mut j = vec![0xff, 0xd8, 0xff, 0xff, 0xff];
        // DHT with a body large enough that, if it were mistaken for a SOF, it would give other measurements.
        j.extend_from_slice(&[0xc4, 0x00, 0x08, 0x00, 0x10, 0x20, 0x30, 0x40, 0x50]);
        j.extend_from_slice(&tiny_jpeg(33, 44, 0)[2..]);
        assert_eq!(sof_dims(&mut SliceSrc(&j)), Some((33, 44)));
    }

    #[test]
    fn truncated_segment_stops_cleanly() {
        let j = jpeg_with_exif(&camera_ifd0(), 10, 10);
        let cut = &j[..40];
        let mut m = MediaMeta::empty(Format::Jpeg);
        parse(&mut SliceSrc(cut), &mut m).unwrap();
        assert!(m.width.is_none());
        let mut m = MediaMeta::empty(Format::Jpeg);
        assert!(parse(&mut SliceSrc(&[0x00, 0x01]), &mut m).is_err());
    }
}
