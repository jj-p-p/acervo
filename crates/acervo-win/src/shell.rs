//! Windows Shell thumbnails (`IShellItemImageFactory`), which for video uses Media
//! Foundation. It also serves as a last resort for formats without a WIC codec.

use std::io;
use std::path::Path;

use acervo_core::model::RgbImage;
use windows::core::PCWSTR;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    HBITMAP, HGDIOBJ,
};
use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF, SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY};

use crate::util::{ensure_com, to_io, wide};

/// Releases the HBITMAP on exit, no matter what.
struct OwnedBitmap(HBITMAP);

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        // SAFETY: self.0 is a GDI bitmap handle owned by this wrapper (the only place that deletes it, and only once in Drop); DeleteObject on a live handle is the documented release.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.0 .0));
        }
    }
}

/// Converts BGRA rows of a top-down DIB into packed RGB, discarding alpha
/// (video frames are opaque; some providers leave alpha at 0).
pub fn bgra_top_down_to_rgb(buf: &[u8], w: u32, h: u32) -> RgbImage {
    let mut data = Vec::with_capacity((w * h * 3) as usize);
    for px in buf[..(w * h * 4) as usize].chunks_exact(4) {
        data.extend_from_slice(&[px[2], px[1], px[0]]);
    }
    RgbImage { width: w, height: h, data }
}

fn bitmap_to_rgb(bmp: &OwnedBitmap) -> io::Result<RgbImage> {
    // SAFETY: bmp owns a live HBITMAP; GetObjectW writes into the BITMAP local whose size is passed; the result is checked before the buffer is used.
    unsafe {
        let mut info = BITMAP::default();
        if GetObjectW(HGDIOBJ(bmp.0 .0), std::mem::size_of::<BITMAP>() as i32, Some(&mut info as *mut _ as *mut _)) == 0 {
            return Err(io::Error::other("GetObjectW falló"));
        }
        let (w, h) = (info.bmWidth.unsigned_abs(), info.bmHeight.unsigned_abs());
        if w == 0 || h == 0 || w > 16384 || h > 16384 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "miniatura con dimensiones inválidas"));
        }
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                // Negative height: asks for the rows top to bottom.
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let dc = CreateCompatibleDC(None);
        let lines = GetDIBits(dc, bmp.0, 0, h, Some(buf.as_mut_ptr() as *mut _), &mut bmi, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        if lines != h as i32 {
            return Err(io::Error::other("GetDIBits no copió la imagen"));
        }
        Ok(bgra_top_down_to_rgb(&buf, w, h))
    }
}

/// Thumbnail the Shell delivers for `path`, of approximate side `size` (may be larger;
/// the caller reduces it). It only accepts a real thumbnail (the video frame, the image):
/// never the file type's icon, which does not represent the content.
pub fn thumbnail(path: &Path, size: u32) -> io::Result<RgbImage> {
    ensure_com();
    let abs = std::path::absolute(path)?;
    let p = wide(abs.as_os_str());
    // SAFETY: p is a NUL-terminated wide path that lives across the call; the returned factory is an owned COM interface released by its wrapper.
    let factory: IShellItemImageFactory = unsafe { SHCreateItemFromParsingName(PCWSTR(p.as_ptr()), None) }.map_err(to_io)?;
    let sz = SIZE { cx: size as i32, cy: size as i32 };
    let flags: SIIGBF = SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK;
    // SAFETY: factory is a live COM interface held by this function; sz and flags are plain values and the returned HBITMAP is owned by OwnedBitmap.
    let h = unsafe { factory.GetImage(sz, flags) }.map_err(to_io)?;
    bitmap_to_rgb(&OwnedBitmap(h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_to_rgb_keeps_row_order_and_drops_alpha() {
        // 2x2 top to bottom: row 0 = red, blue; row 1 = green, white.
        let buf = [0, 0, 255, 0, 255, 0, 0, 0, 0, 255, 0, 255, 255, 255, 255, 128];
        let img = bgra_top_down_to_rgb(&buf, 2, 2);
        assert_eq!(img.data, vec![255, 0, 0, 0, 0, 255, 0, 255, 0, 255, 255, 255]);
    }
}
