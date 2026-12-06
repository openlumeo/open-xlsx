//! An OOXML package (docx/xlsx/pptx are zip archives of XML parts).
//!
//! Guarantees:
//! - Opening enforces [`Limits`] and refuses ambiguous or unsafe archives.
//! - Parts that are never modified are copied to the output as their original
//!   compressed bytes, so untouched parts stay byte-identical.
//! - Output is deterministic: the same edits produce the same bytes.

use crate::limits::Limits;
use crate::refusal::{FixOption, Refusal, RefusalKind, Result};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Cursor, Read, Write};
use std::sync::{Arc, Mutex};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

/// SHA-256 of a byte string, hex encoded.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct Fingerprint(pub String);

impl Fingerprint {
    pub fn of(bytes: &[u8]) -> Self {
        let digest = Sha256::digest(bytes);
        let mut s = String::with_capacity(64);
        for b in digest.iter() {
            s.push_str(&format!("{b:02x}"));
        }
        Fingerprint(s)
    }
    pub fn short(&self) -> &str {
        &self.0[..12.min(self.0.len())]
    }
}

impl std::fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone)]
enum PartState {
    /// Unchanged since open; written by raw copy of the original entry.
    Original {
        index: usize,
    },
    /// Replaced content (may be byte-equal to the original; we still re-encode).
    Modified(Arc<Vec<u8>>),
    /// New part, not present in the original archive.
    Added(Arc<Vec<u8>>),
    Deleted,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PartInfo {
    pub name: String,
    pub size: u64,
    pub compressed_size: u64,
    pub crc32: u32,
    pub state: &'static str,
}

/// An opened package. Cheap to clone (original bytes are shared).
#[derive(Clone)]
pub struct Package {
    original: Arc<Vec<u8>>,
    fingerprint: Fingerprint,
    limits: Limits,
    /// Part names in original archive order, then added parts in insertion order.
    order: Vec<String>,
    states: HashMap<String, PartState>,
    /// Lowercased name -> canonical name, for case-insensitive lookups/collisions.
    folded: HashMap<String, String>,
    /// Central-directory facts of original entries.
    meta: Vec<EntryMeta>,
    cache: Arc<Mutex<HashMap<usize, Arc<Vec<u8>>>>>,
}

#[derive(Debug, Clone)]
struct EntryMeta {
    name: String,
    size: u64,
    compressed_size: u64,
    crc32: u32,
}

impl std::fmt::Debug for Package {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Package")
            .field("fingerprint", &self.fingerprint.short())
            .field("parts", &self.order.len())
            .finish()
    }
}

impl Package {
    /// Open with default (safe) limits.
    pub fn open_bytes(bytes: Vec<u8>) -> Result<Self> {
        Self::open_bytes_with(bytes, Limits::default())
    }

    pub fn open_path(path: impl AsRef<std::path::Path>) -> Result<Self> {
        Self::open_path_with(path, Limits::default())
    }

    pub fn open_path_with(path: impl AsRef<std::path::Path>, limits: Limits) -> Result<Self> {
        let path = path.as_ref();
        let meta = std::fs::metadata(path).map_err(|e| {
            Refusal::new(RefusalKind::IoError, e.to_string()).at(path.display().to_string())
        })?;
        if meta.len() > limits.max_file_bytes {
            return Err(too_large(meta.len(), limits).at(path.display().to_string()));
        }
        let bytes = std::fs::read(path)?;
        Self::open_bytes_with(bytes, limits).map_err(|r| {
            if r.location.is_none() {
                r.at(path.display().to_string())
            } else {
                r
            }
        })
    }

