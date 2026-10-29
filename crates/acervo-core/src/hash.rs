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

/// Lleva al disco físico los datos de un archivo ya escrito (`sync_all` = `FlushFileBuffers`
/// en Windows). Exige permiso de escritura sobre el archivo.
pub fn flush_file(path: &Path) -> io::Result<()> {
    std::fs::OpenOptions::new().write(true).open(path)?.sync_all()
}

/// Lleva al disco físico las entradas de una carpeta (por ejemplo, un renombre recién hecho).
/// En Windows una carpeta solo se abre con `FILE_FLAG_BACKUP_SEMANTICS`.
pub fn flush_dir(dir: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(dir)?
            .sync_all()
    }
    #[cfg(not(windows))]
    {
        File::open(dir)?.sync_all()
    }
}

/// BLAKE3 leyendo del disco y no de la caché del sistema (`FILE_FLAG_NO_BUFFERING` en
/// Windows, con lecturas alineadas a 4 KiB). En otros sistemas, igual que `hash_file`.
pub fn hash_file_uncached(path: &Path) -> io::Result<Hash32> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
        const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_NO_BUFFERING | FILE_FLAG_SEQUENTIAL_SCAN)
            .open(path)?;
        // Sin búfer del sistema, la dirección, el tamaño de cada lectura y la posición deben
        // ser múltiplos del sector: búfer alineado a 4 KiB y lecturas de 1 MiB.
        let mut raw = vec![0u8; BUF + ALIGN];
        let off = raw.as_ptr().align_offset(ALIGN);
        let buf = &mut raw[off..off + BUF];
        let mut hasher = blake3::Hasher::new();
        loop {
            let n = match file.read(buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            hasher.update(&buf[..n]);
            if n % ALIGN != 0 {
                // Lectura corta: fin del archivo.
                break;
            }
        }
        Ok(Hash32(*hasher.finalize().as_bytes()))
    }
    #[cfg(not(windows))]
    {
        hash_file(path)
    }
}

/// Tamaño de bloque de la copia y de la verificación de la importación (ADR-0018): bloques
/// grandes para que un disco mecánico lea y escriba de corrido aunque haya otro trabajo en
/// el mismo disco.
pub const IO_CHUNK: usize = 8 << 20;

/// Alineación de las lecturas sin caché (múltiplo del sector).
const ALIGN: usize = 4096;

/// Abre un archivo para leerlo de corrido (`FILE_FLAG_SEQUENTIAL_SCAN` en Windows: el
/// sistema lee por adelantado en bloques grandes).
fn open_sequential(path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
        std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_SEQUENTIAL_SCAN).open(path)
    }
    #[cfg(not(windows))]
    {
        File::open(path)
    }
}

/// Copia `src` a `dst`, que NO debe existir (`CREATE_NEW`: si existe falla con
/// `AlreadyExists` de forma atómica y no lo toca), en bloques de [`IO_CHUNK`], reservando de
/// entrada el tamaño final (archivo contiguo en un disco mecánico) y conservando la fecha de
/// modificación. Con `flush`, lleva los datos al disco físico (`FlushFileBuffers`) antes de
/// volver; sin él, quien llama DEBE llamar a `flush_file(dst)` antes de verificar la copia.
///
/// Las escrituras pasan por la caché del sistema: la relectura de verificación que sigue
/// (`hash_file`) no vuelve a leer el disco, y el disco escribe en segundo plano mientras se
/// lee el bloque siguiente. Nunca elimina nada: si falla a mitad, el parcial queda y lo
/// limpia quien llama por la salvaguarda (ADR-0007).
pub fn copy_new_file(src: &Path, dst: &Path, flush: bool) -> io::Result<()> {
    use std::io::Write;
    let mut input = open_sequential(src)?;
    let meta = input.metadata()?;
    let len = meta.len();
    let mut output = std::fs::OpenOptions::new().write(true).create_new(true).open(dst)?;
    if len > 0 {
        output.set_len(len)?;
    }
    let mut buf = vec![0u8; len.clamp(64 * 1024, IO_CHUNK as u64) as usize];
    let mut written = 0u64;
    loop {
        let n = read_full(&mut input, &mut buf)?;
        if n == 0 {
            break;
        }
        output.write_all(&buf[..n])?;
        written += n as u64;
        if n < buf.len() {
            break;
        }
    }
    if written != len {
        // El origen cambió de tamaño mientras se copiaba: la copia queda con lo leído y la
        // verificación contra el hash del análisis la rechaza.
        output.set_len(written)?;
    }
    output.set_modified(meta.modified()?)?;
    if flush {
        output.sync_all()?;
    }
    Ok(())
}

