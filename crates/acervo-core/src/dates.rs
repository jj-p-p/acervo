//! Resolution of the capture date (ADR-0006).

use acervo_meta::{TimeBasis, TimeOrigin, Timestamp};

use crate::model::{Analyzed, DateResolution, DateSource, DateTime, ResolvedDate};

/// Date (and time if there is one) deduced from a file name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NameDate {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    /// Hour, minute and second, if the name includes them.
    pub time: Option<(u8, u8, u8)>,
}

impl NameDate {
    pub fn datetime(&self) -> Option<DateTime> {
        let (h, mi, s) = self.time?;
        DateTime::new(self.year, self.month, self.day, h, mi, s)
    }

    /// The date at 00:00:00, for a name that carries only the day.
    pub fn midnight(&self) -> Option<DateTime> {
        DateTime::new(self.year, self.month, self.day, 0, 0, 0)
    }

    /// Full date and its source: with time if the name carries it, otherwise at 00:00:00.
    pub fn resolved(&self) -> Option<(DateTime, DateSource)> {
        match self.time {
            Some(_) => self.datetime().map(|d| (d, DateSource::FileName)),
            None => self.midnight().map(|d| (d, DateSource::FileNameDateOnly)),
        }
    }

    fn same_day(&self, dt: &DateTime) -> bool {
        self.year == dt.year && self.month == dt.month && self.day == dt.day
    }
}

/// Years accepted when reading a name (avoids false positives such as `DSC12345678`); the
/// final validation against the clock is done by [`resolve`].
const NAME_MIN_YEAR: i32 = 1970;
const NAME_MAX_YEAR: i32 = 2100;

fn digits_at(b: &[u8], i: usize, n: usize) -> Option<u32> {
    if i + n > b.len() {
        return None;
    }
    let mut v = 0u32;
    for &c in &b[i..i + n] {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v * 10 + (c - b'0') as u32;
    }
    Some(v)
}

fn is_digit(b: &[u8], i: usize) -> bool {
    i < b.len() && b[i].is_ascii_digit()
}

fn valid_date(y: u32, m: u32, d: u32) -> bool {
    (NAME_MIN_YEAR as u32..=NAME_MAX_YEAR as u32).contains(&y)
        && DateTime::new(y as i32, m as u8, d as u8, 0, 0, 0).is_some()
}

/// Tries to read a date starting at `i` (with `i` on a digit boundary). Returns the
/// date and the next position.
fn date_at(b: &[u8], i: usize) -> Option<((u32, u32, u32), usize)> {
    // YYYYMMDD
    if let (Some(y), Some(m), Some(d)) = (digits_at(b, i, 4), digits_at(b, i + 4, 2), digits_at(b, i + 6, 2)) {
        // It must end the 8-digit block or continue with the time attached (14 or more digits).
        let run_end = (i..b.len()).find(|&k| !b[k].is_ascii_digit()).unwrap_or(b.len());
        let run = run_end - i;
        if (run == 8 || run >= 14) && valid_date(y, m, d) {
            return Some(((y, m, d), i + 8));
        }
    }
    // YYYY-MM-DD (separator - _ .)
    let y = digits_at(b, i, 4)?;
    if is_digit(b, i + 4) {
        return None;
    }
    let sep = *b.get(i + 4)?;
    if !matches!(sep, b'-' | b'_' | b'.') || b.get(i + 7) != Some(&sep) {
        return None;
    }
    let m = digits_at(b, i + 5, 2)?;
    let d = digits_at(b, i + 8, 2)?;
    if is_digit(b, i + 10) || !valid_date(y, m, d) {
        return None;
    }
    Some(((y, m, d), i + 10))
}

