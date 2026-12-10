//! Acervo's integration with Windows: implements `acervo_core::platform::{Platform, FsOps,
//! FaceEngine}` with system APIs (WIC, Shell, Media Foundation, Windows ML, Win32), with no other
//! dependencies than Microsoft's `windows` crate (ADR-0009, ADR-0010).

#![warn(clippy::undocumented_unsafe_blocks)]
mod util;

pub mod enhance;
pub mod fs;
pub mod ml;
pub mod orient;
pub mod platform;
pub mod shell;
pub mod transcode;
pub mod tz;
pub mod video;
pub mod wic;

pub use fs::{device_key, is_rotational, set_hidden, volume_root, WinFs};
pub use ml::WinFaceEngine;
pub use platform::WinPlatform;
