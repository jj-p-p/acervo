//! Hash de contenido (BLAKE3) y comparación byte a byte (ADR-0004).

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::mpsc;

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
///
/// Lee en bloques de [`IO_CHUNK`] y, si el archivo ocupa más de un bloque, lee `b` en un
/// hilo propio mientras se lee `a` (ADR-0023): con los archivos en discos distintos las dos
/// lecturas avanzan a la vez, y en el mismo disco mecánico los bloques grandes evitan que el
/// cabezal salte cada poco.
pub fn files_equal(a: &Path, b: &Path) -> io::Result<bool> {
    let mut fa = open_sequential(a)?;
    let fb = open_sequential(b)?;
    let len = fa.metadata()?.len();
    if len != fb.metadata()?.len() {
        return Ok(false);
    }
    let chunk = chunk_for(len);
    let mut ba = vec![0u8; chunk];
    let mut other = other_stream(fb, len, chunk);
    loop {
        let n = read_full(&mut fa, &mut ba)?;
        if n == 0 {
            return other.at_end();
        }
        if !other.matches(&ba[..n])? {
            return Ok(false);
        }
    }
}

/// Bloque de lectura para un archivo de `len` bytes: [`IO_CHUNK`], o menos si el archivo es
/// chico (sin reservar 8 MiB para comparar una miniatura).
fn chunk_for(len: u64) -> usize {
    len.clamp(64 * 1024, IO_CHUNK as u64) as usize
}

/// Archivos de más de un bloque: el otro archivo se lee por adelantado en su propio hilo.
const READ_AHEAD_MIN: u64 = IO_CHUNK as u64;

/// El segundo archivo de una comparación: leído en el mismo hilo (archivos chicos) o por
/// adelantado en otro (ADR-0023).
fn other_stream(file: File, len: u64, chunk: usize) -> Box<dyn ByteStream> {
    if len > READ_AHEAD_MIN {
        Box::new(ReadAhead::spawn(file, chunk))
    } else {
        Box::new(SerialStream { file, buf: vec![0u8; chunk] })
    }
}

/// Flujo de bytes contra el que se compara lo leído del otro archivo.
trait ByteStream {
    /// `true` si los próximos bytes del flujo son exactamente `data` (los consume).
    fn matches(&mut self, data: &[u8]) -> io::Result<bool>;
    /// `true` si el flujo no tiene más bytes.
    fn at_end(&mut self) -> io::Result<bool>;
}

/// Lectura en el mismo hilo.
struct SerialStream {
    file: File,
    buf: Vec<u8>,
}

impl ByteStream for SerialStream {
    fn matches(&mut self, mut data: &[u8]) -> io::Result<bool> {
        while !data.is_empty() {
            let want = data.len().min(self.buf.len());
            let got = read_full(&mut self.file, &mut self.buf[..want])?;
            if got != want || self.buf[..want] != data[..want] {
                return Ok(false);
            }
            data = &data[want..];
        }
        Ok(true)
    }

    fn at_end(&mut self) -> io::Result<bool> {
        let mut one = [0u8; 1];
        Ok(read_full(&mut self.file, &mut one)? == 0)
    }
}

/// Lectura por adelantado: un hilo lee el archivo en bloques y los entrega por un canal de
/// capacidad uno (a lo sumo tres bloques en memoria: el que se lee, el que espera y el que se
/// usa). Los bloques usados vuelven al hilo para no reservar memoria en cada vuelta. Al
/// soltarlo, el hilo termina en cuanto acaba la lectura en curso.
struct ReadAhead {
    rx: Option<mpsc::Receiver<io::Result<Vec<u8>>>>,
    back: mpsc::Sender<Vec<u8>>,
    thread: Option<std::thread::JoinHandle<()>>,
    cur: Vec<u8>,
    pos: usize,
    eof: bool,
}

/// Bloques de la lectura por adelantado: el que lee el hilo, el que espera en el canal y el
/// que se está usando.
const POOL: usize = 3;

