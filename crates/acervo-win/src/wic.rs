//! Decodificación y codificación de imágenes con WIC (ADR-0009). WIC usa los códecs del
//! sistema: JPEG, PNG, GIF, BMP, TIFF, y con las extensiones de Microsoft también WebP, HEIF
//! y RAW.

use std::io;
use std::path::Path;

use acervo_core::faces::resize;
use acervo_core::model::RgbImage;
use windows::core::{w, Interface, GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR,
    IWICBitmapDecoder, IWICBitmapFrameDecode, IWICBitmapSource, IWICBitmapSourceTransform,
    IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapEncoderNoCache,
    WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom, WICBitmapTransformRotate0,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PROPBAG2, PROPVARIANT};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Variant::{VARIANT, VT_R4, VT_UI2};

use crate::util::{ensure_com, long_path, to_io};

/// Píxeles de origen máximos para decodificar sin un escalado del propio códec: una imagen
/// más grande (o un archivo armado para agotar la memoria) se rechaza antes de reservar nada
/// y quien llama cae a la vista previa incrustada o al Shell (ADR-0024).
pub const MAX_DECODE_PIXELS: u64 = 250_000_000;

/// Imagen decodificada, todavía sin orientar, y la orientación EXIF que declara el archivo
/// según WIC (1 si no declara).
pub struct Decoded {
    pub image: RgbImage,
    pub orientation: u16,
}

thread_local! {
    static FACTORY: std::cell::RefCell<Option<IWICImagingFactory>> = const { std::cell::RefCell::new(None) };
}

/// Fábrica de WIC del hilo actual (se crea una vez por hilo).
fn factory() -> io::Result<IWICImagingFactory> {
    ensure_com();
    FACTORY.with(|f| {
        if let Some(existing) = f.borrow().as_ref() {
            return Ok(existing.clone());
        }
        let created: IWICImagingFactory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                .map_err(to_io)?;
        *f.borrow_mut() = Some(created.clone());
        Ok(created)
    })
}

/// Tamaño que respeta la proporción con el lado mayor limitado a `max_px` (nunca amplía).
pub fn fit(w: u32, h: u32, max_px: u32) -> (u32, u32) {
    let longest = w.max(h);
    if longest <= max_px || longest == 0 {
        return (w.max(1), h.max(1));
    }
    let s = max_px as f64 / longest as f64;
    (
        ((w as f64 * s).round() as u32).max(1),
        ((h as f64 * s).round() as u32).max(1),
    )
}

/// BGR con filas de `stride` bytes → RGB compacto.
fn bgr_to_rgb(buf: &[u8], w: u32, h: u32, stride: usize) -> RgbImage {
    let mut data = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h as usize {
        let row = &buf[y * stride..y * stride + w as usize * 3];
        for p in row.chunks_exact(3) {
            data.extend_from_slice(&[p[2], p[1], p[0]]);
        }
    }
    RgbImage {
        width: w,
        height: h,
        data,
    }
}

fn stride_for(w: u32) -> usize {
    (w as usize * 3 + 3) & !3
}

fn read_orientation(frame: &IWICBitmapFrameDecode) -> u16 {
    unsafe {
        let Ok(reader) = frame.GetMetadataQueryReader() else {
            return 1;
        };
        let mut pv = PROPVARIANT::default();
        if reader
            .GetMetadataByName(w!("System.Photo.Orientation"), &mut pv)
            .is_err()
        {
            return 1;
        }
        let inner = &pv.Anonymous.Anonymous;
        let value = if inner.vt == VT_UI2 {
            inner.Anonymous.uiVal
        } else {
            1
        };
        let _ = PropVariantClear(&mut pv);
        if (1..=8).contains(&value) {
            value
        } else {
            1
        }
    }
}