/// Tries to read a time starting at `i`.
fn time_at(b: &[u8], i: usize) -> Option<(u8, u8, u8)> {
    // hhmmss (may continue with milliseconds: PXL_20210101_123456789)
    if let (Some(h), Some(m), Some(s)) = (digits_at(b, i, 2), digits_at(b, i + 2, 2), digits_at(b, i + 4, 2)) {
        if h < 24 && m < 60 && s < 60 {
            return Some((h as u8, m as u8, s as u8));
        }
        return None;
    }
    // h.mm.ss / hh-mm-ss / hh:mm:ss, with optional AM/PM (macOS: "at 6.42.07 PM")
    let (h, j) = if let Some(h) = digits_at(b, i, 2) {
        (h, i + 2)
    } else {
        (digits_at(b, i, 1)?, i + 1)
    };
    let sep = *b.get(j)?;
    if !matches!(sep, b'.' | b'-' | b':' | b'_') || b.get(j + 3) != Some(&sep) {
        return None;
    }
    let m = digits_at(b, j + 1, 2)?;
    let s = digits_at(b, j + 4, 2)?;
    if is_digit(b, j + 6) {
        return None;
    }
    let mut h = h;
    let rest = &b[j + 6..];
    let rest_lower: Vec<u8> = rest.iter().take(4).map(|c| c.to_ascii_lowercase()).collect();
    let ampm = if rest_lower.starts_with(b" pm") || rest_lower.starts_with(b"pm") {
        Some(true)
    } else if rest_lower.starts_with(b" am") || rest_lower.starts_with(b"am") {
        Some(false)
    } else {
        None
    };
    if let Some(pm) = ampm {
        if !(1..=12).contains(&h) {
            return None;
        }
        h = match (pm, h) {
            (false, 12) => 0,
            (true, 12) => 12,
            (true, h) => h + 12,
            (false, h) => h,
        };
    }
    if h < 24 && m < 60 && s < 60 {
        Some((h as u8, m as u8, s as u8))
    } else {
        None
    }
}

/// Reads the date (and time) of a file name, with or without extension. Recognizes, among
/// others: `IMG_20190312_184207`, `PXL_20210101_123456789`, `20190312_184207`,
/// `VID-20190312-WA0001`, `IMG-20190312-WA0001` (date only), `Screenshot_2019-03-12-18-42-07`,
/// `WhatsApp Image 2019-03-12 at 18.42.07`, `Screen Shot 2019-03-12 at 6.42.07 PM`,
/// `Captura de pantalla 2021-07-01 100000`. Returns the first valid date; if it has a valid
/// time right after, it includes it.
pub fn from_filename(name: &str) -> Option<NameDate> {
    let b = name.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let at_boundary = b[i].is_ascii_digit() && (i == 0 || !b[i - 1].is_ascii_digit());
        if at_boundary {
            if let Some(((y, m, d), end)) = date_at(b, i) {
                let time = time_after(b, end);
                return Some(NameDate { year: y as i32, month: m as u8, day: d as u8, time });
            }
        }
        i += 1;
    }
    None
}

/// Looks for the time right after the date, skipping a short separator (`_`, `-`, ` `, `T`,
/// ` at `, ` a las `).
fn time_after(b: &[u8], end: usize) -> Option<(u8, u8, u8)> {
    if is_digit(b, end) {
        // Time attached to the date: YYYYMMDDhhmmss.
        return time_at(b, end);
    }
    let lower: Vec<u8> = b[end..].iter().map(|c| c.to_ascii_lowercase()).collect();
    for prefix in [&b" at "[..], b" a las ", b"_", b"-", b" ", b"t", b"."] {
        if lower.starts_with(prefix) {
            let j = end + prefix.len();
            if is_digit(b, j) {
                return time_at(b, j);
            }
        }
    }
    None
}

/// Wall-clock time of a `Timestamp`: local as is, UTC converted with the rules of the
/// time zone.
fn wall_time(ts: &Timestamp, utc_to_local: &dyn Fn(i64) -> DateTime) -> DateTime {
    match ts.basis {
        TimeBasis::Local => ts.dt,
        TimeBasis::Utc => utc_to_local(ts.dt.to_unix()),
    }
}

/// Plausible date: from 1970 and not later than the system clock plus one day.
pub fn plausible(dt: &DateTime, now_unix: i64) -> bool {
    let t = dt.to_unix();
    t >= 0 && t <= now_unix + 86_400
}

