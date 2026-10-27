//! TIFF/EXIF: IFD0, ExifIFD, GPS, SubIFDs, IFD1 y vistas previas JPEG. Es la base de los RAW
//! basados en TIFF, del APP1 de JPEG, del `eXIf` de PNG, del `EXIF` de WebP, del ítem Exif
//! de HEIF y de los bloques CMT de CR3.

use std::collections::HashSet;

use crate::dates::{parse_exif, parse_offset, parse_subsec};
use crate::reader::{clean_text, read_vec, u16_at, u32_at, Endian, Src, SubSrc};
use crate::{Gps, MediaMeta, MetaError, Preview, TimeBasis, TimeOrigin, Timestamp};

const MAX_ENTRIES: usize = 4096;
const MAX_IFDS: usize = 64;
const MAX_CHAIN: usize = 8;
const MAX_VALUE: u64 = 64 * 1024;

/// Cómo interpretar el primer IFD del TIFF.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    /// TIFF completo: IFD0 con punteros a Exif, GPS y SubIFDs.
    Main,
    /// El primer IFD es un ExifIFD (CMT2 de CR3).
    ExifOnly,
    /// El primer IFD es un IFD de GPS (CMT4 de CR3).
    GpsOnly,
}

#[derive(Clone, Copy)]
pub(crate) struct Opts {
    /// Buscar vistas previas JPEG incrustadas (RAW).
    pub previews: bool,
    /// Tomar las dimensiones de los IFD de imagen (TIFF y RAW). Si es `false`, solo se usan
    /// `PixelXDimension`/`PixelYDimension` como respaldo.
    pub dims: bool,
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    tag: u16,
    typ: u16,
    count: u32,
    /// Posición absoluta (en la fuente) del campo de valor de 4 bytes de la entrada.
    field_pos: u64,
    raw_value: u32,
}

fn type_size(typ: u16) -> Option<u64> {
    Some(match typ {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => return None,
    })
}

/// Valores crudos de fecha que se combinan al final (la fecha de IFD0 usa subsegundo y
/// desfase del ExifIFD).
#[derive(Default)]
struct Collected {
    original: Option<String>,
    digitized: Option<String>,
    modified: Option<String>,
    sub_original: Option<String>,
    sub_digitized: Option<String>,
    sub_modified: Option<String>,
    off_original: Option<String>,
    off_digitized: Option<String>,
    off_modified: Option<String>,
    pixel_w: Option<u32>,
    pixel_h: Option<u32>,
}

struct ImageIfd {
    entries: Vec<Entry>,
}

struct Tiff<'a> {
    src: &'a mut dyn Src,
    base: u64,
    e: Endian,
    visited: HashSet<u64>,
}

impl Tiff<'_> {
    /// Lee un IFD en `rel` (relativo a `base`). Devuelve sus entradas y el puntero al
    /// siguiente. Rechaza IFD ya visitados (ciclos) y pasado el presupuesto.
    fn read_ifd(&mut self, rel: u32) -> Option<(Vec<Entry>, u32)> {
        if rel == 0 || self.visited.len() >= MAX_IFDS {
            return None;
        }
        let abs = self.base.checked_add(rel as u64)?;
        if !self.visited.insert(abs) {
            return None;
        }
        let head = read_vec(self.src, abs, 2, 2)?;
        let count = u16_at(&head, 0, self.e)? as usize;
        if count > MAX_ENTRIES {
            return None;
        }
        let body_len = count as u64 * 12;
        let body = read_vec(self.src, abs + 2, body_len, body_len)?;
        let mut entries = Vec::with_capacity(count);
        for i in 0..count {
            let o = i * 12;
            entries.push(Entry {
                tag: u16_at(&body, o, self.e)?,
                typ: u16_at(&body, o + 2, self.e)?,
                count: u32_at(&body, o + 4, self.e)?,
                field_pos: abs + 2 + o as u64 + 8,
                raw_value: u32_at(&body, o + 8, self.e)?,
            });
        }
        let next = read_vec(self.src, abs + 2 + body_len, 4, 4)
            .and_then(|b| u32_at(&b, 0, self.e))
            .unwrap_or(0);
        Some((entries, next))
    }

    /// Bytes del valor de una entrada, con tope.
    fn bytes(&mut self, en: &Entry, cap: u64) -> Option<Vec<u8>> {
        let size = type_size(en.typ)?.checked_mul(en.count as u64)?;
        if size > cap {
            return None;
        }
        let pos = if size <= 4 { en.field_pos } else { self.base.checked_add(en.raw_value as u64)? };
        read_vec(self.src, pos, size, cap)
    }

    /// Enteros sin signo (BYTE, SHORT, LONG, IFD), hasta `max` valores.
    fn uints(&mut self, en: &Entry, max: u32) -> Vec<u32> {
        let n = en.count.min(max);
        let probe = Entry { count: n, ..*en };
        let Some(b) = self.bytes(&probe, MAX_VALUE) else { return Vec::new() };
        (0..n as usize)
            .filter_map(|i| match en.typ {
                1 | 7 => b.get(i).map(|&v| v as u32),
                3 => u16_at(&b, i * 2, self.e).map(|v| v as u32),
                4 | 13 => u32_at(&b, i * 4, self.e),
                _ => None,
            })
            .collect()
    }

    fn uint(&mut self, en: &Entry) -> Option<u32> {
        self.uints(en, 1).first().copied()
    }

    /// Racional sin signo número `idx`.
    fn rational(&mut self, en: &Entry, idx: u32) -> Option<(u32, u32)> {
        if en.typ != 5 && en.typ != 10 {
            return None;
        }
        if idx >= en.count {
            return None;
        }
        let probe = Entry { count: idx + 1, ..*en };
        let b = self.bytes(&probe, MAX_VALUE)?;
        let o = idx as usize * 8;
        Some((u32_at(&b, o, self.e)?, u32_at(&b, o + 4, self.e)?))
    }

    fn rational_f64(&mut self, en: &Entry, idx: u32) -> Option<f64> {
        let (n, d) = self.rational(en, idx)?;
        if d == 0 {
            return None;
        }
        let v = if en.typ == 10 { (n as i32) as f64 / (d as i32) as f64 } else { n as f64 / d as f64 };
        v.is_finite().then_some(v)
    }

    fn ascii(&mut self, en: &Entry) -> Option<String> {
        if en.typ != 2 && en.typ != 7 && en.typ != 1 {
            return None;
        }
        let probe = Entry { count: en.count.min(1024), ..*en };
        clean_text(&self.bytes(&probe, 1024)?)
    }
}