/// Copia `source` completo como BGR 24 bits a través de un conversor de formato.
fn copy_bgr(f: &IWICImagingFactory, source: &IWICBitmapSource) -> io::Result<RgbImage> {
    unsafe {
        let conv = f.CreateFormatConverter().map_err(to_io)?;
        conv.Initialize(
            source,
            &GUID_WICPixelFormat24bppBGR,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .map_err(to_io)?;
        let (mut w, mut h) = (0u32, 0u32);
        conv.GetSize(&mut w, &mut h).map_err(to_io)?;
        let stride = stride_for(w);
        let mut buf = vec![0u8; stride * h as usize];
        conv.CopyPixels(std::ptr::null(), stride as u32, &mut buf)
            .map_err(to_io)?;
        Ok(bgr_to_rgb(&buf, w, h, stride))
    }
}

/// Decodifica el primer cuadro con el lado mayor limitado a `max_px`. Si el códec sabe
/// escalar por sí mismo (`IWICBitmapSourceTransform`, p. ej. JPEG en el dominio DCT) se usa
/// para no decodificar la resolución completa, y el resto se termina con un promedio de
/// área. Si no, escalador Fant de WIC.
fn decode_frame(
    f: &IWICImagingFactory,
    decoder: &IWICBitmapDecoder,
    max_px: u32,
    max_pixels: u64,
) -> io::Result<Decoded> {
    unsafe {
        let frame = decoder.GetFrame(0).map_err(to_io)?;
        let orientation = read_orientation(&frame);
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).map_err(to_io)?;
        if w == 0 || h == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "imagen sin dimensiones",
            ));
        }
        let (tw, th) = fit(w, h, max_px);

        if (tw, th) != (w, h) {
            if let Ok(st) = frame.cast::<IWICBitmapSourceTransform>() {
                let (mut cw, mut ch) = (tw, th);
                let mut fmt: GUID = GUID_WICPixelFormat24bppBGR;
                if st.GetClosestSize(&mut cw, &mut ch).is_ok()
                    && st.GetClosestPixelFormat(&mut fmt).is_ok()
                    && fmt == GUID_WICPixelFormat24bppBGR
                    && cw >= tw
                    && ch >= th
                    && cw <= w
                    && ch <= h
                    && cw as u64 * ch as u64 <= max_pixels
                {
                    let stride = stride_for(cw);
                    let mut buf = vec![0u8; stride * ch as usize];
                    if st
                        .CopyPixels(
                            std::ptr::null(),
                            cw,
                            ch,
                            &fmt,
                            WICBitmapTransformRotate0,
                            stride as u32,
                            &mut buf,
                        )
                        .is_ok()
                    {
                        let mid = bgr_to_rgb(&buf, cw, ch, stride);
                        let image = if (cw, ch) == (tw, th) {
                            mid
                        } else {
                            resize(&mid, tw, th)
                        };
                        return Ok(Decoded { image, orientation });
                    }
                }
            }
            check_budget(w, h, max_pixels)?;
            let scaler = f.CreateBitmapScaler().map_err(to_io)?;
            scaler
                .Initialize(&frame, tw, th, WICBitmapInterpolationModeFant)
                .map_err(to_io)?;
            let image = copy_bgr(f, &scaler.cast::<IWICBitmapSource>().map_err(to_io)?)?;
            return Ok(Decoded { image, orientation });
        }
        check_budget(w, h, max_pixels)?;
        let image = copy_bgr(f, &frame.cast::<IWICBitmapSource>().map_err(to_io)?)?;
        Ok(Decoded { image, orientation })
    }
}

fn check_budget(w: u32, h: u32, max_pixels: u64) -> io::Result<()> {
    if w as u64 * h as u64 > max_pixels {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("imagen demasiado grande para decodificarla entera ({w}x{h})"),
        ));
    }
    Ok(())
}

/// Decodifica un archivo de imagen (cualquier formato con códec WIC instalado).
pub fn decode_file(path: &Path, max_px: u32) -> io::Result<Decoded> {
    let f = factory()?;
    let p = long_path(path)?;
    let decoder = unsafe {
        f.CreateDecoderFromFilename(
            PCWSTR(p.as_ptr()),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )
    }
    .map_err(to_io)?;
    decode_frame(&f, &decoder, max_px, MAX_DECODE_PIXELS)
}

/// Decodifica una imagen en memoria (p. ej. la vista previa JPEG incrustada en un RAW).
pub fn decode_memory(bytes: &[u8], max_px: u32) -> io::Result<Decoded> {
    decode_memory_limited(bytes, max_px, MAX_DECODE_PIXELS)
}

