//! Timestamped backups taken before every mutation, with interactive restore.
//!
//! File names follow the original scheme:
//! `<file>.<operation>[.<context>].<YYYYmmdd_HHMMSS>.backup` (timestamps are UTC).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::config::BackupSettings;
use crate::error::{DdfError, IoContext, Result};
use crate::ui::{esc, prompt};
use crate::util;

/// One backup file on disk.
#[derive(Debug, Clone)]
pub struct BackupEntry {
    /// File name.
    pub name: String,
    /// Full path.
    pub path: PathBuf,
    /// Modification time.
    pub modified: SystemTime,
}

/// Creates, lists, prunes and restores backups.
#[derive(Debug, Clone)]
pub struct BackupManager {
    dir: PathBuf,
    keep: usize,
}

fn clean(part: &str) -> String {
    part.chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' })
        .collect()
}

impl BackupManager {
    /// Create a manager from settings.
    pub fn new(settings: &BackupSettings) -> Self {
        Self { dir: settings.directory.clone(), keep: settings.keep }
    }

    /// Manager with an explicit directory (tests, tools).
    pub fn with_dir(dir: PathBuf, keep: usize) -> Self {
        Self { dir, keep }
    }

    /// Backup directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Back up `file` before `operation` (optionally scoped to a service via `context`).
    ///
    /// Failures are reported but never abort the caller: `None` is returned instead.
    pub fn create(&self, file: &Path, operation: &str, context: Option<&str>) -> Option<PathBuf> {
        match self.try_create(file, operation, context) {
            Ok(p) => {
                crate::say!("💾 [cyan]Backup created:[/] {}", esc(&p.display().to_string()));
                Some(p)
            }
            Err(e) => {
                crate::say!("❌ [red]Failed to create backup:[/] {}", esc(&e.to_string()));
                None
            }
        }
    }

    fn try_create(&self, file: &Path, operation: &str, context: Option<&str>) -> Result<PathBuf> {
        if !file.is_file() {
            return Err(DdfError::not_found(format!(
                "File does not exist, cannot create backup: {}",
                file.display()
            )));
        }
        fs::create_dir_all(&self.dir).ctx(|| format!("creating {}", self.dir.display()))?;
        let name = file.file_name().map_or_else(|| "file".to_string(), |n| n.to_string_lossy().into_owned());
        let ctx = context.map(|c| format!(".{}", clean(c))).unwrap_or_default();
        let ts = util::format_compact(SystemTime::now());
        let base = format!("{name}.{}{ctx}.{ts}", clean(operation));
        let mut target = self.dir.join(format!("{base}.backup"));
        let mut n = 1;
        while target.exists() {
            target = self.dir.join(format!("{base}-{n}.backup"));
            n += 1;
        }
        let bytes = fs::read(file).ctx(|| format!("reading {}", file.display()))?;
        util::atomic_write(&target, &bytes)?;
        self.prune(&name);
        Ok(target)
    }

    fn prune(&self, original_name: &str) {
        if self.keep == 0 {
            return;
        }
        let all = self.list_for_name(Some(original_name));
        for old in all.into_iter().skip(self.keep) {
            let _ = fs::remove_file(old.path);
        }
    }

    /// Restore `backup` over `original`. The current content is backed up first.
    pub fn restore(&self, backup: &Path, original: &Path) -> Result<()> {
        if !backup.is_file() {
            return Err(DdfError::not_found(format!("Backup file does not exist: {}", backup.display())));
        }
        if original.is_file() {
            let _ = self.try_create(original, "pre-restore", None);
        }
        let bytes = fs::read(backup).ctx(|| format!("reading {}", backup.display()))?;
        util::atomic_write(original, &bytes)?;
        crate::say!("✅ [green]File restored from backup:[/] {}", esc(&original.display().to_string()));
        Ok(())
    }