    pub fn open_bytes_with(bytes: Vec<u8>, limits: Limits) -> Result<Self> {
        if bytes.len() as u64 > limits.max_file_bytes {
            return Err(too_large(bytes.len() as u64, limits));
        }
        check_framing(&bytes)?;
        let fingerprint = Fingerprint::of(&bytes);
        let original = Arc::new(bytes);
        let mut archive = ZipArchive::new(Cursor::new(original.as_slice())).map_err(|e| {
            Refusal::new(
                RefusalKind::NotAZip,
                format!("not a readable zip archive: {e}"),
            )
        })?;

        refuse_duplicate_entries(&original, archive.len())?;

        if archive.len() > limits.max_parts {
            return Err(Refusal::new(
                RefusalKind::TooManyParts,
                format!(
                    "package has {} entries; the limit is {}",
                    archive.len(),
                    limits.max_parts
                ),
            ));
        }

        let mut order = Vec::with_capacity(archive.len());
        let mut states = HashMap::with_capacity(archive.len());
        let mut folded = HashMap::with_capacity(archive.len());
        let mut meta = Vec::with_capacity(archive.len());
        let mut total: u64 = 0;

        for i in 0..archive.len() {
            let f = archive
                .by_index_raw(i)
                .map_err(|e| Refusal::new(RefusalKind::CorruptPart, format!("entry {i}: {e}")))?;
            let name = f
                .name()
                .map_err(|e| {
                    Refusal::new(
                        RefusalKind::CorruptPart,
                        format!("entry {i} has an unreadable name: {e}"),
                    )
                })?
                .to_string();
            if f.encrypted() {
                return Err(Refusal::new(
                    RefusalKind::EncryptedPackage,
                    "the package is encrypted or password-protected; ask the user for an unprotected copy",
                )
                .at(name));
            }
            match f.compression() {
                CompressionMethod::Stored | CompressionMethod::Deflated => {}
                other => {
                    return Err(Refusal::new(
                        RefusalKind::UnsupportedCompression,
                        format!("entry uses {other:?} compression; only stored and deflate are allowed in OOXML"),
                    )
                    .at(name))
                }
            }
            validate_part_name(&name)?;
            let lower = name.to_ascii_lowercase();
            if let Some(prev) = folded.get(&lower) {
                return Err(Refusal::new(
                    RefusalKind::DuplicatePartName,
                    format!("entries '{prev}' and '{name}' collide (OOXML part names are case-insensitive)"),
                )
                .at(name));
            }
            let size = f.size();
            let csize = f.compressed_size();
            if size > limits.max_part_bytes {
                return Err(Refusal::new(
                    RefusalKind::PartTooLarge,
                    format!(
                        "part expands to {size} bytes; the limit is {}",
                        limits.max_part_bytes
                    ),
                )
                .at(name)
                .with_option(raise_limits_option()));
            }
            if size > limits.ratio_floor_bytes
                && csize > 0
                && size / csize > limits.max_compression_ratio
            {
                return Err(Refusal::new(
                    RefusalKind::SuspiciousCompressionRatio,
                    format!(
                        "part compresses {}:1 ({csize} -> {size} bytes), which looks like a zip bomb",
                        size / csize
                    ),
                )
                .at(name)
                .with_option(raise_limits_option()));
            }
            total = total.saturating_add(size);
            if total > limits.max_total_bytes {
                return Err(Refusal::new(
                    RefusalKind::ExpansionTooLarge,
                    format!(
                        "package expands to more than {} bytes",
                        limits.max_total_bytes
                    ),
                )
                .with_option(raise_limits_option()));
            }
            folded.insert(lower, name.clone());
            meta.push(EntryMeta {
                name: name.clone(),
                size,
                compressed_size: csize,
                crc32: f.crc32(),
            });
            if !name.ends_with('/') {
                order.push(name.clone());
            }
            states.insert(name, PartState::Original { index: i });
        }

        Ok(Self {
            original,
            fingerprint,
            limits,
            order,
            states,
            folded,
            meta,
            cache: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// Fingerprint of the bytes this package was opened from.
    pub fn source_fingerprint(&self) -> &Fingerprint {
        &self.fingerprint
    }

    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// Live part names (excludes deleted parts and directory entries).
    pub fn part_names(&self) -> Vec<String> {
        self.order
            .iter()
            .filter(|n| !matches!(self.states.get(*n), Some(PartState::Deleted) | None))
            .cloned()
            .collect()
    }

    pub fn has_part(&self, name: &str) -> bool {
        self.resolve(name).is_some()
    }

    /// Canonical name for a case-insensitive lookup.
    pub fn resolve(&self, name: &str) -> Option<&str> {
        let n = name.trim_start_matches('/');
        let canon = self.folded.get(&n.to_ascii_lowercase())?;
        match self.states.get(canon) {
            Some(PartState::Deleted) | None => None,
            _ => Some(canon.as_str()),
        }
    }

    /// Current bytes of a part, enforcing limits while decompressing.
    pub fn part(&self, name: &str) -> Result<Arc<Vec<u8>>> {
        let canon = self
            .resolve(name)
            .ok_or_else(|| {
                Refusal::new(RefusalKind::MissingPart, "no such part in the package").at(name)
            })?
            .to_string();
        match self.states.get(&canon).expect("resolved") {
            PartState::Modified(b) | PartState::Added(b) => Ok(b.clone()),
            PartState::Deleted => unreachable!(),
            PartState::Original { index } => self.read_original(*index),
        }
    }

    pub fn part_str(&self, name: &str) -> Result<String> {
        let bytes = self.part(name)?;
        let s = std::str::from_utf8(&bytes).map_err(|_| {
            Refusal::new(RefusalKind::InvalidXml, "part is not valid UTF-8").at(name)
        })?;
        Ok(s.trim_start_matches('\u{feff}').to_string())
    }

    fn read_original(&self, index: usize) -> Result<Arc<Vec<u8>>> {
        if let Some(b) = self.cache.lock().unwrap().get(&index) {
            return Ok(b.clone());
        }
        let m = &self.meta[index];
        let mut archive = ZipArchive::new(Cursor::new(self.original.as_slice()))
            .map_err(|e| Refusal::new(RefusalKind::NotAZip, e.to_string()))?;
        let f = archive.by_index(index).map_err(|e| {
            Refusal::new(RefusalKind::CorruptPart, e.to_string()).at(m.name.clone())
        })?;
        // Never trust the declared size: cap the actual stream.
        let cap = self.limits.max_part_bytes.min(m.size.saturating_add(1));
        let mut buf = Vec::with_capacity(m.size.min(64 * 1024 * 1024) as usize);
        f.take(cap.saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|e| {
                Refusal::new(
                    RefusalKind::CorruptPart,
                    format!("could not inflate part: {e}"),
                )
                .at(m.name.clone())
            })?;
        if buf.len() as u64 != m.size {
            return Err(Refusal::new(
                RefusalKind::CorruptPart,
                format!(
                    "part inflates to {} bytes but the archive declares {}",
                    buf.len(),
                    m.size
                ),
            )
            .at(m.name.clone()));
        }
        let arc = Arc::new(buf);
        self.cache.lock().unwrap().insert(index, arc.clone());
        Ok(arc)
    }

    /// Replace a part's content. The part must exist.
    pub fn set_part(&mut self, name: &str, bytes: Vec<u8>) -> Result<()> {
        let canon = self
            .resolve(name)
            .ok_or_else(|| {
                Refusal::new(
                    RefusalKind::MissingPart,
                    "cannot replace a part that does not exist",
                )
                .at(name)
            })?
            .to_string();
        let state = self.states.get_mut(&canon).expect("resolved");
        *state = match state {
            PartState::Added(_) => PartState::Added(Arc::new(bytes)),
            _ => PartState::Modified(Arc::new(bytes)),
        };
        Ok(())
    }

    /// Add a new part. Caller is responsible for content types and relationships
    /// (see [`crate::content_types`] and [`crate::rels`]).
    pub fn add_part(&mut self, name: &str, bytes: Vec<u8>) -> Result<()> {
        let name = name.trim_start_matches('/').to_string();
        validate_part_name(&name)?;
        let lower = name.to_ascii_lowercase();
        if let Some(existing) = self.folded.get(&lower) {
            if !matches!(self.states.get(existing), Some(PartState::Deleted)) {
                return Err(Refusal::new(
                    RefusalKind::DuplicatePartName,
                    "a part with this name already exists",
                )
                .at(name));
            }
            // Re-adding a deleted part: treat as modified content under the old slot.
            let existing = existing.clone();
            self.states
                .insert(existing, PartState::Modified(Arc::new(bytes)));
            return Ok(());
        }
        self.folded.insert(lower, name.clone());
        self.order.push(name.clone());
        self.states.insert(name, PartState::Added(Arc::new(bytes)));
        Ok(())
    }

    pub fn remove_part(&mut self, name: &str) -> Result<()> {
        let canon = self
            .resolve(name)
            .ok_or_else(|| Refusal::new(RefusalKind::MissingPart, "no such part").at(name))?
            .to_string();
        self.states.insert(canon, PartState::Deleted);
        Ok(())
    }

    /// Per-part facts and whether each was changed since open.
    pub fn parts_info(&self) -> Vec<PartInfo> {
        self.order
            .iter()
            .filter_map(|n| {
                let st = self.states.get(n)?;
                Some(match st {
                    PartState::Original { index } => {
                        let m = &self.meta[*index];
                        PartInfo {
                            name: n.clone(),
                            size: m.size,
                            compressed_size: m.compressed_size,
                            crc32: m.crc32,
                            state: "original",
                        }
                    }
                    PartState::Modified(b) => PartInfo {
                        name: n.clone(),
                        size: b.len() as u64,
                        compressed_size: 0,
                        crc32: crc32(b),
                        state: "modified",
                    },
                    PartState::Added(b) => PartInfo {
                        name: n.clone(),
                        size: b.len() as u64,
                        compressed_size: 0,
                        crc32: crc32(b),
                        state: "added",
                    },
                    PartState::Deleted => PartInfo {
                        name: n.clone(),
                        size: 0,
                        compressed_size: 0,
                        crc32: 0,
                        state: "deleted",
                    },
                })
            })
            .collect()
    }

    /// True if any part was modified, added or deleted.
    pub fn is_dirty(&self) -> bool {
        self.states
            .values()
            .any(|s| !matches!(s, PartState::Original { .. }))
    }

    /// Serialize. Untouched parts are raw-copied (byte-identical compressed data);
    /// changed parts are deflated with fixed timestamps for determinism.
    /// A clean package returns the original bytes unchanged.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        if !self.is_dirty() {
            return Ok(self.original.as_ref().clone());
        }
        let mut src = ZipArchive::new(Cursor::new(self.original.as_slice()))
            .map_err(|e| Refusal::new(RefusalKind::NotAZip, e.to_string()))?;
        let mut out = ZipWriter::new(Cursor::new(Vec::with_capacity(self.original.len())));
        let opts = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .last_modified_time(DateTime::default())
            .unix_permissions(0o644);

        let mut written: HashSet<&str> = HashSet::new();
        // Original entries first, in original order (directories included).
        for (i, m) in self.meta.iter().enumerate() {
            match self.states.get(&m.name) {
                Some(PartState::Original { .. }) => {
                    let f = src.by_index_raw(i).map_err(|e| {
                        Refusal::new(RefusalKind::CorruptPart, e.to_string()).at(m.name.clone())
                    })?;
                    out.raw_copy_file(f).map_err(|e| {
                        Refusal::new(RefusalKind::Internal, format!("raw copy failed: {e}"))
                            .at(m.name.clone())
                    })?;
                }
                Some(PartState::Modified(b)) => {
                    out.start_file(m.name.as_str(), opts)
                        .map_err(zip_err(&m.name))?;
                    out.write_all(b)?;
                }
                Some(PartState::Deleted) | Some(PartState::Added(_)) | None => {}
            }
            written.insert(m.name.as_str());
        }
        for name in &self.order {
            if written.contains(name.as_str()) {
                continue;
            }
            // Modified here: a part added, removed and added again (add_part
            // marks a re-added name modified), which has no original entry
            if let Some(PartState::Added(b) | PartState::Modified(b)) = self.states.get(name) {
                out.start_file(name.as_str(), opts).map_err(zip_err(name))?;
                out.write_all(b)?;
            }
        }
        let cursor = out.finish().map_err(|e| {
            Refusal::new(RefusalKind::Internal, format!("could not finish zip: {e}"))
        })?;
        let bytes = cursor.into_inner();
        // Self-check: the output must reopen under the same limits.
        Package::open_bytes_with(bytes.clone(), self.limits).map_err(|r| {
            Refusal::new(
                RefusalKind::Internal,
                format!("serialized package failed to reopen: {}", r.why),
            )
        })?;
        Ok(bytes)
    }
}

fn zip_err(name: &str) -> impl Fn(zip::result::ZipError) -> Refusal + '_ {
    move |e| Refusal::new(RefusalKind::Internal, e.to_string()).at(name.to_string())
}

