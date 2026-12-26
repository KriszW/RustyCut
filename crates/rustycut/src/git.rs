//! Project folders in Git.

use std::path::Path;

/// Git LFS replaces large files with small texts that start like this.
const POINTER: &[u8] = b"version https://git-lfs.github.com/spec/";
const LARGEST_POINTER: u64 = 1024;

/// Whether this is only the note that Git LFS leaves in place of a file it has not downloaded.
pub fn is_pointer(file: &Path, size: u64) -> bool {
    size <= LARGEST_POINTER && std::fs::read(file).is_ok_and(|bytes| bytes.starts_with(POINTER))
}
