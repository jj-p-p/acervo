//! Integración de Acervo con Windows: implementa `acervo_core::platform::{Platform, FsOps,
//! FaceEngine}` con APIs del sistema (WIC, Shell, Media Foundation, Windows ML, Win32), sin otras
//! dependencias que el crate `windows` de Microsoft (ADR-0009, ADR-0010).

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