fn too_large(size: u64, limits: Limits) -> Refusal {
    Refusal::new(
        RefusalKind::FileTooLarge,
        format!(
            "file is {size} bytes; the limit is {}",
            limits.max_file_bytes
        ),
    )
    .with_option(raise_limits_option())
}

fn raise_limits_option() -> FixOption {
    FixOption::call(
        "If the file is trusted, reopen it with higher limits",
        serde_json::json!({"tool": "open", "limits": "trusted"}),
    )
}

/// The archive must start with a local file header and end with the
/// end-of-central-directory record (no prefix or trailing bytes).
fn check_framing(bytes: &[u8]) -> Result<()> {
    if bytes.len() < 22 || &bytes[..4] != b"PK\x03\x04" {
        return Err(Refusal::new(
            RefusalKind::NotAZip,
            "not an Office Open XML file (it does not start with a zip header). Legacy .doc/.xls/.ppt files are not supported",
        ));
    }
    let search_from = bytes.len().saturating_sub(22 + 65_535);
    let eocd = (search_from..=bytes.len() - 22)
        .rev()
        .find(|&i| &bytes[i..i + 4] == b"PK\x05\x06")
        .ok_or_else(|| Refusal::new(RefusalKind::NotAZip, "no end-of-central-directory record"))?;
    let comment_len = u16::from_le_bytes([bytes[eocd + 20], bytes[eocd + 21]]) as usize;
    if eocd + 22 + comment_len != bytes.len() {
        return Err(Refusal::new(
            RefusalKind::TrailingOrLeadingBytes,
            "the archive has extra bytes after its end record, so it could be read more than one way",
        ));
    }
    Ok(())
}

