//! Soporte de las pruebas de punta a punta (pista G2): generadores de archivos realistas
//! construidos byte a byte (JPEG con EXIF, RAW TIFF con vista previa, PNG, MP4/MOV con `mvhd`,
//! AVCHD MTS con MDPM, XML de Sony), un `Platform` de prueba que "decodifica" de verdad esos
//! archivos y el encadenado completo scan → analyze → plan → execute.
//!
//! Todo ocurre en carpetas temporales (`tempfile`). Ninguna prueba toca rutas del usuario.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};

use acervo_core::execute::{self, ImportReport};
use acervo_core::hash::hash_file;
use acervo_core::library::Library;
use acervo_core::model::*;
use acervo_core::pipeline::{self, AnalyzeContext, Analysis};
use acervo_core::plan::{self, PlanInput};
use acervo_core::platform::{FsOps, Platform};
use acervo_core::scan::{self, ScanOptions};
use acervo_meta::Preview;

// ------------------------------------------------------------------ TIFF / EXIF

/// Valor de una entrada de IFD.
#[derive(Clone)]
pub enum Val {
    Ascii(String),
    Short(u16),
    Long(u32),
}

fn val_bytes(v: &Val) -> (u16, u32, Vec<u8>) {
    match v {
        Val::Ascii(s) => {
            let mut b = s.as_bytes().to_vec();
            b.push(0);
            (2, b.len() as u32, b)
        }
        Val::Short(x) => (3, 1, x.to_le_bytes().to_vec()),
        Val::Long(x) => (4, 1, x.to_le_bytes().to_vec()),
    }
}

/// Largo en bytes de un IFD con sus datos fuera de línea (alineados a 2).
fn ifd_len(entries: &[(u16, Val)]) -> usize {
    let mut n = 2 + 12 * entries.len() + 4;
    for (_, v) in entries {
        let (_, _, b) = val_bytes(v);
        if b.len() > 4 {
            n += b.len() + (b.len() & 1);
        }
    }
    n
}

/// Serializa un IFD que empieza en el offset absoluto `at` (little endian).
fn ifd_bytes(entries: &[(u16, Val)], at: usize, next: u32) -> Vec<u8> {
    let mut sorted = entries.to_vec();
    sorted.sort_by_key(|(t, _)| *t);
    let mut head = Vec::new();
    let mut data = Vec::new();
    let data_start = at + 2 + 12 * sorted.len() + 4;
    head.extend_from_slice(&(sorted.len() as u16).to_le_bytes());
    for (tag, v) in &sorted {
        let (ty, count, b) = val_bytes(v);
        head.extend_from_slice(&tag.to_le_bytes());
        head.extend_from_slice(&ty.to_le_bytes());
        head.extend_from_slice(&count.to_le_bytes());
        if b.len() <= 4 {
            let mut inl = b.clone();
            inl.resize(4, 0);
            head.extend_from_slice(&inl);
        } else {
            head.extend_from_slice(&((data_start + data.len()) as u32).to_le_bytes());
            data.extend_from_slice(&b);
            if b.len() & 1 == 1 {
                data.push(0);
            }
        }
    }
    head.extend_from_slice(&next.to_le_bytes());
    head.extend(data);
    head
}

/// Descripción de una toma para generar sus archivos.
#[derive(Clone, Debug)]
pub struct Shot {
    pub make: Option<&'static str>,
    pub model: Option<&'static str>,
    pub software: Option<&'static str>,
    pub serial: Option<&'static str>,
    pub capture: Option<DateTime>,
    pub subsec: Option<&'static str>,
    pub width: u32,
    pub height: u32,
    /// Semilla del contenido visual: misma semilla = misma imagen a cualquier tamaño.
    pub seed: u64,
    /// Variante de bytes sin cambiar la imagen (fotos de ráfaga idénticas a la vista).
    pub variant: u32,
}

impl Shot {
    pub fn camera(capture: DateTime, seed: u64) -> Shot {
        Shot {
            make: Some("SONY"),
            model: Some("ILCE-6000"),
            software: Some("ILCE-6000 v3.20"),
            serial: None,
            capture: Some(capture),
            subsec: None,
            width: 6000,
            height: 4000,
            seed,
            variant: 0,
        }
    }

    pub fn bare(width: u32, height: u32, seed: u64) -> Shot {
        Shot {
            make: None,
            model: None,
            software: None,
            serial: None,
            capture: None,
            subsec: None,
            width,
            height,
            seed,
            variant: 0,
        }
    }

