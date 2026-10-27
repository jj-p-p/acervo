//! Lectura acotada. Todo acceso al archivo pasa por aquí: ninguna lectura sale del archivo y
//! ninguna reserva de memoria supera un tope fijo, aunque el archivo declare tamaños enormes.

use std::io::{Read, Seek, SeekFrom};

/// Mayor bloque que un parser puede pedir de una vez (un JPEG incrustado de un RAW, un ítem
/// Exif de HEIF, la ventana de búsqueda del MDPM).
pub(crate) const MAX_READ: u64 = 16 * 1024 * 1024;

/// Fuente de bytes con acceso aleatorio.
pub(crate) trait Src {
    fn size(&self) -> u64;
    /// Llena `buf` desde `off`. Devuelve `false` si el rango no está completo en el archivo o
    /// si la lectura falla.
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool;
}

/// Lee `len` bytes desde `off`, solo si caben en el archivo y no superan `cap`.
pub(crate) fn read_vec(src: &mut dyn Src, off: u64, len: u64, cap: u64) -> Option<Vec<u8>> {
    if len > cap.min(MAX_READ) {
        return None;
    }
    let end = off.checked_add(len)?;
    if end > src.size() {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    if src.read_at(off, &mut buf) {
        Some(buf)
    } else {
        None
    }
}

/// Lee hasta `len` bytes desde `off`, truncando al final del archivo.
pub(crate) fn read_upto(src: &mut dyn Src, off: u64, len: u64) -> Vec<u8> {
    let size = src.size();
    if off >= size {
        return Vec::new();
    }
    let n = len.min(size - off).min(MAX_READ);
    read_vec(src, off, n, MAX_READ).unwrap_or_default()
}

pub(crate) struct SliceSrc<'a>(pub &'a [u8]);

impl Src for SliceSrc<'_> {
    fn size(&self) -> u64 {
        self.0.len() as u64
    }

    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool {
        let Some(end) = off.checked_add(buf.len() as u64) else { return false };
        if end > self.0.len() as u64 {
            return false;
        }
        buf.copy_from_slice(&self.0[off as usize..end as usize]);
        true
    }
}

pub(crate) struct StreamSrc<R> {
    inner: R,
    size: u64,
}

impl<R: Read + Seek> StreamSrc<R> {
    pub(crate) fn new(mut inner: R) -> std::io::Result<Self> {
        let size = inner.seek(SeekFrom::End(0))?;
        inner.seek(SeekFrom::Start(0))?;
        Ok(Self { inner, size })
    }
}

impl<R: Read + Seek> Src for StreamSrc<R> {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool {
        let Some(end) = off.checked_add(buf.len() as u64) else { return false };
        if end > self.size {
            return false;
        }
        self.inner.seek(SeekFrom::Start(off)).is_ok() && self.inner.read_exact(buf).is_ok()
    }
}

/// Fuente que ve una ventana `[base, base+len)` de otra fuente como si fuera un archivo.
pub(crate) struct SubSrc<'a> {
    pub inner: &'a mut dyn Src,
    pub base: u64,
    pub len: u64,
}

impl Src for SubSrc<'_> {
    fn size(&self) -> u64 {
        self.len
    }

    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool {
        let Some(end) = off.checked_add(buf.len() as u64) else { return false };
        if end > self.len {
            return false;
        }
        self.inner.read_at(self.base + off, buf)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Endian {
    Little,
    Big,
}

pub(crate) fn u16_at(b: &[u8], off: usize, e: Endian) -> Option<u16> {
    let s: [u8; 2] = b.get(off..off.checked_add(2)?)?.try_into().ok()?;
    Some(match e {
        Endian::Little => u16::from_le_bytes(s),
        Endian::Big => u16::from_be_bytes(s),
    })
}

pub(crate) fn u32_at(b: &[u8], off: usize, e: Endian) -> Option<u32> {
    let s: [u8; 4] = b.get(off..off.checked_add(4)?)?.try_into().ok()?;
    Some(match e {
        Endian::Little => u32::from_le_bytes(s),
        Endian::Big => u32::from_be_bytes(s),
    })
}

pub(crate) fn u64_at(b: &[u8], off: usize, e: Endian) -> Option<u64> {
    let s: [u8; 8] = b.get(off..off.checked_add(8)?)?.try_into().ok()?;
    Some(match e {
        Endian::Little => u64::from_le_bytes(s),
        Endian::Big => u64::from_be_bytes(s),
    })
}

pub(crate) fn be16(b: &[u8], off: usize) -> Option<u16> {
    u16_at(b, off, Endian::Big)
}

pub(crate) fn be32(b: &[u8], off: usize) -> Option<u32> {
    u32_at(b, off, Endian::Big)
}

pub(crate) fn be64(b: &[u8], off: usize) -> Option<u64> {
    u64_at(b, off, Endian::Big)
}

pub(crate) fn le16(b: &[u8], off: usize) -> Option<u16> {
    u16_at(b, off, Endian::Little)
}

pub(crate) fn le32(b: &[u8], off: usize) -> Option<u32> {
    u32_at(b, off, Endian::Little)
}

/// Texto de un campo binario: hasta el primer NUL, sin espacios al borde, máximo 1 KB.
pub(crate) fn clean_text(bytes: &[u8]) -> Option<String> {
    let bytes = &bytes[..bytes.len().min(1024)];
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let s = String::from_utf8_lossy(&bytes[..end]);
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

/// Busca `needle` en `hay`.
pub(crate) fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_vec_rejects_out_of_range_and_over_cap() {
        let data = [1u8, 2, 3, 4];
        let mut s = SliceSrc(&data);
        assert_eq!(read_vec(&mut s, 1, 3, 10), Some(vec![2, 3, 4]));
        assert_eq!(read_vec(&mut s, 2, 3, 10), None);
        assert_eq!(read_vec(&mut s, 0, 4, 3), None);
        assert_eq!(read_vec(&mut s, u64::MAX, 2, 10), None);
        assert_eq!(read_upto(&mut s, 2, 100), vec![3, 4]);
        assert!(read_upto(&mut s, 9, 1).is_empty());
    }

    #[test]
    fn sub_src_is_bounded_to_its_window() {
        let data = [0u8, 1, 2, 3, 4, 5];
        let mut s = SliceSrc(&data);
        let mut sub = SubSrc { inner: &mut s, base: 2, len: 3 };
        let mut b = [0u8; 3];
        assert!(sub.read_at(0, &mut b));
        assert_eq!(b, [2, 3, 4]);
        let mut b2 = [0u8; 2];
        assert!(!sub.read_at(2, &mut b2));
    }

    #[test]
    fn integers_respect_endianness() {
        let b = [0x12, 0x34, 0x56, 0x78];
        assert_eq!(be16(&b, 0), Some(0x1234));
        assert_eq!(le16(&b, 0), Some(0x3412));
        assert_eq!(be32(&b, 0), Some(0x1234_5678));
        assert_eq!(le32(&b, 0), Some(0x7856_3412));
        assert_eq!(be32(&b, 1), None);
    }

    #[test]
    fn clean_text_trims_nul_and_space() {
        assert_eq!(clean_text(b"SONY \0\0junk"), Some("SONY".into()));
        assert_eq!(clean_text(b"   \0"), None);
    }
}