/// Resolves a content's date from all its identical copies (ADR-0006). The
/// copies have the same bytes, so the metadata matches; what varies between
/// copies is the name, the modification date and the companion XML. At each priority
/// level, if several copies provide a date, the oldest wins.
pub fn resolve(copies: &[&Analyzed], utc_to_local: &dyn Fn(i64) -> DateTime, now_unix: i64) -> DateResolution {
    let pick = |source: DateSource, candidates: Vec<DateTime>| -> Option<ResolvedDate> {
        candidates.into_iter().filter(|d| plausible(d, now_unix)).min().map(|dt| ResolvedDate { dt, source })
    };

    let exif = |origin: TimeOrigin, which: fn(&acervo_meta::MediaMeta) -> Option<Timestamp>| -> Vec<DateTime> {
        copies
            .iter()
            .filter_map(|a| a.meta.as_ref().and_then(which))
            .filter(|ts| ts.origin == origin)
            .map(|ts| wall_time(&ts, utc_to_local))
            .collect()
    };

    // 1. EXIF DateTimeOriginal, then CreateDate.
    if let Some(d) = pick(DateSource::Exif, exif(TimeOrigin::ExifOriginal, |m| m.capture)) {
        return found(d);
    }
    let digitized: Vec<DateTime> = exif(TimeOrigin::ExifDigitized, |m| m.digitized)
        .into_iter()
        .chain(exif(TimeOrigin::ExifDigitized, |m| m.capture))
        .collect();
    if let Some(d) = pick(DateSource::ExifDigitized, digitized) {
        return found(d);
    }

    // 2. Sony XML, then the video container (MDPM, Apple, AVI, mvhd).
    let sony: Vec<DateTime> = copies.iter().filter_map(|a| a.sidecar_time).map(|ts| wall_time(&ts, utc_to_local)).collect();
    if let Some(d) = pick(DateSource::SonyXml, sony) {
        return found(d);
    }
    let video_rank = |o: TimeOrigin| match o {
        TimeOrigin::SonyXml => Some(0),
        TimeOrigin::AvchdMdpm => Some(1),
        TimeOrigin::AppleCreationDate => Some(2),
        TimeOrigin::AviIdit => Some(3),
        TimeOrigin::QuickTimeMvhd => Some(4),
        _ => None,
    };
    for rank in 0..=4 {
        let c: Vec<DateTime> = copies
            .iter()
            .filter_map(|a| a.meta.as_ref().and_then(|m| m.capture))
            .filter(|ts| video_rank(ts.origin) == Some(rank))
            .map(|ts| wall_time(&ts, utc_to_local))
            .collect();
        if let Some(d) = pick(DateSource::Video, c) {
            return found(d);
        }
    }

    // 3. Name with date and time.
    let names: Vec<NameDate> = copies.iter().filter_map(|a| file_name(a).and_then(from_filename)).collect();
    if let Some(d) = pick(DateSource::FileName, names.iter().filter_map(NameDate::datetime).collect()) {
        return found(d);
    }

    // 4. Name with date only + modification time of the same day.
    let mtimes: Vec<DateTime> = copies.iter().filter_map(|a| a.file.mtime).map(utc_to_local).collect();
    let combined: Vec<DateTime> = names
        .iter()
        .filter(|n| n.time.is_none())
        .flat_map(|n| mtimes.iter().filter(move |m| n.same_day(m)).copied())
        .collect();
    if let Some(d) = pick(DateSource::FileNameAndMtime, combined) {
        return found(d);
    }

    // 5. Name with date only and no modification on the same day: the day at 00:00:00.
    // Backup copies almost never keep the original modification, and the day in the
    // name (e.g. `IMG-20201120-WA0015`) is better data than leaving it without a date.
    let date_only: Vec<DateTime> = names.iter().filter(|n| n.time.is_none()).filter_map(NameDate::midnight).collect();
    if let Some(d) = pick(DateSource::FileNameDateOnly, date_only) {
        return found(d);
    }

    // 6. Modification date only: a suggestion, not a date.
    DateResolution { date: None, suggestion: mtimes.into_iter().filter(|d| plausible(d, now_unix)).min() }
}

fn found(d: ResolvedDate) -> DateResolution {
    DateResolution { date: Some(d), suggestion: None }
}

