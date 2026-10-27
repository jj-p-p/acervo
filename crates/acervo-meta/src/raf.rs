//! Fujifilm RAF: encabezado con el JPEG interno (que trae el EXIF) y el directorio con el
//! tamaño completo del sensor.

use crate::reader::{be16, be32, read_upto, read_vec, Src, SubSrc};
use crate::{MediaMeta, MetaError, Preview};

pub(crate) const MAGIC: &[u8] = b"FUJIFILMCCD-RAW ";

pub(crate) fn parse(src: &mut dyn Src, meta: &mut MediaMeta) -> Result<(), MetaError> {
    let h = read_vec(src, 0, 100, 100).ok_or_else(|| MetaError::Corrupt("RAF truncado".into()))?;
    if &h[..16] != MAGIC {
        return Err(MetaError::Corrupt("firma RAF inválida".into()));
    }
    let jpeg_off = be32(&h, 84).unwrap_or(0) as u64;
    let jpeg_len = be32(&h, 88).unwrap_or(0) as u64;
    let size = src.size();
    if jpeg_off > 0 && jpeg_len >= 3 && jpeg_off.checked_add(jpeg_len).is_some_and(|e| e <= size) {
        let mut sub = SubSrc { inner: src, base: jpeg_off, len: jpeg_len };
        let mut inner = MediaMeta::empty(meta.format);
        if crate::jpeg::parse(&mut sub, &mut inner).is_ok() {
            let (pw, ph) = (inner.width, inner.height);
            inner.width = None;
            inner.height = None;
            inner.previews = vec![Preview { offset: jpeg_off, len: jpeg_len, width: pw, height: ph }];
            *meta = MediaMeta { format: meta.format, ..inner };
        }
    }
    // Directorio RAF: u32 cantidad y entradas (u16 etiqueta, u16 largo, datos).
    // 0x0100 = RawImageFullSize (alto, ancho).
    let dir_off = be32(&h, 92).unwrap_or(0) as u64;
    if dir_off > 0 {
        let d = read_upto(src, dir_off, 64 * 1024);
        let count = be32(&d, 0).unwrap_or(0);
        let mut p = 4usize;
        for _ in 0..count.min(512) {
            let (Some(tag), Some(len)) = (be16(&d, p), be16(&d, p + 2)) else { break };
            let data = p + 4;
            if tag == 0x0100 && len >= 4 {
                if let (Some(hh), Some(ww)) = (be16(&d, data), be16(&d, data + 2)) {
                    if hh > 0 && ww > 0 {
                        meta.width = Some(ww as u32);
                        meta.height = Some(hh as u32);
                    }
                }
                break;
            }
            p = data + len as usize;
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod build {
    use crate::jpeg::build::jpeg_with_exif;
    use crate::tiff::build::Ifd;

    pub fn raf(ifd0: &Ifd) -> Vec<u8> {
        let jpeg = jpeg_with_exif(ifd0, 1920, 1280);
        let mut h = super::MAGIC.to_vec();
        h.extend_from_slice(b"0201FF129502");
        h.resize(84, 0);
        let jpeg_off = 160u32;
        let dir_off = jpeg_off + jpeg.len() as u32;
        h.extend_from_slice(&jpeg_off.to_be_bytes());
        h.extend_from_slice(&(jpeg.len() as u32).to_be_bytes());
        h.extend_from_slice(&dir_off.to_be_bytes());
        h.resize(160, 0);
        h.extend_from_slice(&jpeg);
        // Directorio: 2 entradas, una cualquiera y RawImageFullSize 4000x6000.
        h.extend_from_slice(&2u32.to_be_bytes());
        h.extend_from_slice(&[0x01, 0x30, 0x00, 0x02, 0xaa, 0xbb]);
        h.extend_from_slice(&[0x01, 0x00, 0x00, 0x04]);
        h.extend_from_slice(&4000u16.to_be_bytes());
        h.extend_from_slice(&6000u16.to_be_bytes());
        h
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::SliceSrc;
    use crate::tiff::build::camera_ifd0;
    use crate::{DateTime, Format, RawKind};

    #[test]
    fn raf_reads_inner_exif_preview_and_full_size() {
        let f = build::raf(&camera_ifd0());
        let mut m = MediaMeta::empty(Format::Raw(RawKind::Raf));
        parse(&mut SliceSrc(&f), &mut m).unwrap();
        assert_eq!(m.format, Format::Raw(RawKind::Raf));
        assert_eq!(m.capture.unwrap().dt, DateTime::new(2019, 3, 12, 18, 42, 7).unwrap());
        assert_eq!((m.width, m.height), (Some(6000), Some(4000)));
        assert_eq!(m.previews.len(), 1);
        let p = m.previews[0];
        assert_eq!(p.offset, 160);
        assert_eq!((p.width, p.height), (Some(1920), Some(1280)));
        assert_eq!(&f[p.offset as usize..p.offset as usize + 2], &[0xff, 0xd8]);
    }

    #[test]
    fn raf_with_bad_jpeg_offset_still_parses() {
        let mut f = build::raf(&camera_ifd0());
        f[84..88].copy_from_slice(&0xffff_0000u32.to_be_bytes());
        let mut m = MediaMeta::empty(Format::Raw(RawKind::Raf));
        parse(&mut SliceSrc(&f), &mut m).unwrap();
        assert!(m.capture.is_none());
        assert!(m.previews.is_empty());
    }
}
