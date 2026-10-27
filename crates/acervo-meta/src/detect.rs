//! Detección de formato por firma.

use crate::{Format, RawKind};

/// Extensiones de RAW basados en TIFF (desempatan frente a un TIFF común).
const TIFF_RAW_EXTS: &[&str] = &[
    "arw", "srf", "sr2", "cr2", "nef", "nrw", "dng", "pef", "srw", "3fr", "iiq", "erf", "kdc", "dcr", "mos", "rwl",
    "mef", "raw", "orf", "rw2",
];
/// RAW sin parser de metadatos, reconocidos por extensión.
const OTHER_RAW_EXTS: &[&str] = &["crw", "x3f", "mrw"];
const TS_EXTS: &[&str] = &["mts", "m2ts", "m2t", "ts"];

fn ftyp_format(header: &[u8]) -> Option<Format> {
    if header.get(4..8)? != b"ftyp" {
        return None;
    }
    let size = u32::from_be_bytes(header.get(0..4)?.try_into().ok()?) as usize;
    let major = header.get(8..12)?;
    let end = size.min(header.len());
    let compat: Vec<&[u8]> = if end > 16 { header[16..end].chunks_exact(4).collect() } else { Vec::new() };
    let has = |brands: &[&[u8; 4]]| brands.iter().any(|b| major == *b || compat.contains(&&b[..]));
    if major == b"crx " {
        return Some(Format::Raw(RawKind::Cr3));
    }
    if [b"avif", b"avis"].iter().any(|b| major == *b) {
        return Some(Format::Avif);
    }
    if [b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis"].iter().any(|b| major == *b) {
        return Some(Format::Heif);
    }
    if major == b"mif1" || major == b"msf1" {
        if has(&[b"avif", b"avis"]) {
            return Some(Format::Avif);
        }
        return Some(Format::Heif);
    }
    if major == b"jxl " {
        return Some(Format::Jxl);
    }
    Some(Format::Mp4)
}