    pub fn has_exif(&self) -> bool {
        self.make.is_some() || self.capture.is_some() || self.software.is_some()
    }

    /// Marca que lee el `Platform` de prueba para "decodificar" el archivo.
    fn marker(&self) -> Vec<u8> {
        format!("ACSEED={},{},{},{};", self.seed, self.width, self.height, self.variant).into_bytes()
    }
}

fn exif_date(d: &DateTime) -> String {
    format!("{:04}:{:02}:{:02} {:02}:{:02}:{:02}", d.year, d.month, d.day, d.hour, d.minute, d.second)
}

fn ifd0_entries(s: &Shot, with_dims: bool) -> Vec<(u16, Val)> {
    let mut e = Vec::new();
    if with_dims {
        e.push((0x100, Val::Long(s.width)));
        e.push((0x101, Val::Long(s.height)));
    }
    if let Some(m) = s.make {
        e.push((0x10f, Val::Ascii(m.into())));
    }
    if let Some(m) = s.model {
        e.push((0x110, Val::Ascii(m.into())));
    }
    e.push((0x112, Val::Short(1)));
    if let Some(sw) = s.software {
        e.push((0x131, Val::Ascii(sw.into())));
    }
    e
}

fn exif_entries(s: &Shot) -> Vec<(u16, Val)> {
    let mut e = Vec::new();
    if let Some(d) = &s.capture {
        e.push((0x9003, Val::Ascii(exif_date(d))));
        e.push((0x9004, Val::Ascii(exif_date(d))));
    }
    if let Some(ss) = s.subsec {
        e.push((0x9291, Val::Ascii(ss.into())));
    }
    e.push((0xa002, Val::Long(s.width)));
    e.push((0xa003, Val::Long(s.height)));
    if let Some(sn) = s.serial {
        e.push((0xa431, Val::Ascii(sn.into())));
    }
    e
}

/// TIFF little endian con IFD0 → ExifIFD y, opcionalmente, IFD1 con una vista previa JPEG.
/// Si `preview` es `Some`, sus bytes se ponen al final y se apuntan con 0x201/0x202.
pub fn tiff(s: &Shot, with_dims: bool, preview: Option<&[u8]>) -> Vec<u8> {
    let mut ifd0 = ifd0_entries(s, with_dims);
    ifd0.push((0x8769, Val::Long(0)));
    let exif = exif_entries(s);
    let len0 = ifd_len(&ifd0);
    let exif_at = 8 + len0;
    let len_exif = ifd_len(&exif);
    let ifd1_at = exif_at + len_exif;
    let ifd1_proto = vec![(0x201u16, Val::Long(0)), (0x202, Val::Long(0))];
    let preview_at = ifd1_at + ifd_len(&ifd1_proto);
    for (t, v) in ifd0.iter_mut() {
        if *t == 0x8769 {
            *v = Val::Long(exif_at as u32);
        }
    }
    let mut out = b"II*\0".to_vec();
    out.extend_from_slice(&8u32.to_le_bytes());
    let next = if preview.is_some() { ifd1_at as u32 } else { 0 };
    out.extend(ifd0_bytes_fixed(&ifd0, 8, next));
    out.extend(ifd_bytes(&exif, exif_at, 0));
    if let Some(p) = preview {
        let ifd1 = vec![(0x201u16, Val::Long(preview_at as u32)), (0x202, Val::Long(p.len() as u32))];
        out.extend(ifd_bytes(&ifd1, ifd1_at, 0));
        assert_eq!(out.len(), preview_at);
        out.extend_from_slice(p);
    }
    out
}

fn ifd0_bytes_fixed(entries: &[(u16, Val)], at: usize, next: u32) -> Vec<u8> {
    ifd_bytes(entries, at, next)
}

// ------------------------------------------------------------------ formatos

/// JPEG mínimo: SOI, APP1 Exif (si la toma tiene EXIF), SOF0 con dimensiones, EOI y la marca.
pub fn jpeg(s: &Shot) -> Vec<u8> {
    let mut out = vec![0xff, 0xd8];
    if s.has_exif() {
        let mut payload = b"Exif\0\0".to_vec();
        payload.extend(tiff(s, false, None));
        out.extend_from_slice(&[0xff, 0xe1]);
        out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        out.extend(payload);
    }
    out.extend_from_slice(&[0xff, 0xc0, 0x00, 0x11, 0x08]);
    out.extend_from_slice(&(s.height as u16).to_be_bytes());
    out.extend_from_slice(&(s.width as u16).to_be_bytes());
    out.extend_from_slice(&[0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01]);
    out.extend_from_slice(&[0xff, 0xd9]);
    out.extend(s.marker());
    out
}

