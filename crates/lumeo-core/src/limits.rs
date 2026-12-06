//! Resource limits applied when opening untrusted packages. Safe by default;
//! callers can raise them explicitly.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// Size of the package file on disk.
    pub max_file_bytes: u64,
    /// Number of entries in the zip.
    pub max_parts: usize,
    /// Uncompressed size of any single part.
    pub max_part_bytes: u64,
    /// Sum of uncompressed sizes of all parts.
    pub max_total_bytes: u64,
    /// Max uncompressed/compressed ratio for parts larger than `ratio_floor_bytes`.
    pub max_compression_ratio: u64,
    pub ratio_floor_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_file_bytes: 256 * MB,
            max_parts: 20_000,
            max_part_bytes: 512 * MB,
            max_total_bytes: 2 * GB,
            max_compression_ratio: 250,
            ratio_floor_bytes: 4 * MB,
        }
    }
}

impl Limits {
    /// No practical limits. Only for trusted, locally produced files.
    pub fn trusted() -> Self {
        Self {
            max_file_bytes: u64::MAX,
            max_parts: usize::MAX,
            max_part_bytes: u64::MAX,
            max_total_bytes: u64::MAX,
            max_compression_ratio: u64::MAX,
            ratio_floor_bytes: u64::MAX,
        }
    }
}

const MB: u64 = 1024 * 1024;
const GB: u64 = 1024 * MB;
