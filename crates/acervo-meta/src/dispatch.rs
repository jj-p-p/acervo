//! Despacho al parser de cada formato. Pista A.

use crate::{MediaMeta, MetaError};
use std::io::{Read, Seek};

pub(crate) fn read<R: Read + Seek>(_reader: R, _ext: &str) -> Result<MediaMeta, MetaError> {
    Err(MetaError::UnknownFormat)
}