/// Inserta un APP1 Exif (de la toma) justo después del SOI y del APP0 de un JPEG real.
pub fn with_exif(real_jpeg: &[u8], s: &Shot) -> Vec<u8> {
    assert_eq!(&real_jpeg[..2], &[0xff, 0xd8]);
    let mut at = 2;
    if real_jpeg[2..4] == [0xff, 0xe0] {
        at = 4 + u16::from_be_bytes([real_jpeg[4], real_jpeg[5]]) as usize;
    }
    let mut payload = b"Exif\0\0".to_vec();
    payload.extend(tiff(s, false, None));
    let mut out = real_jpeg[..at].to_vec();
    out.extend_from_slice(&[0xff, 0xe1]);
    out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
    out.extend(payload);
    out.extend_from_slice(&real_jpeg[at..]);
    out
}

/// RAW basado en TIFF cuya vista previa incrustada es un JPEG real (`preview`).
pub fn arw_with_preview(s: &Shot, preview: &[u8]) -> Vec<u8> {
    let mut out = tiff(s, true, Some(preview));
    out.extend(s.marker());
    out
}

/// RAW basado en TIFF (`.ARW`) con EXIF y vista previa JPEG incrustada.
pub fn arw(s: &Shot) -> Vec<u8> {
    let mut prev = Shot::bare(1616, 1080, s.seed);
    prev.variant = s.variant;
    let preview = jpeg(&prev);
    let mut out = tiff(s, true, Some(&preview));
    out.extend(s.marker());
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xffff_ffffu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    let mut body = kind.to_vec();
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32(&body).to_be_bytes());
    out
}

/// PNG mínimo (IHDR + IEND) con la marca al final.
pub fn png(s: &Shot) -> Vec<u8> {
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&s.width.to_be_bytes());
    ihdr.extend_from_slice(&s.height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    out.extend(png_chunk(b"IHDR", &ihdr));
    out.extend(png_chunk(b"IEND", &[]));
    out.extend(s.marker());
    out
}

fn bmff_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

/// MP4/MOV con `ftyp` y `moov/mvhd` v0 cuya creación es `utc_unix` (segundos Unix, UTC).
/// `salt` cambia bytes de relleno para que dos videos distintos no sean idénticos.
pub fn mp4(utc_unix: i64, brand: &[u8; 4], salt: u32) -> Vec<u8> {
    let mut ftyp = brand.to_vec();
    ftyp.extend_from_slice(&0u32.to_be_bytes());
    ftyp.extend_from_slice(brand);
    let created = (utc_unix + 2_082_844_800) as u32;
    let mut mvhd = vec![0, 0, 0, 0];
    mvhd.extend_from_slice(&created.to_be_bytes());
    mvhd.extend_from_slice(&created.to_be_bytes());
    mvhd.extend_from_slice(&1000u32.to_be_bytes());
    mvhd.extend_from_slice(&5000u32.to_be_bytes());
    mvhd.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    mvhd.extend_from_slice(&0x0100u16.to_be_bytes());
    mvhd.extend_from_slice(&[0; 10]);
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        mvhd.extend_from_slice(&v.to_be_bytes());
    }
    mvhd.extend_from_slice(&[0; 24]);
    mvhd.extend_from_slice(&2u32.to_be_bytes());
    let moov = bmff_box(b"moov", &bmff_box(b"mvhd", &mvhd));
    let mut out = bmff_box(b"ftyp", &ftyp);
    out.extend(moov);
    out.extend(bmff_box(b"free", &salt.to_be_bytes()));
    out
}

const UUID_MDPM: [u8; 20] = [
    0x17, 0xee, 0x8c, 0x60, 0xf8, 0x4d, 0x11, 0xd9, 0x8c, 0xd6, 0x08, 0x00, 0x20, 0x0c, 0x9a, 0x66, b'M', b'D', b'P',
    b'M',
];

