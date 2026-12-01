//! Small helpers: hashing, PATH lookup, atomic writes, dates, platform directories.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::error::{DdfError, IoContext, Result};

/// Hex encoded SHA-256 of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in &digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// `true` for `1`, `true`, `yes`, `on`, `ok`, `y` (case-insensitive).
pub fn is_truthy(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on" | "ok" | "y")
}

/// `true` when the environment variable `name` is set to a truthy value.
pub fn env_truthy(name: &str) -> bool {
    env::var(name).map(|v| is_truthy(&v)).unwrap_or(false)
}

// ---------------------------------------------------------------------------
// PATH lookup / command splitting
// ---------------------------------------------------------------------------

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(p).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(p: &Path) -> bool {
    fs::metadata(p).map(|m| m.is_file()).unwrap_or(false)
}

fn path_extensions() -> Vec<String> {
    let mut v = vec![String::new()];
    if cfg!(windows) {
        let raw = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
        v.extend(raw.split(';').filter(|s| !s.is_empty()).map(str::to_ascii_lowercase));
    }
    v
}

/// Locate an executable like the shell does. Absolute / relative paths are checked directly.
pub fn which(cmd: &str) -> Option<PathBuf> {
    if cmd.is_empty() {
        return None;
    }
    let p = Path::new(cmd);
    if p.is_absolute() || p.components().count() > 1 {
        return is_executable(p).then(|| p.to_path_buf());
    }
    let path = env::var_os("PATH")?;
    let exts = path_extensions();
    for dir in env::split_paths(&path) {
        for ext in &exts {
            let cand = dir.join(format!("{cmd}{ext}"));
            if is_executable(&cand) {
                return Some(cand);
            }
        }
    }
    None
}

/// Split a command line into words, honouring single and double quotes (no escapes).
pub fn shell_split(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for ch in input.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                started = true;
            }
            None if ch.is_whitespace() => {
                if started || !cur.is_empty() {
                    words.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            _ => cur.push(ch),
        }
    }
    if started || !cur.is_empty() {
        words.push(cur);
    }
    words
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

/// Lexically normalise a path (`a/./b/../c` -> `a/c`) without touching the file system.
pub fn normalize_path(path: &Path) -> PathBuf {
    let mut out: Vec<Component> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match out.last() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(comp),
            },
            other => out.push(other),
        }
    }
    if out.is_empty() {
        return PathBuf::from(".");
    }
    out.iter().map(|c| c.as_os_str()).collect()
}

/// Join `rel` onto `base` unless `rel` is already absolute; the result is normalised.
pub fn resolve_path(base: &Path, rel: &str) -> PathBuf {
    let tidy = crate::pathx::tidy_separators(crate::pathx::strip_quotes(rel), cfg!(windows));
    let p = Path::new(&tidy);
    if p.is_absolute() {
        normalize_path(p)
    } else {
        normalize_path(&base.join(p))
    }
}

/// Current user's home directory.
pub fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

/// Expand user supplied path text: quotes, `~`, `%VAR%`/`$VAR`, and separators (see [`crate::pathx`]).
pub fn expand_tilde(input: &str) -> PathBuf {
    let home = home_dir().map(|h| h.to_string_lossy().into_owned());
    PathBuf::from(crate::pathx::expand(input, cfg!(windows), home.as_deref(), &|k| {
        env::var(k).ok().filter(|v| !v.is_empty())
    }))
}

/// Name of the running platform for configuration sections: `windows`, `macos` or `linux`.
pub fn platform_name() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