impl ReadAhead {
    fn spawn(mut file: File, chunk: usize) -> Self {
        let (tx, rx) = mpsc::sync_channel::<io::Result<Vec<u8>>>(1);
        let (back, back_rx) = mpsc::channel::<Vec<u8>>();
        // Si no se puede crear el hilo, el canal queda sin emisor y la primera lectura
        // devuelve un error: nunca "igual" sin haber leído.
        let thread = std::thread::Builder::new()
            .name("acervo-lectura".into())
            .spawn(move || {
                let mut made = 0;
                loop {
                    // Hasta tres bloques propios; después, solo los que vuelven (sin reservar ni
                    // poner a cero 8 MiB en cada vuelta).
                    let mut buf = match back_rx.try_recv() {
                        Ok(b) => b,
                        Err(_) if made < POOL => {
                            made += 1;
                            vec![0u8; chunk]
                        }
                        Err(_) => match back_rx.recv() {
                            Ok(b) => b,
                            Err(_) => return,
                        },
                    };
                    buf.resize(chunk, 0);
                    match read_full(&mut file, &mut buf) {
                        Ok(n) => {
                            buf.truncate(n);
                            if tx.send(Ok(buf)).is_err() || n == 0 {
                                return;
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(Err(e));
                            return;
                        }
                    }
                }
            })
            .ok();
        ReadAhead { rx: Some(rx), back, thread, cur: Vec::new(), pos: 0, eof: false }
    }

    /// Trae el bloque siguiente. `false` al final del archivo.
    fn fill(&mut self) -> io::Result<bool> {
        if self.eof {
            return Ok(false);
        }
        let next = match self.rx.as_ref().map(|rx| rx.recv()) {
            Some(Ok(r)) => r?,
            _ => return Err(io::Error::other("la lectura por adelantado se interrumpió")),
        };
        let used = std::mem::replace(&mut self.cur, next);
        if used.capacity() > 0 {
            let _ = self.back.send(used);
        }
        self.pos = 0;
        if self.cur.is_empty() {
            self.eof = true;
            return Ok(false);
        }
        Ok(true)
    }

    /// Lo que queda del bloque actual, o el bloque siguiente entero; `None` al final.
    fn next_block(&mut self) -> io::Result<Option<&[u8]>> {
        if self.pos == self.cur.len() && !self.fill()? {
            return Ok(None);
        }
        let start = self.pos;
        self.pos = self.cur.len();
        Ok(Some(&self.cur[start..]))
    }
}

impl ByteStream for ReadAhead {
    fn matches(&mut self, mut data: &[u8]) -> io::Result<bool> {
        while !data.is_empty() {
            if self.pos == self.cur.len() && !self.fill()? {
                return Ok(false);
            }
            let m = (self.cur.len() - self.pos).min(data.len());
            if self.cur[self.pos..self.pos + m] != data[..m] {
                return Ok(false);
            }
            self.pos += m;
            data = &data[m..];
        }
        Ok(true)
    }

