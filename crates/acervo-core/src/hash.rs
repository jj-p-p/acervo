//! Content hash (BLAKE3) and byte-by-byte comparison (ADR-0004).

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::mpsc;

use crate::model::Hash32;

const BUF: usize = 1 << 20;

/// BLAKE3 of the whole file, read in 1 MiB blocks.
/// SHA-256 of a file, streamed (replicated here to avoid a dependency; FIPS 180-4).
pub fn sha256_file(path: &Path) -> io::Result<[u8; 32]> {
    use std::io::Read;
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    fn block(h: &mut [u32; 8], b: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (i, c) in b.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = *h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    let mut file = std::fs::File::open(path)?;
    let mut len: u64 = 0;
    let mut pending: Vec<u8> = Vec::with_capacity(64);
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        len += n as u64;
        let mut data = &buf[..n];
        if !pending.is_empty() {
            let take = (64 - pending.len()).min(data.len());
            pending.extend_from_slice(&data[..take]);
            data = &data[take..];
            if pending.len() == 64 {
                let b: [u8; 64] = pending[..].try_into().unwrap();
                block(&mut h, &b);
                pending.clear();
            }
        }
        let mut chunks = data.chunks_exact(64);
        for c in &mut chunks {
            block(&mut h, c.try_into().unwrap());
        }
        pending.extend_from_slice(chunks.remainder());
    }
    let mut tail = pending;
    tail.push(0x80);
    while tail.len() % 64 != 56 {
        tail.push(0);
    }
    tail.extend_from_slice(&(len.wrapping_mul(8)).to_be_bytes());
    for c in tail.chunks_exact(64) {
        block(&mut h, c.try_into().unwrap());
    }
    let mut out = [0u8; 32];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    Ok(out)
}

/// Lowercase hexadecimal of a SHA-256 digest.
pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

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

/// `true` only if both files have exactly the same bytes.
///
/// Reads in blocks of [`IO_CHUNK`] and, if the file takes more than one block, reads `b` in a
/// thread of its own while `a` is read (ADR-0023): with the files on different disks the two
/// reads advance at once, and on the same mechanical disk the large blocks keep the
/// head from jumping every so often.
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

/// Read block for a file of `len` bytes: [`IO_CHUNK`], or less if the file is
/// small (without reserving 8 MiB to compare a thumbnail).
fn chunk_for(len: u64) -> usize {
    len.clamp(64 * 1024, IO_CHUNK as u64) as usize
}

/// Files of more than one block: the other file is read ahead in its own thread.
const READ_AHEAD_MIN: u64 = IO_CHUNK as u64;

/// The second file of a comparison: read in the same thread (small files) or
/// ahead in another one (ADR-0023).
fn other_stream(file: File, len: u64, chunk: usize) -> Box<dyn ByteStream> {
    if len > READ_AHEAD_MIN {
        Box::new(ReadAhead::spawn(file, chunk))
    } else {
        Box::new(SerialStream { file, buf: vec![0u8; chunk] })
    }
}

/// Byte stream against which what is read from the other file is compared.
trait ByteStream {
    /// `true` if the next bytes of the stream are exactly `data` (it consumes them).
    fn matches(&mut self, data: &[u8]) -> io::Result<bool>;
    /// `true` if the stream has no more bytes.
    fn at_end(&mut self) -> io::Result<bool>;
}

/// Read in the same thread.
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

/// Read-ahead: a thread reads the file in blocks and hands them over through a channel of
/// capacity one (at most three blocks in memory: the one being read, the one waiting and the one
/// in use). Used blocks return to the thread so as not to allocate memory on each round. On
/// drop, the thread ends as soon as the read in progress finishes.
struct ReadAhead {
    rx: Option<mpsc::Receiver<io::Result<Vec<u8>>>>,
    back: mpsc::Sender<Vec<u8>>,
    thread: Option<std::thread::JoinHandle<()>>,
    cur: Vec<u8>,
    pos: usize,
    eof: bool,
}

/// Blocks of the read-ahead: the one the thread reads, the one waiting in the channel and the
/// one in use.
const POOL: usize = 3;

