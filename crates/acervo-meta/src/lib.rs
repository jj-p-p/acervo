//! Lectura de metadatos de fotos y videos, sin dependencias (ADR-0009).
//!
//! El formato se detecta por firma, nunca por extensión. Toda lectura está acotada: un
//! archivo corrupto o malicioso no puede provocar lecturas fuera de rango, bucles infinitos
//! ni reservas de memoria desmedidas (cada parser limita profundidad, cantidad de entradas y
//! tamaño de lo que copia).
//!
//! CONTRATO PÚBLICO: los tipos de este archivo los consumen `acervo-core` y `acervo-win`.
//! Cambiarlos exige coordinar con esas pistas.

use std::fmt;
use std::io::{Read, Seek};
use std::path::Path;

/// Fecha y hora civil (de pared), sin zona horaria.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DateTime {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl DateTime {
    /// Construye validando rangos (mes 1-12, día según el mes y año bisiesto, 0-23, 0-59, 0-59).
    pub fn new(year: i32, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Option<Self> {
        if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        if day == 0 || day > days_in_month(year, month) {
            return None;
        }
        Some(Self { year, month, day, hour, minute, second })
    }

    /// Segundos desde 1970-01-01 00:00:00 tratando la fecha como UTC (aritmética civil pura).
    pub fn to_unix(&self) -> i64 {
        days_from_civil(self.year, self.month, self.day) * 86_400
            + self.hour as i64 * 3600
            + self.minute as i64 * 60
            + self.second as i64
    }

    /// Inversa de [`DateTime::to_unix`].
    pub fn from_unix(secs: i64) -> Self {
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400);
        let (year, month, day) = civil_from_days(days);
        Self {
            year,
            month,
            day,
            hour: (rem / 3600) as u8,
            minute: (rem % 3600 / 60) as u8,
            second: (rem % 60) as u8,
        }
    }
}

