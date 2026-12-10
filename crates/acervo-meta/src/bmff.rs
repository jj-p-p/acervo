//! ISO-BMFF: HEIF/HEIC/AVIF (Exif item, `ispe`), CR3 (CMT blocks) and MP4/MOV/3GP (`mvhd`,
//! `tkhd`, `©xyz`, Apple's `keys`/`ilst`).

use crate::dates::parse_iso8601;
use crate::reader::{be16, be32, be64, clean_text, read_upto, read_vec, SliceSrc, Src};
use crate::tiff::{self, Opts, Role};
use crate::{DateTime, Gps, MediaMeta, MetaError, TimeBasis, TimeOrigin, Timestamp};

const MAX_DEPTH: u32 = 16;
const MAX_BOXES: usize = 10_000;
/// Seconds between 1904-01-01 and 1970-01-01.
pub(crate) const EPOCH_1904: i64 = 2_082_844_800;
const CR3_UUID: [u8; 16] = [
    0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48,
];
const MAX_EXIF_ITEM: u64 = 4 * 1024 * 1024;

/// `true` if an extent of `len` bytes still fits in the Exif item after `have` bytes. Extent lengths
/// come from the file: the sum is checked, so a huge length cannot wrap around.
fn fits_item(have: u64, len: u64) -> bool {
    have.checked_add(len).is_some_and(|total| total <= MAX_EXIF_ITEM)
}
const NO_PREVIEWS: Opts = Opts { previews: false, dims: false };

#[derive(Clone, Copy, Debug)]
struct BoxHdr {
    typ: [u8; 4],
    /// Start of the content (after the header).
    body: u64,
    /// End of the content (exclusive).
    end: u64,
}

/// Lists the child boxes of `[start, end)`.
fn children(src: &mut dyn Src, start: u64, end: u64) -> Vec<BoxHdr> {
    let mut out = Vec::new();
    let end = end.min(src.size());
    let mut pos = start;
    while pos + 8 <= end && out.len() < MAX_BOXES {
        let Some(h) = read_vec(src, pos, 8, 8) else { break };
        let size32 = be32(&h, 0).unwrap_or(0) as u64;
        let typ: [u8; 4] = h[4..8].try_into().unwrap_or([0; 4]);
        let (hdr, size) = match size32 {
            0 => (8, end - pos),
            1 => match read_vec(src, pos + 8, 8, 8).and_then(|b| be64(&b, 0)) {
                Some(s) => (16, s),
                None => break,
            },
            s => (8, s),
        };
        if size < hdr || pos.checked_add(size).is_none_or(|e| e > end) {
            break;
        }
        out.push(BoxHdr { typ, body: pos + hdr, end: pos + size });
        pos += size;
    }
    out
}

fn child(src: &mut dyn Src, parent: &BoxHdr, typ: &[u8; 4], skip: u64) -> Option<BoxHdr> {
    children(src, parent.body + skip, parent.end).into_iter().find(|b| &b.typ == typ)
}

fn top(src: &mut dyn Src, typ: &[u8; 4]) -> Option<BoxHdr> {
    let size = src.size();
    children(src, 0, size).into_iter().find(|b| &b.typ == typ)
}

// ---------------------------------------------------------------- HEIF / AVIF

struct Extent {
    offset: u64,
    len: u64,
}

struct ItemLoc {
    id: u32,
    method: u16,
    base: u64,
    extents: Vec<Extent>,
}

fn sized(b: &[u8], off: usize, size: u8) -> Option<u64> {
    match size {
        0 => Some(0),
        4 => be32(b, off).map(|v| v as u64),
        8 => be64(b, off),
        _ => None,
    }
}

