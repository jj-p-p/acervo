//! System services the core uses through traits, so it can be tested with
//! doubles. `acervo-win` implements them with Windows APIs.
//!
//! CONTRACT: implemented by track D and consumed by tracks B and C.

use std::io;
use std::path::Path;

pub use crate::hash::CopyCheck;
use crate::model::{DateTime, Hash32, MediaKind, MediaMeta, RgbImage};
use acervo_meta::Preview;

/// Image decoding and time zone conversion.
pub trait Platform: Send + Sync {
    /// Converts a UTC instant (Unix seconds) to local wall-clock time with the time zone
    /// rules in force on that date.
    fn utc_to_local(&self, unix_secs: i64) -> DateTime;

    /// Generates the media's thumbnail at `out_jpeg` (JPEG, long side `max_px`, EXIF
    /// orientation applied; creates the folder if missing; writes to a temporary and renames) and returns the
    /// reduced image to compute the dHash. For RAW, if the codec fails it uses `previews`.
    /// For video it returns the frame the Shell provides.
    fn thumbnail(
        &self,
        path: &Path,
        kind: MediaKind,
        previews: &[Preview],
        out_jpeg: &Path,
        max_px: u32,
    ) -> io::Result<RgbImage>;

    /// Decodes the whole image (oriented) with the long side limited to `max_px`.
    fn decode(&self, path: &Path, kind: MediaKind, previews: &[Preview], max_px: u32) -> io::Result<RgbImage>;

    /// Encodes an RGB image as JPEG at `out` (quality 0-100).
    fn encode_jpeg(&self, img: &RgbImage, out: &Path, quality: u8) -> io::Result<()>;

    /// Same as [`Platform::thumbnail`], but from the full content of the file already
    /// read into memory (`bytes`), to avoid reading the disk again. `path` is for what
    /// cannot be decoded from memory (video, Shell) and `meta` is the metadata already read
    /// from those same bytes (orientation, declared dimensions and previews). By
    /// default it delegates to `thumbnail` with the path.
    fn thumbnail_from_bytes(
        &self,
        bytes: &[u8],
        path: &Path,
        kind: MediaKind,
        meta: Option<&MediaMeta>,
        out_jpeg: &Path,
        max_px: u32,
    ) -> io::Result<RgbImage> {
        let _ = bytes;
        let previews = meta.map(|m| m.previews.as_slice()).unwrap_or(&[]);
        self.thumbnail(path, kind, previews, out_jpeg, max_px)
    }

    /// Frames of a video to search for faces (ADR-0020), oriented and with the long side
    /// limited to `max_px`. `pick` receives the duration (if known) and returns the desired
    /// instants in ms; each delivered frame carries its actual instant, which may fall up to
    /// `tolerance_ms` before the requested one (to avoid decoding extra after a key frame; with
    /// 0 the first frame at or after the instant is delivered, which is useful to
    /// obtain a frame already seen again). An unreadable video returns an error, never hangs:
    /// implementations bound the total time. By default, unsupported.
    fn video_frames(
        &self,
        path: &Path,
        max_px: u32,
        tolerance_ms: u64,
        pick: &dyn Fn(Option<u64>) -> Vec<u64>,
    ) -> io::Result<Vec<VideoFrame>> {
        let _ = (path, max_px, tolerance_ms, pick);
        Err(io::Error::new(io::ErrorKind::Unsupported, "esta plataforma no extrae fotogramas de video"))
    }
}

/// Frame of a video and its actual instant.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoFrame {
    pub ms: u64,
    pub image: RgbImage,
}

/// Size and modification date (Unix seconds, like [`crate::model::SourceFile`]) of a
/// file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    pub size: u64,
    pub mtime: Option<i64>,
    /// Identity of the file, when the platform reports it.
    pub identity: Option<FileIdentity>,
    /// NTFS change time (100 ns ticks since 1601), when the platform reports it. It moves with
    /// every write or metadata change, and user code cannot set it.
    pub change_time: Option<u64>,
}

