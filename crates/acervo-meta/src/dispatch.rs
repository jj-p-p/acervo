//! Dispatch to each format's parser.

use std::io::{Read, Seek};

use crate::reader::{read_upto, Src, StreamSrc};
use crate::tiff::{Opts, Role};
use crate::{detect, Format, MediaMeta, MetaError, RawKind};

/// Header bytes read to detect the format (enough to see three TS packets
/// and the compatible brands of `ftyp`).
const HEADER: u64 = 1024;

pub(crate) fn read<R: Read + Seek>(reader: R, ext: &str) -> Result<MediaMeta, MetaError> {
    let mut src = StreamSrc::new(reader)?;
    read_src(&mut src, ext)
}

pub(crate) fn read_src(src: &mut dyn Src, ext: &str) -> Result<MediaMeta, MetaError> {
    let header = read_upto(src, 0, HEADER);
    let format = detect::detect_format(&header, ext);
    let mut meta = MediaMeta::empty(format);
    match format {
        Format::Jpeg => crate::jpeg::parse(src, &mut meta)?,
        Format::Png => crate::simple::png(src, &mut meta)?,
        Format::Gif => crate::simple::gif(src, &mut meta)?,
        Format::Bmp => crate::simple::bmp(src, &mut meta)?,
        Format::Webp => crate::simple::webp(src, &mut meta)?,
        Format::Tiff => crate::tiff::parse(src, 0, Role::Main, Opts { previews: false, dims: true }, &mut meta)?,
        Format::Raw(RawKind::TiffBased) => {
            crate::tiff::parse(src, 0, Role::Main, Opts { previews: true, dims: true }, &mut meta)?
        }
        Format::Raw(RawKind::Raf) => crate::raf::parse(src, &mut meta)?,
        Format::Raw(RawKind::Cr3) => crate::bmff::cr3(src, &mut meta)?,
        Format::Heif | Format::Avif => crate::bmff::heif(src, &mut meta)?,
        Format::Mp4 => crate::bmff::mp4(src, &mut meta)?,
        Format::Mts => crate::mts::parse(src, &mut meta)?,
        Format::Avi => crate::avi::parse(src, &mut meta)?,
        // Recognized formats without a metadata reader: they are imported anyway, without an internal date.
        Format::Raw(RawKind::Other) | Format::Jxl | Format::Mkv | Format::Wmv | Format::Mpeg => {}
        Format::Unknown => return Err(MetaError::UnknownFormat),
    }
    meta.format = format;
    Ok(meta)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use crate::bmff::build as bm;
    use crate::reader::Endian;
    use crate::tiff::build::{camera_ifd0, tiff};
    use crate::{read_meta, read_meta_from, read_sony_xml, DateTime, Format, MetaError, RawKind, TimeOrigin};

    fn meta(bytes: Vec<u8>, ext: &str) -> crate::MediaMeta {
        read_meta_from(Cursor::new(bytes), ext).unwrap()
    }

    fn day(y: i32, mo: u8, d: u8, h: u8, mi: u8, s: u8) -> DateTime {
        DateTime::new(y, mo, d, h, mi, s).unwrap()
    }

    #[test]
    fn each_format_goes_to_its_parser() {
        let shot = day(2019, 3, 12, 18, 42, 7);
        let m = meta(crate::jpeg::build::jpeg_with_exif(&camera_ifd0(), 600, 400), "JPG");
        assert_eq!((m.format, m.capture.unwrap().dt, m.width), (Format::Jpeg, shot, Some(600)));

        let m = meta(crate::tiff::tests::raw_sample(Endian::Little), "ARW");
        assert_eq!(m.format, Format::Raw(RawKind::TiffBased));
        assert_eq!(m.capture.unwrap().dt, shot);
        assert_eq!(m.previews.len(), 3);

        let m = meta(tiff(Endian::Little, &camera_ifd0().long(0x100, 10).long(0x101, 20)), "tif");
        assert_eq!((m.format, m.width, m.height), (Format::Tiff, Some(10), Some(20)));
        assert!(m.previews.is_empty());

        let m = meta(crate::simple::build::png(5, 6, Some(&camera_ifd0())), "png");
        assert_eq!((m.format, m.capture.unwrap().dt), (Format::Png, shot));

        let m = meta(crate::simple::build::webp_vp8x(7, 8, None), "webp");
        assert_eq!((m.format, m.width), (Format::Webp, Some(7)));

        let m = meta(bm::heic(&tiff(Endian::Big, &camera_ifd0()), 100, 50, false), "HEIC");
        assert_eq!((m.format, m.capture.unwrap().dt, m.width), (Format::Heif, shot, Some(100)));

        let m = meta(crate::raf::build::raf(&camera_ifd0()), "RAF");
        assert_eq!((m.format, m.capture.unwrap().dt), (Format::Raw(RawKind::Raf), shot));

        let sei = crate::mts::build::mdpm_sei(0x06, 2016, 7, 2, 10, 11, 12);
        let m = meta(crate::mts::build::ts(&sei, 0, true), "MTS");
        assert_eq!(m.format, Format::Mts);
        assert_eq!(m.capture.unwrap().origin, TimeOrigin::AvchdMdpm);

        let unix = day(2019, 3, 12, 21, 42, 7).to_unix();
        let mp4 = [bm::ftyp(b"XAVC", &[b"mp42"]), bm::bx(b"moov", &bm::mvhd_v0((unix + crate::bmff::EPOCH_1904) as u32, 1, 1))].concat();
        let m = meta(mp4, "MP4");
        assert_eq!((m.format, m.capture.unwrap().origin), (Format::Mp4, TimeOrigin::QuickTimeMvhd));

        let mut mkv = vec![0x1a, 0x45, 0xdf, 0xa3];
        mkv.resize(100, 0);
        let m = meta(mkv, "mkv");
        assert_eq!(m.format, Format::Mkv);
        assert!(m.capture.is_none());

        let mut crw = b"II\x1a\0\0\0HEAPCCDR".to_vec();
        crw.resize(100, 0);
        assert_eq!(meta(crw, "crw").format, Format::Raw(RawKind::Other));
    }

    #[test]
    fn unknown_and_corrupt_are_errors() {
        assert!(matches!(read_meta_from(Cursor::new(b"hello".to_vec()), "jpg"), Err(MetaError::UnknownFormat)));
        assert!(matches!(read_meta_from(Cursor::new(Vec::new()), "jpg"), Err(MetaError::UnknownFormat)));
        // MP4 signature without a moov box.
        let f = bm::ftyp(b"isom", &[]);
        assert!(matches!(read_meta_from(Cursor::new(f), "mp4"), Err(MetaError::Corrupt(_))));
    }

    #[test]
    fn content_wins_over_extension() {
        // Un PNG renombrado a .jpg sigue siendo PNG.
        let m = meta(crate::simple::build::png(3, 4, None), "jpg");
        assert_eq!(m.format, Format::Png);
    }

    #[test]
    fn reads_from_disk_and_sony_xml() {
        let dir = std::env::temp_dir().join(format!("acervo-meta-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let jpg = dir.join("DSC0001.JPG");
        std::fs::write(&jpg, crate::jpeg::build::jpeg_with_exif(&camera_ifd0(), 6000, 4000)).unwrap();
        let m = read_meta(&jpg).unwrap();
        assert_eq!(m.model.as_deref(), Some("ILCE-6000"));
        let xml = dir.join("C0001M01.XML");
        std::fs::write(&xml, br#"<NonRealTimeMeta><CreationDate value="2016-07-02T10:11:12+01:00"/></NonRealTimeMeta>"#).unwrap();
        assert_eq!(read_sony_xml(&xml).unwrap().dt, day(2016, 7, 2, 10, 11, 12));
        assert!(read_sony_xml(&dir.join("no-existe.xml")).is_none());
        assert!(matches!(read_meta(&dir.join("no-existe.jpg")), Err(MetaError::Io(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn datetime_unix_round_trip() {
        for secs in [0i64, 951_782_400, 1_552_416_127, -86_400, 4_102_444_800] {
            assert_eq!(DateTime::from_unix(secs).to_unix(), secs);
        }
        assert_eq!(DateTime::from_unix(951_782_400), day(2000, 2, 29, 0, 0, 0));
    }
}
