//! PNG (IHDR, eXIf), WebP (VP8, VP8L, VP8X, EXIF), GIF and BMP.

use crate::reader::{be32, le16, le32, read_upto, read_vec, Src, SubSrc};
use crate::tiff::{self, Opts, Role};
use crate::{MediaMeta, MetaError};

const MAX_CHUNKS: usize = 100_000;
const NO_PREVIEWS: Opts = Opts { previews: false, dims: false };

fn exif_block(src: &mut dyn Src, off: u64, len: u64, meta: &mut MediaMeta) {
    // Some programs prepend "Exif\0\0" even though the standard does not call for it.
    let head = read_vec(src, off, 6, 6).unwrap_or_default();
    let skip = if head == b"Exif\0\0" { 6 } else { 0 };
    if len <= skip {
        return;
    }
    let mut sub = SubSrc { inner: src, base: off + skip, len: len - skip };
    let _ = tiff::parse(&mut sub, 0, Role::Main, NO_PREVIEWS, meta);
}

pub(crate) fn png(src: &mut dyn Src, meta: &mut MediaMeta) -> Result<(), MetaError> {
    let size = src.size();
    let mut pos: u64 = 8;
    for _ in 0..MAX_CHUNKS {
        let Some(h) = read_vec(src, pos, 8, 8) else { break };
        let len = be32(&h, 0).unwrap_or(0) as u64;
        let typ = &h[4..8];
        let data = pos + 8;
        if data + len > size {
            break;
        }
        match typ {
            b"IHDR" if len >= 8 => {
                let d = read_vec(src, data, 8, 8).unwrap_or_default();
                if let (Some(w), Some(h)) = (be32(&d, 0), be32(&d, 4)) {
                    if w > 0 && h > 0 {
                        meta.width = Some(w);
                        meta.height = Some(h);
                    }
                }
            }
            b"eXIf" => exif_block(src, data, len, meta),
            b"IEND" => break,
            _ => {}
        }
        pos = data + len + 4;
    }
    if meta.width.is_none() {
        return Err(MetaError::Corrupt("PNG sin IHDR".into()));
    }
    Ok(())
}

pub(crate) fn webp(src: &mut dyn Src, meta: &mut MediaMeta) -> Result<(), MetaError> {
    let size = src.size();
    let riff_end = read_vec(src, 4, 4, 4).and_then(|b| le32(&b, 0)).map(|l| (l as u64 + 8).min(size)).unwrap_or(size);
    let mut pos: u64 = 12;
    for _ in 0..MAX_CHUNKS {
        let Some(h) = read_vec(src, pos, 8, 8) else { break };
        let len = le32(&h, 4).unwrap_or(0) as u64;
        let data = pos + 8;
        if data + len > riff_end {
            break;
        }
        let d = read_upto(src, data, len.min(32));
        match &h[0..4] {
            b"VP8X" if d.len() >= 10 => {
                let w = u32::from_le_bytes([d[4], d[5], d[6], 0]) + 1;
                let ht = u32::from_le_bytes([d[7], d[8], d[9], 0]) + 1;
                meta.width = Some(w);
                meta.height = Some(ht);
            }
            b"VP8 " if d.len() >= 10 && meta.width.is_none() => {
                if d[3..6] == [0x9d, 0x01, 0x2a] {
                    meta.width = le16(&d, 6).map(|v| (v & 0x3fff) as u32);
                    meta.height = le16(&d, 8).map(|v| (v & 0x3fff) as u32);
                }
            }
            b"VP8L" if d.len() >= 5 && meta.width.is_none() => {
                if d[0] == 0x2f {
                    let bits = u32::from_le_bytes([d[1], d[2], d[3], d[4]]);
                    meta.width = Some((bits & 0x3fff) + 1);
                    meta.height = Some(((bits >> 14) & 0x3fff) + 1);
                }
            }
            b"EXIF" => exif_block(src, data, len, meta),
            _ => {}
        }
        pos = data + len + (len & 1);
    }
    Ok(())
}

pub(crate) fn gif(src: &mut dyn Src, meta: &mut MediaMeta) -> Result<(), MetaError> {
    let h = read_vec(src, 0, 10, 10).ok_or_else(|| MetaError::Corrupt("GIF truncado".into()))?;
    meta.width = le16(&h, 6).map(|v| v as u32).filter(|&v| v > 0);
    meta.height = le16(&h, 8).map(|v| v as u32).filter(|&v| v > 0);
    Ok(())
}

