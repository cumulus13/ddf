//! Tiny test helpers shared by unit and integration tests (hidden from the docs).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// A uniquely named directory in the system temp dir, removed on drop.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// Create a fresh directory.
    ///
    /// # Panics
    /// Panics if the directory cannot be created (tests only).
    pub fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let path = std::env::temp_dir().join(format!("ddf-test-{}-{nanos}-{n}", std::process::id()));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    /// Path of the directory.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Write `contents` to `rel` (creating parents) and return the full path.
    ///
    /// # Panics
    /// Panics on I/O errors (tests only).
    pub fn write(&self, rel: &str, contents: &str) -> PathBuf {
        let p = self.path.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).expect("create parents");
        }
        fs::write(&p, contents).expect("write file");
        p
    }
}

impl TempDir {
    /// Write raw bytes to `rel`.
    ///
    /// # Panics
    /// Panics on I/O errors (tests only).
    pub fn dir_file_bytes(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let p = self.path.join(rel);
        fs::write(&p, bytes).expect("write bytes");
        p
    }
}

impl Default for TempDir {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}