/// Resultado de [`check_copy_uncached`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopyCheck {
    /// BLAKE3 de la copia leída del disco físico, no de la caché.
    pub hash: Hash32,
    /// `true` solo si la copia y el original tienen exactamente los mismos bytes.
    pub equal: bool,
}

/// Relee `copy` sin caché (`FILE_FLAG_NO_BUFFERING` en Windows, lecturas alineadas) y, en la
/// MISMA pasada, la compara byte a byte con `original`, leído de nuevo. Equivale a
/// `hash_file_uncached(copy)` más `files_equal(original, copy)` sin leer la copia dos veces
/// (ADR-0018). El hash de la copia se calcula entero aunque haya diferencias, para poder
/// distinguir "la copia no es la del diario" de "el original cambió".
pub fn check_copy_uncached(copy: &Path, original: &Path) -> io::Result<CopyCheck> {
    let mut c = open_uncached(copy)?;
    let mut o = open_sequential(original)?;
    let mut equal = c.metadata()?.len() == o.metadata()?.len();
    let mut raw = vec![0u8; IO_CHUNK + ALIGN];
    let off = raw.as_ptr().align_offset(ALIGN);
    let buf = &mut raw[off..off + IO_CHUNK];
    let mut other = vec![0u8; if equal { IO_CHUNK } else { 0 }];
    let mut hasher = blake3::Hasher::new();
    loop {
        let n = read_uncached(&mut c, buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        if equal {
            let m = read_full(&mut o, &mut other[..n])?;
            equal = m == n && other[..n] == buf[..n];
        }
        if n % ALIGN != 0 {
            // Lectura corta: fin del archivo.
            break;
        }
    }
    if equal {
        // El original no puede tener bytes de más.
        let mut one = [0u8; 1];
        equal = read_full(&mut o, &mut one)? == 0;
    }
    Ok(CopyCheck { hash: Hash32(*hasher.finalize().as_bytes()), equal })
}

/// Abre para leer sin la caché del sistema (en Windows; en otros sistemas, normal).
fn open_uncached(path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
        const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_NO_BUFFERING | FILE_FLAG_SEQUENTIAL_SCAN)
            .open(path)
    }
    #[cfg(not(windows))]
    {
        File::open(path)
    }
}