impl FileStamp {
    /// Same size and modification date: what a rename or a move on the same volume keeps.
    pub fn same_size_and_date(&self, other: &FileStamp) -> bool {
        self.size == other.size && self.mtime == other.mtime
    }
}

/// Identity of a file on its volume: two paths with the same identity are the same file
/// (hard links included).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileIdentity {
    pub volume: u64,
    pub index: u64,
}

/// Safe file operations (ADR-0007). None replaces an existing destination.
pub trait FsOps: Send + Sync {
    /// Copy preserving the modification date. Fails with `AlreadyExists` if `dst` exists.
    fn copy_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()>;
    /// Renames within the same volume (without copying). Fails with `AlreadyExists` if `dst`
    /// exists and with an error if the volumes differ: moving across volumes is done by `execute`
    /// as a verified copy + deletion of the source (ADR-0007).
    fn rename_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()>;
    /// Deletes a file. Only used on own verified copies or own partials.
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    fn create_dir_all(&self, path: &Path) -> io::Result<()>;
    /// `true` if both existing paths (or their nearest existing folders) are on the
    /// same volume.
    fn same_volume(&self, a: &Path, b: &Path) -> io::Result<bool>;
    /// Free bytes available to the user on the volume of `path`.
    fn free_space(&self, path: &Path) -> io::Result<u64>;
    fn exists(&self, path: &Path) -> bool;
    /// BLAKE3 of the whole file.
    fn hash_file(&self, path: &Path) -> io::Result<Hash32>;
    /// Byte-by-byte comparison.
    fn files_equal(&self, a: &Path, b: &Path) -> io::Result<bool>;
    /// Identity of the file behind `path`. The default only recognizes the same canonical path;
    /// production uses the volume serial and file index. `file_stamp` also reports it.
    fn file_identity(&self, path: &Path) -> io::Result<FileIdentity> {
        use std::hash::{Hash, Hasher};
        let canonical = std::fs::canonicalize(path)?;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        canonical.hash(&mut h);
        Ok(FileIdentity { volume: 0, index: h.finish() })
    }

    /// Brings the data of a file to the physical disk (`FlushFileBuffers`). By default it uses
    /// `crate::hash::flush_file`.
    fn flush_file(&self, path: &Path) -> io::Result<()> {
        crate::hash::flush_file(path)
    }
    /// Brings the entries of a folder to the physical disk (a just-made rename). By
    /// default it uses `crate::hash::flush_dir`.
    fn flush_dir(&self, dir: &Path) -> io::Result<()> {
        crate::hash::flush_dir(dir)
    }
    /// BLAKE3 reading from the disk and not from the system cache. Used right before deleting
    /// a source, so as not to trust data that might not be written yet. By default it
    /// uses `crate::hash::hash_file_uncached`.
    fn hash_file_uncached(&self, path: &Path) -> io::Result<Hash32> {
        crate::hash::hash_file_uncached(path)
    }

    /// Like [`FsOps::copy_no_replace`], but without bringing the data to disk: the caller MUST
    /// call [`FsOps::flush_file`] on `dst` before verifying the copy. It lets
    /// the import release the source disk while the destination one finishes writing
    /// (ADR-0018). By default, `copy_no_replace` (which already brings them).
    fn copy_no_replace_unflushed(&self, src: &Path, dst: &Path) -> io::Result<()> {
        self.copy_no_replace(src, dst)
    }

    /// Like [`FsOps::copy_no_replace_unflushed`], and also returns the BLAKE3 of the copy's
    /// content. Real implementations compute it with the bytes they read from the source
    /// and write, while copying ([`crate::hash::copy_new_file_hashed`]), without rereading the
    /// copy (ADR-0023). By default, copy and then `hash_file(dst)`.
    fn copy_no_replace_unflushed_hashed(&self, src: &Path, dst: &Path) -> io::Result<Hash32> {
        self.copy_no_replace_unflushed(src, dst)?;
        self.hash_file(dst)
    }