/// AVCHD `.MTS` (paquetes TS de 192 bytes) con un SEI MDPM de la fecha dada (hora local).
pub fn mts(d: &DateTime, salt: u8) -> Vec<u8> {
    let bcd = |v: u8| (v / 10) << 4 | (v % 10);
    let mut payload = UUID_MDPM.to_vec();
    payload.push(2);
    payload.extend_from_slice(&[0x18, 0xff, bcd((d.year / 100) as u8), bcd((d.year % 100) as u8), bcd(d.month)]);
    payload.extend_from_slice(&[0x19, bcd(d.day), bcd(d.hour), bcd(d.minute), bcd(d.second)]);
    let mut nal = vec![0, 0, 0, 1, 0x06, 0x05, payload.len() as u8];
    let mut zeros = 0;
    for x in payload {
        if zeros >= 2 && x <= 3 {
            nal.push(3);
            zeros = 0;
        }
        zeros = if x == 0 { zeros + 1 } else { 0 };
        nal.push(x);
    }
    nal.push(0x80);
    let mut stream = vec![0xaa; 150];
    stream.extend_from_slice(&nal);
    stream.extend(std::iter::repeat_n(salt, 184 * 4));
    let mut out = Vec::new();
    for (i, chunk) in stream.chunks(184).enumerate() {
        out.extend_from_slice(&[0, 0, 0, 0]);
        let mut p = vec![0x47, 0x50, 0x11, 0x10 | (i as u8 & 0x0f)];
        p.extend_from_slice(chunk);
        p.resize(188, 0xff);
        out.extend(p);
    }
    out
}

/// XML compañero de Sony XAVC S.
pub fn sony_xml(value: &str) -> Vec<u8> {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<NonRealTimeMeta xmlns=\"urn:schemas-professionalDisc:nonRealTimeMeta:ver.2.00\">\n<Duration value=\"300\"/>\n<CreationDate value=\"{value}\"/>\n</NonRealTimeMeta>\n"
    )
    .into_bytes()
}

// ------------------------------------------------------------------ Platform de prueba

/// Zona horaria fija de las pruebas: UTC−3 sin horario de verano.
pub const TZ_OFFSET_SECS: i64 = -3 * 3600;

/// "Ahora" fijo de las pruebas: 2026-10-27 12:00:00 UTC.
pub fn now_unix() -> i64 {
    DateTime::new(2026, 10, 27, 12, 0, 0).unwrap().to_unix()
}

pub fn utc_to_local(u: i64) -> DateTime {
    DateTime::from_unix(u + TZ_OFFSET_SECS)
}

/// Lee la marca `ACSEED=seed,w,h,variant;` de un archivo generado.
fn find_marker(bytes: &[u8]) -> Option<(u64, u32, u32)> {
    let key = b"ACSEED=";
    let pos = bytes.windows(key.len()).rposition(|w| w == key)?;
    let rest = &bytes[pos + key.len()..];
    let end = rest.iter().position(|&b| b == b';')?;
    let text = std::str::from_utf8(&rest[..end]).ok()?;
    let mut it = text.split(',');
    let seed = it.next()?.parse().ok()?;
    let w = it.next()?.parse().ok()?;
    let h = it.next()?.parse().ok()?;
    Some((seed, w, h))
}

fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// Imagen suave determinada solo por la semilla y las coordenadas normalizadas: la misma
/// semilla da la misma imagen a cualquier resolución (como una foto y su versión reducida).
pub fn render(seed: u64, w: u32, h: u32) -> RgbImage {
    let mut params = Vec::new();
    let mut s = seed;
    for _ in 0..4 {
        s = splitmix(s);
        let fx = 1.0 + (s % 5) as f64;
        let fy = 1.0 + ((s >> 8) % 5) as f64;
        let ph = ((s >> 16) % 628) as f64 / 100.0;
        let amp = 20.0 + ((s >> 32) % 40) as f64;
        params.push((fx, fy, ph, amp));
    }
    let mut data = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            let u = (x as f64 + 0.5) / w as f64 * std::f64::consts::TAU;
            let v = (y as f64 + 0.5) / h as f64 * std::f64::consts::TAU;
            let mut val = 128.0;
            for (fx, fy, ph, amp) in &params {
                val += amp * (fx * u + ph).sin() * (fy * v + ph * 0.5).cos();
            }
            let g = val.clamp(0.0, 255.0) as u8;
            data.extend_from_slice(&[g, g, g]);
        }
    }
    RgbImage { width: w, height: h, data }
}

fn fit(w: u32, h: u32, max: u32) -> (u32, u32) {
    if w <= max && h <= max {
        return (w.max(1), h.max(1));
    }
    if w >= h {
        (max, ((h as u64 * max as u64 + w as u64 / 2) / w as u64).max(1) as u32)
    } else {
        (((w as u64 * max as u64 + h as u64 / 2) / h as u64).max(1) as u32, max)
    }
}

