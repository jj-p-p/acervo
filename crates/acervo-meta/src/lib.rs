//! Reading of photo and video metadata, without dependencies (ADR-0009).
//!
//! The format is detected by signature, never by extension. Every read is bounded: a
//! corrupt or malicious file cannot cause out-of-range reads, infinite loops
//! or excessive memory reservations (each parser limits depth, number of entries and
//! size of what it copies).
//!
//! PUBLIC CONTRACT: the types in this file are consumed by `acervo-core` and `acervo-win`.
//! Changing them requires coordinating with those tracks.

use std::fmt;
use std::io::{Read, Seek};
use std::path::Path;

/// Civil (wall-clock) date and time, without a time zone.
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
    /// Constructs with range validation (month 1-12, day according to month and leap year, 0-23, 0-59, 0-59).
    pub fn new(year: i32, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Option<Self> {
        if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        if day == 0 || day > days_in_month(year, month) {
            return None;
        }
        Some(Self { year, month, day, hour, minute, second })
    }

    /// Seconds since 1970-01-01 00:00:00 treating the date as UTC (pure civil arithmetic).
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

/// Days since 1970-01-01 (Howard Hinnant's algorithm).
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

/// What the time of a [`Timestamp`] represents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeBasis {
    /// Camera local wall-clock time (EXIF, MDPM, IDIT, Sony XML, Apple creationdate).
    Local,
    /// UTC (QuickTime/MP4 `mvhd`). It must be converted to local time for naming.
    Utc,
}

/// Where the date came from inside the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeOrigin {
    ExifOriginal,
    ExifDigitized,
    /// IFD0 `DateTime`: modification date according to the software; never used for naming.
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
    /// Offset from UTC in minutes, if the file declares it (`OffsetTimeOriginal`,
    /// Sony XML zone, `creationdate` suffix, MDPM zone).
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
    /// RAW without a metadata parser (CRW, X3F, MRW...): recognized by extension.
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
    /// MPEG-2 TS / AVCHD: MTS, M2TS (188- or 192-byte packets).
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
    /// Exposure time as a fraction (numerator, denominator).
    pub exposure_time: Option<(u32, u32)>,
    pub f_number: Option<f32>,
    pub focal_mm: Option<f32>,
}

/// Embedded JPEG (preview of a RAW), by absolute position in the file.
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
    /// Capture date: `DateTimeOriginal` or the video container's.
    pub capture: Option<Timestamp>,
    /// `CreateDate`/`DateTimeDigitized`.
    pub digitized: Option<Timestamp>,
    /// IFD0 `DateTime` (modification according to the software).
    pub modified: Option<Timestamp>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub lens: Option<String>,
    pub software: Option<String>,
    /// Dimensions of the main media (not the thumbnail), without applying the orientation.
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// EXIF orientation 1-8.
    pub orientation: Option<u16>,
    pub gps: Option<Gps>,
    pub duration_ms: Option<u64>,
    pub exposure: Exposure,
    /// Embedded JPEG previews, from largest to smallest in bytes.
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
    /// The signature does not match any known format.
    UnknownFormat,
    /// Invalid or truncated structure; the text explains where.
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

/// Detects the format by the first bytes (at least 64 if the file has them). The
/// extension (without dot, any case) only breaks ties the signature does not distinguish
/// (TIFF-based RAW versus TIFF, MOV versus MP4 does not matter) or formats without a reliable
/// signature (`Raw(Other)` by extension: crw, x3f, mrw).
pub fn detect_format(header: &[u8], ext: &str) -> Format {
    detect::detect_format(header, ext)
}

/// Reads the file's metadata.
pub fn read_meta(path: &Path) -> Result<MediaMeta, MetaError> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let file = std::fs::File::open(path)?;
    read_meta_from(std::io::BufReader::new(file), ext)
}

/// Same as [`read_meta`] over any reader with positioning.
pub fn read_meta_from<R: Read + Seek>(reader: R, ext: &str) -> Result<MediaMeta, MetaError> {
    dispatch::read(reader, ext)
}

/// Reads `CreationDate value="…"` from a Sony XAVC S companion XML (`C0001M01.XML`).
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