impl fmt::Display for DateTime {
    /// `AAAA-MM-DD hh:mm:ss`
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

pub fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

pub fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Días desde 1970-01-01 (algoritmo de Howard Hinnant).
pub fn days_from_civil(y: i32, m: u8, d: u8) -> i64 {
    let y = if m <= 2 { y as i64 - 1 } else { y as i64 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn civil_from_days(z: i64) -> (i32, u8, u8) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    ((if m <= 2 { y + 1 } else { y }) as i32, m, d)
}

/// Qué representa la hora de un [`Timestamp`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeBasis {
    /// Hora de pared local de la cámara (EXIF, MDPM, IDIT, XML de Sony, creationdate de Apple).
    Local,
    /// UTC (QuickTime/MP4 `mvhd`). Hay que convertirla a hora local para nombrar.
    Utc,
}

/// De dónde salió la fecha dentro del archivo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeOrigin {
    ExifOriginal,
    ExifDigitized,
    /// `DateTime` de IFD0: fecha de modificación según el software; nunca se usa para nombrar.
    ExifModified,
    QuickTimeMvhd,
    AppleCreationDate,
    AvchdMdpm,
    AviIdit,
    SonyXml,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timestamp {
    pub dt: DateTime,
    pub basis: TimeBasis,
    /// Desfase respecto de UTC en minutos, si el archivo lo declara (`OffsetTimeOriginal`,
    /// zona del XML de Sony, sufijo de `creationdate`, zona del MDPM).
    pub offset_minutes: Option<i16>,
    /// Milisegundos (`SubSecTimeOriginal`), si existen.
    pub subsec_ms: Option<u16>,
    pub origin: TimeOrigin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RawKind {
    /// Cualquier RAW basado en TIFF: ARW, SR2, SRF, CR2, NEF, NRW, DNG, PEF, SRW, 3FR, IIQ, ERF,
    /// KDC, DCR, MOS, RWL, ORF (firma `IIRO`/`IIRS`), RW2 (firma `IIU\0`).
    TiffBased,
    Cr3,
    Raf,
    /// RAW sin parser de metadatos (CRW, X3F, MRW…): reconocido por extensión.
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Jpeg,
    Png,
    Gif,
    Bmp,
    Tiff,
    Webp,
    Heif,
    Avif,
    Jxl,
    Raw(RawKind),
    /// ISO-BMFF de video: MP4, MOV, M4V, 3GP, 3G2.
    Mp4,
    /// MPEG-2 TS / AVCHD: MTS, M2TS (paquetes de 188 o 192 bytes).
    Mts,
    Avi,
    Mkv,
    Wmv,
    Mpeg,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaKind {
    Image,
    Raw,
    Video,
}

impl Format {
    pub fn kind(&self) -> Option<MediaKind> {
        match self {
            Format::Jpeg
            | Format::Png
            | Format::Gif
            | Format::Bmp
            | Format::Tiff
            | Format::Webp
            | Format::Heif
            | Format::Avif
            | Format::Jxl => Some(MediaKind::Image),
            Format::Raw(_) => Some(MediaKind::Raw),
            Format::Mp4 | Format::Mts | Format::Avi | Format::Mkv | Format::Wmv | Format::Mpeg => {
                Some(MediaKind::Video)
            }
            Format::Unknown => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gps {
    pub lat: f64,
    pub lon: f64,
    pub alt: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Exposure {
    pub iso: Option<u32>,
    /// Tiempo de exposición como fracción (numerador, denominador).
    pub exposure_time: Option<(u32, u32)>,
    pub f_number: Option<f32>,
    pub focal_mm: Option<f32>,
}

/// JPEG incrustado (vista previa de un RAW), por posición absoluta en el archivo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preview {
    pub offset: u64,
    pub len: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MediaMeta {
    pub format: Format,
    /// Fecha de captura: `DateTimeOriginal` o la del contenedor de video.
    pub capture: Option<Timestamp>,
    /// `CreateDate`/`DateTimeDigitized`.
    pub digitized: Option<Timestamp>,
    /// `DateTime` de IFD0 (modificación según el software).
    pub modified: Option<Timestamp>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub lens: Option<String>,
    pub software: Option<String>,
    /// Dimensiones del medio principal (no de la miniatura), sin aplicar la orientación.
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Orientación EXIF 1-8.
    pub orientation: Option<u16>,
    pub gps: Option<Gps>,
    pub duration_ms: Option<u64>,
    pub exposure: Exposure,
    /// Vistas previas JPEG incrustadas, de mayor a menor tamaño en bytes.
    pub previews: Vec<Preview>,
    /// `UserComment` EXIF ya decodificado (iOS escribe "Screenshot").
    pub user_comment: Option<String>,
}

impl MediaMeta {
    pub fn empty(format: Format) -> Self {
        Self {
            format,
            capture: None,
            digitized: None,
            modified: None,
            make: None,
            model: None,
            serial: None,
            lens: None,
            software: None,
            width: None,
            height: None,
            orientation: None,
            gps: None,
            duration_ms: None,
            exposure: Exposure::default(),
            previews: Vec::new(),
            user_comment: None,
        }
    }
}

#[derive(Debug)]
pub enum MetaError {
    Io(std::io::Error),
    /// La firma no corresponde a ningún formato conocido.
    UnknownFormat,
    /// Estructura inválida o truncada; el texto explica dónde.
    Corrupt(String),
}

impl fmt::Display for MetaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MetaError::Io(e) => write!(f, "error de lectura: {e}"),
            MetaError::UnknownFormat => write!(f, "formato desconocido"),
            MetaError::Corrupt(s) => write!(f, "estructura inválida: {s}"),
        }
    }
}

impl std::error::Error for MetaError {}

impl From<std::io::Error> for MetaError {
    fn from(e: std::io::Error) -> Self {
        MetaError::Io(e)
    }
}

/// Detecta el formato por los primeros bytes (al menos 64 si el archivo los tiene). La
/// extensión (sin punto, cualquier caja) solo desempata casos que la firma no distingue
/// (RAW basados en TIFF frente a TIFF, MOV frente a MP4 no importa) o formatos sin firma
/// fiable (`Raw(Other)` por extensión: crw, x3f, mrw).
pub fn detect_format(header: &[u8], ext: &str) -> Format {
    detect::detect_format(header, ext)
}

/// Lee los metadatos del archivo.
pub fn read_meta(path: &Path) -> Result<MediaMeta, MetaError> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let file = std::fs::File::open(path)?;
    read_meta_from(std::io::BufReader::new(file), ext)
}

/// Igual que [`read_meta`] sobre cualquier lector con posicionamiento.
pub fn read_meta_from<R: Read + Seek>(reader: R, ext: &str) -> Result<MediaMeta, MetaError> {
    dispatch::read(reader, ext)
}

/// Lee `CreationDate value="…"` de un XML compañero de Sony XAVC S (`C0001M01.XML`).
pub fn read_sony_xml(path: &Path) -> Option<Timestamp> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() > 4 * 1024 * 1024 {
        return None;
    }
    sony_xml::parse(&bytes)
}

mod avi;
mod bmff;
mod dates;
mod detect;
mod dispatch;
mod jpeg;
mod mts;
mod raf;
mod reader;
mod simple;
mod sony_xml;
mod tiff;

#[cfg(test)]
mod fuzz;