fn parse_iloc(d: &[u8]) -> Vec<ItemLoc> {
    let mut out = Vec::new();
    let Some(&version) = d.first() else { return out };
    if d.len() < 8 {
        return out;
    }
    let off_size = d[4] >> 4;
    let len_size = d[4] & 0x0f;
    let base_size = d[5] >> 4;
    let index_size = if version == 1 || version == 2 { d[5] & 0x0f } else { 0 };
    let (count, mut p) = if version < 2 {
        (be16(d, 6).unwrap_or(0) as u32, 8usize)
    } else {
        (be32(d, 6).unwrap_or(0), 10usize)
    };
    for _ in 0..count.min(10_000) {
        let id = if version < 2 {
            let v = be16(d, p).map(|v| v as u32);
            p += 2;
            v
        } else {
            let v = be32(d, p);
            p += 4;
            v
        };
        let Some(id) = id else { break };
        let mut method = 0;
        if version == 1 || version == 2 {
            let Some(m) = be16(d, p) else { break };
            method = m & 0x0f;
            p += 2;
        }
        p += 2; // data_reference_index
        let Some(base) = sized(d, p, base_size) else { break };
        p += base_size as usize;
        let Some(n) = be16(d, p) else { break };
        p += 2;
        let mut extents = Vec::new();
        for _ in 0..n.min(1024) {
            p += index_size as usize;
            let (Some(o), Some(l)) = (sized(d, p, off_size), sized(d, p + off_size as usize, len_size)) else {
                return out;
            };
            p += off_size as usize + len_size as usize;
            extents.push(Extent { offset: o, len: l });
        }
        out.push(ItemLoc { id, method, base, extents });
    }
    out
}

/// Items of type `Exif` according to `iinf`.
fn exif_item_ids(src: &mut dyn Src, iinf: &BoxHdr) -> Vec<u32> {
    let head = read_upto(src, iinf.body, 8);
    let skip = if head.first() == Some(&0) { 6 } else { 8 };
    let mut ids = Vec::new();
    for infe in children(src, iinf.body + skip, iinf.end) {
        if &infe.typ != b"infe" {
            continue;
        }
        let d = read_upto(src, infe.body, 16);
        let version = d.first().copied().unwrap_or(0);
        let (id, typ_off) = match version {
            2 => (be16(&d, 4).map(|v| v as u32), 8),
            3 => (be32(&d, 4), 10),
            _ => continue,
        };
        if let (Some(id), Some(t)) = (id, d.get(typ_off..typ_off + 4)) {
            if t == b"Exif" {
                ids.push(id);
            }
        }
    }
    ids
}

fn primary_dims(src: &mut dyn Src, meta_box: &BoxHdr) -> Option<(u32, u32)> {
    let pitm = child(src, meta_box, b"pitm", 4)?;
    let pd = read_upto(src, pitm.body, 8);
    let primary = if pd.first() == Some(&0) { be16(&pd, 4)? as u32 } else { be32(&pd, 4)? };
    let iprp = child(src, meta_box, b"iprp", 4)?;
    let ipco = child(src, &iprp, b"ipco", 0)?;
    let props = children(src, ipco.body, ipco.end);
    let ipma = child(src, &iprp, b"ipma", 0)?;
    let d = read_vec(src, ipma.body, ipma.end - ipma.body, 1 << 20)?;
    let version = *d.first()?;
    let flags_lo = *d.get(3)?;
    let count = be32(&d, 4)?;
    let mut p = 8usize;
    for _ in 0..count.min(100_000) {
        let id = if version < 1 {
            let v = be16(&d, p)? as u32;
            p += 2;
            v
        } else {
            let v = be32(&d, p)?;
            p += 4;
            v
        };
        let n = *d.get(p)? as usize;
        p += 1;
        for _ in 0..n {
            let index = if flags_lo & 1 == 1 {
                let v = be16(&d, p)? & 0x7fff;
                p += 2;
                v as usize
            } else {
                let v = *d.get(p)? & 0x7f;
                p += 1;
                v as usize
            };
            if id == primary && index > 0 {
                if let Some(prop) = props.get(index - 1) {
                    if &prop.typ == b"ispe" {
                        let s = read_vec(src, prop.body, 12, 12)?;
                        let (w, h) = (be32(&s, 4)?, be32(&s, 8)?);
                        if w > 0 && h > 0 {
                            return Some((w, h));
                        }
                    }
                }
            }
        }
    }
    None
}

