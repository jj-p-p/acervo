//! Interpretación de fechas en los formatos que usan los archivos (EXIF, ISO 8601, AVI).

use crate::DateTime;

fn num(s: &[u8]) -> Option<u32> {
    if s.is_empty() || !s.iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    std::str::from_utf8(s).ok()?.parse().ok()
}

/// `AAAA:MM:DD hh:mm:ss` (EXIF). También acepta `-` o `/` en la fecha y `T` como separador.
/// Fechas en cero, vacías o con campos fuera de rango devuelven `None`.
pub(crate) fn parse_exif(s: &str) -> Option<DateTime> {
    let b = s.trim_matches(|c: char| c == '\0' || c.is_whitespace()).as_bytes();
    if b.len() < 19 {
        return None;
    }
    let sep_ok = |c: u8| c == b':' || c == b'-' || c == b'/';
    if !sep_ok(b[4]) || !sep_ok(b[7]) || !(b[10] == b' ' || b[10] == b'T') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let year = num(&b[0..4])? as i32;
    if year == 0 {
        return None;
    }
    DateTime::new(
        year,
        num(&b[5..7])? as u8,
        num(&b[8..10])? as u8,
        num(&b[11..13])? as u8,
        num(&b[14..16])? as u8,
        num(&b[17..19])? as u8,
    )
}

/// Subsegundos EXIF (`"5"` = 500 ms, `"123456"` = 123 ms).
pub(crate) fn parse_subsec(s: &str) -> Option<u16> {
    let t = s.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    if t.is_empty() || !t.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut digits: Vec<u8> = t.bytes().take(3).collect();
    while digits.len() < 3 {
        digits.push(b'0');
    }
    num(&digits).map(|v| v as u16)
}