fn write_ppm(img: &RgbImage, out: &Path) -> io::Result<()> {
    if let Some(p) = out.parent() {
        std::fs::create_dir_all(p)?;
    }
    let mut b = format!("P6\n{} {}\n255\n", img.width, img.height).into_bytes();
    b.extend_from_slice(&img.data);
    let tmp = out.with_extension("tmp");
    std::fs::write(&tmp, b)?;
    std::fs::rename(tmp, out)
}

fn read_ppm(bytes: &[u8]) -> Option<RgbImage> {
    let text_end = {
        let mut lines = 0;
        let mut i = 0;
        while i < bytes.len() && lines < 3 {
            if bytes[i] == b'\n' {
                lines += 1;
            }
            i += 1;
        }
        i
    };
    let head = std::str::from_utf8(&bytes[..text_end]).ok()?;
    let mut it = head.split_whitespace();
    if it.next()? != "P6" {
        return None;
    }
    let w: u32 = it.next()?.parse().ok()?;
    let h: u32 = it.next()?.parse().ok()?;
    let data = bytes[text_end..].to_vec();
    (data.len() == (w * h * 3) as usize).then_some(RgbImage { width: w, height: h, data })
}

/// `Platform` que entiende los archivos generados aquí: la marca da semilla y dimensiones,
/// y la imagen se genera con `render`. Las miniaturas se guardan como PPM.
pub struct TestPlatform;

impl TestPlatform {
    fn image_of(path: &Path, max_px: u32) -> io::Result<RgbImage> {
        let bytes = std::fs::read(path)?;
        if let Some(img) = read_ppm(&bytes) {
            let (w, h) = fit(img.width, img.height, max_px);
            return Ok(if (w, h) == (img.width, img.height) { img } else { acervo_core::faces::resize(&img, w, h) });
        }
        let (seed, w, h) = find_marker(&bytes).ok_or_else(|| io::Error::other("sin imagen decodificable"))?;
        let (tw, th) = fit(w, h, max_px);
        Ok(render(seed, tw, th))
    }
}

impl Platform for TestPlatform {
    fn utc_to_local(&self, unix_secs: i64) -> DateTime {
        utc_to_local(unix_secs)
    }

    fn thumbnail(&self, path: &Path, kind: MediaKind, _previews: &[Preview], out_jpeg: &Path, max_px: u32) -> io::Result<RgbImage> {
        let img = match kind {
            MediaKind::Video => render(7, max_px, max_px * 9 / 16),
            _ => Self::image_of(path, max_px)?,
        };
        write_ppm(&img, out_jpeg)?;
        Ok(img)
    }

    fn decode(&self, path: &Path, _kind: MediaKind, _previews: &[Preview], max_px: u32) -> io::Result<RgbImage> {
        Self::image_of(path, max_px)
    }

    fn encode_jpeg(&self, img: &RgbImage, out: &Path, _quality: u8) -> io::Result<()> {
        write_ppm(img, out)
    }
}

// ------------------------------------------------------------------ mundo y flujo

pub struct World {
    pub tmp: tempfile::TempDir,
    pub lib: Library,
    pub thumbs: PathBuf,
}

impl World {
    pub fn new() -> World {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::create(&tmp.path().join("Biblioteca")).unwrap();
        let thumbs = tmp.path().join("cache").join("thumbs");
        World { tmp, lib, thumbs }
    }

    /// Ruta absoluta de un "disco" de origen (carpeta raíz bajo el temporal).
    pub fn disk(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    /// Escribe un archivo de origen; `rel` empieza con el nombre del disco (`D1/DCIM/x.jpg`).
    pub fn put(&self, rel: &str, data: &[u8]) -> PathBuf {
        let p = self.tmp.path().join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, data).unwrap();
        p
    }

    /// Reabre la biblioteca (cierra la conexión actual) y devuelve el informe de recuperación.
    pub fn reopen(&mut self, fs: &dyn FsOps) -> execute::RecoveryReport {
        let root = self.lib.root().to_path_buf();
        let placeholder = Library::create(&self.tmp.path().join(format!("tmp-{}", rand_id()))).unwrap();
        drop(std::mem::replace(&mut self.lib, placeholder));
        let (lib, report) = Library::open(&root, fs).unwrap();
        self.lib = lib;
        report
    }

    /// Raíz de "volumen" inyectable para Eliminar clones: el disco de origen que contiene la
    /// ruta (nunca la letra real de la unidad).
    pub fn volume_root(&self) -> impl Fn(&Path) -> Option<PathBuf> + '_ {
        move |p: &Path| {
            let rel = p.strip_prefix(self.tmp.path()).ok()?;
            let first = rel.components().next()?;
            Some(self.tmp.path().join(first.as_os_str()))
        }
    }
}

