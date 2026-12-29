//! Addresses of files, as other programs write them.

use std::{
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, percent_encode};

const URI_START: &str = "file://";
/// Letters an address contains as they are.
const ESCAPED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'/')
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

/// Returns the address of a file, in which special letters are escaped.
pub fn file_uri(path: &Path) -> String {
    format!("{URI_START}{}", percent_encode(path.as_os_str().as_bytes(), ESCAPED))
}

/// Returns the file an address leads to, if it is on this computer.
pub fn path_from_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.trim().strip_prefix(URI_START)?;
    // The name of this computer can stand before the path.
    let path = &rest[rest.find('/')?..];
    let bytes: Vec<u8> = percent_decode_str(path).collect();
    Some(PathBuf::from(OsStr::from_bytes(&bytes)))
}
