//! Miniaturas del Shell de Windows (`IShellItemImageFactory`), que para video usa Media
//! Foundation. También sirve de último recurso para formatos sin códec WIC.

use std::io;
use std::path::Path;

use acervo_core::model::RgbImage;
use windows::core::PCWSTR;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF, SIIGBF_BIGGERSIZEOK,
    SIIGBF_THUMBNAILONLY,
};

use crate::util::{ensure_com, to_io, wide};

/// Libera el HBITMAP al salir, pase lo que pase.
struct OwnedBitmap(HBITMAP);

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.0 .0));
        }
    }
}

/// Convierte filas BGRA de un DIB de arriba hacia abajo en RGB compacto, descartando alfa
/// (los cuadros de video son opacos; algunos proveedores dejan alfa en 0).
pub fn bgra_top_down_to_rgb(buf: &[u8], w: u32, h: u32) -> RgbImage {
    let mut data = Vec::with_capacity((w * h * 3) as usize);
    for px in buf[..(w * h * 4) as usize].chunks_exact(4) {
        data.extend_from_slice(&[px[2], px[1], px[0]]);
    }
    RgbImage {
        width: w,
        height: h,
        data,
    }
}

fn bitmap_to_rgb(bmp: &OwnedBitmap) -> io::Result<RgbImage> {
    unsafe {
        let mut info = BITMAP::default();
        if GetObjectW(
            HGDIOBJ(bmp.0 .0),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut info as *mut _ as *mut _),
        ) == 0
        {
            return Err(io::Error::other("GetObjectW falló"));
        }
        let (w, h) = (info.bmWidth.unsigned_abs(), info.bmHeight.unsigned_abs());
        if w == 0 || h == 0 || w > 16384 || h > 16384 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "miniatura con dimensiones inválidas",
            ));
        }
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                // Alto negativo: pide las filas de arriba hacia abajo.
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
        let lines = GetDIBits(
            dc,
            bmp.0,
            0,
            h,
            Some(buf.as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(dc);
        if lines != h as i32 {
            return Err(io::Error::other("GetDIBits no copió la imagen"));
        }
        Ok(bgra_top_down_to_rgb(&buf, w, h))
    }
}

/// Miniatura que entrega el Shell para `path`, de lado aproximado `size` (puede ser mayor;
/// el llamador la reduce). Solo acepta una miniatura real (el cuadro del video, la imagen):
/// nunca el ícono del tipo de archivo, que no representa el contenido.
pub fn thumbnail(path: &Path, size: u32) -> io::Result<RgbImage> {
    ensure_com();
    let abs = std::path::absolute(path)?;
    let p = wide(abs.as_os_str());
    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(PCWSTR(p.as_ptr()), None) }.map_err(to_io)?;
    let sz = SIZE {
        cx: size as i32,
        cy: size as i32,
    };
    let flags: SIIGBF = SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK;
    let h = unsafe { factory.GetImage(sz, flags) }.map_err(to_io)?;
    bitmap_to_rgb(&OwnedBitmap(h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_to_rgb_keeps_row_order_and_drops_alpha() {
        // 2x2 de arriba hacia abajo: fila 0 = rojo, azul; fila 1 = verde, blanco.
        let buf = [
            0, 0, 255, 0, 255, 0, 0, 0, 0, 255, 0, 255, 255, 255, 255, 128,
        ];
        let img = bgra_top_down_to_rgb(&buf, 2, 2);
        assert_eq!(
            img.data,
            vec![255, 0, 0, 0, 0, 255, 0, 255, 0, 255, 255, 255]
        );
    }
}