fn env_dir(name: &str) -> Option<PathBuf> {
    env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Directory for persistent data (backups, logs). Override with `DDF_HOME`.
pub fn data_dir() -> PathBuf {
    if let Some(d) = env_dir("DDF_HOME") {
        return d;
    }
    let base = if cfg!(windows) {
        env_dir("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        home_dir().map(|h| h.join("Library").join("Application Support"))
    } else {
        env_dir("XDG_DATA_HOME").or_else(|| home_dir().map(|h| h.join(".local").join("share")))
    };
    base.unwrap_or_else(env::temp_dir).join("ddf")
}

/// Directory for user configuration (`ddf.ini`).
pub fn config_dir() -> PathBuf {
    let base = if cfg!(windows) {
        env_dir("APPDATA")
    } else {
        env_dir("XDG_CONFIG_HOME").or_else(|| home_dir().map(|h| h.join(".config")))
    };
    base.unwrap_or_else(env::temp_dir).join("ddf")
}

/// Directory for disposable cache data.
pub fn cache_dir() -> PathBuf {
    let base = if cfg!(windows) {
        env_dir("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        home_dir().map(|h| h.join("Library").join("Caches"))
    } else {
        env_dir("XDG_CACHE_HOME").or_else(|| home_dir().map(|h| h.join(".cache")))
    };
    base.unwrap_or_else(env::temp_dir).join("ddf")
}

/// Scratch directory used for non-blocking editor sessions (`~/.ddf_temp`).
pub fn scratch_dir() -> PathBuf {
    home_dir().unwrap_or_else(env::temp_dir).join(".ddf_temp")
}

// ---------------------------------------------------------------------------
// File helpers
// ---------------------------------------------------------------------------

/// Atomically replace `path` with `data` (write temp file, fsync, rename).
///
/// Existing permissions are preserved and symlinks are followed, so the target of a
/// link is replaced rather than the link itself.
pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let name = target.file_name().map_or_else(|| "file".to_string(), |n| n.to_string_lossy().into_owned());
    let tmp = dir.join(format!(".{name}.ddf-tmp-{}", std::process::id()));

    let result = (|| -> io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        if let Ok(meta) = fs::metadata(&target) {
            let _ = fs::set_permissions(&tmp, meta.permissions());
        }
        fs::rename(&tmp, &target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.ctx(|| format!("writing {}", path.display()))
}

/// Create a fresh, private temp file with `contents` and return its path.
pub fn create_temp_file(prefix: &str, suffix: &str, contents: &[u8]) -> Result<PathBuf> {
    let dir = env::temp_dir();
    let pid = std::process::id();
    for attempt in 0..100u32 {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        let path = dir.join(format!("ddf-{prefix}-{pid}-{nanos}-{attempt}{suffix}"));
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(mut f) => {
                f.write_all(contents).ctx(|| format!("writing {}", path.display()))?;
                return Ok(path);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(DdfError::io(format!("creating temp file in {}", dir.display()), e)),
        }
    }
    Err(DdfError::io(
        "creating temp file",
        io::Error::new(io::ErrorKind::AlreadyExists, "could not find a free temp file name"),
    ))
}

/// Read a UTF-8 text file with a helpful error message.
pub fn read_text(path: &Path) -> Result<String> {
    let bytes = fs::read(path).ctx(|| format!("reading {}", path.display()))?;
    String::from_utf8(bytes)
        .map_err(|e| DdfError::invalid(format!("{} is not valid UTF-8: {e}", path.display())))
}

// ---------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------

/// A broken-down UTC date/time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UtcDateTime {
    /// Year (e.g. 2025).
    pub year: i64,
    /// Month 1-12.
    pub month: u32,
    /// Day 1-31.
    pub day: u32,
    /// Hour 0-23.
    pub hour: u32,
    /// Minute 0-59.
    pub minute: u32,
    /// Second 0-59.
    pub second: u32,
}

/// Convert Unix seconds to a UTC date/time (Howard Hinnant's `civil_from_days`).
pub fn utc_from_unix(secs: i64) -> UtcDateTime {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    UtcDateTime {
        year: y + i64::from(m <= 2),
        month: u32::try_from(m).unwrap_or(1),
        day: u32::try_from(d).unwrap_or(1),
        hour: u32::try_from(rem / 3600).unwrap_or(0),
        minute: u32::try_from((rem % 3600) / 60).unwrap_or(0),
        second: u32::try_from(rem % 60).unwrap_or(0),
    }
}

fn unix_secs(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
        Err(e) => -i64::try_from(e.duration().as_secs()).unwrap_or(i64::MAX),
    }
}

/// `YYYYmmdd_HHMMSS` (UTC) - used in backup file names.
pub fn format_compact(t: SystemTime) -> String {
    let d = utc_from_unix(unix_secs(t));
    format!("{:04}{:02}{:02}_{:02}{:02}{:02}", d.year, d.month, d.day, d.hour, d.minute, d.second)
}

/// `YYYY-mm-dd HH:MM:SS` (UTC) - used for display.
pub fn format_human(t: SystemTime) -> String {
    let d = utc_from_unix(unix_secs(t));
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", d.year, d.month, d.day, d.hour, d.minute, d.second)
}

// ---------------------------------------------------------------------------
// Strings
// ---------------------------------------------------------------------------

/// Remove ANSI CSI escape sequences (colors, cursor movement) from `s`.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for n in chars.by_ref() {
                if ('\u{40}'..='\u{7e}').contains(&n) {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Truncate to at most `max` characters (not bytes).
pub fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_correct() {
        let d = utc_from_unix(0);
        assert_eq!((d.year, d.month, d.day, d.hour), (1970, 1, 1, 0));
        let d = utc_from_unix(1_700_000_000);
        assert_eq!((d.year, d.month, d.day), (2023, 11, 14));
        assert_eq!((d.hour, d.minute, d.second), (22, 13, 20));
        let d = utc_from_unix(951_782_400); // 2000-02-29
        assert_eq!((d.year, d.month, d.day), (2000, 2, 29));
        let d = utc_from_unix(-86_400);
        assert_eq!((d.year, d.month, d.day), (1969, 12, 31));
    }

    #[test]
    fn compact_format_shape() {
        let s = format_compact(UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000));
        assert_eq!(s, "20231114_221320");
        let h = format_human(UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000));
        assert_eq!(h, "2023-11-14 22:13:20");
    }

    #[test]
    fn truthy_values() {
        for v in ["1", "true", "YES", " on ", "ok"] {
            assert!(is_truthy(v), "{v}");
        }
        for v in ["0", "false", "", "no", "off"] {
            assert!(!is_truthy(v), "{v}");
        }
    }

    #[test]
    fn shell_split_handles_quotes() {
        assert_eq!(shell_split("code --wait"), vec!["code", "--wait"]);
        assert_eq!(
            shell_split(r#""C:\Program Files\Notepad++\notepad++.exe" -multiInst"#),
            vec![r"C:\Program Files\Notepad++\notepad++.exe", "-multiInst"]
        );
        assert_eq!(shell_split("  a   'b c' "), vec!["a", "b c"]);
        assert!(shell_split("   ").is_empty());
        assert_eq!(shell_split("\"\""), vec![""]);
    }

    #[test]
    fn normalize_works() {
        assert_eq!(normalize_path(Path::new("a/./b/../c")), PathBuf::from("a/c"));
        assert_eq!(normalize_path(Path::new("../a")), PathBuf::from("../a"));
        assert_eq!(normalize_path(Path::new("/a/../..")), PathBuf::from("/"));
        assert_eq!(normalize_path(Path::new("./")), PathBuf::from("."));
        assert_eq!(resolve_path(Path::new("/p"), "./x/../y"), PathBuf::from("/p/y"));
        assert_eq!(resolve_path(Path::new("/p"), "/abs/./z"), PathBuf::from("/abs/z"));
    }

    #[test]
    fn strip_ansi_removes_sequences() {
        assert_eq!(strip_ansi("\u{1b}[1;38;2;255;255;0mhi\u{1b}[0m there"), "hi there");
        assert_eq!(strip_ansi("plain"), "plain");
    }

    #[test]
    fn atomic_write_replaces_content() {
        let dir = crate::testutil::TempDir::new();
        let p = dir.path().join("f.txt");
        fs::write(&p, "old").unwrap();
        atomic_write(&p, b"new").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "new");
        // no temp leftovers
        let leftovers: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(leftovers.len(), 1);
    }

    #[test]
    fn temp_files_are_unique() {
        let a = create_temp_file("t", ".yml", b"a").unwrap();
        let b = create_temp_file("t", ".yml", b"b").unwrap();
        assert_ne!(a, b);
        let _ = fs::remove_file(a);
        let _ = fs::remove_file(b);
    }
}