pub(crate) fn heif(src: &mut dyn Src, meta: &mut MediaMeta) -> Result<(), MetaError> {
    let meta_box = top(src, b"meta").ok_or_else(|| MetaError::Corrupt("HEIF sin caja meta".into()))?;
    // `meta` is a FullBox: 4 bytes of version and flags.
    if let Some((w, h)) = primary_dims(src, &meta_box) {
        meta.width = Some(w);
        meta.height = Some(h);
    }
    let ids = child(src, &meta_box, b"iinf", 4).map(|b| exif_item_ids(src, &b)).unwrap_or_default();
    let locs = child(src, &meta_box, b"iloc", 4)
        .and_then(|b| read_vec(src, b.body, b.end - b.body, 1 << 20))
        .map(|d| parse_iloc(&d))
        .unwrap_or_default();
    let idat = child(src, &meta_box, b"idat", 4);
    for id in ids {
        let Some(loc) = locs.iter().find(|l| l.id == id) else { continue };
        let mut data = Vec::new();
        for ex in &loc.extents {
            let start = match (loc.method, idat) {
                (0, _) => loc.base.checked_add(ex.offset),
                (1, Some(idat)) => idat.body.checked_add(loc.base).and_then(|v| v.checked_add(ex.offset)),
                _ => None,
            };
            let Some(start) = start else { continue };
            let len = if ex.len == 0 { src.size().saturating_sub(start) } else { ex.len };
            if !fits_item(data.len() as u64, len) {
                break;
            }
            if let Some(b) = read_vec(src, start, len, MAX_EXIF_ITEM) {
                data.extend(b);
            }
        }
        exif_payload(&data, meta);
        break;
    }
    // HEIF rotation goes in the `irot`/`imir` properties, which the decoder applies;
    // the EXIF orientation some phones write there must not be applied again.
    meta.orientation = None;
    Ok(())
}

/// HEIF Exif item: u32 with the offset of the TIFF header and then the data.
fn exif_payload(data: &[u8], meta: &mut MediaMeta) {
    let Some(off) = be32(data, 0) else { return };
    let mut start = 4usize.saturating_add(off as usize);
    let mut s = SliceSrc(data);
    if !tiff::is_tiff(&mut s, start as u64) {
        // Some writers leave "Exif\0\0" and an offset that does not skip it.
        match crate::reader::find(data, b"Exif\0\0") {
            Some(p) => start = p + 6,
            None => return,
        }
    }
    let _ = tiff::parse(&mut s, start as u64, Role::Main, NO_PREVIEWS, meta);
}

// ---------------------------------------------------------------- CR3

pub(crate) fn cr3(src: &mut dyn Src, meta: &mut MediaMeta) -> Result<(), MetaError> {
    let moov = top(src, b"moov").ok_or_else(|| MetaError::Corrupt("CR3 sin moov".into()))?;
    for b in children(src, moov.body, moov.end) {
        if &b.typ != b"uuid" {
            continue;
        }
        if read_vec(src, b.body, 16, 16).as_deref() != Some(&CR3_UUID[..]) {
            continue;
        }
        for cmt in children(src, b.body + 16, b.end) {
            let role = match &cmt.typ {
                b"CMT1" => Role::Main,
                b"CMT2" => Role::ExifOnly,
                b"CMT4" => Role::GpsOnly,
                _ => continue,
            };
            let mut sub = crate::reader::SubSrc { inner: src, base: cmt.body, len: cmt.end - cmt.body };
            let _ = tiff::parse(&mut sub, 0, role, NO_PREVIEWS, meta);
        }
        return Ok(());
    }
    Err(MetaError::Corrupt("CR3 sin bloque de metadatos de Canon".into()))
}

// ---------------------------------------------------------------- MP4 / MOV