pub(crate) fn detect_format(header: &[u8], ext: &str) -> Format {
    let ext = ext.to_ascii_lowercase();
    let h = header;
    let starts = |sig: &[u8]| h.starts_with(sig);

    if starts(&[0xff, 0xd8, 0xff]) {
        return Format::Jpeg;
    }
    if starts(b"\x89PNG\r\n\x1a\n") {
        return Format::Png;
    }
    if starts(b"GIF87a") || starts(b"GIF89a") {
        return Format::Gif;
    }
    if starts(crate::raf::MAGIC) {
        return Format::Raw(RawKind::Raf);
    }
    if starts(b"II\x1a\0\0\0HEAPCCDR") || starts(b"FOVb") || starts(b"\0MRM") {
        return Format::Raw(RawKind::Other);
    }
    if starts(b"IIRO") || starts(b"IIRS") || starts(b"MMOR") || starts(b"IIU\0") {
        return Format::Raw(RawKind::TiffBased);
    }
    if starts(b"II*\0") || starts(b"MM\0*") {
        // Canon CR2: "CR" en el byte 8.
        if h.get(8..10) == Some(b"CR") || TIFF_RAW_EXTS.contains(&ext.as_str()) {
            return Format::Raw(RawKind::TiffBased);
        }
        return Format::Tiff;
    }
    if starts(b"RIFF") {
        match h.get(8..12) {
            Some(b"WEBP") => return Format::Webp,
            Some(b"AVI ") | Some(b"AVIX") => return Format::Avi,
            _ => {}
        }
    }
    if starts(&[0xff, 0x0a]) || starts(b"\0\0\0\x0cJXL \r\n\x87\n") {
        return Format::Jxl;
    }
    if let Some(f) = ftyp_format(h) {
        return f;
    }
    if let Some(t) = h.get(4..8) {
        if [b"moov", b"mdat", b"wide", b"free", b"skip", b"pnot"].iter().any(|b| t == *b) {
            return Format::Mp4;
        }
    }
    if starts(&[0x1a, 0x45, 0xdf, 0xa3]) {
        return Format::Mkv;
    }
    if starts(&[0x30, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11]) {
        return Format::Wmv;
    }
    if starts(&[0, 0, 1, 0xba]) || starts(&[0, 0, 1, 0xb3]) {
        return Format::Mpeg;
    }
    if crate::mts::packet_layout(h).is_some() {
        return Format::Mts;
    }
    // Con una cabecera corta no se ven tres paquetes: la extensión confirma una sola sincronía.
    if TS_EXTS.contains(&ext.as_str()) && (h.first() == Some(&0x47) || h.get(4) == Some(&0x47)) {
        return Format::Mts;
    }
    if starts(b"BM") && h.len() >= 18 {
        let dib = u32::from_le_bytes([h[14], h[15], h[16], h[17]]);
        if matches!(dib, 12 | 40 | 52 | 56 | 64 | 108 | 124) {
            return Format::Bmp;
        }
    }
    if OTHER_RAW_EXTS.contains(&ext.as_str()) && !h.is_empty() {
        return Format::Raw(RawKind::Other);
    }
    Format::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(mut v: Vec<u8>) -> Vec<u8> {
        v.resize(64, 0);
        v
    }

    fn ftyp(major: &[u8; 4], compat: &[&[u8; 4]]) -> Vec<u8> {
        let mut b = ((16 + 4 * compat.len()) as u32).to_be_bytes().to_vec();
        b.extend_from_slice(b"ftyp");
        b.extend_from_slice(major);
        b.extend_from_slice(&[0, 0, 0, 0]);
        for c in compat {
            b.extend_from_slice(*c);
        }
        pad(b)
    }

    #[test]
    fn image_signatures() {
        assert_eq!(detect_format(&pad(vec![0xff, 0xd8, 0xff, 0xe1]), "png"), Format::Jpeg);
        assert_eq!(detect_format(&pad(b"\x89PNG\r\n\x1a\n".to_vec()), "jpg"), Format::Png);
        assert_eq!(detect_format(&pad(b"GIF89a".to_vec()), ""), Format::Gif);
        let mut bmp = b"BM".to_vec();
        bmp.resize(14, 0);
        bmp.extend_from_slice(&40u32.to_le_bytes());
        assert_eq!(detect_format(&pad(bmp), "bmp"), Format::Bmp);
        assert_eq!(detect_format(&pad(b"BMxx".to_vec()), "bmp"), Format::Unknown);
        assert_eq!(detect_format(&pad(b"RIFF\0\0\0\0WEBPVP8X".to_vec()), ""), Format::Webp);
        assert_eq!(detect_format(&pad(vec![0xff, 0x0a]), ""), Format::Jxl);
    }

    #[test]
    fn tiff_versus_raw() {
        let le = pad(b"II*\0\x08\0\0\0".to_vec());
        assert_eq!(detect_format(&le, "tif"), Format::Tiff);
        assert_eq!(detect_format(&le, "ARW"), Format::Raw(RawKind::TiffBased));
        assert_eq!(detect_format(&le, "nef"), Format::Raw(RawKind::TiffBased));
        assert_eq!(detect_format(&pad(b"MM\0*\0\0\0\x08".to_vec()), "dng"), Format::Raw(RawKind::TiffBased));
        assert_eq!(detect_format(&pad(b"II*\0\x10\0\0\0CR\x02\0".to_vec()), "xyz"), Format::Raw(RawKind::TiffBased));
        assert_eq!(detect_format(&pad(b"IIRO\x08\0\0\0".to_vec()), "orf"), Format::Raw(RawKind::TiffBased));
        assert_eq!(detect_format(&pad(b"IIU\0\x18\0\0\0".to_vec()), "rw2"), Format::Raw(RawKind::TiffBased));
        assert_eq!(detect_format(&pad(b"FUJIFILMCCD-RAW 0201".to_vec()), "raf"), Format::Raw(RawKind::Raf));
        assert_eq!(detect_format(&pad(b"II\x1a\0\0\0HEAPCCDR".to_vec()), "crw"), Format::Raw(RawKind::Other));
        assert_eq!(detect_format(&pad(b"FOVb".to_vec()), "x3f"), Format::Raw(RawKind::Other));
        assert_eq!(detect_format(&pad(b"zzzz".to_vec()), "mrw"), Format::Raw(RawKind::Other));
    }

    #[test]
    fn iso_bmff_brands() {
        assert_eq!(detect_format(&ftyp(b"heic", &[b"mif1"]), ""), Format::Heif);
        assert_eq!(detect_format(&ftyp(b"mif1", &[b"heic"]), ""), Format::Heif);
        assert_eq!(detect_format(&ftyp(b"mif1", &[b"miaf", b"avif"]), ""), Format::Avif);
        assert_eq!(detect_format(&ftyp(b"avif", &[]), ""), Format::Avif);
        assert_eq!(detect_format(&ftyp(b"crx ", &[b"isom"]), "cr3"), Format::Raw(RawKind::Cr3));
        assert_eq!(detect_format(&ftyp(b"isom", &[b"mp42"]), "mp4"), Format::Mp4);
        assert_eq!(detect_format(&ftyp(b"qt  ", &[]), "mov"), Format::Mp4);
        assert_eq!(detect_format(&ftyp(b"XAVC", &[]), "mp4"), Format::Mp4);
        assert_eq!(detect_format(&ftyp(b"3gp4", &[]), "3gp"), Format::Mp4);
        assert_eq!(detect_format(&pad(b"\0\0\0\x08wide\0\0\0\0mdat".to_vec()), "mov"), Format::Mp4);
    }

    #[test]
    fn video_containers() {
        assert_eq!(detect_format(&pad(b"RIFF\0\0\0\0AVI LIST".to_vec()), ""), Format::Avi);
        assert_eq!(detect_format(&pad(vec![0x1a, 0x45, 0xdf, 0xa3]), "mkv"), Format::Mkv);
        assert_eq!(detect_format(&pad(vec![0x30, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11]), ""), Format::Wmv);
        assert_eq!(detect_format(&pad(vec![0, 0, 1, 0xba]), "mod"), Format::Mpeg);
        let mut ts = vec![0u8; 600];
        ts[0] = 0x47;
        ts[188] = 0x47;
        ts[376] = 0x47;
        assert_eq!(detect_format(&ts, ""), Format::Mts);
        let mut m2ts = vec![0u8; 600];
        m2ts[4] = 0x47;
        m2ts[196] = 0x47;
        m2ts[388] = 0x47;
        assert_eq!(detect_format(&m2ts, "xyz"), Format::Mts);
        // Cabecera corta: solo con extensión de TS.
        let mut short = vec![0u8; 64];
        short[4] = 0x47;
        assert_eq!(detect_format(&short, "MTS"), Format::Mts);
        assert_eq!(detect_format(&short, "bin"), Format::Unknown);
    }

    #[test]
    fn short_ftyp_headers_do_not_panic() {
        for n in 0..20 {
            let h = &ftyp(b"mif1", &[b"avif"])[..n];
            let _ = detect_format(h, "");
        }
        // ftyp que declara menos de 16 bytes.
        let mut h = ftyp(b"mif1", &[b"avif"]);
        h[3] = 8;
        assert_eq!(detect_format(&h, ""), Format::Heif);
    }

    #[test]
    fn unknown_and_empty() {
        assert_eq!(detect_format(&[], "jpg"), Format::Unknown);
        assert_eq!(detect_format(&pad(b"hello world".to_vec()), "txt"), Format::Unknown);
        assert_eq!(detect_format(&[], "crw"), Format::Unknown);
    }
}