/// The zip reader indexes entries by name, so an entry name that appears twice
/// in the central directory is silently collapsed to one copy (other readers
/// may pick the other copy). Walk the central directory ourselves and refuse
/// exact duplicates. Called after `check_framing`, so the end record exists.
fn refuse_duplicate_entries(bytes: &[u8], indexed: usize) -> Result<()> {
    let dup = |why: String, at: Option<String>| {
        let r = Refusal::new(RefusalKind::DuplicatePartName, why);
        Err(match at {
            Some(a) => r.at(a),
            None => r,
        })
    };
    let Some(eocd) = (bytes.len().saturating_sub(22 + 65_535)..=bytes.len().saturating_sub(22))
        .rev()
        .find(|&i| &bytes[i..i + 4] == b"PK\x05\x06")
    else {
        return Ok(());
    };
    let u16_at = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]) as usize;
    let u32_at = |i: usize| {
        u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]) as usize
    };
    let declared = u16_at(eocd + 10);
    let cd_offset = u32_at(eocd + 16);
    if declared == 0xFFFF || cd_offset == 0xFFFF_FFFF {
        // Zip64: the zip reader validates these; the entry-count check below still applies.
        if declared != 0xFFFF && declared != indexed {
            return dup(
                format!("the archive lists {declared} entries but only {indexed} distinct names: some entry name appears more than once"),
                None,
            );
        }
        return Ok(());
    }
    let mut seen = std::collections::HashSet::with_capacity(declared);
    let mut p = cd_offset;
    for _ in 0..declared {
        if p + 46 > bytes.len() || &bytes[p..p + 4] != b"PK\x01\x02" {
            break; // malformed directory: the zip reader reports it
        }
        let (n, x, c) = (u16_at(p + 28), u16_at(p + 30), u16_at(p + 32));
        if p + 46 + n > bytes.len() {
            break;
        }
        let name = String::from_utf8_lossy(&bytes[p + 46..p + 46 + n]).into_owned();
        if !seen.insert(name.clone()) {
            return dup(
                format!("entry '{name}' appears more than once in the archive, so different readers can see different content; ask for a re-saved copy"),
                Some(name),
            );
        }
        p += 46 + n + x + c;
    }
    if declared != indexed && seen.len() == declared {
        return dup(
            format!("the archive lists {declared} entries but the reader indexed {indexed}"),
            None,
        );
    }
    Ok(())
}