/// Una lectura sin caché: en Windows, una sola llamada sobre un búfer alineado (la siguiente
/// posición debe seguir alineada); en otros sistemas, hasta llenar el búfer.
fn read_uncached(f: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    #[cfg(windows)]
    loop {
        match f.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            other => return other,
        }
    }
    #[cfg(not(windows))]
    read_full(f, buf)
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
    fn uncached_hash_matches_the_normal_one_at_any_size() {
        let dir = tempfile::tempdir().unwrap();
        for len in [0usize, 1, 4095, 4096, 4097, BUF - 1, BUF, BUF + 1, BUF * 2 + 4100] {
            let data: Vec<u8> = (0..len).map(|i| (i * 31 % 253) as u8).collect();
            let p = write(dir.path(), &format!("f{len}"), &data);
            assert_eq!(hash_file_uncached(&p).unwrap(), hash_bytes(&data), "largo {len}");
        }
    }

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 % 253) as u8).collect()
    }

    #[test]
    fn check_copy_gives_the_hash_and_equality_at_any_size() {
        let dir = tempfile::tempdir().unwrap();
        for len in [0usize, 1, 4095, 4096, 4097, IO_CHUNK - 1, IO_CHUNK, IO_CHUNK + 1, IO_CHUNK * 2 + 4100] {
            let data = pattern(len);
            let a = write(dir.path(), &format!("a{len}"), &data);
            let b = write(dir.path(), &format!("b{len}"), &data);
            let c = check_copy_uncached(&a, &b).unwrap();
            assert_eq!(c, CopyCheck { hash: hash_bytes(&data), equal: true }, "largo {len}");
        }
    }

    #[test]
    fn check_copy_detects_any_difference_and_still_hashes_the_whole_copy() {
        let dir = tempfile::tempdir().unwrap();
        let data = pattern(IO_CHUNK * 2 + 100);
        let copy = write(dir.path(), "copia", &data);
        // Un byte distinto al principio, en el borde de un bloque y al final.
        for pos in [0, IO_CHUNK - 1, IO_CHUNK, data.len() - 1] {
            let mut other = data.clone();
            other[pos] ^= 0x01;
            let orig = write(dir.path(), &format!("o{pos}"), &other);
            let c = check_copy_uncached(&copy, &orig).unwrap();
            assert!(!c.equal, "posición {pos}");
            assert_eq!(c.hash, hash_bytes(&data), "el hash es el de la copia completa");
        }
        // Original más largo o más corto: distinto, aunque el prefijo coincida.
        let mut longer = data.clone();
        longer.push(7);
        let orig = write(dir.path(), "largo", &longer);
        assert!(!check_copy_uncached(&copy, &orig).unwrap().equal);
        let orig = write(dir.path(), "corto", &data[..data.len() - 1]);
        let c = check_copy_uncached(&copy, &orig).unwrap();
        assert!(!c.equal);
        assert_eq!(c.hash, hash_bytes(&data));
        // Sin original no hay verificación posible: error, nunca "igual".
        assert!(check_copy_uncached(&copy, &dir.path().join("no-existe")).is_err());
    }

    #[test]
    fn copy_new_file_copies_content_and_date_and_never_replaces() {
        let dir = tempfile::tempdir().unwrap();
        for len in [0usize, 10, IO_CHUNK + 3] {
            let data = pattern(len);
            let src = write(dir.path(), &format!("s{len}"), &data);
            let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_552_416_127);
            File::options().write(true).open(&src).unwrap().set_modified(old).unwrap();
            let dst = dir.path().join(format!("d{len}"));
            copy_new_file(&src, &dst, len % 2 == 0).unwrap();
            assert_eq!(std::fs::read(&dst).unwrap(), data, "largo {len}");
            assert_eq!(std::fs::metadata(&dst).unwrap().modified().unwrap(), old);
        }
        let src = write(dir.path(), "nuevo", b"nuevo");
        let dst = write(dir.path(), "existente", b"existente");
        let err = copy_new_file(&src, &dst, true).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&dst).unwrap(), b"existente");
        assert!(copy_new_file(&dir.path().join("no-existe"), &dir.path().join("x"), true).is_err());
        assert!(!dir.path().join("x").exists(), "sin origen no se crea nada");
    }

    #[test]
    fn copy_new_file_copies_a_read_only_source_into_a_writable_copy() {
        // Las cámaras marcan como solo lectura las fotos protegidas: la copia debe poder
        // vaciarse al disco (lo que exige abrirla para escribir).
        let dir = tempfile::tempdir().unwrap();
        let src = write(dir.path(), "protegida.jpg", b"foto protegida");
        let mut perm = std::fs::metadata(&src).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&src, perm).unwrap();
        let dst = dir.path().join("copia.jpg");
        copy_new_file(&src, &dst, false).unwrap();
        flush_file(&dst).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"foto protegida");
        let mut perm = std::fs::metadata(&src).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(&src, perm).unwrap();
    }

    #[test]
    fn flushing_files_and_dirs_works_on_real_paths() {
        let dir = tempfile::tempdir().unwrap();
        let p = write(dir.path(), "a", b"datos");
        flush_file(&p).unwrap();
        flush_dir(dir.path()).unwrap();
        assert!(flush_dir(&dir.path().join("no-existe")).is_err());
    }

    #[test]
    fn hex_round_trip_and_rejects_garbage() {
        let h = hash_bytes(b"acervo");
        assert_eq!(Hash32::from_hex(&h.to_hex()), Some(h));
        assert_eq!(Hash32::from_hex("zz"), None);
        assert_eq!(Hash32::from_hex(&"g".repeat(64)), None);
    }
}
