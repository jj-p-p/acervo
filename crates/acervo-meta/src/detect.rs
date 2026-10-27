//! Detección de formato por firma. Pista A.

use crate::Format;

pub(crate) fn detect_format(_header: &[u8], _ext: &str) -> Format {
    Format::Unknown
}