/// [`decode_memory`] con un tope de píxeles de origen propio.
pub fn decode_memory_limited(bytes: &[u8], max_px: u32, max_pixels: u64) -> io::Result<Decoded> {
    let f = factory()?;
    unsafe {
        let stream = f.CreateStream().map_err(to_io)?;
        // `bytes` vive más que el decodificador: este se libera al salir de la función.
        stream.InitializeFromMemory(bytes).map_err(to_io)?;
        let decoder = f
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .map_err(to_io)?;
        decode_frame(&f, &decoder, max_px, max_pixels)
    }
}

/// Codifica como JPEG en `out`. Escribe en un temporal al lado y lo renombra al final, así
/// un lector concurrente nunca ve un archivo a medias. `out` es siempre un archivo de la
/// caché de Acervo, nunca un original del usuario.
pub fn encode_jpeg(img: &RgbImage, out: &Path, quality: u8) -> io::Result<()> {
    if img.width == 0 || img.height == 0 || img.data.len() != (img.width * img.height * 3) as usize
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "imagen RGB inválida",
        ));
    }
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Nombre temporal único por proceso e hilo y llamada: dos archivos con el mismo contenido
    // pueden generar la misma miniatura a la vez desde hilos distintos.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = out.with_extension(format!("tmp{}-{n}", std::process::id()));
    let result = write_jpeg(img, &tmp, quality);
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, out).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

fn write_jpeg(img: &RgbImage, path: &Path, quality: u8) -> io::Result<()> {
    let f = factory()?;
    let p = long_path(path)?;
    let mut bgr = Vec::with_capacity(img.data.len());
    for px in img.data.chunks_exact(3) {
        bgr.extend_from_slice(&[px[2], px[1], px[0]]);
    }
    unsafe {
        let stream = f.CreateStream().map_err(to_io)?;
        stream
            .InitializeFromFilename(PCWSTR(p.as_ptr()), GENERIC_WRITE.0)
            .map_err(to_io)?;
        let encoder = f
            .CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())
            .map_err(to_io)?;
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(to_io)?;
        let mut frame = None;
        let mut bag = None;
        encoder
            .CreateNewFrame(&mut frame, &mut bag)
            .map_err(to_io)?;
        let frame = frame.ok_or_else(|| io::Error::other("WIC no creó el cuadro"))?;
        if let Some(bag) = bag.as_ref() {
            let mut name: Vec<u16> = "ImageQuality"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let prop = PROPBAG2 {
                pstrName: PWSTR(name.as_mut_ptr()),
                ..Default::default()
            };
            let mut v = VARIANT::default();
            (*v.Anonymous.Anonymous).vt = VT_R4;
            (*v.Anonymous.Anonymous).Anonymous.fltVal = (quality.min(100) as f32) / 100.0;
            bag.Write(1, &prop, &v).map_err(to_io)?;
        }
        frame.Initialize(bag.as_ref()).map_err(to_io)?;
        frame.SetSize(img.width, img.height).map_err(to_io)?;
        let mut fmt = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut fmt).map_err(to_io)?;
        if fmt != GUID_WICPixelFormat24bppBGR {
            return Err(io::Error::other(
                "el codificador JPEG no acepta BGR de 24 bits",
            ));
        }
        frame
            .WritePixels(img.height, img.width * 3, &bgr)
            .map_err(to_io)?;
        frame.Commit().map_err(to_io)?;
        encoder.Commit().map_err(to_io)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_keeps_aspect_and_never_enlarges() {
        assert_eq!(fit(6000, 4000, 320), (320, 213));
        assert_eq!(fit(4000, 6000, 320), (213, 320));
        assert_eq!(fit(100, 50, 320), (100, 50));
        assert_eq!(fit(10000, 1, 100), (100, 1));
    }

    #[test]
    fn bgr_rows_with_padding_become_compact_rgb() {
        // 1x2 con stride 4: [B G R pad] por fila.
        let buf = [1, 2, 3, 0, 4, 5, 6, 0];
        let img = bgr_to_rgb(&buf, 1, 2, 4);
        assert_eq!(img.data, vec![3, 2, 1, 6, 5, 4]);
        assert_eq!(stride_for(1), 4);
        assert_eq!(stride_for(4), 12);
    }
}