    /// Backups (newest first), optionally only those of `file`.
    pub fn list(&self, file: Option<&Path>) -> Vec<BackupEntry> {
        let name = file.and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned());
        self.list_for_name(name.as_deref())
    }

    fn list_for_name(&self, original_name: Option<&str>) -> Vec<BackupEntry> {
        let Ok(rd) = fs::read_dir(&self.dir) else { return Vec::new() };
        let mut out: Vec<BackupEntry> = rd
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if !name.ends_with(".backup") {
                    return None;
                }
                if let Some(orig) = original_name {
                    if !name.starts_with(&format!("{orig}.")) {
                        return None;
                    }
                }
                let modified = e.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
                Some(BackupEntry { name, path: e.path(), modified })
            })
            .collect();
        out.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| b.name.cmp(&a.name)));
        out
    }

    /// Show the five newest backups of `original` and let the user pick one.
    /// Returns `true` when a restore happened.
    pub fn prompt_restore(&self, original: &Path) -> Result<bool> {
        let backups = self.list(Some(original));
        if backups.is_empty() {
            crate::say!("📁 [yellow]No backups available for this file.[/]");
            return Ok(false);
        }
        let shown = &backups[..backups.len().min(5)];
        let base = original.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        crate::say!("\n📋 [bold cyan]Available backups for {}:[/]", esc(&base));
        for (i, b) in shown.iter().enumerate() {
            crate::say!(
                "{}. [yellow]{}[/] ([cyan]{}[/])",
                i + 1,
                esc(&b.name),
                util::format_human(b.modified)
            );
        }
        let answer = prompt::ask("\n🔄 [bold yellow]Would you like to restore from a backup? (1-5/n): [/]")?;
        if matches!(answer.to_ascii_lowercase().as_str(), "" | "n" | "no") {
            return Ok(false);
        }
        if let Some(i) = prompt::parse_choice(&answer, shown.len()) {
            self.restore(&shown[i].path, original)?;
            Ok(true)
        } else {
            crate::say!("❌ [red]Invalid backup selection.[/]");
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn create_list_restore_roundtrip() {
        let dir = TempDir::new();
        let file = dir.write("docker-compose.yml", "v1");
        let bm = BackupManager::with_dir(dir.path().join("bk"), 0);
        let b1 = bm.create(&file, "edit_service", Some("web")).unwrap();
        let name = b1.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("docker-compose.yml.edit_service.web."), "{name}");
        assert!(name.ends_with(".backup"));
        // same-second backups must not overwrite each other
        let b2 = bm.create(&file, "edit_service", Some("web")).unwrap();
        assert_ne!(b1, b2);
        assert_eq!(bm.list(Some(&file)).len(), 2);
        assert!(bm.list(Some(Path::new("other.yml"))).is_empty());

        fs::write(&file, "v2").unwrap();
        bm.restore(&b1, &file).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "v1");
        // restore itself created a safety backup containing v2
        let pre: Vec<_> =
            bm.list(Some(&file)).into_iter().filter(|b| b.name.contains("pre-restore")).collect();
        assert_eq!(pre.len(), 1);
        assert_eq!(fs::read_to_string(&pre[0].path).unwrap(), "v2");
    }

    #[test]
    fn missing_file_is_reported_not_fatal() {
        let dir = TempDir::new();
        let bm = BackupManager::with_dir(dir.path().join("bk"), 0);
        assert!(bm.create(&dir.path().join("nope.yml"), "edit", None).is_none());
        assert!(bm.restore(&dir.path().join("nope.backup"), &dir.path().join("x")).is_err());
    }

    #[test]
    fn retention_prunes_oldest() {
        let dir = TempDir::new();
        let file = dir.write("c.yml", "x");
        let bm = BackupManager::with_dir(dir.path().join("bk"), 2);
        for _ in 0..4 {
            bm.create(&file, "edit", None).unwrap();
        }
        assert_eq!(bm.list(Some(&file)).len(), 2);
    }

    #[test]
    fn context_is_sanitised() {
        assert_eq!(clean("a/b c"), "a_b_c");
    }
}