fn rand_id() -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    N.fetch_add(1, Ordering::SeqCst)
}

pub fn no_progress(_: Progress) {}

pub struct Flow {
    pub analysis: Analysis,
    pub plan: Plan,
    pub decisions: PlanDecisions,
    pub roots: Vec<PathBuf>,
}

/// Escanea, analiza y planifica. `permute` reordena los archivos escaneados antes de
/// analizarlos (prueba de determinismo).
pub fn analyze_and_plan(
    lib: &Library,
    thumbs: &Path,
    roots: &[PathBuf],
    decisions: PlanDecisions,
    fs: &dyn FsOps,
    platform: &dyn Platform,
    permute: Option<u64>,
) -> Flow {
    analyze_and_plan_cached(lib, thumbs, roots, decisions, fs, platform, permute, None)
}

/// Como [`analyze_and_plan`], con la caché de análisis opcional (ADR-0017).
#[allow(clippy::too_many_arguments)]
pub fn analyze_and_plan_cached(
    lib: &Library,
    thumbs: &Path,
    roots: &[PathBuf],
    decisions: PlanDecisions,
    fs: &dyn FsOps,
    platform: &dyn Platform,
    permute: Option<u64>,
    cache: Option<&acervo_core::analysis_cache::AnalysisCache>,
) -> Flow {
    let cancel = acervo_core::model::Cancel::new(false);
    let opts = ScanOptions { exclude_dirs: Vec::new(), library_root: Some(lib.root().to_path_buf()) };
    let scanned = scan::scan(roots, &opts, &no_progress, &cancel);
    assert!(scanned.errors.is_empty(), "errores de escaneo: {:?}", scanned.errors);
    let mut files = scanned.files;
    if let Some(seed) = permute {
        // Fisher-Yates con xorshift.
        let mut x = seed | 1;
        for i in (1..files.len()).rev() {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            files.swap(i, (x % (i as u64 + 1)) as usize);
        }
    }
    let index = lib.index().unwrap();
    let ctx = AnalyzeContext {
        platform,
        fs,
        library: &index,
        library_root: lib.root(),
        thumbs_dir: thumbs,
        threads: 3,
        max_in_flight: 0,
        cache,
    };
    let analysis = pipeline::analyze(files, &ctx, &no_progress, &cancel);
    assert!(!analysis.cancelled);
    let plan = replan(lib, &analysis, &decisions, platform);
    Flow { analysis, plan, decisions, roots: roots.to_vec() }
}

pub fn replan(lib: &Library, analysis: &Analysis, decisions: &PlanDecisions, platform: &dyn Platform) -> Plan {
    let index = lib.index().unwrap();
    let tz = |u: i64| platform.utc_to_local(u);
    plan::build(&PlanInput {
        analyzed: &analysis.analyzed,
        library: &index,
        library_items_by_content: &analysis.library_items_by_content,
        near_groups: &analysis.near_groups,
        decisions,
        utc_to_local: &tz,
        now_unix: now_unix(),
        other_files: analysis.others.len() as u64,
    })
}

pub fn run(lib: &Library, flow: &Flow, mode: ImportMode, fs: &dyn FsOps) -> ImportReport {
    let cancel = acervo_core::model::Cancel::new(false);
    execute::execute(lib, &flow.plan, &flow.analysis.analyzed, mode, &flow.roots, fs, &no_progress, &cancel).unwrap()
}

/// Árbol de archivos bajo `root` con su hash, ignorando `.acervo` y la caché.
pub fn snapshot(root: &Path) -> BTreeMap<String, Hash32> {
    let mut out = BTreeMap::new();
    if root.exists() {
        walk(root, root, &mut out, false);
    }
    out
}

/// Como `snapshot`, pero además tamaño y fecha de modificación (comparación bit a bit del árbol).
pub fn full_snapshot(root: &Path) -> BTreeMap<String, (Hash32, u64, std::time::SystemTime)> {
    let mut out = BTreeMap::new();
    for (rel, h) in snapshot(root) {
        let p = root.join(&rel);
        let m = std::fs::metadata(&p).unwrap();
        out.insert(rel, (h, m.len(), m.modified().unwrap()));
    }
    out
}

fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Hash32>, _inner: bool) {
    let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap()).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().to_string();
        if name == ".acervo" {
            continue;
        }
        let p = e.path();
        if p.is_dir() {
            walk(root, &p, out, true);
        } else {
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            out.insert(rel, hash_file(&p).unwrap());
        }
    }
}

