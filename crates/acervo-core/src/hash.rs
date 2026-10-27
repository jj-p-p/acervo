//! Hash de contenido (BLAKE3) y comparación byte a byte (ADR-0004).

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use crate::model::Hash32;

const BUF: usize = 1 << 20;

/// BLAKE3 del archivo completo, leído en bloques de 1 MiB.
pub fn hash_file(path: &Path) -> io::Result<Hash32> {
    let mut file = File::open(path)?;
    hash_reader(&mut file)
}

pub fn hash_reader<R: Read>(reader: &mut R) -> io::Result<Hash32> {
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; BUF];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hasher.update(&buf[..n]);
    }
    Ok(Hash32(*hasher.finalize().as_bytes()))
}

pub fn hash_bytes(bytes: &[u8]) -> Hash32 {
    Hash32(*blake3::hash(bytes).as_bytes())
}

/// `true` solo si ambos archivos tienen exactamente los mismos bytes.
pub fn files_equal(a: &Path, b: &Path) -> io::Result<bool> {
    let mut fa = File::open(a)?;
    let mut fb = File::open(b)?;
    if fa.metadata()?.len() != fb.metadata()?.len() {
        return Ok(false);
    }
    let mut ba = vec![0u8; BUF];
    let mut bb = vec![0u8; BUF];
    loop {
        let na = read_full(&mut fa, &mut ba)?;
        let nb = read_full(&mut fb, &mut bb)?;
        if na != nb || ba[..na] != bb[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
    }
}

/// Lee hasta llenar el búfer o llegar al final (un `read` puede devolver menos).
fn read_full<R: Read>(r: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match r.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, data: &[u8]) -> std::path::PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, data).unwrap();
        p
    }

    #[test]
    fn hash_matches_blake3_reference() {
        // Vector de referencia de BLAKE3 para la entrada vacía.
        assert_eq!(
            hash_bytes(b"").to_hex(),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
        let dir = tempfile::tempdir().unwrap();
        let data: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        let p = write(dir.path(), "a", &data);
        assert_eq!(hash_file(&p).unwrap(), hash_bytes(&data));
    }

    #[test]
    fn equal_files_across_buffer_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let data: Vec<u8> = (0..(BUF * 2 + 17)).map(|i| (i * 7 % 256) as u8).collect();
        let a = write(dir.path(), "a", &data);
        let b = write(dir.path(), "b", &data);
        assert!(files_equal(&a, &b).unwrap());
    }

    #[test]
    fn single_byte_difference_late_in_file_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let data: Vec<u8> = vec![9u8; BUF + 100];
        let mut other = data.clone();
        *other.last_mut().unwrap() = 8;
        let a = write(dir.path(), "a", &data);
        let b = write(dir.path(), "b", &other);
        assert!(!files_equal(&a, &b).unwrap());
    }

    #[test]
    fn different_sizes_are_not_equal() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "a", b"abc");
        let b = write(dir.path(), "b", b"abcd");
        assert!(!files_equal(&a, &b).unwrap());
        let e1 = write(dir.path(), "e1", b"");
        let e2 = write(dir.path(), "e2", b"");
        assert!(files_equal(&e1, &e2).unwrap());
    }

    #[test]
    fn hex_round_trip_and_rejects_garbage() {
        let h = hash_bytes(b"acervo");
        assert_eq!(Hash32::from_hex(&h.to_hex()), Some(h));
        assert_eq!(Hash32::from_hex("zz"), None);
        assert_eq!(Hash32::from_hex(&"g".repeat(64)), None);
    }
}