fn file_name(a: &Analyzed) -> Option<&str> {
    a.file.path.file_name().and_then(|n| n.to_str())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model::{Hash32, MediaMeta, SourceFile};
    use acervo_meta::Format;
    use std::path::PathBuf;

    pub fn dt(y: i32, mo: u8, d: u8, h: u8, mi: u8, s: u8) -> DateTime {
        DateTime::new(y, mo, d, h, mi, s).unwrap()
    }

    pub fn ts(d: DateTime, origin: TimeOrigin, basis: TimeBasis) -> Timestamp {
        Timestamp { dt: d, basis, offset_minutes: None, subsec_ms: None, origin }
    }

    fn nd(y: i32, m: u8, d: u8, t: Option<(u8, u8, u8)>) -> Option<NameDate> {
        Some(NameDate { year: y, month: m, day: d, time: t })
    }

    #[test]
    fn filename_patterns() {
        let cases: &[(&str, Option<NameDate>)] = &[
            ("IMG_20190312_184207.jpg", nd(2019, 3, 12, Some((18, 42, 7)))),
            ("PXL_20210101_123456789.jpg", nd(2021, 1, 1, Some((12, 34, 56)))),
            ("20190312_184207.mp4", nd(2019, 3, 12, Some((18, 42, 7)))),
            ("20190312184207.jpg", nd(2019, 3, 12, Some((18, 42, 7)))),
            ("VID_20190312_184207.mp4", nd(2019, 3, 12, Some((18, 42, 7)))),
            ("IMG-20190312-WA0001.jpg", nd(2019, 3, 12, None)),
            ("VID-20190312-WA0001.mp4", nd(2019, 3, 12, None)),
            ("Screenshot_2019-03-12-18-42-07.png", nd(2019, 3, 12, Some((18, 42, 7)))),
            ("Screenshot_20190312-184207.png", nd(2019, 3, 12, Some((18, 42, 7)))),
            ("WhatsApp Image 2019-03-12 at 18.42.07.jpeg", nd(2019, 3, 12, Some((18, 42, 7)))),
            ("Screen Shot 2019-03-12 at 6.42.07 PM.png", nd(2019, 3, 12, Some((18, 42, 7)))),
            ("Screen Shot 2019-03-12 at 12.05.00 AM.png", nd(2019, 3, 12, Some((0, 5, 0)))),
            ("Captura de pantalla 2021-07-01 100000.png", nd(2021, 7, 1, Some((10, 0, 0)))),
            ("2020_02_29.jpg", nd(2020, 2, 29, None)),
            ("DSC01234.JPG", None),
            ("00001.MTS", None),
            ("IMG_1234.HEIC", None),
            ("2019-02-29.jpg", None),
            ("20191332_120000.jpg", None),
            ("123456789012.jpg", None),
            // A 12-digit number is ambiguous even if it starts with a valid date.
            ("IMG_201903121234.jpg", None),
            ("foto 19990101.jpg", nd(1999, 1, 1, None)),
            ("IMG_20190312_256199.jpg", nd(2019, 3, 12, None)),
        ];
        for (name, want) in cases {
            assert_eq!(from_filename(name), *want, "{name}");
        }
    }

    pub fn analyzed(path: &str, meta: Option<MediaMeta>, mtime: Option<i64>) -> Analyzed {
        let p = PathBuf::from(path);
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        Analyzed {
            file: SourceFile { path: p, size: 10, mtime, class: crate::scan::classify(&ext), ext },
            hash: Hash32([0; 32]),
            meta,
            meta_error: None,
            sidecar_time: None,
            dhash: None,
            thumb_dims: None,
            content_id: 0,
        }
    }

    const NOW: i64 = 1_800_000_000; // 2027-01-15
    fn utc_minus3(u: i64) -> DateTime {
        DateTime::from_unix(u - 3 * 3600)
    }

    fn meta_with(capture: Option<Timestamp>, digitized: Option<Timestamp>) -> MediaMeta {
        let mut m = MediaMeta::empty(Format::Jpeg);
        m.capture = capture;
        m.digitized = digitized;
        m
    }

    #[test]
    fn exif_original_wins_over_everything() {
        let m = meta_with(
            Some(ts(dt(2019, 3, 12, 18, 42, 7), TimeOrigin::ExifOriginal, TimeBasis::Local)),
            Some(ts(dt(2019, 3, 12, 18, 43, 0), TimeOrigin::ExifDigitized, TimeBasis::Local)),
        );
        let a = analyzed("C:/x/IMG_20200101_000000.jpg", Some(m), Some(NOW - 10));
        let r = resolve(&[&a], &utc_minus3, NOW);
        assert_eq!(r.date, Some(ResolvedDate { dt: dt(2019, 3, 12, 18, 42, 7), source: DateSource::Exif }));
    }

    #[test]
    fn digitized_when_original_missing_or_invalid() {
        let m = meta_with(
            Some(ts(dt(2040, 1, 1, 0, 0, 0), TimeOrigin::ExifOriginal, TimeBasis::Local)),
            Some(ts(dt(2019, 3, 12, 18, 43, 0), TimeOrigin::ExifDigitized, TimeBasis::Local)),
        );
        let a = analyzed("C:/x/a.jpg", Some(m), None);
        let r = resolve(&[&a], &utc_minus3, NOW);
        assert_eq!(r.date.unwrap().source, DateSource::ExifDigitized);
        assert_eq!(r.date.unwrap().dt, dt(2019, 3, 12, 18, 43, 0));
    }

    #[test]
    fn modified_time_is_never_used_for_naming() {
        let m = meta_with(Some(ts(dt(2019, 3, 12, 18, 42, 7), TimeOrigin::ExifModified, TimeBasis::Local)), None);
        let a = analyzed("C:/x/a.jpg", Some(m), Some(1_552_000_000));
        let r = resolve(&[&a], &utc_minus3, NOW);
        assert_eq!(r.date, None);
        assert_eq!(r.suggestion, Some(utc_minus3(1_552_000_000)));
    }

    #[test]
    fn sony_xml_beats_mvhd_and_mvhd_is_converted_from_utc() {
        let mut m = MediaMeta::empty(Format::Mp4);
        m.capture = Some(ts(dt(2019, 3, 12, 21, 42, 7), TimeOrigin::QuickTimeMvhd, TimeBasis::Utc));
        let mut a = analyzed("C:/x/C0001.MP4", Some(m.clone()), None);
        let r = resolve(&[&a], &utc_minus3, NOW);
        assert_eq!(r.date, Some(ResolvedDate { dt: dt(2019, 3, 12, 18, 42, 7), source: DateSource::Video }));
        a.sidecar_time = Some(Timestamp {
            offset_minutes: Some(-180),
            ..ts(dt(2019, 3, 12, 18, 40, 0), TimeOrigin::SonyXml, TimeBasis::Local)
        });
        let r = resolve(&[&a], &utc_minus3, NOW);
        assert_eq!(r.date, Some(ResolvedDate { dt: dt(2019, 3, 12, 18, 40, 0), source: DateSource::SonyXml }));
    }

    #[test]
    fn mdpm_beats_mvhd_and_zero_year_is_rejected() {
        let mut m = MediaMeta::empty(Format::Mts);
        m.capture = Some(ts(dt(2016, 5, 1, 10, 0, 0), TimeOrigin::AvchdMdpm, TimeBasis::Local));
        let a = analyzed("D:/AVCHD/00001.MTS", Some(m), None);
        let r = resolve(&[&a], &utc_minus3, NOW);
        assert_eq!(r.date, Some(ResolvedDate { dt: dt(2016, 5, 1, 10, 0, 0), source: DateSource::Video }));

        let mut m = MediaMeta::empty(Format::Mp4);
        m.capture = Some(ts(dt(1904, 1, 1, 0, 0, 0), TimeOrigin::QuickTimeMvhd, TimeBasis::Utc));
        let a = analyzed("D:/x/clip.mp4", Some(m), None);
        assert_eq!(resolve(&[&a], &|u| DateTime::from_unix(u), NOW).date, None);
    }

    #[test]
    fn filename_time_then_date_plus_same_day_mtime() {
        let a = analyzed("C:/w/IMG-20190312-WA0001.jpg", None, None);
        let b = analyzed("C:/x/foto.jpg", None, Some(dt(2019, 3, 12, 21, 30, 0).to_unix()));
        // The date comes from one copy's name and the time from another's modification.
        let r = resolve(&[&b, &a], &utc_minus3, NOW);
        assert_eq!(r.date, Some(ResolvedDate { dt: dt(2019, 3, 12, 18, 30, 0), source: DateSource::FileNameAndMtime }));
        // Another day: the modification gives no time; the name's day at 00:00:00 remains.
        let c = analyzed("C:/x/foto.jpg", None, Some(dt(2019, 4, 1, 12, 0, 0).to_unix()));
        let r = resolve(&[&c, &a], &utc_minus3, NOW);
        assert_eq!(r.date, Some(ResolvedDate { dt: dt(2019, 3, 12, 0, 0, 0), source: DateSource::FileNameDateOnly }));
        assert_eq!(r.suggestion, None);
        // With a time in the name of any copy, the name wins.
        let d = analyzed("C:/y/IMG_20190312_184207.jpg", None, None);
        let r = resolve(&[&c, &a, &d], &utc_minus3, NOW);
        assert_eq!(r.date, Some(ResolvedDate { dt: dt(2019, 3, 12, 18, 42, 7), source: DateSource::FileName }));
    }

    #[test]
    fn whatsapp_date_only_without_same_day_mtime_is_dated_at_midnight() {
        // Real case: backup copy with the modification of another day.
        let a = analyzed("D:/respaldo/IMG-20201120-WA0015.jpg", None, Some(dt(2023, 5, 2, 10, 0, 0).to_unix()));
        let r = resolve(&[&a], &utc_minus3, NOW);
        assert_eq!(r.date, Some(ResolvedDate { dt: dt(2020, 11, 20, 0, 0, 0), source: DateSource::FileNameDateOnly }));
        assert_eq!(r.suggestion, None);
        // Without a modification date it is not needed either.
        let v = analyzed("D:/respaldo/VID-20220607-WA0058.mp4", None, None);
        let r = resolve(&[&v], &utc_minus3, NOW);
        assert_eq!(r.date, Some(ResolvedDate { dt: dt(2022, 6, 7, 0, 0, 0), source: DateSource::FileNameDateOnly }));
    }

    #[test]
    fn same_day_mtime_keeps_priority_over_date_only() {
        // A copy with the modification of the same day gives the time (level 4) even if another copy
        // has only the day (level 5) and the level-5 one is older.
        let a = analyzed("D:/respaldo/IMG-20201120-WA0015.jpg", None, Some(dt(2024, 1, 1, 0, 0, 0).to_unix()));
        let b = analyzed("C:/tel/IMG-20201120-WA0015.jpg", None, Some(dt(2020, 11, 20, 23, 15, 0).to_unix()));
        let r = resolve(&[&a, &b], &utc_minus3, NOW);
        assert_eq!(r.date, Some(ResolvedDate { dt: dt(2020, 11, 20, 20, 15, 0), source: DateSource::FileNameAndMtime }));
    }

    #[test]
    fn date_only_takes_the_oldest_plausible_copy() {
        let a = analyzed("C:/a/IMG-20201120-WA0015.jpg", None, None);
        let b = analyzed("C:/b/IMG-20191005-WA0001.jpg", None, None);
        let c = analyzed("C:/c/IMG-20990101-WA0001.jpg", None, None);
        let r = resolve(&[&a, &c, &b], &utc_minus3, NOW);
        assert_eq!(r.date, Some(ResolvedDate { dt: dt(2019, 10, 5, 0, 0, 0), source: DateSource::FileNameDateOnly }));
    }

    #[test]
    fn impossible_or_future_names_stay_undated() {
        // Real cases from the library: a future year and an impossible year.
        for name in ["C:/v/VID_20310707_131217_644.mp4", "C:/v/VID_90840331_120000_644.mp4", "C:/v/IMG-20310707-WA0001.jpg"] {
            let a = analyzed(name, None, Some(dt(2022, 3, 1, 12, 0, 0).to_unix()));
            let r = resolve(&[&a], &utc_minus3, NOW);
            assert_eq!(r.date, None, "{name}");
            assert_eq!(r.suggestion, Some(dt(2022, 3, 1, 9, 0, 0)), "{name}");
        }
    }

    #[test]
    fn name_date_resolved_gives_time_or_midnight() {
        let full = from_filename("IMG_20190312_184207.jpg").unwrap();
        assert_eq!(full.resolved(), Some((dt(2019, 3, 12, 18, 42, 7), DateSource::FileName)));
        let day = from_filename("IMG-20201120-WA0015.jpg").unwrap();
        assert_eq!(day.resolved(), Some((dt(2020, 11, 20, 0, 0, 0), DateSource::FileNameDateOnly)));
    }

    #[test]
    fn earliest_wins_within_a_level_and_future_is_rejected() {
        let a = analyzed("C:/a/IMG_20190312_184207.jpg", None, None);
        let b = analyzed("C:/b/IMG_20180101_000000.jpg", None, None);
        let c = analyzed("C:/c/IMG_20990101_000000.jpg", None, None);
        let r = resolve(&[&a, &c, &b], &utc_minus3, NOW);
        assert_eq!(r.date.unwrap().dt, dt(2018, 1, 1, 0, 0, 0));
        let r = resolve(&[&c], &utc_minus3, NOW);
        assert_eq!(r.date, None);
    }

    #[test]
    fn suggestion_is_earliest_mtime() {
        let a = analyzed("C:/a/x.jpg", None, Some(2_000_000));
        let b = analyzed("C:/b/y.jpg", None, Some(1_000_000));
        let r = resolve(&[&a, &b], &|u| DateTime::from_unix(u), NOW);
        assert_eq!(r.suggestion, Some(DateTime::from_unix(1_000_000)));
    }

    #[test]
    fn plausibility_bounds() {
        assert!(!plausible(&dt(1969, 12, 31, 23, 59, 59), NOW));
        assert!(plausible(&dt(1970, 1, 1, 0, 0, 0), NOW));
        assert!(plausible(&DateTime::from_unix(NOW + 86_400), NOW));
        assert!(!plausible(&DateTime::from_unix(NOW + 86_401), NOW));
    }
}