impl ReadAhead {
    fn spawn(mut file: File, chunk: usize) -> Self {
        let (tx, rx) = mpsc::sync_channel::<io::Result<Vec<u8>>>(1);
        let (back, back_rx) = mpsc::channel::<Vec<u8>>();
        // If the thread cannot be created, the channel is left without a sender and the first read
        // returns an error: never "equal" without having read.
        let thread = std::thread::Builder::new()
            .name("acervo-lectura".into())
            .spawn(move || {
                let mut made = 0;
                loop {
                    // Up to three own blocks; after that, only those that come back (without allocating or
                    // zeroing 8 MiB on each round).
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

    /// Fetches the next block. `false` at the end of the file.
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

    /// What remains of the current block, or the whole next block; `None` at the end.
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
        // Without a receiver, the thread's `send` fails; without a sender of used blocks, so does its
        // wait for a free block: the thread ends in either case.
        self.rx = None;
        self.back = mpsc::channel().0;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Brings to the physical disk the data of an already-written file (`sync_all` = `FlushFileBuffers`
/// on Windows). Requires write permission on the file.
pub fn flush_file(path: &Path) -> io::Result<()> {
    std::fs::OpenOptions::new().write(true).open(path)?.sync_all()
}

/// Brings to the physical disk the entries of a folder (for example, a just-made rename).
/// On Windows a folder is only opened with `FILE_FLAG_BACKUP_SEMANTICS`.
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

/// BLAKE3 reading from the disk and not from the system cache (`FILE_FLAG_NO_BUFFERING` on
/// Windows, with reads aligned to 4 KiB). On other systems, same as `hash_file`.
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
        // Without the system buffer, the address, the size of each read and the position must
        // be multiples of the sector: a 4 KiB-aligned buffer and 1 MiB reads.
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
                // Short read: end of the file.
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

/// Block size of the copy and of the import verification (ADR-0018): large
/// blocks so that a mechanical disk reads and writes continuously even if there is other work on
/// the same disk.
pub const IO_CHUNK: usize = 8 << 20;

/// Alignment of uncached reads (multiple of the sector).
const ALIGN: usize = 4096;

/// Opens a file to read it straight through (`FILE_FLAG_SEQUENTIAL_SCAN` on Windows: the
/// system reads ahead in large blocks).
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

/// Copies `src` to `dst`, which must NOT exist (`CREATE_NEW`: if it exists it fails with
/// `AlreadyExists` atomically and does not touch it), in blocks of [`IO_CHUNK`], reserving the
/// final size up front (contiguous file on a mechanical disk) and keeping the
/// modification date. With `flush`, brings the data to the physical disk (`FlushFileBuffers`) before
/// returning; without it, the caller MUST call `flush_file(dst)` before verifying the copy.
///
/// Writes go through the system cache: the verification reread that follows
/// (`hash_file`) does not read the disk again, and the disk writes in the background while the
/// next block is read. It never deletes anything: if it fails midway, the partial stays and is
/// cleaned up by the caller through the safeguard (ADR-0007).
pub fn copy_new_file(src: &Path, dst: &Path, flush: bool) -> io::Result<()> {
    copy_impl(src, dst, flush, false).map(|_| ())
}

/// Like [`copy_new_file`] without bringing the data to disk, and it also returns the BLAKE3 of the
/// bytes that were read from the source and written to the copy, computed while copying
/// (ADR-0023). The caller MUST call `flush_file(dst)` before considering the copy written;
/// the reread from the physical disk is done afterwards by the uncached verification.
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
        // The next block is read from the source while the current one is written (ADR-0023).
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
        // The source changed size while being copied: the copy keeps what was read and the
        // verification against the analysis hash rejects it.
        output.set_len(written)?;
    }
    output.set_modified(meta.modified()?)?;
    if flush {
        output.sync_all()?;
    }
    Ok(hasher.map(|h| Hash32(*h.finalize().as_bytes())))
}

/// Result of [`check_copy_uncached`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopyCheck {
    /// BLAKE3 of the copy read from the physical disk, not from the cache.
    pub hash: Hash32,
    /// `true` only if the copy and the original have exactly the same bytes.
    pub equal: bool,
}

/// Rereads `copy` without cache (`FILE_FLAG_NO_BUFFERING` on Windows, aligned reads) and, in the
/// SAME pass, compares it byte by byte with `original`, read again. Equivalent to
/// `hash_file_uncached(copy)` plus `files_equal(original, copy)` without reading the copy twice
/// (ADR-0018). The copy's hash is computed in full even if there are differences, to be able to
/// distinguish "the copy is not the one in the journal" from "the original changed".
pub fn check_copy_uncached(copy: &Path, original: &Path) -> io::Result<CopyCheck> {
    let mut c = open_uncached(copy)?;
    let o = open_sequential(original)?;
    let len = c.metadata()?.len();
    let mut equal = len == o.metadata()?.len();
    let mut raw = vec![0u8; IO_CHUNK + ALIGN];
    let off = raw.as_ptr().align_offset(ALIGN);
    let buf = &mut raw[off..off + IO_CHUNK];
    // The original is read in its own thread while the copy is reread (ADR-0023): they are usually
    // on different disks and so the two reads advance at once.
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
            // Short read: end of the file.
            break;
        }
    }
    if equal {
        // The original cannot have extra bytes.
        equal = other.at_end()?;
    }
    Ok(CopyCheck { hash: Hash32(*hasher.finalize().as_bytes()), equal })
}

/// Opens for reading without the system cache (on Windows; on other systems, normal).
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

/// An uncached read: on Windows, a single call over an aligned buffer (the next
/// position must remain aligned); on other systems, until the buffer is full.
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

/// Reads until the buffer is full or the end is reached (a `read` may return less).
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
    #[test]
    fn sha256_matches_the_standard_vectors() {
        let dir = tempfile::tempdir().unwrap();
        let digest = |data: &[u8]| {
            let p = dir.path().join("v.bin");
            std::fs::write(&p, data).unwrap();
            to_hex(&sha256_file(&p).unwrap())
        };
        assert_eq!(digest(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(digest(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        // 56 bytes: the length does not fit in the same block as the message.
        assert_eq!(digest(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
        // One million 'a' (FIPS 180-4 vector): many blocks, read in several buffers.
        let p = dir.path().join("million.bin");
        std::fs::write(&p, vec![b'a'; 1_000_000]).unwrap();
        assert_eq!(to_hex(&sha256_file(&p).unwrap()), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
    }

    use super::*;

    fn write(dir: &Path, name: &str, data: &[u8]) -> std::path::PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, data).unwrap();
        p
    }

    #[test]
    fn hash_matches_blake3_reference() {
        // Reference BLAKE3 vector for the empty input.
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
        // A different byte at the start, at a block boundary and at the end.
        for pos in [0, IO_CHUNK - 1, IO_CHUNK, data.len() - 1] {
            let mut other = data.clone();
            other[pos] ^= 0x01;
            let orig = write(dir.path(), &format!("o{pos}"), &other);
            let c = check_copy_uncached(&copy, &orig).unwrap();
            assert!(!c.equal, "posición {pos}");
            assert_eq!(c.hash, hash_bytes(&data), "el hash es el de la copia completa");
        }
        // Original longer or shorter: different, even if the prefix matches.
        let mut longer = data.clone();
        longer.push(7);
        let orig = write(dir.path(), "largo", &longer);
        assert!(!check_copy_uncached(&copy, &orig).unwrap().equal);
        let orig = write(dir.path(), "corto", &data[..data.len() - 1]);
        let c = check_copy_uncached(&copy, &orig).unwrap();
        assert!(!c.equal);
        assert_eq!(c.hash, hash_bytes(&data));
        // Without an original no verification is possible: error, never "equal".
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

    /// Sizes that cross the read-ahead threshold and the block edges.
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
            // And the hashless copy gives the same content.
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
        // Cameras mark protected photos as read-only: the copy must be able to be
        // flushed to disk (which requires opening it for writing).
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