    fn at_end(&mut self) -> io::Result<bool> {
        if self.pos < self.cur.len() {
            return Ok(false);
        }
        Ok(!self.fill()?)
    }
}

impl Drop for ReadAhead {
    fn drop(&mut self) {
        // Sin receptor, el `send` del hilo falla; sin emisor de bloques usados, también su
        // espera de un bloque libre: el hilo termina en cualquiera de los dos casos.
        self.rx = None;
        self.back = mpsc::channel().0;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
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
    copy_impl(src, dst, flush, false).map(|_| ())
}

/// Como [`copy_new_file`] sin llevar los datos al disco, y además devuelve el BLAKE3 de los
/// bytes que se leyeron del origen y se escribieron en la copia, calculado mientras se copia
/// (ADR-0023). Quien llama DEBE llamar a `flush_file(dst)` antes de dar la copia por escrita;
/// la relectura del disco físico la hace después la verificación sin caché.
pub fn copy_new_file_hashed(src: &Path, dst: &Path) -> io::Result<Hash32> {
    copy_impl(src, dst, false, true).map(|h| h.unwrap_or(Hash32([0; 32])))
}

fn copy_impl(src: &Path, dst: &Path, flush: bool, hash: bool) -> io::Result<Option<Hash32>> {
    use std::io::Write;
    let input = open_sequential(src)?;
    let meta = input.metadata()?;
    let len = meta.len();
    let mut output = std::fs::OpenOptions::new().write(true).create_new(true).open(dst)?;
    if len > 0 {
        output.set_len(len)?;
    }
    let mut hasher = hash.then(blake3::Hasher::new);
    let chunk = chunk_for(len);
    let mut written = 0u64;
    let mut put = |data: &[u8]| -> io::Result<()> {
        output.write_all(data)?;
        if let Some(h) = hasher.as_mut() {
            h.update(data);
        }
        written += data.len() as u64;
        Ok(())
    };
    if len > READ_AHEAD_MIN {
        // El bloque siguiente se lee del origen mientras se escribe el actual (ADR-0023).
        let mut ahead = ReadAhead::spawn(input, chunk);
        while let Some(block) = ahead.next_block()? {
            put(block)?;
        }
    } else {
        let mut input = input;
        let mut buf = vec![0u8; chunk];
        loop {
            let n = read_full(&mut input, &mut buf)?;
            if n == 0 {
                break;
            }
            put(&buf[..n])?;
            if n < buf.len() {
                break;
            }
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
    Ok(hasher.map(|h| Hash32(*h.finalize().as_bytes())))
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
    let o = open_sequential(original)?;
    let len = c.metadata()?.len();
    let mut equal = len == o.metadata()?.len();
    let mut raw = vec![0u8; IO_CHUNK + ALIGN];
    let off = raw.as_ptr().align_offset(ALIGN);
    let buf = &mut raw[off..off + IO_CHUNK];
    // El original se lee en su propio hilo mientras se relee la copia (ADR-0023): suelen
    // estar en discos distintos y así las dos lecturas avanzan a la vez.
    let mut other = other_stream(o, if equal { len } else { 0 }, chunk_for(if equal { len } else { 0 }));
    let mut hasher = blake3::Hasher::new();
    loop {
        let n = read_uncached(&mut c, buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        if equal {
            equal = other.matches(&buf[..n])?;
        }
        if n % ALIGN != 0 {
            // Lectura corta: fin del archivo.
            break;
        }
    }
    if equal {
        // El original no puede tener bytes de más.
        equal = other.at_end()?;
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

    /// Tamaños que cruzan el umbral de la lectura por adelantado y los bordes de bloque.
    const SIZES: [usize; 7] = [0, 1, 70_000, IO_CHUNK - 1, IO_CHUNK, IO_CHUNK + 1, IO_CHUNK * 2 + 4100];

    #[test]
    fn files_equal_with_read_ahead_at_any_size() {
        let dir = tempfile::tempdir().unwrap();
        for len in SIZES {
            let data = pattern(len);
            let a = write(dir.path(), &format!("a{len}"), &data);
            let b = write(dir.path(), &format!("b{len}"), &data);
            assert!(files_equal(&a, &b).unwrap(), "largo {len}");
            assert!(files_equal(&b, &a).unwrap(), "largo {len}");
        }
    }

    #[test]
    fn files_equal_detects_one_byte_anywhere_in_a_large_file() {
        let dir = tempfile::tempdir().unwrap();
        let data = pattern(IO_CHUNK * 2 + 100);
        let a = write(dir.path(), "a", &data);
        for pos in [0, IO_CHUNK - 1, IO_CHUNK, IO_CHUNK * 2, data.len() - 1] {
            let mut other = data.clone();
            other[pos] ^= 0x40;
            let b = write(dir.path(), &format!("b{pos}"), &other);
            assert!(!files_equal(&a, &b).unwrap(), "posición {pos}");
            assert!(!files_equal(&b, &a).unwrap(), "posición {pos}");
        }
        assert!(files_equal(&a, &dir.path().join("no-existe")).is_err());
    }

    #[test]
    fn hashed_copy_gives_the_content_hash_date_and_never_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_552_416_127);
        for len in SIZES {
            let data = pattern(len);
            let src = write(dir.path(), &format!("s{len}"), &data);
            File::options().write(true).open(&src).unwrap().set_modified(old).unwrap();
            let dst = dir.path().join(format!("d{len}"));
            let h = copy_new_file_hashed(&src, &dst).unwrap();
            assert_eq!(h, hash_bytes(&data), "largo {len}");
            flush_file(&dst).unwrap();
            assert_eq!(std::fs::read(&dst).unwrap(), data, "largo {len}");
            assert_eq!(std::fs::metadata(&dst).unwrap().modified().unwrap(), old, "largo {len}");
            // Y la copia sin hash da el mismo contenido.
            let plain = dir.path().join(format!("p{len}"));
            copy_new_file(&src, &plain, true).unwrap();
            assert_eq!(std::fs::read(&plain).unwrap(), data, "largo {len}");
        }
        let src = write(dir.path(), "nuevo", &pattern(IO_CHUNK + 5));
        let dst = write(dir.path(), "existente", b"existente");
        assert_eq!(copy_new_file_hashed(&src, &dst).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&dst).unwrap(), b"existente");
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