fn find(entries: &[Entry], tag: u16) -> Option<&Entry> {
    entries.iter().find(|e| e.tag == tag)
}

/// Lee el encabezado TIFF en `base`. Acepta la firma estándar (42) y las variantes de
/// Olympus (`IIRO`, `IIRS`, `MMOR`) y Panasonic (`IIU\0`).
fn header(src: &mut dyn Src, base: u64) -> Option<(Endian, u32)> {
    let h = read_vec(src, base, 8, 8)?;
    let e = match &h[0..2] {
        b"II" => Endian::Little,
        b"MM" => Endian::Big,
        _ => return None,
    };
    let magic = u16_at(&h, 2, e)?;
    if !matches!(magic, 42 | 0x4f52 | 0x5352 | 0x55) {
        return None;
    }
    Some((e, u32_at(&h, 4, e)?))
}

/// `true` si hay un encabezado TIFF válido en `base`.
pub(crate) fn is_tiff(src: &mut dyn Src, base: u64) -> bool {
    header(src, base).is_some()
}

/// Analiza un TIFF que empieza en `base` y vuelca lo que encuentra en `meta` sin pisar
/// campos que ya tengan valor (varias fuentes pueden aportar al mismo archivo).
pub(crate) fn parse(src: &mut dyn Src, base: u64, role: Role, opts: Opts, meta: &mut MediaMeta) -> Result<(), MetaError> {
    let (e, ifd0) = header(src, base).ok_or_else(|| MetaError::Corrupt("encabezado TIFF inválido".into()))?;
    let mut t = Tiff { src, base, e, visited: HashSet::new() };
    let mut c = Collected::default();
    let mut images: Vec<ImageIfd> = Vec::new();

    match role {
        Role::ExifOnly => {
            if let Some((entries, _)) = t.read_ifd(ifd0) {
                apply_exif(&mut t, &entries, &mut c, meta);
            }
        }
        Role::GpsOnly => {
            if let Some((entries, _)) = t.read_ifd(ifd0) {
                apply_gps(&mut t, &entries, meta);
            }
        }
        Role::Main => {
            let (first, mut next) =
                t.read_ifd(ifd0).ok_or_else(|| MetaError::Corrupt("IFD0 ilegible".into()))?;
            apply_ifd0(&mut t, &first, &mut c, meta);
            collect_subifds(&mut t, &first, &mut images, 0);
            images.insert(0, ImageIfd { entries: first });
            let mut links = 0;
            while next != 0 && links < MAX_CHAIN {
                links += 1;
                let Some((entries, n)) = t.read_ifd(next) else { break };
                collect_subifds(&mut t, &entries, &mut images, 0);
                images.push(ImageIfd { entries });
                next = n;
            }
        }
    }

    finish_dates(&c, meta);
    if role == Role::Main && opts.dims {
        main_dims(&mut t, &images, meta);
    }
    if meta.width.is_none() {
        if let (Some(w), Some(h)) = (c.pixel_w, c.pixel_h) {
            if w > 0 && h > 0 {
                meta.width = Some(w);
                meta.height = Some(h);
            }
        }
    }
    if role == Role::Main && opts.previews {
        let mut found = previews(&mut t, &images);
        found.retain(|p| !meta.previews.iter().any(|q| q.offset == p.offset));
        meta.previews.extend(found);
        meta.previews.sort_by(|a, b| b.len.cmp(&a.len).then(a.offset.cmp(&b.offset)));
    }
    Ok(())
}

fn set_text(slot: &mut Option<String>, v: Option<String>) {
    if slot.is_none() {
        *slot = v;
    }
}

fn apply_ifd0(t: &mut Tiff, entries: &[Entry], c: &mut Collected, meta: &mut MediaMeta) {
    for en in entries {
        match en.tag {
            0x010f => set_text(&mut meta.make, t.ascii(en)),
            0x0110 => set_text(&mut meta.model, t.ascii(en)),
            0x0131 => set_text(&mut meta.software, t.ascii(en)),
            0x0132 => {
                if c.modified.is_none() {
                    c.modified = t.ascii(en);
                }
            }
            0x0112 => {
                if meta.orientation.is_none() {
                    meta.orientation = t.uint(en).filter(|v| (1..=8).contains(v)).map(|v| v as u16);
                }
            }
            0xa431 => set_text(&mut meta.serial, t.ascii(en)),
            0xa434 => set_text(&mut meta.lens, t.ascii(en)),
            _ => {}
        }
    }
    if let Some(off) = find(entries, 0x8769).and_then(|en| t.uint(en)) {
        if let Some((ex, _)) = t.read_ifd(off) {
            apply_exif(t, &ex, c, meta);
        }
    }
    if let Some(off) = find(entries, 0x8825).and_then(|en| t.uint(en)) {
        if let Some((gps, _)) = t.read_ifd(off) {
            apply_gps(t, &gps, meta);
        }
    }
}