/// Árbol de todos los discos de origen (todo lo que hay en el temporal salvo la biblioteca,
/// la caché y las bibliotecas auxiliares de `reopen`).
pub fn sources_snapshot(w: &World) -> BTreeMap<String, (Hash32, u64, std::time::SystemTime)> {
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir(w.tmp.path()).unwrap() {
        let e = e.unwrap();
        let name = e.file_name().to_string_lossy().to_string();
        if name == "Biblioteca" || name == "cache" || name.starts_with("tmp-") || !e.path().is_dir() {
            continue;
        }
        for (rel, v) in full_snapshot(&e.path()) {
            out.insert(format!("{name}/{rel}"), v);
        }
    }
    out
}

/// Archivos de la biblioteca (ruta relativa → hash), sin `.acervo`.
pub fn library_files(w: &World) -> BTreeMap<String, Hash32> {
    snapshot(w.lib.root())
}

/// Índice inverso: hash → rutas relativas al temporal, de un árbol de orígenes.
pub fn by_hash(snap: &BTreeMap<String, (Hash32, u64, std::time::SystemTime)>) -> HashMap<Hash32, Vec<String>> {
    let mut out: HashMap<Hash32, Vec<String>> = HashMap::new();
    for (k, (h, _, _)) in snap {
        out.entry(*h).or_default().push(k.clone());
    }
    out
}

pub fn dt(y: i32, mo: u8, d: u8, h: u8, mi: u8, s: u8) -> DateTime {
    DateTime::new(y, mo, d, h, mi, s).unwrap()
}

/// Política de cada ajuste rápido de ADR-0016.
pub fn preset(name: &str) -> RetentionPolicy {
    use KeepRule::*;
    use VersionKind::*;
    let base = |priority: Vec<VersionKind>, raw, cj, ex, rs, max| RetentionPolicy {
        priority,
        raw,
        camera_jpeg: cj,
        export: ex,
        resized: rs,
        max_extras: max,
    };
    let std_order = vec![Raw, CameraJpeg, Export, Resized];
    match name {
        "mejor" => base(std_order, Never, Never, Never, Never, Some(0)),
        "raw_jpg" => base(std_order, Always, Always, Never, Never, None),
        "mejor_mas_1" => base(std_order, AsExtra, AsExtra, AsExtra, AsExtra, Some(1)),
        "solo_jpg" => base(vec![CameraJpeg, Export, Raw, Resized], Never, Never, Never, Never, Some(0)),
        "todas" => base(std_order, Always, Always, Always, Always, None),
        other => panic!("ajuste desconocido {other}"),
    }
}

// ------------------------------------------------------------------ escenario realista

/// Fechas del escenario.
pub fn d_a() -> DateTime {
    dt(2019, 3, 12, 18, 42, 7)
}
pub fn d_b() -> DateTime {
    dt(2020, 5, 1, 10, 0, 0)
}
pub fn d_burst() -> DateTime {
    dt(2020, 6, 1, 12, 0, 0)
}