/// Desfase `+hh:mm`, `-hhmm`, `+hh` o `Z` → minutos.
pub(crate) fn parse_offset(s: &str) -> Option<i16> {
    let t = s.trim_matches(|c: char| c == '\0' || c.is_whitespace()).as_bytes();
    if t == b"Z" {
        return Some(0);
    }
    if t.len() < 3 {
        return None;
    }
    let sign: i16 = match t[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let rest = &t[1..];
    let (h, m) = match rest.len() {
        2 => (num(rest)?, 0),
        4 => (num(&rest[0..2])?, num(&rest[2..4])?),
        5 if rest[2] == b':' => (num(&rest[0..2])?, num(&rest[3..5])?),
        _ => return None,
    };
    if h > 14 || m > 59 {
        return None;
    }
    Some(sign * (h as i16 * 60 + m as i16))
}

/// ISO 8601: `AAAA-MM-DDThh:mm:ss[.fff][Z|±hh:mm|±hhmm|±hh]`. Devuelve la hora de pared, los
/// milisegundos y el desfase.
pub(crate) fn parse_iso8601(s: &str) -> Option<(DateTime, Option<u16>, Option<i16>)> {
    let t = s.trim();
    if t.len() < 19 || !t.is_char_boundary(19) {
        return None;
    }
    let dt = parse_exif(&t[..19])?;
    let mut rest = &t[19..];
    let mut ms = None;
    if let Some(r) = rest.strip_prefix('.') {
        let n = r.bytes().take_while(|c| c.is_ascii_digit()).count();
        ms = parse_subsec(&r[..n]);
        rest = &r[n..];
    }
    let offset = if rest.is_empty() { None } else { Some(parse_offset(rest)?) };
    Some((dt, ms, offset))
}

/// `IDIT` de AVI: `"Mon Mar 12 18:42:07 2019"` o `"2019:03:12 18:42:07"`.
pub(crate) fn parse_avi(s: &str) -> Option<DateTime> {
    let t = s.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    if let Some(dt) = parse_exif(t) {
        return Some(dt);
    }
    let parts: Vec<&str> = t.split_whitespace().collect();
    if parts.len() != 5 {
        return None;
    }
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let mon = parts[1].to_ascii_lowercase();
    let month = MONTHS.iter().position(|m| *m == mon)? as u8 + 1;
    let day = num(parts[2].as_bytes())? as u8;
    let hms: Vec<&str> = parts[3].split(':').collect();
    if hms.len() != 3 {
        return None;
    }
    let year = num(parts[4].as_bytes())? as i32;
    DateTime::new(
        year,
        month,
        day,
        num(hms[0].as_bytes())? as u8,
        num(hms[1].as_bytes())? as u8,
        num(hms[2].as_bytes())? as u8,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt(y: i32, mo: u8, d: u8, h: u8, mi: u8, s: u8) -> DateTime {
        DateTime::new(y, mo, d, h, mi, s).unwrap()
    }

    #[test]
    fn exif_dates_parse_and_reject_garbage() {
        assert_eq!(parse_exif("2019:03:12 18:42:07"), Some(dt(2019, 3, 12, 18, 42, 7)));
        assert_eq!(parse_exif("2019-03-12T18:42:07\0"), Some(dt(2019, 3, 12, 18, 42, 7)));
        assert_eq!(parse_exif("0000:00:00 00:00:00"), None);
        assert_eq!(parse_exif("                   "), None);
        assert_eq!(parse_exif("2019:13:12 18:42:07"), None);
        assert_eq!(parse_exif("2019:02:29 18:42:07"), None);
        assert_eq!(parse_exif("2020:02:29 18:42:07"), Some(dt(2020, 2, 29, 18, 42, 7)));
        assert_eq!(parse_exif("2019:03:12 24:00:00"), None);
        assert_eq!(parse_exif("2019:03:12"), None);
        assert_eq!(parse_exif("2019:0a:12 18:42:07"), None);
    }

    #[test]
    fn subsec_and_offset() {
        assert_eq!(parse_subsec("5"), Some(500));
        assert_eq!(parse_subsec("123456"), Some(123));
        assert_eq!(parse_subsec("07"), Some(70));
        assert_eq!(parse_subsec(" "), None);
        assert_eq!(parse_offset("-03:00"), Some(-180));
        assert_eq!(parse_offset("+0530"), Some(330));
        assert_eq!(parse_offset("+01"), Some(60));
        assert_eq!(parse_offset("Z"), Some(0));
        assert_eq!(parse_offset("03:00"), None);
        assert_eq!(parse_offset("+25:00"), None);
    }

    #[test]
    fn iso8601_variants() {
        assert_eq!(
            parse_iso8601("2016-07-02T10:11:12+01:00"),
            Some((dt(2016, 7, 2, 10, 11, 12), None, Some(60)))
        );
        assert_eq!(
            parse_iso8601("2019-03-12T18:42:07-0300"),
            Some((dt(2019, 3, 12, 18, 42, 7), None, Some(-180)))
        );
        assert_eq!(
            parse_iso8601("2019-03-12T18:42:07.25Z"),
            Some((dt(2019, 3, 12, 18, 42, 7), Some(250), Some(0)))
        );
        assert_eq!(parse_iso8601("2019-03-12T18:42:07"), Some((dt(2019, 3, 12, 18, 42, 7), None, None)));
        assert_eq!(parse_iso8601("2019-03-12T18:42:07junk"), None);
        assert_eq!(parse_iso8601("2019-03-12"), None);
    }

    #[test]
    fn avi_idit_formats() {
        assert_eq!(parse_avi("Mon Mar 12 18:42:07 2019\n\0"), Some(dt(2019, 3, 12, 18, 42, 7)));
        assert_eq!(parse_avi("Tue Feb  5 01:02:03 2008"), Some(dt(2008, 2, 5, 1, 2, 3)));
        assert_eq!(parse_avi("2005:08:17 11:42:43"), Some(dt(2005, 8, 17, 11, 42, 43)));
        assert_eq!(parse_avi("Mon Foo 12 18:42:07 2019"), None);
    }
}