fn apply_exif(t: &mut Tiff, entries: &[Entry], c: &mut Collected, meta: &mut MediaMeta) {
    for en in entries {
        match en.tag {
            0x9003 => c.original = c.original.take().or_else(|| t.ascii(en)),
            0x9004 => c.digitized = c.digitized.take().or_else(|| t.ascii(en)),
            0x9290 => c.sub_modified = c.sub_modified.take().or_else(|| t.ascii(en)),
            0x9291 => c.sub_original = c.sub_original.take().or_else(|| t.ascii(en)),
            0x9292 => c.sub_digitized = c.sub_digitized.take().or_else(|| t.ascii(en)),
            0x9010 => c.off_modified = c.off_modified.take().or_else(|| t.ascii(en)),
            0x9011 => c.off_original = c.off_original.take().or_else(|| t.ascii(en)),
            0x9012 => c.off_digitized = c.off_digitized.take().or_else(|| t.ascii(en)),
            0xa431 => set_text(&mut meta.serial, t.ascii(en)),
            0xa434 => set_text(&mut meta.lens, t.ascii(en)),
            0x8827 => {
                if meta.exposure.iso.is_none() {
                    meta.exposure.iso = t.uint(en).filter(|&v| v > 0);
                }
            }
            0x829a => {
                if meta.exposure.exposure_time.is_none() {
                    meta.exposure.exposure_time = t.rational(en, 0).filter(|&(_, d)| d != 0).map(reduce);
                }
            }
            0x829d => {
                if meta.exposure.f_number.is_none() {
                    meta.exposure.f_number = t.rational_f64(en, 0).filter(|v| *v > 0.0).map(|v| v as f32);
                }
            }
            0x920a => {
                if meta.exposure.focal_mm.is_none() {
                    meta.exposure.focal_mm = t.rational_f64(en, 0).filter(|v| *v > 0.0).map(|v| v as f32);
                }
            }
            0x9286 => {
                if meta.user_comment.is_none() {
                    let probe = Entry { count: en.count.min(1024), ..*en };
                    meta.user_comment = t.bytes(&probe, 1024).and_then(|b| decode_user_comment(&b, t.e));
                }
            }
            0xa002 => c.pixel_w = c.pixel_w.or_else(|| t.uint(en)),
            0xa003 => c.pixel_h = c.pixel_h.or_else(|| t.uint(en)),
            _ => {}
        }
    }
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

fn reduce((n, d): (u32, u32)) -> (u32, u32) {
    let g = gcd(n, d).max(1);
    (n / g, d / g)
}

/// `UserComment`: 8 bytes de juego de caracteres y luego el texto.
pub(crate) fn decode_user_comment(b: &[u8], e: Endian) -> Option<String> {
    if b.len() < 8 {
        return None;
    }
    let (charset, text) = b.split_at(8);
    let s = if charset == b"UNICODE\0" {
        let units: Vec<u16> = text
            .chunks_exact(2)
            .map(|p| match e {
                Endian::Little => u16::from_le_bytes([p[0], p[1]]),
                Endian::Big => u16::from_be_bytes([p[0], p[1]]),
            })
            .take_while(|&u| u != 0)
            .collect();
        String::from_utf16_lossy(&units)
    } else if charset == b"ASCII\0\0\0" || charset == [0u8; 8] {
        clean_text(text)?
    } else {
        return None;
    };
    let t = s.trim().to_string();
    (!t.is_empty()).then_some(t)
}

fn apply_gps(t: &mut Tiff, entries: &[Entry], meta: &mut MediaMeta) {
    if meta.gps.is_some() {
        return;
    }
    let reference = |t: &mut Tiff, tag: u16| find(entries, tag).and_then(|en| t.ascii(en));
    let coord = |t: &mut Tiff, tag: u16| -> Option<f64> {
        let en = *find(entries, tag)?;
        let d = t.rational_f64(&en, 0)?;
        let m = t.rational_f64(&en, 1).unwrap_or(0.0);
        let s = t.rational_f64(&en, 2).unwrap_or(0.0);
        Some(d + m / 60.0 + s / 3600.0)
    };
    let (Some(mut lat), Some(mut lon)) = (coord(t, 2), coord(t, 4)) else { return };
    if reference(t, 1).is_some_and(|r| r.eq_ignore_ascii_case("S")) {
        lat = -lat;
    }
    if reference(t, 3).is_some_and(|r| r.eq_ignore_ascii_case("W")) {
        lon = -lon;
    }
    if !lat.is_finite() || !lon.is_finite() || lat.abs() > 90.0 || lon.abs() > 180.0 {
        return;
    }
    let alt = find(entries, 6).copied().and_then(|en| t.rational_f64(&en, 0)).map(|a| {
        let below = find(entries, 5).copied().and_then(|en| t.uint(&en)) == Some(1);
        if below {
            -a
        } else {
            a
        }
    });
    meta.gps = Some(Gps { lat, lon, alt });
}

fn timestamp(dt: &Option<String>, sub: &Option<String>, off: &Option<String>, origin: TimeOrigin) -> Option<Timestamp> {
    let dt = parse_exif(dt.as_deref()?)?;
    Some(Timestamp {
        dt,
        basis: TimeBasis::Local,
        offset_minutes: off.as_deref().and_then(parse_offset),
        subsec_ms: sub.as_deref().and_then(parse_subsec),
        origin,
    })
}

fn finish_dates(c: &Collected, meta: &mut MediaMeta) {
    if meta.capture.is_none() {
        meta.capture = timestamp(&c.original, &c.sub_original, &c.off_original, TimeOrigin::ExifOriginal);
    }
    if meta.digitized.is_none() {
        meta.digitized = timestamp(&c.digitized, &c.sub_digitized, &c.off_digitized, TimeOrigin::ExifDigitized);
    }
    if meta.modified.is_none() {
        meta.modified = timestamp(&c.modified, &c.sub_modified, &c.off_modified, TimeOrigin::ExifModified);
    }
}

fn collect_subifds(t: &mut Tiff, entries: &[Entry], out: &mut Vec<ImageIfd>, depth: u32) {
    if depth > 2 {
        return;
    }
    let Some(en) = find(entries, 0x014a).copied() else { return };
    for off in t.uints(&en, 32) {
        if let Some((sub, _)) = t.read_ifd(off) {
            collect_subifds(t, &sub, out, depth + 1);
            out.push(ImageIfd { entries: sub });
        }
    }
}

fn subfile(t: &mut Tiff, entries: &[Entry]) -> u32 {
    find(entries, 0x00fe).copied().and_then(|en| t.uint(&en)).unwrap_or(0)
}

/// Dimensiones del IFD de imagen completa (NewSubfileType 0) de mayor área.
fn main_dims(t: &mut Tiff, images: &[ImageIfd], meta: &mut MediaMeta) {
    let mut best: Option<(u64, u32, u32)> = None;
    for img in images {
        if subfile(t, &img.entries) & 1 != 0 {
            continue;
        }
        let w = find(&img.entries, 0x0100).copied().and_then(|en| t.uint(&en));
        let h = find(&img.entries, 0x0101).copied().and_then(|en| t.uint(&en));
        if let (Some(w), Some(h)) = (w, h) {
            if w == 0 || h == 0 {
                continue;
            }
            let area = w as u64 * h as u64;
            if best.is_none_or(|(a, _, _)| area > a) {
                best = Some((area, w, h));
            }
        }
    }
    if let Some((_, w, h)) = best {
        meta.width = Some(w);
        meta.height = Some(h);
    }
}

fn is_jpeg_at(src: &mut dyn Src, off: u64) -> bool {
    read_vec(src, off, 3, 3).is_some_and(|b| b == [0xff, 0xd8, 0xff])
}

fn previews(t: &mut Tiff, images: &[ImageIfd]) -> Vec<Preview> {
    let mut out: Vec<Preview> = Vec::new();
    let size = t.src.size();
    for img in images {
        let mut cands: Vec<(u64, u64, Option<u32>, Option<u32>)> = Vec::new();
        let jif = find(&img.entries, 0x0201).copied().and_then(|en| t.uint(&en));
        let jlen = find(&img.entries, 0x0202).copied().and_then(|en| t.uint(&en));
        if let (Some(o), Some(l)) = (jif, jlen) {
            cands.push((t.base + o as u64, l as u64, None, None));
        }
        let compression = find(&img.entries, 0x0103).copied().and_then(|en| t.uint(&en));
        if matches!(compression, Some(6) | Some(7)) && subfile(t, &img.entries) & 1 == 1 {
            let so = find(&img.entries, 0x0111).copied().map(|en| t.uints(&en, 2)).unwrap_or_default();
            let sc = find(&img.entries, 0x0117).copied().map(|en| t.uints(&en, 2)).unwrap_or_default();
            if so.len() == 1 && sc.len() == 1 {
                let w = find(&img.entries, 0x0100).copied().and_then(|en| t.uint(&en));
                let h = find(&img.entries, 0x0101).copied().and_then(|en| t.uint(&en));
                cands.push((t.base + so[0] as u64, sc[0] as u64, w, h));
            }
        }
        for (off, len, w, h) in cands {
            if len < 3 || off.checked_add(len).is_none_or(|end| end > size) {
                continue;
            }
            if out.iter().any(|p| p.offset == off) || !is_jpeg_at(t.src, off) {
                continue;
            }
            let (w, h) = match (w, h) {
                (Some(w), Some(h)) => (Some(w), Some(h)),
                _ => {
                    let mut sub = SubSrc { inner: t.src, base: off, len };
                    match crate::jpeg::sof_dims(&mut sub) {
                        Some((w, h)) => (Some(w), Some(h)),
                        None => (None, None),
                    }
                }
            };
            out.push(Preview { offset: off, len, width: w, height: h });
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod build {
    //! Constructor de TIFF/EXIF byte a byte para las pruebas.

    use crate::reader::Endian;

    #[derive(Clone)]
    pub enum Val {
        Ascii(String),
        Short(Vec<u16>),
        Long(Vec<u32>),
        Rational(Vec<(u32, u32)>),
        Undef(Vec<u8>),
        /// Puntero a otro IFD (se resuelve al serializar), tipo LONG.
        Ifd(Box<Ifd>),
        /// Varios punteros a IFD (SubIFDs).
        Ifds(Vec<Ifd>),
        /// Bloque de bytes almacenado fuera de línea cuyo offset se escribe como LONG
        /// (JPEGInterchangeFormat, StripOffsets).
        Blob(Vec<u8>),
        /// Largo del blob con la etiqueta indicada en el mismo IFD (LONG).
        BlobLen(u16),
    }

    #[derive(Clone, Default)]
    pub struct Ifd {
        pub entries: Vec<(u16, Val)>,
        pub next: Option<Box<Ifd>>,
    }

    impl Ifd {
        pub fn new() -> Self {
            Self::default()
        }
        pub fn with(mut self, tag: u16, v: Val) -> Self {
            self.entries.push((tag, v));
            self
        }
        pub fn ascii(self, tag: u16, s: &str) -> Self {
            self.with(tag, Val::Ascii(s.to_string()))
        }
        pub fn short(self, tag: u16, v: u16) -> Self {
            self.with(tag, Val::Short(vec![v]))
        }
        pub fn long(self, tag: u16, v: u32) -> Self {
            self.with(tag, Val::Long(vec![v]))
        }
    }

    struct W {
        out: Vec<u8>,
        e: Endian,
    }

    impl W {
        fn u16(&mut self, v: u16) {
            match self.e {
                Endian::Little => self.out.extend_from_slice(&v.to_le_bytes()),
                Endian::Big => self.out.extend_from_slice(&v.to_be_bytes()),
            }
        }
        fn u32(&mut self, v: u32) {
            match self.e {
                Endian::Little => self.out.extend_from_slice(&v.to_le_bytes()),
                Endian::Big => self.out.extend_from_slice(&v.to_be_bytes()),
            }
        }
        fn put_u32(&mut self, pos: usize, v: u32) {
            let b = match self.e {
                Endian::Little => v.to_le_bytes(),
                Endian::Big => v.to_be_bytes(),
            };
            self.out[pos..pos + 4].copy_from_slice(&b);
        }
        fn align(&mut self) {
            if self.out.len() % 2 == 1 {
                self.out.push(0);
            }
        }

        /// Escribe un IFD al final y devuelve su offset.
        fn ifd(&mut self, ifd: &Ifd) -> u32 {
            self.align();
            let start = self.out.len();
            let mut entries = ifd.entries.clone();
            entries.sort_by_key(|(t, _)| *t);
            self.u16(entries.len() as u16);
            let mut fields = Vec::new();
            for (tag, v) in &entries {
                let (typ, count) = match v {
                    Val::Ascii(s) => (2u16, s.len() as u32 + 1),
                    Val::Short(x) => (3, x.len() as u32),
                    Val::Long(x) => (4, x.len() as u32),
                    Val::Rational(x) => (5, x.len() as u32),
                    Val::Undef(x) => (7, x.len() as u32),
                    Val::Ifd(_) => (4, 1),
                    Val::Ifds(x) => (4, x.len() as u32),
                    Val::Blob(_) | Val::BlobLen(_) => (4, 1),
                };
                self.u16(*tag);
                self.u16(typ);
                self.u32(count);
                fields.push(self.out.len());
                self.u32(0);
            }
            let next_pos = self.out.len();
            self.u32(0);
            // Valores fuera de línea.
            let mut blob_lens: Vec<(u16, u32)> = Vec::new();
            for (i, (_, v)) in entries.iter().enumerate() {
                let pos = fields[i];
                let inline = |w: &mut W, bytes: Vec<u8>| {
                    if bytes.len() <= 4 {
                        w.out[pos..pos + bytes.len()].copy_from_slice(&bytes);
                    } else {
                        w.align();
                        let off = w.out.len() as u32;
                        w.out.extend_from_slice(&bytes);
                        w.put_u32(pos, off);
                    }
                };
                match v {
                    Val::Ascii(s) => {
                        let mut b = s.as_bytes().to_vec();
                        b.push(0);
                        inline(self, b);
                    }
                    Val::Short(x) => {
                        let mut tmp = W { out: Vec::new(), e: self.e };
                        x.iter().for_each(|v| tmp.u16(*v));
                        inline(self, tmp.out);
                    }
                    Val::Long(x) => {
                        let mut tmp = W { out: Vec::new(), e: self.e };
                        x.iter().for_each(|v| tmp.u32(*v));
                        inline(self, tmp.out);
                    }
                    Val::Rational(x) => {
                        let mut tmp = W { out: Vec::new(), e: self.e };
                        x.iter().for_each(|(n, d)| {
                            tmp.u32(*n);
                            tmp.u32(*d)
                        });
                        inline(self, tmp.out);
                    }
                    Val::Undef(x) => inline(self, x.clone()),
                    Val::Ifd(sub) => {
                        let off = self.ifd(sub);
                        self.put_u32(pos, off);
                    }
                    Val::Ifds(subs) => {
                        let offs: Vec<u32> = subs.iter().map(|s| self.ifd(s)).collect();
                        let mut tmp = W { out: Vec::new(), e: self.e };
                        offs.iter().for_each(|v| tmp.u32(*v));
                        inline(self, tmp.out);
                    }
                    Val::Blob(b) => {
                        self.align();
                        let off = self.out.len() as u32;
                        self.out.extend_from_slice(b);
                        self.put_u32(pos, off);
                        blob_lens.push((entries[i].0, b.len() as u32));
                    }
                    Val::BlobLen(_) => {}
                }
            }
            for (i, (_, v)) in entries.iter().enumerate() {
                if let Val::BlobLen(of) = v {
                    let len = blob_lens.iter().find(|(t, _)| t == of).map(|x| x.1).unwrap_or(0);
                    self.put_u32(fields[i], len);
                }
            }
            if let Some(next) = &ifd.next {
                let off = self.ifd(next);
                self.put_u32(next_pos, off);
            }
            let _ = start;
            start as u32
        }
    }

    /// Serializa un TIFF con `ifd0` y firma `magic` (42 en el estándar).
    pub fn tiff_magic(e: Endian, magic: u16, ifd0: &Ifd) -> Vec<u8> {
        let mut w = W { out: Vec::new(), e };
        w.out.extend_from_slice(if e == Endian::Little { b"II" } else { b"MM" });
        w.u16(magic);
        w.u32(0);
        let off = w.ifd(ifd0);
        w.put_u32(4, off);
        w.out
    }

    pub fn tiff(e: Endian, ifd0: &Ifd) -> Vec<u8> {
        tiff_magic(e, 42, ifd0)
    }

    /// JPEG mínimo válido en estructura (SOI, SOF0 con dimensiones, SOS, EOI) con relleno.
    pub fn tiny_jpeg(w: u16, h: u16, pad: usize) -> Vec<u8> {
        let mut j = vec![0xff, 0xd8];
        j.extend_from_slice(&[0xff, 0xc0, 0x00, 0x11, 0x08]);
        j.extend_from_slice(&h.to_be_bytes());
        j.extend_from_slice(&w.to_be_bytes());
        j.extend_from_slice(&[3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        j.extend_from_slice(&[0xff, 0xda, 0x00, 0x08, 1, 1, 0, 0, 0x3f, 0]);
        j.extend(std::iter::repeat_n(0x55u8, pad));
        j.extend_from_slice(&[0xff, 0xd9]);
        j
    }

    /// EXIF típico de cámara para las pruebas.
    pub fn camera_ifd0() -> Ifd {
        let exif = Ifd::new()
            .ascii(0x9003, "2019:03:12 18:42:07")
            .ascii(0x9004, "2019:03:12 18:42:08")
            .ascii(0x9291, "25")
            .ascii(0x9011, "-03:00")
            .with(0x8827, Val::Short(vec![400]))
            .with(0x829a, Val::Rational(vec![(10, 2500)]))
            .with(0x829d, Val::Rational(vec![(28, 10)]))
            .with(0x920a, Val::Rational(vec![(50, 1)]))
            .ascii(0xa431, "1234567")
            .ascii(0xa434, "E 18-55mm F3.5-5.6 OSS")
            .long(0xa002, 6000)
            .long(0xa003, 4000);
        let gps = Ifd::new()
            .ascii(1, "S")
            .with(2, Val::Rational(vec![(33, 1), (26, 1), (5940, 100)]))
            .ascii(3, "W")
            .with(4, Val::Rational(vec![(70, 1), (39, 1), (3600, 100)]))
            .with(5, Val::Undef(vec![0]))
            .with(6, Val::Rational(vec![(570, 1)]));
        Ifd::new()
            .ascii(0x010f, "SONY")
            .ascii(0x0110, "ILCE-6000")
            .ascii(0x0131, "ILCE-6000 v3.20")
            .ascii(0x0132, "2019:04:01 10:00:00")
            .short(0x0112, 6)
            .with(0x8769, Val::Ifd(Box::new(exif)))
            .with(0x8825, Val::Ifd(Box::new(gps)))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::build::*;
    use super::*;
    use crate::reader::SliceSrc;
    use crate::{DateTime, Format, RawKind};

    fn run(bytes: &[u8], opts: Opts) -> MediaMeta {
        let mut m = MediaMeta::empty(Format::Tiff);
        parse(&mut SliceSrc(bytes), 0, Role::Main, opts, &mut m).unwrap();
        m
    }

    const ALL: Opts = Opts { previews: true, dims: true };

    #[test]
    fn camera_exif_in_both_byte_orders() {
        for e in [Endian::Little, Endian::Big] {
            let m = run(&tiff(e, &camera_ifd0()), ALL);
            let cap = m.capture.unwrap();
            assert_eq!(cap.dt, DateTime::new(2019, 3, 12, 18, 42, 7).unwrap());
            assert_eq!(cap.origin, TimeOrigin::ExifOriginal);
            assert_eq!(cap.basis, TimeBasis::Local);
            assert_eq!(cap.subsec_ms, Some(250));
            assert_eq!(cap.offset_minutes, Some(-180));
            assert_eq!(m.digitized.unwrap().dt, DateTime::new(2019, 3, 12, 18, 42, 8).unwrap());
            assert_eq!(m.modified.unwrap().dt, DateTime::new(2019, 4, 1, 10, 0, 0).unwrap());
            assert_eq!(m.modified.unwrap().origin, TimeOrigin::ExifModified);
            assert_eq!(m.make.as_deref(), Some("SONY"));
            assert_eq!(m.model.as_deref(), Some("ILCE-6000"));
            assert_eq!(m.software.as_deref(), Some("ILCE-6000 v3.20"));
            assert_eq!(m.serial.as_deref(), Some("1234567"));
            assert_eq!(m.lens.as_deref(), Some("E 18-55mm F3.5-5.6 OSS"));
            assert_eq!(m.orientation, Some(6));
            assert_eq!(m.exposure.iso, Some(400));
            assert_eq!(m.exposure.exposure_time, Some((1, 250)));
            assert!((m.exposure.f_number.unwrap() - 2.8).abs() < 1e-6);
            assert_eq!(m.exposure.focal_mm, Some(50.0));
            assert_eq!((m.width, m.height), (Some(6000), Some(4000)));
            let g = m.gps.unwrap();
            assert!((g.lat - -33.4498333).abs() < 1e-6, "{}", g.lat);
            assert!((g.lon - -70.66).abs() < 1e-6, "{}", g.lon);
            assert_eq!(g.alt, Some(570.0));
        }
    }

    #[test]
    fn gps_altitude_below_sea_level_and_north_east() {
        let gps = Ifd::new()
            .ascii(1, "N")
            .with(2, Val::Rational(vec![(40, 1), (30, 1), (0, 1)]))
            .ascii(3, "E")
            .with(4, Val::Rational(vec![(3, 1), (0, 1), (0, 1)]))
            .with(5, Val::Short(vec![1]))
            .with(6, Val::Rational(vec![(10, 1)]));
        let m = run(&tiff(Endian::Little, &Ifd::new().with(0x8825, Val::Ifd(Box::new(gps)))), ALL);
        let g = m.gps.unwrap();
        assert!((g.lat - 40.5).abs() < 1e-9 && (g.lon - 3.0).abs() < 1e-9);
        assert_eq!(g.alt, Some(-10.0));
    }

    #[test]
    fn invalid_gps_is_dropped() {
        let gps = Ifd::new().with(2, Val::Rational(vec![(95, 1)])).with(4, Val::Rational(vec![(3, 1)]));
        let m = run(&tiff(Endian::Little, &Ifd::new().with(0x8825, Val::Ifd(Box::new(gps)))), ALL);
        assert!(m.gps.is_none());
        let gps = Ifd::new().with(2, Val::Rational(vec![(1, 0)])).with(4, Val::Rational(vec![(3, 1)]));
        let m = run(&tiff(Endian::Little, &Ifd::new().with(0x8825, Val::Ifd(Box::new(gps)))), ALL);
        assert!(m.gps.is_none());
    }

    #[test]
    fn create_date_alone_fills_digitized_not_capture() {
        let exif = Ifd::new().ascii(0x9004, "2010:01:02 03:04:05");
        let m = run(&tiff(Endian::Little, &Ifd::new().with(0x8769, Val::Ifd(Box::new(exif)))), ALL);
        assert!(m.capture.is_none());
        assert_eq!(m.digitized.unwrap().dt, DateTime::new(2010, 1, 2, 3, 4, 5).unwrap());
    }

    #[test]
    fn zero_dates_and_bad_orientation_are_ignored() {
        let exif = Ifd::new().ascii(0x9003, "0000:00:00 00:00:00");
        let m = run(
            &tiff(Endian::Big, &Ifd::new().short(0x0112, 9).with(0x8769, Val::Ifd(Box::new(exif)))),
            ALL,
        );
        assert!(m.capture.is_none());
        assert!(m.orientation.is_none());
    }

    #[test]
    fn user_comment_charsets() {
        let mut ascii = b"ASCII\0\0\0Screenshot".to_vec();
        ascii.push(0);
        let exif = Ifd::new().with(0x9286, Val::Undef(ascii));
        let m = run(&tiff(Endian::Little, &Ifd::new().with(0x8769, Val::Ifd(Box::new(exif)))), ALL);
        assert_eq!(m.user_comment.as_deref(), Some("Screenshot"));

        let mut uni = b"UNICODE\0".to_vec();
        for u in "Hola".encode_utf16() {
            uni.extend_from_slice(&u.to_be_bytes());
        }
        let exif = Ifd::new().with(0x9286, Val::Undef(uni));
        let m = run(&tiff(Endian::Big, &Ifd::new().with(0x8769, Val::Ifd(Box::new(exif)))), ALL);
        assert_eq!(m.user_comment.as_deref(), Some("Hola"));

        let blank = Ifd::new().with(0x9286, Val::Undef(vec![0; 16]));
        let m = run(&tiff(Endian::Big, &Ifd::new().with(0x8769, Val::Ifd(Box::new(blank)))), ALL);
        assert!(m.user_comment.is_none());
    }

    /// RAW tipo NEF/ARW: IFD0 miniatura, SubIFD con vista previa JPEG y SubIFD con el RAW.
    pub(crate) fn raw_sample(e: Endian) -> Vec<u8> {
        let big = tiny_jpeg(1616, 1080, 3000);
        let small = tiny_jpeg(160, 120, 200);
        let strip = tiny_jpeg(640, 480, 1000);
        let raw_ifd = Ifd::new().long(0x00fe, 0).long(0x0100, 6024).long(0x0101, 4024).short(0x0103, 32767);
        let preview_ifd = Ifd::new().long(0x00fe, 1).with(0x0201, Val::Blob(big)).with(0x0202, Val::BlobLen(0x0201));
        let strip_ifd = Ifd::new()
            .long(0x00fe, 1)
            .long(0x0100, 640)
            .long(0x0101, 480)
            .short(0x0103, 7)
            .with(0x0111, Val::Blob(strip))
            .with(0x0117, Val::BlobLen(0x0111));
        let mut ifd0 = camera_ifd0()
            .long(0x00fe, 1)
            .long(0x0100, 160)
            .long(0x0101, 120)
            .with(0x014a, Val::Ifds(vec![preview_ifd, raw_ifd, strip_ifd]));
        ifd0.next = Some(Box::new(Ifd::new().with(0x0201, Val::Blob(small)).with(0x0202, Val::BlobLen(0x0201))));
        tiff(e, &ifd0)
    }

    #[test]
    fn raw_dims_and_previews_sorted_by_size() {
        for e in [Endian::Little, Endian::Big] {
            let bytes = raw_sample(e);
            let m = run(&bytes, ALL);
            assert_eq!((m.width, m.height), (Some(6024), Some(4024)));
            assert_eq!(m.previews.len(), 3, "{:?}", m.previews);
            assert!(m.previews.windows(2).all(|w| w[0].len >= w[1].len));
            assert_eq!((m.previews[0].width, m.previews[0].height), (Some(1616), Some(1080)));
            assert_eq!((m.previews[1].width, m.previews[1].height), (Some(640), Some(480)));
            for p in &m.previews {
                let s = p.offset as usize;
                assert_eq!(&bytes[s..s + 2], &[0xff, 0xd8]);
                assert_eq!(&bytes[s + p.len as usize - 2..s + p.len as usize], &[0xff, 0xd9]);
            }
        }
    }

    #[test]
    fn preview_pointing_outside_or_not_jpeg_is_skipped() {
        let ifd0 = Ifd::new().long(0x0201, 10).long(0x0202, 99_999);
        let m = run(&tiff(Endian::Little, &ifd0), ALL);
        assert!(m.previews.is_empty());
        let ifd0 = Ifd::new().with(0x0201, Val::Blob(vec![1, 2, 3, 4, 5])).with(0x0202, Val::BlobLen(0x0201));
        let m = run(&tiff(Endian::Little, &ifd0), ALL);
        assert!(m.previews.is_empty());
    }

    #[test]
    fn previews_only_when_asked() {
        let m = run(&raw_sample(Endian::Little), Opts { previews: false, dims: false });
        assert!(m.previews.is_empty());
        // Sin `dims`, se usa PixelXDimension como respaldo.
        assert_eq!((m.width, m.height), (Some(6000), Some(4000)));
    }

    #[test]
    fn olympus_and_panasonic_magic_are_accepted() {
        for magic in [0x4f52u16, 0x5352, 0x55] {
            let m = run(&tiff_magic(Endian::Little, magic, &camera_ifd0()), ALL);
            assert!(m.capture.is_some(), "{magic:#x}");
        }
        let mut m = MediaMeta::empty(Format::Raw(RawKind::TiffBased));
        assert!(parse(&mut SliceSrc(&tiff_magic(Endian::Little, 43, &camera_ifd0())), 0, Role::Main, ALL, &mut m).is_err());
    }

    #[test]
    fn ifd_cycle_terminates() {
        // IFD0 cuyo "siguiente" apunta a sí mismo.
        let mut b = tiff(Endian::Little, &Ifd::new().ascii(0x010f, "X"));
        let ifd0 = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
        let count = u16::from_le_bytes([b[ifd0], b[ifd0 + 1]]) as usize;
        let next = ifd0 + 2 + count * 12;
        b[next..next + 4].copy_from_slice(&(ifd0 as u32).to_le_bytes());
        let m = run(&b, ALL);
        assert_eq!(m.make.as_deref(), Some("X"));
    }

    #[test]
    fn exif_pointer_to_itself_terminates() {
        let mut b = tiff(Endian::Little, &Ifd::new().long(0x8769, 0));
        let ifd0 = u32::from_le_bytes(b[4..8].try_into().unwrap());
        // La única entrada es 0x8769: su valor está en ifd0 + 2 + 8.
        let pos = ifd0 as usize + 10;
        b[pos..pos + 4].copy_from_slice(&ifd0.to_le_bytes());
        let m = run(&b, ALL);
        assert!(m.capture.is_none());
    }

    #[test]
    fn exif_only_and_gps_only_roles() {
        let exif = Ifd::new().ascii(0x9003, "2021:06:07 08:09:10").ascii(0x0131, "ignored-here");
        let mut m = MediaMeta::empty(Format::Raw(RawKind::Cr3));
        parse(&mut SliceSrc(&tiff(Endian::Little, &exif)), 0, Role::ExifOnly, ALL, &mut m).unwrap();
        assert_eq!(m.capture.unwrap().dt, DateTime::new(2021, 6, 7, 8, 9, 10).unwrap());
        assert!(m.software.is_none());

        let gps = Ifd::new()
            .ascii(1, "N")
            .with(2, Val::Rational(vec![(10, 1), (0, 1), (0, 1)]))
            .ascii(3, "E")
            .with(4, Val::Rational(vec![(20, 1), (0, 1), (0, 1)]));
        parse(&mut SliceSrc(&tiff(Endian::Big, &gps)), 0, Role::GpsOnly, ALL, &mut m).unwrap();
        assert_eq!(m.gps.unwrap().lat, 10.0);
    }

    #[test]
    fn existing_fields_are_not_overwritten() {
        let mut m = MediaMeta::empty(Format::Jpeg);
        m.make = Some("Primero".into());
        parse(&mut SliceSrc(&tiff(Endian::Little, &camera_ifd0())), 0, Role::Main, ALL, &mut m).unwrap();
        assert_eq!(m.make.as_deref(), Some("Primero"));
        assert_eq!(m.model.as_deref(), Some("ILCE-6000"));
    }

    #[test]
    fn huge_entry_count_is_rejected_without_allocating() {
        let mut b = tiff(Endian::Little, &Ifd::new().ascii(0x010f, "X"));
        let ifd0 = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
        b[ifd0..ifd0 + 2].copy_from_slice(&0xffffu16.to_le_bytes());
        let mut m = MediaMeta::empty(Format::Tiff);
        assert!(parse(&mut SliceSrc(&b), 0, Role::Main, ALL, &mut m).is_err());
    }
}