    /// Rereads `copy` from the physical disk (no cache) and compares it byte by byte with `original`.
    /// By default, `hash_file_uncached(copy)` plus `files_equal(original, copy)`; real
    /// implementations do it in a single pass
    /// ([`crate::hash::check_copy_uncached`]).
    fn check_copy(&self, copy: &Path, original: &Path) -> io::Result<CopyCheck> {
        Ok(CopyCheck { hash: self.hash_file_uncached(copy)?, equal: self.files_equal(original, copy)? })
    }

    /// Size and modification date of a regular file, without reading its content (move on
    /// the same volume, ADR-0019). By default, [`crate::scan::file_stamp`].
    fn file_stamp(&self, path: &Path) -> io::Result<FileStamp> {
        crate::scan::file_stamp(path)
    }

    /// Reads the whole file into memory (the analysis does it once per file and from
    /// that buffer takes hash, metadata and thumbnail). By default, `std::fs::read`.
    fn read_all(&self, path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }
    /// Identity of the physical disk containing `path`, to read each disk with its own
    /// threads. `None` if it cannot be known (the analysis then groups by drive).
    fn device_key(&self, path: &Path) -> Option<String> {
        let _ = path;
        None
    }
    /// `Some(true)` if the disk has a seek penalty (mechanical), `Some(false)` if
    /// not (SSD), `None` if unknown (treated as mechanical: a single reader).
    fn is_rotational(&self, path: &Path) -> Option<bool> {
        let _ = path;
        None
    }
}

/// Inference of the face models (ADR-0010). Tensor preparation and
/// interpretation of outputs is pure math in `crate::faces`.
pub trait FaceEngine: Send + Sync {
    /// Runs YuNet on a 1x3x640x640 tensor (BGR, 0-255, NCHW). Returns the 12 outputs
    /// in the order `cls_8, cls_16, cls_32, obj_8, obj_16, obj_32, bbox_8, bbox_16, bbox_32,
    /// kps_8, kps_16, kps_32`, each flattened.
    fn detect(&self, input: &[f32]) -> io::Result<Vec<Vec<f32>>>;
    /// Runs SFace on a 1x3x112x112 tensor (RGB, 0-255, NCHW) and returns 128 values
    /// unnormalized.
    fn embed(&self, input: &[f32]) -> io::Result<Vec<f32>>;
    /// Description of the device in use ("GPU: NVIDIA GeForce RTX 5060" or "CPU").
    fn device(&self) -> String;
}

/// Portable `FsOps` implementation with `std`, for tests and as a reference. It is NOT
/// safe against races (it checks existence and then acts); in production the one in
/// `acervo-win` is used, which delegates the guarantee to the operating system.
pub struct StdFs;

impl FsOps for StdFs {
    fn copy_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()> {
        crate::hash::copy_new_file(src, dst, true)
    }

    fn copy_no_replace_unflushed(&self, src: &Path, dst: &Path) -> io::Result<()> {
        crate::hash::copy_new_file(src, dst, false)
    }

    fn copy_no_replace_unflushed_hashed(&self, src: &Path, dst: &Path) -> io::Result<Hash32> {
        crate::hash::copy_new_file_hashed(src, dst)
    }

    fn check_copy(&self, copy: &Path, original: &Path) -> io::Result<CopyCheck> {
        crate::hash::check_copy_uncached(copy, original)
    }

    fn rename_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()> {
        if dst.exists() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "el destino ya existe"));
        }
        std::fs::rename(src, dst)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        std::fs::create_dir_all(path)
    }

    fn same_volume(&self, a: &Path, b: &Path) -> io::Result<bool> {
        fn root(p: &Path) -> Option<std::path::Component<'_>> {
            p.components().next()
        }
        Ok(root(a) == root(b))
    }

    fn free_space(&self, _path: &Path) -> io::Result<u64> {
        Ok(u64::MAX)
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn hash_file(&self, path: &Path) -> io::Result<Hash32> {
        crate::hash::hash_file(path)
    }

    fn files_equal(&self, a: &Path, b: &Path) -> io::Result<bool> {
        crate::hash::files_equal(a, b)
    }
}
