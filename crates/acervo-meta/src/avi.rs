//! AVI (RIFF): fecha `IDIT` y dimensiones/duración de `avih`.

use crate::dates::parse_avi;
use crate::reader::{clean_text, le32, read_upto, read_vec, Src};
use crate::{MediaMeta, MetaError, TimeBasis, TimeOrigin, Timestamp};

const MAX_CHUNKS: usize = 10_000;
const MAX_DEPTH: u32 = 4;

fn walk(src: &mut dyn Src, start: u64, end: u64, depth: u32, meta: &mut MediaMeta, budget: &mut usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let mut pos = start;
    while pos + 8 <= end && *budget > 0 {
        *budget -= 1;
        let Some(h) = read_vec(src, pos, 8, 8) else { return };
        let len = le32(&h, 4).unwrap_or(0) as u64;
        let data = pos + 8;
        if data + len > end {
            return;
        }
        match &h[0..4] {
            b"LIST" if len >= 4 => {
                let kind = read_vec(src, data, 4, 4).unwrap_or_default();
                // Solo las listas de encabezado: `movi` (los cuadros) se salta entera.
                if kind == b"hdrl" || kind == b"INFO" {
                    walk(src, data + 4, data + len, depth + 1, meta, budget);
                }
            }
            b"avih" if len >= 40 => {
                let d = read_upto(src, data, 40);
                let usec = le32(&d, 0).unwrap_or(0) as u64;
                let frames = le32(&d, 16).unwrap_or(0) as u64;
                if usec > 0 && frames > 0 {
                    meta.duration_ms = Some(usec * frames / 1000);
                }
                let (w, ht) = (le32(&d, 32).unwrap_or(0), le32(&d, 36).unwrap_or(0));
                if w > 0 && ht > 0 {
                    meta.width = Some(w);
                    meta.height = Some(ht);
                }
            }
            b"IDIT" => {
                let d = read_upto(src, data, len.min(64));
                if let Some(dt) = clean_text(&d).as_deref().and_then(parse_avi) {
                    meta.capture = Some(Timestamp {
                        dt,
                        basis: TimeBasis::Local,
                        offset_minutes: None,
                        subsec_ms: None,
                        origin: TimeOrigin::AviIdit,
                    });
                }
            }
            _ => {}
        }
        pos = data + len + (len & 1);
    }
}

pub(crate) fn parse(src: &mut dyn Src, meta: &mut MediaMeta) -> Result<(), MetaError> {
    let h = read_vec(src, 0, 12, 12).ok_or_else(|| MetaError::Corrupt("AVI truncado".into()))?;
    if &h[0..4] != b"RIFF" {
        return Err(MetaError::Corrupt("AVI sin RIFF".into()));
    }
    let end = (le32(&h, 4).unwrap_or(0) as u64 + 8).min(src.size());
    let mut budget = MAX_CHUNKS;
    walk(src, 12, end, 0, meta, &mut budget);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::SliceSrc;
    use crate::simple::build::{riff, riff_chunk};
    use crate::{DateTime, Format};

    fn avi(idit: &str) -> Vec<u8> {
        let mut avih = vec![0u8; 56];
        avih[0..4].copy_from_slice(&33_333u32.to_le_bytes());
        avih[16..20].copy_from_slice(&300u32.to_le_bytes());
        avih[32..36].copy_from_slice(&640u32.to_le_bytes());
        avih[36..40].copy_from_slice(&480u32.to_le_bytes());
        let mut hdrl = b"hdrl".to_vec();
        hdrl.extend(riff_chunk(b"avih", &avih));
        hdrl.extend(riff_chunk(b"IDIT", idit.as_bytes()));
        let mut movi = b"movi".to_vec();
        movi.extend(riff_chunk(b"00dc", &[0; 33]));
        riff(b"AVI ", &[riff_chunk(b"LIST", &hdrl), riff_chunk(b"LIST", &movi)])
    }

    #[test]
    fn idit_dims_and_duration() {
        let f = avi("Mon Mar 12 18:42:07 2019\n\0");
        let mut m = MediaMeta::empty(Format::Avi);
        parse(&mut SliceSrc(&f), &mut m).unwrap();
        let c = m.capture.unwrap();
        assert_eq!(c.dt, DateTime::new(2019, 3, 12, 18, 42, 7).unwrap());
        assert_eq!(c.origin, TimeOrigin::AviIdit);
        assert_eq!((m.width, m.height), (Some(640), Some(480)));
        assert_eq!(m.duration_ms, Some(9_999));
    }

    #[test]
    fn bad_idit_is_ignored() {
        let f = avi("not a date");
        let mut m = MediaMeta::empty(Format::Avi);
        parse(&mut SliceSrc(&f), &mut m).unwrap();
        assert!(m.capture.is_none());
        assert_eq!(m.width, Some(640));
    }
}