/// Coordenadas ISO 6709: `+40.4168-003.7038+650.000/`.
pub(crate) fn parse_iso6709(s: &str) -> Option<Gps> {
    let t = s.trim().trim_end_matches('/');
    let mut nums = Vec::new();
    let mut cur = String::new();
    for c in t.chars() {
        if (c == '+' || c == '-') && !cur.is_empty() {
            nums.push(cur.clone());
            cur.clear();
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        nums.push(cur);
    }
    if nums.len() < 2 {
        return None;
    }
    let lat: f64 = nums[0].parse().ok()?;
    let lon: f64 = nums[1].parse().ok()?;
    if !lat.is_finite() || !lon.is_finite() || lat.abs() > 90.0 || lon.abs() > 180.0 {
        return None;
    }
    let alt = nums.get(2).and_then(|a| a.parse::<f64>().ok()).filter(|a| a.is_finite());
    Some(Gps { lat, lon, alt })
}

fn mvhd(src: &mut dyn Src, b: &BoxHdr, meta: &mut MediaMeta) {
    let d = read_upto(src, b.body, 32);
    let Some(&version) = d.first() else { return };
    let (created, timescale, duration) = if version == 1 {
        (be64(&d, 4), be32(&d, 20).map(|v| v as u64), be64(&d, 24))
    } else {
        (be32(&d, 4).map(|v| v as u64), be32(&d, 12).map(|v| v as u64), be32(&d, 16).map(|v| v as u64))
    };
    if let Some(c) = created.filter(|&c| c > 0 && c < i64::MAX as u64) {
        let unix = c as i64 - EPOCH_1904;
        if meta.capture.is_none() {
            meta.capture = Some(Timestamp {
                dt: DateTime::from_unix(unix),
                basis: TimeBasis::Utc,
                offset_minutes: None,
                subsec_ms: None,
                origin: TimeOrigin::QuickTimeMvhd,
            });
        }
    }
    if let (Some(ts), Some(dur)) = (timescale, duration) {
        if ts > 0 && dur != u64::MAX && dur != u32::MAX as u64 {
            meta.duration_ms = dur.checked_mul(1000).map(|v| v / ts);
        }
    }
}

fn tkhd(src: &mut dyn Src, b: &BoxHdr, meta: &mut MediaMeta) {
    let d = read_upto(src, b.body, 96);
    let Some(&version) = d.first() else { return };
    let base = if version == 1 { 88 } else { 76 };
    if let (Some(w), Some(h)) = (be32(&d, base), be32(&d, base + 4)) {
        let (w, h) = (w >> 16, h >> 16);
        if w > 0 && h > 0 && meta.width.is_none() {
            meta.width = Some(w);
            meta.height = Some(h);
        }
    }
}

/// Text of a QuickTime `©xxx` box: u16 length, u16 language, text.
fn qt_text(src: &mut dyn Src, b: &BoxHdr) -> Option<String> {
    let d = read_upto(src, b.body, 1028);
    let len = be16(&d, 0)? as usize;
    clean_text(d.get(4..4 + len.min(1024))?)
}

fn udta(src: &mut dyn Src, b: &BoxHdr, meta: &mut MediaMeta) {
    for c in children(src, b.body, b.end) {
        match &c.typ {
            b"\xa9xyz" => {
                if meta.gps.is_none() {
                    meta.gps = qt_text(src, &c).and_then(|s| parse_iso6709(&s));
                }
            }
            b"\xa9mak" => {
                if meta.make.is_none() {
                    meta.make = qt_text(src, &c);
                }
            }
            b"\xa9mod" => {
                if meta.model.is_none() {
                    meta.model = qt_text(src, &c);
                }
            }
            b"meta" => qt_meta(src, &c, meta),
            _ => {}
        }
    }
}

/// `meta` with `keys` + `ilst` (Apple QuickTime). In QuickTime `meta` is not a FullBox; in
/// MP4 it is: they are told apart by looking at whether a `hdlr` box starts after 4 bytes.
fn qt_meta(src: &mut dyn Src, b: &BoxHdr, meta: &mut MediaMeta) {
    let probe = read_upto(src, b.body, 8);
    let skip = if probe.get(4..8) == Some(b"hdlr") { 0 } else { 4 };
    let kids = children(src, b.body + skip, b.end);
    let Some(keys_box) = kids.iter().find(|k| &k.typ == b"keys") else { return };
    let Some(ilst) = kids.iter().find(|k| &k.typ == b"ilst") else { return };
    let kd = read_upto(src, keys_box.body, 64 * 1024);
    let count = be32(&kd, 4).unwrap_or(0);
    let mut keys = Vec::new();
    let mut p = 8usize;
    for _ in 0..count.min(1024) {
        let Some(size) = be32(&kd, p).map(|v| v as usize) else { break };
        if size < 8 || p + size > kd.len() {
            break;
        }
        keys.push(String::from_utf8_lossy(&kd[p + 8..p + size]).to_string());
        p += size;
    }
    for item in children(src, ilst.body, ilst.end) {
        let idx = u32::from_be_bytes(item.typ) as usize;
        let Some(key) = idx.checked_sub(1).and_then(|i| keys.get(i)) else { continue };
        let Some(data) = children(src, item.body, item.end).into_iter().find(|d| &d.typ == b"data") else { continue };
        let raw = read_upto(src, data.body, 1032);
        let Some(text) = raw.get(8..).and_then(clean_text) else { continue };
        match key.as_str() {
            "com.apple.quicktime.creationdate" => {
                if let Some((dt, ms, off)) = parse_iso8601(&text) {
                    // It takes priority over `mvhd`: it carries wall-clock time and the zone.
                    meta.capture = Some(Timestamp {
                        dt,
                        basis: TimeBasis::Local,
                        offset_minutes: off,
                        subsec_ms: ms,
                        origin: TimeOrigin::AppleCreationDate,
                    });
                }
            }
            "com.apple.quicktime.location.ISO6709" => {
                if let Some(g) = parse_iso6709(&text) {
                    meta.gps = Some(g);
                }
            }
            "com.apple.quicktime.make" => meta.make = Some(text),
            "com.apple.quicktime.model" => meta.model = Some(text),
            "com.apple.quicktime.software" => meta.software = Some(text),
            _ => {}
        }
    }
}

fn walk_moov(src: &mut dyn Src, b: &BoxHdr, meta: &mut MediaMeta, depth: u32) {
    if depth > MAX_DEPTH {
        return;
    }
    for c in children(src, b.body, b.end) {
        match &c.typ {
            b"mvhd" => mvhd(src, &c, meta),
            b"trak" | b"mdia" | b"minf" => walk_moov(src, &c, meta, depth + 1),
            b"tkhd" => tkhd(src, &c, meta),
            b"udta" => udta(src, &c, meta),
            b"meta" => qt_meta(src, &c, meta),
            _ => {}
        }
    }
}

pub(crate) fn mp4(src: &mut dyn Src, meta: &mut MediaMeta) -> Result<(), MetaError> {
    let moov = top(src, b"moov").ok_or_else(|| MetaError::Corrupt("video sin caja moov".into()))?;
    // First `meta`/`udta` (Apple date with zone) and then `mvhd`, which only fills in if
    // missing: `walk_moov` respects that order because `mvhd` does not overwrite an existing date and
    // `creationdate` does overwrite `mvhd`'s.
    walk_moov(src, &moov, meta, 0);
    Ok(())
}

#[cfg(test)]
pub(crate) mod build {
    pub fn bx(typ: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        b.extend_from_slice(typ);
        b.extend_from_slice(body);
        b
    }

    pub fn full(typ: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
        let mut v = vec![version];
        v.extend_from_slice(&flags.to_be_bytes()[1..]);
        v.extend_from_slice(body);
        bx(typ, &v)
    }

    pub fn ftyp(major: &[u8; 4], compat: &[&[u8; 4]]) -> Vec<u8> {
        let mut b = major.to_vec();
        b.extend_from_slice(&[0, 0, 0, 0]);
        for c in compat {
            b.extend_from_slice(*c);
        }
        bx(b"ftyp", &b)
    }

    pub fn mvhd_v0(created_1904: u32, timescale: u32, duration: u32) -> Vec<u8> {
        let mut b = created_1904.to_be_bytes().to_vec();
        b.extend_from_slice(&created_1904.to_be_bytes());
        b.extend_from_slice(&timescale.to_be_bytes());
        b.extend_from_slice(&duration.to_be_bytes());
        b.extend_from_slice(&[0; 80]);
        full(b"mvhd", 0, 0, &b)
    }

    pub fn mvhd_v1(created_1904: u64, timescale: u32, duration: u64) -> Vec<u8> {
        let mut b = created_1904.to_be_bytes().to_vec();
        b.extend_from_slice(&created_1904.to_be_bytes());
        b.extend_from_slice(&timescale.to_be_bytes());
        b.extend_from_slice(&duration.to_be_bytes());
        b.extend_from_slice(&[0; 80]);
        full(b"mvhd", 1, 0, &b)
    }

    pub fn tkhd_v0(w: u32, h: u32) -> Vec<u8> {
        let mut b = vec![0u8; 72];
        b.extend_from_slice(&(w << 16).to_be_bytes());
        b.extend_from_slice(&(h << 16).to_be_bytes());
        full(b"tkhd", 0, 3, &b)
    }

    pub fn qt_text(typ: &[u8; 4], s: &str) -> Vec<u8> {
        let mut b = (s.len() as u16).to_be_bytes().to_vec();
        b.extend_from_slice(&[0x15, 0xc7]);
        b.extend_from_slice(s.as_bytes());
        bx(typ, &b)
    }

    /// QuickTime `meta` (not a FullBox) with `hdlr`, `keys` and `ilst`.
    pub fn apple_meta(pairs: &[(&str, &str)]) -> Vec<u8> {
        let mut keys = vec![0, 0, 0, 0];
        keys.extend_from_slice(&(pairs.len() as u32).to_be_bytes());
        for (k, _) in pairs {
            keys.extend_from_slice(&((k.len() + 8) as u32).to_be_bytes());
            keys.extend_from_slice(b"mdta");
            keys.extend_from_slice(k.as_bytes());
        }
        let mut ilst = Vec::new();
        for (i, (_, v)) in pairs.iter().enumerate() {
            let mut data = vec![0, 0, 0, 1, 0, 0, 0, 0];
            data.extend_from_slice(v.as_bytes());
            let typ = ((i + 1) as u32).to_be_bytes();
            ilst.extend(bx(&typ, &bx(b"data", &data)));
        }
        let mut body = full(b"hdlr", 0, 0, &[0, 0, 0, 0, b'm', b'd', b't', b'a', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        body.extend(bx(b"keys", &keys));
        body.extend(bx(b"ilst", &ilst));
        bx(b"meta", &body)
    }

    /// Minimal HEIC: ftyp, meta with pitm, iinf (item 1 hvc1, item 2 Exif), iloc, iprp with
    /// ispe associated to item 1, and mdat with the Exif.
    pub fn heic(exif_tiff: &[u8], w: u32, h: u32, exif_prefix: bool) -> Vec<u8> {
        let mut payload = Vec::new();
        if exif_prefix {
            payload.extend_from_slice(&6u32.to_be_bytes());
            payload.extend_from_slice(b"Exif\0\0");
        } else {
            payload.extend_from_slice(&0u32.to_be_bytes());
        }
        payload.extend_from_slice(exif_tiff);

        let ft = ftyp(b"heic", &[b"mif1", b"heic"]);
        let pitm = full(b"pitm", 0, 0, &1u16.to_be_bytes());
        let infe1 = full(b"infe", 2, 0, &[0, 1, 0, 0, b'h', b'v', b'c', b'1', 0]);
        let infe2 = full(b"infe", 2, 0, &[0, 2, 0, 0, b'E', b'x', b'i', b'f', 0]);
        let mut iinf_body = 2u16.to_be_bytes().to_vec();
        iinf_body.extend(infe1);
        iinf_body.extend(infe2);
        let iinf = full(b"iinf", 0, 0, &iinf_body);
        let mut ispe_body = w.to_be_bytes().to_vec();
        ispe_body.extend_from_slice(&h.to_be_bytes());
        let ispe = full(b"ispe", 0, 0, &ispe_body);
        let ipco = bx(b"ipco", &ispe);
        let mut ipma_body = 1u32.to_be_bytes().to_vec();
        ipma_body.extend_from_slice(&1u16.to_be_bytes());
        ipma_body.extend_from_slice(&[1, 0x81]);
        let ipma = full(b"ipma", 0, 0, &ipma_body);
        let mut iprp_body = ipco;
        iprp_body.extend(ipma);
        let iprp = bx(b"iprp", &iprp_body);

        // iloc v1, offset_size 4, length_size 4, base_offset_size 0, index_size 0.
        let build_iloc = |exif_off: u32| {
            let mut b = vec![0x44, 0x00];
            b.extend_from_slice(&1u16.to_be_bytes());
            b.extend_from_slice(&2u16.to_be_bytes()); // item 2
            b.extend_from_slice(&0u16.to_be_bytes()); // construction_method 0
            b.extend_from_slice(&0u16.to_be_bytes()); // data_reference_index
            b.extend_from_slice(&1u16.to_be_bytes()); // extent_count
            b.extend_from_slice(&exif_off.to_be_bytes());
            b.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            full(b"iloc", 1, 0, &b)
        };
        let assemble = |exif_off: u32| {
            let mut meta_body = full(b"hdlr", 0, 0, &[0, 0, 0, 0, b'p', b'i', b'c', b't', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            meta_body.extend(pitm.clone());
            meta_body.extend(iinf.clone());
            meta_body.extend(build_iloc(exif_off));
            meta_body.extend(iprp.clone());
            let meta = full(b"meta", 0, 0, &meta_body);
            let mut f = ft.clone();
            f.extend(meta);
            f
        };
        let head_len = assemble(0).len() as u32;
        let mut f = assemble(head_len + 8);
        f.extend(bx(b"mdat", &payload));
        f
    }
}

#[cfg(test)]
mod tests {
    use super::build::*;
    use super::*;
    use crate::reader::Endian;
    use crate::tiff::build::{camera_ifd0, tiff, Ifd, Val};
    use crate::Format;

    fn run(f: fn(&mut dyn Src, &mut MediaMeta) -> Result<(), MetaError>, bytes: &[u8]) -> MediaMeta {
        let mut m = MediaMeta::empty(Format::Mp4);
        f(&mut SliceSrc(bytes), &mut m).unwrap();
        m
    }

    fn dt(y: i32, mo: u8, d: u8, h: u8, mi: u8, s: u8) -> DateTime {
        DateTime::new(y, mo, d, h, mi, s).unwrap()
    }

    #[test]
    fn heic_exif_item_and_ispe() {
        for prefix in [false, true] {
            let f = heic(&tiff(Endian::Big, &camera_ifd0()), 4032, 3024, prefix);
            let m = run(heif, &f);
            assert_eq!(m.capture.unwrap().dt, dt(2019, 3, 12, 18, 42, 7), "prefix={prefix}");
            assert_eq!(m.model.as_deref(), Some("ILCE-6000"));
            assert_eq!((m.width, m.height), (Some(4032), Some(3024)));
            // The EXIF orientation of HEIF is not exposed (irot applies it in the decoder).
            assert_eq!(m.orientation, None);
        }
    }

    #[test]
    fn heic_without_meta_is_corrupt() {
        let f = ftyp(b"heic", &[b"mif1"]);
        let mut m = MediaMeta::empty(Format::Heif);
        assert!(heif(&mut SliceSrc(&f), &mut m).is_err());
    }

    #[test]
    fn iloc_versions_and_sizes() {
        // v2, offset 8 bytes, length 4, base 4, index 0, one 32-bit item id.
        let mut d = vec![2, 0, 0, 0, 0x84, 0x40];
        d.extend_from_slice(&1u32.to_be_bytes());
        d.extend_from_slice(&7u32.to_be_bytes());
        d.extend_from_slice(&0u16.to_be_bytes());
        d.extend_from_slice(&0u16.to_be_bytes());
        d.extend_from_slice(&100u32.to_be_bytes());
        d.extend_from_slice(&1u16.to_be_bytes());
        d.extend_from_slice(&5u64.to_be_bytes());
        d.extend_from_slice(&9u32.to_be_bytes());
        let locs = parse_iloc(&d);
        assert_eq!(locs.len(), 1);
        assert_eq!((locs[0].id, locs[0].base, locs[0].extents[0].offset, locs[0].extents[0].len), (7, 100, 5, 9));
    }

    #[test]
    fn mp4_mvhd_is_utc_since_1904_with_duration() {
        // 2019-03-12 21:42:07 UTC
        let unix = dt(2019, 3, 12, 21, 42, 7).to_unix();
        let created = (unix + EPOCH_1904) as u32;
        let moov = bx(b"moov", &[mvhd_v0(created, 600, 6000), bx(b"trak", &tkhd_v0(1920, 1080))].concat());
        let f = [ftyp(b"isom", &[b"mp42"]), bx(b"mdat", &[0; 32]), moov].concat();
        let m = run(mp4, &f);
        let c = m.capture.unwrap();
        assert_eq!(c.dt, dt(2019, 3, 12, 21, 42, 7));
        assert_eq!(c.basis, TimeBasis::Utc);
        assert_eq!(c.origin, TimeOrigin::QuickTimeMvhd);
        assert_eq!(m.duration_ms, Some(10_000));
        assert_eq!((m.width, m.height), (Some(1920), Some(1080)));
    }

    #[test]
    fn mvhd_v1_and_zero_time() {
        let unix = dt(2040, 1, 1, 0, 0, 0).to_unix();
        let moov = bx(b"moov", &mvhd_v1((unix + EPOCH_1904) as u64, 1000, 1500));
        let m = run(mp4, &moov);
        assert_eq!(m.capture.unwrap().dt, dt(2040, 1, 1, 0, 0, 0));
        assert_eq!(m.duration_ms, Some(1500));
        let m = run(mp4, &bx(b"moov", &mvhd_v0(0, 0, 10)));
        assert!(m.capture.is_none());
        assert!(m.duration_ms.is_none());
    }

    #[test]
    fn apple_creationdate_overrides_mvhd_and_reads_location() {
        let unix = dt(2019, 3, 12, 21, 42, 7).to_unix();
        let udta = bx(b"udta", &build::qt_text(b"\xa9xyz", "+40.4168-003.7038/"));
        let meta = apple_meta(&[
            ("com.apple.quicktime.make", "Apple"),
            ("com.apple.quicktime.model", "iPhone 12"),
            ("com.apple.quicktime.creationdate", "2019-03-12T18:42:07-0300"),
        ]);
        let moov = bx(b"moov", &[mvhd_v0((unix + EPOCH_1904) as u32, 1, 3), udta, meta].concat());
        let m = run(mp4, &moov);
        let c = m.capture.unwrap();
        assert_eq!(c.dt, dt(2019, 3, 12, 18, 42, 7));
        assert_eq!(c.basis, TimeBasis::Local);
        assert_eq!(c.offset_minutes, Some(-180));
        assert_eq!(c.origin, TimeOrigin::AppleCreationDate);
        assert_eq!(m.make.as_deref(), Some("Apple"));
        assert_eq!(m.model.as_deref(), Some("iPhone 12"));
        let g = m.gps.unwrap();
        assert!((g.lat - 40.4168).abs() < 1e-9 && (g.lon + 3.7038).abs() < 1e-9);
    }

    #[test]
    fn iso6709_variants() {
        let g = parse_iso6709("-33.4489-070.6693+570.000/").unwrap();
        assert_eq!((g.lat, g.lon, g.alt), (-33.4489, -70.6693, Some(570.0)));
        assert!(parse_iso6709("+91.0+000.0/").is_none());
        assert!(parse_iso6709("garbage").is_none());
    }

    #[test]
    fn extent_lengths_from_the_file_cannot_wrap_the_item_size() {
        assert!(fits_item(0, MAX_EXIF_ITEM));
        assert!(!fits_item(1, MAX_EXIF_ITEM));
        assert!(!fits_item(MAX_EXIF_ITEM, u64::MAX), "la suma se desborda: se rechaza sin pánico");
        assert!(!fits_item(u64::MAX, 1));
    }

    #[test]
    fn large_size_box_and_size_zero_box() {
        let unix = dt(2020, 5, 6, 7, 8, 9).to_unix();
        let mv = mvhd_v0((unix + EPOCH_1904) as u32, 1, 1);
        // moov with a 64-bit size.
        let mut moov = 1u32.to_be_bytes().to_vec();
        moov.extend_from_slice(b"moov");
        moov.extend_from_slice(&((mv.len() + 16) as u64).to_be_bytes());
        moov.extend_from_slice(&mv);
        let m = run(mp4, &moov);
        assert_eq!(m.capture.unwrap().dt, dt(2020, 5, 6, 7, 8, 9));
        // moov with size 0 (to the end).
        let mut moov0 = 0u32.to_be_bytes().to_vec();
        moov0.extend_from_slice(b"moov");
        moov0.extend_from_slice(&mv);
        let m = run(mp4, &moov0);
        assert!(m.capture.is_some());
    }

    #[test]
    fn cr3_cmt_blocks() {
        let cmt1 = tiff(Endian::Little, &Ifd::new().ascii(0x010f, "Canon").ascii(0x0110, "Canon EOS R5").short(0x0112, 8));
        let cmt2 = tiff(Endian::Little, &Ifd::new().ascii(0x9003, "2022:11:05 14:15:16").with(0x8827, Val::Short(vec![100])));
        let cmt4 = tiff(
            Endian::Little,
            &Ifd::new()
                .ascii(1, "N")
                .with(2, Val::Rational(vec![(35, 1), (0, 1), (0, 1)]))
                .ascii(3, "E")
                .with(4, Val::Rational(vec![(139, 1), (0, 1), (0, 1)])),
        );
        let mut uuid_body = CR3_UUID.to_vec();
        uuid_body.extend(bx(b"CNCV", b"CanonCR3_001/00.09.00/00.00.00"));
        uuid_body.extend(bx(b"CMT1", &cmt1));
        uuid_body.extend(bx(b"CMT2", &cmt2));
        uuid_body.extend(bx(b"CMT4", &cmt4));
        let moov = bx(b"moov", &bx(b"uuid", &uuid_body));
        let f = [ftyp(b"crx ", &[b"crx ", b"isom"]), moov].concat();
        let m = run(cr3, &f);
        assert_eq!(m.capture.unwrap().dt, dt(2022, 11, 5, 14, 15, 16));
        assert_eq!(m.model.as_deref(), Some("Canon EOS R5"));
        assert_eq!(m.orientation, Some(8));
        assert_eq!(m.exposure.iso, Some(100));
        assert_eq!(m.gps.unwrap().lon, 139.0);
    }

    #[test]
    fn box_with_size_past_end_is_ignored() {
        let mut b = bx(b"moov", &[0; 8]);
        b[0..4].copy_from_slice(&0xffff_fff0u32.to_be_bytes());
        let mut m = MediaMeta::empty(Format::Mp4);
        assert!(mp4(&mut SliceSrc(&b), &mut m).is_err());
    }
}