pub(crate) fn bmp(src: &mut dyn Src, meta: &mut MediaMeta) -> Result<(), MetaError> {
    let h = read_vec(src, 0, 26, 26).ok_or_else(|| MetaError::Corrupt("BMP truncado".into()))?;
    let dib = le32(&h, 14).unwrap_or(0);
    let (w, ht) = if dib == 12 {
        (le16(&h, 18).map(|v| v as i64), le16(&h, 20).map(|v| v as i64))
    } else {
        (le32(&h, 18).map(|v| v as i32 as i64), le32(&h, 22).map(|v| v as i32 as i64))
    };
    if let (Some(w), Some(ht)) = (w, ht) {
        let (w, ht) = (w.unsigned_abs(), ht.unsigned_abs());
        if w > 0 && ht > 0 && w <= u32::MAX as u64 && ht <= u32::MAX as u64 {
            meta.width = Some(w as u32);
            meta.height = Some(ht as u32);
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod build {
    use crate::reader::Endian;
    use crate::tiff::build::{tiff, Ifd};

    pub fn png_chunk(typ: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut c = (data.len() as u32).to_be_bytes().to_vec();
        c.extend_from_slice(typ);
        c.extend_from_slice(data);
        c.extend_from_slice(&[0, 0, 0, 0]);
        c
    }

    pub fn png(w: u32, h: u32, exif: Option<&Ifd>) -> Vec<u8> {
        let mut p = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = w.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        p.extend(png_chunk(b"IHDR", &ihdr));
        p.extend(png_chunk(b"IDAT", &[1, 2, 3]));
        if let Some(ifd) = exif {
            p.extend(png_chunk(b"eXIf", &tiff(Endian::Big, ifd)));
        }
        p.extend(png_chunk(b"IEND", &[]));
        p
    }

    pub fn riff_chunk(typ: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut c = typ.to_vec();
        c.extend_from_slice(&(data.len() as u32).to_le_bytes());
        c.extend_from_slice(data);
        if data.len() % 2 == 1 {
            c.push(0);
        }
        c
    }

    pub fn riff(form: &[u8; 4], chunks: &[Vec<u8>]) -> Vec<u8> {
        let body: Vec<u8> = chunks.concat();
        let mut r = b"RIFF".to_vec();
        r.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
        r.extend_from_slice(form);
        r.extend(body);
        r
    }

    pub fn webp_vp8x(w: u32, h: u32, exif: Option<&Ifd>) -> Vec<u8> {
        let mut x = vec![0x08, 0, 0, 0];
        x.extend_from_slice(&(w - 1).to_le_bytes()[..3]);
        x.extend_from_slice(&(h - 1).to_le_bytes()[..3]);
        let mut chunks = vec![riff_chunk(b"VP8X", &x)];
        chunks.push(riff_chunk(b"VP8L", &[0x2f, 0, 0, 0, 0]));
        if let Some(ifd) = exif {
            let mut e = b"Exif\0\0".to_vec();
            e.extend(tiff(Endian::Little, ifd));
            chunks.push(riff_chunk(b"EXIF", &e));
        }
        riff(b"WEBP", &chunks)
    }
}

#[cfg(test)]
mod tests {
    use super::build::*;
    use super::*;
    use crate::reader::SliceSrc;
    use crate::tiff::build::camera_ifd0;
    use crate::{DateTime, Format};

    fn m() -> MediaMeta {
        MediaMeta::empty(Format::Png)
    }

    #[test]
    fn png_dims_and_exif_after_idat() {
        let p = build::png(800, 600, Some(&camera_ifd0()));
        let mut meta = m();
        super::png(&mut SliceSrc(&p), &mut meta).unwrap();
        assert_eq!((meta.width, meta.height), (Some(800), Some(600)));
        assert_eq!(meta.capture.unwrap().dt, DateTime::new(2019, 3, 12, 18, 42, 7).unwrap());
    }

    #[test]
    fn png_without_exif_and_truncated() {
        let p = build::png(10, 20, None);
        let mut meta = m();
        super::png(&mut SliceSrc(&p), &mut meta).unwrap();
        assert!(meta.capture.is_none());
        let mut meta = m();
        assert!(super::png(&mut SliceSrc(&p[..12]), &mut meta).is_err());
    }

    #[test]
    fn webp_vp8x_with_exif() {
        let w = webp_vp8x(4032, 3024, Some(&camera_ifd0()));
        let mut meta = m();
        webp(&mut SliceSrc(&w), &mut meta).unwrap();
        assert_eq!((meta.width, meta.height), (Some(4032), Some(3024)));
        assert_eq!(meta.model.as_deref(), Some("ILCE-6000"));
    }

    #[test]
    fn webp_lossy_and_lossless_dims() {
        let mut vp8 = vec![0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a];
        vp8.extend_from_slice(&640u16.to_le_bytes());
        vp8.extend_from_slice(&(480u16 | 0x4000).to_le_bytes());
        let w = riff(b"WEBP", &[riff_chunk(b"VP8 ", &vp8)]);
        let mut meta = m();
        webp(&mut SliceSrc(&w), &mut meta).unwrap();
        assert_eq!((meta.width, meta.height), (Some(640), Some(480)));

        let bits: u32 = (99) | (49 << 14);
        let mut l = vec![0x2f];
        l.extend_from_slice(&bits.to_le_bytes());
        let w = riff(b"WEBP", &[riff_chunk(b"VP8L", &l)]);
        let mut meta = m();
        webp(&mut SliceSrc(&w), &mut meta).unwrap();
        assert_eq!((meta.width, meta.height), (Some(100), Some(50)));
    }

    #[test]
    fn gif_and_bmp_dims() {
        let mut g = b"GIF89a".to_vec();
        g.extend_from_slice(&300u16.to_le_bytes());
        g.extend_from_slice(&200u16.to_le_bytes());
        let mut meta = m();
        gif(&mut SliceSrc(&g), &mut meta).unwrap();
        assert_eq!((meta.width, meta.height), (Some(300), Some(200)));

        let mut b = b"BM".to_vec();
        b.extend_from_slice(&[0; 12]);
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&1024i32.to_le_bytes());
        b.extend_from_slice(&(-768i32).to_le_bytes());
        let mut meta = m();
        bmp(&mut SliceSrc(&b), &mut meta).unwrap();
        assert_eq!((meta.width, meta.height), (Some(1024), Some(768)));
    }
}
