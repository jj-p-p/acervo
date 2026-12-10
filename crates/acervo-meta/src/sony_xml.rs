//! Sony XAVC S companion XML (`C0001M01.XML`): `<CreationDate value="…"/>`.

use crate::dates::parse_iso8601;
use crate::reader::find;
use crate::{TimeBasis, TimeOrigin, Timestamp};

/// XML text: UTF-8 (with or without BOM) or UTF-16 with BOM.
fn text(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xff, 0xfe]) {
        let u: Vec<u16> = rest.chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
        return String::from_utf16_lossy(&u);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xfe, 0xff]) {
        let u: Vec<u16> = rest.chunks_exact(2).map(|p| u16::from_be_bytes([p[0], p[1]])).collect();
        return String::from_utf16_lossy(&u);
    }
    let b = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    String::from_utf8_lossy(b).into_owned()
}

pub(crate) fn parse(bytes: &[u8]) -> Option<Timestamp> {
    let s = text(bytes);
    let tag = find(s.as_bytes(), b"<CreationDate")?;
    let rest = &s[tag..];
    let close = rest.find('>')?;
    let element = &rest[..close];
    let v = element.find("value")?;
    let after = element[v + 5..].trim_start().strip_prefix('=')?.trim_start();
    let quote = after.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let inner = &after[1..];
    let value = &inner[..inner.find(quote)?];
    let (dt, ms, off) = parse_iso8601(value)?;
    Some(Timestamp { dt, basis: TimeBasis::Local, offset_minutes: off, subsec_ms: ms, origin: TimeOrigin::SonyXml })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DateTime;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<NonRealTimeMeta xmlns="urn:schemas-professionalDisc:nonRealTimeMeta:ver.2.00" lastUpdate="2016-07-02T10:11:40+01:00">
	<TargetMaterial umidRef="060A2B340101010501010D4313000000"/>
	<Duration value="451"/>
	<CreationDate value="2016-07-02T10:11:12+01:00"/>
	<Device manufacturer="Sony" modelName="ILCE-6000" serialNo="1234567"/>
</NonRealTimeMeta>"#;

    #[test]
    fn creation_date_with_offset() {
        let t = parse(SAMPLE.as_bytes()).unwrap();
        assert_eq!(t.dt, DateTime::new(2016, 7, 2, 10, 11, 12).unwrap());
        assert_eq!(t.offset_minutes, Some(60));
        assert_eq!(t.basis, TimeBasis::Local);
        assert_eq!(t.origin, TimeOrigin::SonyXml);
    }

    #[test]
    fn bom_utf16_and_single_quotes() {
        let mut b = vec![0xff, 0xfe];
        for u in "<CreationDate value='2020-01-02T03:04:05Z' />".encode_utf16() {
            b.extend_from_slice(&u.to_le_bytes());
        }
        let t = parse(&b).unwrap();
        assert_eq!(t.dt, DateTime::new(2020, 1, 2, 3, 4, 5).unwrap());
        let mut u8b = vec![0xef, 0xbb, 0xbf];
        u8b.extend_from_slice(SAMPLE.as_bytes());
        assert!(parse(&u8b).is_some());
    }

    #[test]
    fn missing_or_bad_value() {
        assert!(parse(b"<Duration value=\"5\"/>").is_none());
        assert!(parse(b"<CreationDate value=\"yesterday\"/>").is_none());
        assert!(parse(b"<CreationDate value=\"2016-07-02T10:11:12").is_none());
        // `lastUpdate` must not be confused with CreationDate.
        assert!(parse(b"<X lastUpdate=\"2016-07-02T10:11:40+01:00\"/>").is_none());
    }
}
