//! Atomic saves that refuse to clobber a file someone else changed.

use crate::package::Fingerprint;
use crate::refusal::{FixOption, Refusal, RefusalKind, Result};
use std::io::Write;
use std::path::{Path, PathBuf};

/// How to treat the destination when saving.
#[derive(Debug, Clone, Default)]
pub struct SaveGuard {
    /// If set, the file currently at the destination must have this fingerprint
    /// (i.e. nobody changed it since we opened it). Missing file is allowed.
    pub expect_on_disk: Option<Fingerprint>,
    /// Refuse when an Office owner/lock file ("~$...") sits next to the destination.
    pub respect_office_locks: bool,
}

/// Write `bytes` to `path` atomically: temp file in the same directory, fsync,
/// rename over the destination, fsync the directory.
pub fn save_atomic(path: impl AsRef<Path>, bytes: &[u8], guard: &SaveGuard) -> Result<Fingerprint> {
    let path = path.as_ref();
    let shown = path.display().to_string();
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));

    if guard.respect_office_locks {
        if let Some(lock) = office_lock_file(path) {
            return Err(Refusal::new(
                RefusalKind::FileLockedByOffice,
                format!("the file looks open in Office (lock file {}); saving now could lose someone's edits", lock.display()),
            )
            .at(shown.clone())
            .retryable()
            .with_option(save_as_copy_option(path)));
        }
    }

    if let Some(expected) = &guard.expect_on_disk {
        if path.exists() {
            let current = Fingerprint::of(&std::fs::read(path)?);
            if &current != expected {
                return Err(Refusal::new(
                    RefusalKind::FileChangedOnDisk,
                    "the file on disk changed since it was opened; saving would overwrite those changes",
                )
                .at(shown.clone())
                .with_option(FixOption::call(
                    "Reopen the current file and re-apply the edits",
                    serde_json::json!({"tool": "open", "path": shown}),
                ))
                .with_option(save_as_copy_option(path)));
            }
        }
    }

    let mut tmp = tempfile::Builder::new()
        .prefix(".lumeo-")
        .suffix(".tmp")
        .tempfile_in(dir)
        .map_err(|e| {
            Refusal::new(
                RefusalKind::IoError,
                format!("cannot create temp file: {e}"),
            )
            .at(shown.clone())
        })?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| {
        Refusal::new(
            RefusalKind::IoError,
            format!("cannot replace destination: {}", e.error),
        )
        .at(shown.clone())
    })?;
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(Fingerprint::of(bytes))
}

fn save_as_copy_option(path: &Path) -> FixOption {
    let copy = copy_name(path);
    FixOption::call(
        "Save to a new file instead",
        serde_json::json!({"tool": "save", "path": copy.display().to_string()}),
    )
}

fn copy_name(path: &Path) -> PathBuf {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("document");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
    let name = if ext.is_empty() {
        format!("{stem} (edited)")
    } else {
        format!("{stem} (edited).{ext}")
    };
    path.with_file_name(name)
}

/// Office writes an owner file "~$" + name, dropping up to two leading chars
/// for long names. Detect any "~$" file whose remainder ends the target name.
pub fn office_lock_file(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let n = entry.file_name();
        let n = n.to_str()?;
        if let Some(rest) = n.strip_prefix("~$") {
            if !rest.is_empty() && name.ends_with(rest) && name.len() - rest.len() <= 2 {
                return Some(entry.path());
            }
        }
    }
    None
}