/// Reject names that could escape a directory or be read two ways.
pub fn validate_part_name(name: &str) -> Result<()> {
    let bad = |why: &str| {
        Err(Refusal::new(RefusalKind::UnsafePartName, why.to_string()).at(name.to_string()))
    };
    if name.is_empty() {
        return bad("empty part name");
    }
    if name.starts_with('/') || name.contains('\\') || name.contains('\0') {
        return bad("part names must be relative, use forward slashes and contain no NUL");
    }
    if name.len() > 2 && name.as_bytes()[1] == b':' {
        return bad("part name looks like a drive path");
    }
    for seg in name.trim_end_matches('/').split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return bad("part name has an empty, '.' or '..' segment");
        }
    }
    Ok(())
}

fn crc32(bytes: &[u8]) -> u32 {
    // Small table-less CRC-32 (IEEE); only used for change reporting.
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Compare two packages part by part.
pub fn diff_parts(before: &Package, after: &Package) -> Result<Vec<crate::receipt::PartChange>> {
    use crate::receipt::{PartChange, PartChangeKind};
    let a: BTreeMap<String, ()> = before.part_names().into_iter().map(|n| (n, ())).collect();
    let b: BTreeMap<String, ()> = after.part_names().into_iter().map(|n| (n, ())).collect();
    let mut changes = vec![];
    for name in a.keys() {
        if !b.contains_key(name) {
            changes.push(PartChange {
                part: name.clone(),
                kind: PartChangeKind::Deleted,
                bytes_before: before.part(name)?.len() as u64,
                bytes_after: 0,
            });
        }
    }
    for name in b.keys() {
        let nb = after.part(name)?;
        if !a.contains_key(name) {
            changes.push(PartChange {
                part: name.clone(),
                kind: PartChangeKind::Added,
                bytes_before: 0,
                bytes_after: nb.len() as u64,
            });
        } else {
            let na = before.part(name)?;
            if na.as_slice() != nb.as_slice() {
                changes.push(PartChange {
                    part: name.clone(),
                    kind: PartChangeKind::Modified,
                    bytes_before: na.len() as u64,
                    bytes_after: nb.len() as u64,
                });
            }
        }
    }
    Ok(changes)
}