/// Arma tres "discos" con el escenario 1 de la pista G2:
/// - la foto A cuatro veces con nombres distintos (una con nombre de WhatsApp);
/// - la toma B: RAW + JPG gemelo + exportación del RAW (Lightroom, menor resolución) +
///   exportación del JPG (Photoshop) + versión reescalada sin EXIF (WhatsApp);
/// - ráfaga de 3 fotos del mismo segundo, idénticas a la vista pero con bytes distintos;
/// - cinco `_DSC0003` de fechas distintas (B y C1-C4): C1 con su JPG gemelo, C2 con un JPG de
///   otra fecha que es otra foto;
/// - dos `00001.MTS` de tarjetas distintas;
/// - XAVC S `C0001.MP4` + `C0001M01.XML`;
/// - captura de pantalla, archivo sin fecha, compañero huérfano y Live Photo.
pub fn build_world(w: &World) -> Vec<PathBuf> {
    // A, cuatro copias idénticas.
    let a = jpeg(&Shot::camera(d_a(), 101));
    w.put("D1/DCIM/100MSDCF/IMG_0001.JPG", &a);
    w.put("D2/respaldo/fotos viejas/foto.jpg", &a);
    w.put("D3/WhatsApp/Media/IMG-20190312-WA0001.jpg", &a);
    w.put("D3/varios/copia (2).jpg", &a);

    // B y sus versiones.
    let b = Shot::camera(d_b(), 202);
    w.put("D1/DCIM/100MSDCF/_DSC0003.ARW", &arw(&b));
    w.put("D1/DCIM/100MSDCF/_DSC0003.JPG", &jpeg(&b));
    let mut exp_raw = b.clone();
    exp_raw.software = Some("Adobe Photoshop Lightroom Classic 12.0 (Windows)");
    exp_raw.width = 2048;
    exp_raw.height = 1365;
    w.put("D2/lightroom/_DSC0003-Edit.jpg", &jpeg(&exp_raw));
    let mut exp_jpg = b.clone();
    exp_jpg.software = Some("Adobe Photoshop 25.0 (Windows)");
    exp_jpg.width = 3000;
    exp_jpg.height = 2000;
    w.put("D2/lightroom/_DSC0003-Edit-2.jpg", &jpeg(&exp_jpg));
    w.put("D3/WhatsApp/Media/IMG-20200501-WA0007.jpg", &jpeg(&Shot::bare(1600, 1067, 202)));

    // Ráfaga: misma imagen, mismo segundo, misma cámara, bytes distintos.
    for (i, name) in ["_DSC0100", "_DSC0101", "_DSC0102"].iter().enumerate() {
        let mut s = Shot::camera(d_burst(), 300);
        s.variant = i as u32 + 1;
        w.put(&format!("D1/DCIM/100MSDCF/{name}.JPG"), &jpeg(&s));
    }

    // Otros cuatro _DSC0003 de fechas distintas.
    let c1 = Shot::camera(dt(2018, 1, 1, 9, 0, 0), 401);
    w.put("D2/tarjetas/C1/_DSC0003.ARW", &arw(&c1));
    w.put("D2/tarjetas/C1/_DSC0003.JPG", &jpeg(&c1));
    let c2 = Shot::camera(dt(2018, 2, 2, 9, 0, 0), 402);
    w.put("D2/tarjetas/C2/_DSC0003.ARW", &arw(&c2));
    w.put("D2/tarjetas/C2/_DSC0003.JPG", &jpeg(&Shot::camera(dt(2022, 2, 2, 9, 0, 0), 499)));
    w.put("D2/tarjetas/C3/_DSC0003.ARW", &arw(&Shot::camera(dt(2018, 3, 3, 9, 0, 0), 403)));
    w.put("D2/tarjetas/C4/_DSC0003.ARW", &arw(&Shot::camera(dt(2018, 4, 4, 9, 0, 0), 404)));

    // Dos 00001.MTS de tarjetas distintas.
    w.put("D1/PRIVATE/AVCHD/BDMV/STREAM/00001.MTS", &mts(&dt(2016, 7, 2, 10, 11, 12), 1));
    w.put("D2/tarjeta2/PRIVATE/AVCHD/BDMV/STREAM/00001.MTS", &mts(&dt(2017, 8, 3, 11, 12, 13), 2));

    // XAVC S con XML: el mvhd dice otra cosa a propósito; manda el XML.
    w.put("D1/PRIVATE/M4ROOT/CLIP/C0001.MP4", &mp4(dt(2016, 7, 2, 0, 0, 0).to_unix(), b"XAVC", 1));
    w.put("D1/PRIVATE/M4ROOT/CLIP/C0001M01.XML", &sony_xml("2016-07-02T15:00:00+01:00"));

    // Captura, sin fecha, huérfano.
    w.put("D3/Screenshots/Screenshot_20210701-100000.png", &png(&Shot::bare(1080, 2400, 600)));
    w.put("D3/varios/dibujo.png", &png(&Shot::bare(800, 600, 700)));
    w.put("D3/varios/huerfano.THM", b"thumbnail huerfano");

    // Live Photo: el MOV dura 1 s más (UTC = local + 3 h).
    let mut live = Shot::camera(dt(2022, 12, 24, 20, 0, 0), 555);
    live.make = Some("Apple");
    live.model = Some("iPhone 13");
    live.software = Some("16.1");
    live.width = 4032;
    live.height = 3024;
    w.put("D3/iphone/IMG_1234.JPG", &jpeg(&live));
    w.put("D3/iphone/IMG_1234.MOV", &mp4(dt(2022, 12, 24, 23, 0, 1).to_unix(), b"qt  ", 3));

    vec![w.disk("D1"), w.disk("D2"), w.disk("D3")]
}

mod expect;
// No todas las suites usan las expectativas del mundo compartido.
#[allow(unused_imports)]
pub use expect::*;
