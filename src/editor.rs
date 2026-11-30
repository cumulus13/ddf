//! Editor orchestration.
//!
//! Handles every editor family the Python tool supported, with a single code path:
//!
//! | Family | Examples | Strategy |
//! |---|---|---|
//! | terminal editors | `nano`, `vim`, `nvim`, `emacs` | run in the foreground and wait |
//! | wait-flag editors | `subl`, `code`, `atom` | `--wait`; falls back to monitoring |
//! | monitored editors | `notepad++` | start, then poll the file until it settles |
//! | unknown editors | `scite`, ... | foreground; if it returns instantly, monitor |
//!
//! `--detach` opens terminal editors in a new terminal window and monitors the file.
//! Monitoring ends when the file changed and stayed quiet for the settle time, when the
//! user presses Enter, or on timeout. There is **no** 5-minute hard kill (the Python
//! version killed editors after `timeout=300`).

use std::fs;
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use crate::error::{DdfError, IoContext, Result};
use crate::ui::{esc, prompt};
use crate::util;

/// How an editor is driven.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strategy {
    /// Foreground terminal editor.
    Terminal,
    /// GUI editor supporting a "wait until closed" flag.
    WaitFlag(&'static str),
    /// GUI editor without a usable wait flag: poll the file.
    Monitor,
    /// Unknown program: treat as foreground, with a safety net.
    Unknown,
}

/// Classify an editor command by its program name.
pub fn classify(command: &str) -> Strategy {
    let base = command.rsplit(['/', '\\']).next().unwrap_or(command).to_ascii_lowercase();
    let name = base.strip_suffix(".exe").unwrap_or(&base);
    match name {
        "nano" | "vim" | "vi" | "nvim" | "emacs" | "micro" | "hx" | "helix" | "ed" | "joe" | "mcedit"
        | "kak" | "pico" | "ne" | "nvi" | "view" | "rvim" => Strategy::Terminal,
        "subl" | "sublime_text" | "code" | "code-insiders" | "codium" | "cursor" | "atom" | "zed"
        | "gedit" | "xed" | "pluma" => Strategy::WaitFlag("--wait"),
        "mate" => Strategy::WaitFlag("-w"),
        "notepad++" => Strategy::Monitor,
        n if n.contains("vim") || n.contains("nano") || n.contains("emacs") => Strategy::Terminal,
        _ => Strategy::Unknown,
    }
}

/// Tunables for an editing session.
#[derive(Debug, Clone)]
pub struct EditOptions {
    /// Open terminal editors in a separate terminal window.
    pub detached: bool,
    /// Give up monitoring after this long.
    pub timeout: Duration,
    /// A change must stay quiet this long before it counts as saved.
    pub settle: Duration,
    /// Polling interval.
    pub poll: Duration,
    /// Allow "press Enter to finish" while monitoring.
    pub interactive: bool,
}

impl Default for EditOptions {
    fn default() -> Self {
        Self {
            detached: false,
            timeout: Duration::from_secs(600),
            settle: Duration::from_secs(3),
            poll: Duration::from_millis(500),
            interactive: true,
        }
    }
}

/// SHA-256 of a file with a few retries (editors may hold a lock while saving).
pub fn file_hash(path: &Path) -> Option<String> {
    for attempt in 0..3u32 {
        match fs::read(path) {
            Ok(b) => return Some(util::sha256_hex(&b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(_) => std::thread::sleep(Duration::from_millis(100 * u64::from(attempt + 1))),
        }
    }
    None
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// Build the command that opens `words + path` in a new terminal window.
///
/// `system` is `"windows"`, `"macos"` or anything else (Linux/BSD); `has` tells whether a
/// program exists on `PATH`.
pub fn terminal_command(
    system: &str,
    words: &[String],
    path: &str,
    has: &dyn Fn(&str) -> bool,
) -> Option<(String, Vec<String>)> {
    let mut inner: Vec<String> = words.to_vec();
    inner.push(path.to_string());
    match system {
        "windows" => {
            let mut args: Vec<String> =
                ["/C", "start", "DDF editor", "cmd", "/C"].iter().map(|s| (*s).to_string()).collect();
            args.extend(inner);
            Some(("cmd".into(), args))
        }
        "macos" => {
            let cmd = inner.iter().map(|s| shell_quote(s)).collect::<Vec<_>>().join(" ");
            let cmd = cmd.replace('\\', "\\\\").replace('"', "\\\"");
            let script = format!("tell application \"Terminal\"\n do script \"{cmd}\"\n activate\nend tell");
            Some(("osascript".into(), vec!["-e".into(), script]))
        }
        _ => {
            const TERMS: [(&str, &[&str]); 7] = [
                ("x-terminal-emulator", &["-e"]),
                ("gnome-terminal", &["--"]),
                ("konsole", &["-e"]),
                ("xterm", &["-e"]),
                ("alacritty", &["-e"]),
                ("kitty", &[]),
                ("terminator", &["-x"]),
            ];
            let (term, flags) = TERMS.iter().find(|(t, _)| has(t))?;
            let mut args: Vec<String> = flags.iter().map(|s| (*s).to_string()).collect();
            args.extend(inner);
            Some(((*term).to_string(), args))
        }
    }
}

enum Run {
    Done(bool),
    LaunchFailed(String),
}

/// Drives the user's editor.
#[derive(Debug, Clone)]
pub struct Editor {
    candidates: Vec<String>,
}

impl Editor {
    /// Use `candidates` (command lines, tried in order).
    pub fn new(candidates: Vec<String>) -> Self {
        Self { candidates }
    }

    fn command(prog: &Path, words: &[String]) -> Command {
        let mut c = Command::new(prog);
        c.args(&words[1..]);
        c
    }

    /// Edit `path`. Returns `true` when the content changed.
    pub fn edit(&self, path: &Path, opts: &EditOptions) -> Result<bool> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).ctx(|| format!("creating {}", parent.display()))?;
        }
        let original = file_hash(path);
        for cand in &self.candidates {
            let words = util::shell_split(cand);
            let Some(prog) = words.first() else { continue };
            let Some(prog_path) = util::which(prog) else { continue };
            let strategy = classify(prog);
            crate::debug!("editor `{cand}` -> {strategy:?} (detached={})", opts.detached);
            let run = match strategy {
                Strategy::Terminal | Strategy::Unknown if opts.detached => {
                    Self::run_detached(&words, path, original.as_deref(), opts)?
                }
                Strategy::Terminal => {
                    Self::run_blocking(&prog_path, &words, path, original.as_deref(), opts, false)?
                }
                Strategy::Unknown => {
                    Self::run_blocking(&prog_path, &words, path, original.as_deref(), opts, true)?
                }
                Strategy::WaitFlag(flag) => {
                    Self::run_wait_flag(&prog_path, &words, flag, path, original.as_deref(), opts)?
                }
                Strategy::Monitor => Self::run_monitor(&prog_path, &words, path, original.as_deref(), opts)?,
            };
            match run {
                Run::Done(changed) => return Ok(changed),
                Run::LaunchFailed(e) => {
                    crate::say!("❌ [red]Error launching {}:[/] {}", esc(prog), esc(&e));
                }
            }
        }
        Err(DdfError::editor("No suitable editor found."))
    }

    fn run_blocking(
        prog: &Path,
        words: &[String],
        path: &Path,
        original: Option<&str>,
        opts: &EditOptions,
        unknown: bool,
    ) -> Result<Run> {
        let start = Instant::now();
        let status = Self::command(prog, words).arg(path).status();
        match status {
            Err(e) => return Ok(Run::LaunchFailed(e.to_string())),
            Ok(st) if !st.success() => {
                return Err(DdfError::editor(format!("{} exited with {st}", words[0])));
            }
            Ok(_) => {}
        }
        let changed = file_hash(path).as_deref() != original;
        if unknown && !changed && start.elapsed() < Duration::from_millis(1500) {
            crate::say!(
                "ℹ️ [yellow]{} returned immediately - it may have handed the file to a running instance.[/]",
                esc(&words[0])
            );
            return Ok(Run::Done(monitor(path, original, opts)?));
        }
        Ok(Run::Done(changed))
    }

    fn run_wait_flag(
        prog: &Path,
        words: &[String],
        flag: &str,
        path: &Path,
        original: Option<&str>,
        opts: &EditOptions,
    ) -> Result<Run> {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        crate::say!("🔧 [cyan]Starting {} with {flag} flag for {}[/]", esc(&words[0]), esc(&name));
        let status = Self::command(prog, words).arg(flag).arg(path).status();
        if status.as_ref().is_ok_and(std::process::ExitStatus::success) {
            std::thread::sleep(Duration::from_millis(500));
            let changed = file_hash(path).as_deref() != original;
            if changed {
                crate::say!("✅ [green]Changes detected and saved![/]");
            } else {
                crate::say!("ℹ️ [yellow]No changes detected[/]");
            }
            return Ok(Run::Done(changed));
        }
        crate::say!("⚠️ [yellow]{flag} flag not supported, using alternative method[/]");
        Self::run_monitor(prog, words, path, original, opts)
    }

    fn run_monitor(
        prog: &Path,
        words: &[String],
        path: &Path,
        original: Option<&str>,
        opts: &EditOptions,
    ) -> Result<Run> {
        if let Err(e) = Self::command(prog, words).arg(path).spawn() {
            return Ok(Run::LaunchFailed(e.to_string()));
        }
        Ok(Run::Done(monitor(path, original, opts)?))
    }

    fn run_detached(
        words: &[String],
        path: &Path,
        original: Option<&str>,
        opts: &EditOptions,
    ) -> Result<Run> {
        let system = if cfg!(windows) {
            "windows"
        } else if cfg!(target_os = "macos") {
            "macos"
        } else {
            "linux"
        };
        crate::say!("🔧 [cyan]Opening {} in new terminal window...[/]", esc(&words[0]));
        let Some((prog, args)) =
            terminal_command(system, words, &path.display().to_string(), &|t| util::which(t).is_some())
        else {
            crate::say!("❌ [red]No suitable terminal emulator found[/]");
            crate::say!("[yellow]Install one of: gnome-terminal, konsole, xterm, alacritty[/]");
            return Ok(Run::LaunchFailed("no terminal emulator".into()));
        };
        if let Err(e) = Command::new(&prog).args(&args).spawn() {
            return Ok(Run::LaunchFailed(e.to_string()));
        }
        Ok(Run::Done(monitor(path, original, opts)?))
    }

    /// Edit an in-memory text through a temporary file until `validate` accepts it.
    ///
    /// Returns `Ok(None)` when the user made no changes. On validation errors the error is
    /// shown and the user may re-open the editor on the same temp file to fix it.
    pub fn edit_text_validated<T>(
        &self,
        initial: &str,
        suffix: &str,
        opts: &EditOptions,
        validate: &dyn Fn(&str) -> Result<T>,
    ) -> Result<Option<T>> {
        let temp = util::create_temp_file("edit", suffix, initial.as_bytes())?;
        let result = self.edit_temp_loop(&temp, initial, opts, validate);
        let _ = fs::remove_file(&temp);
        result
    }

    fn edit_temp_loop<T>(
        &self,
        temp: &Path,
        initial: &str,
        opts: &EditOptions,
        validate: &dyn Fn(&str) -> Result<T>,
    ) -> Result<Option<T>> {
        loop {
            let changed = self.edit(temp, opts)?;
            let text = util::read_text(temp)?;
            if !changed || text == initial {
                return Ok(None);
            }
            match validate(&text) {
                Ok(v) => return Ok(Some(v)),
                Err(e) => {
                    crate::say!("❌ [red]{}[/]", esc(&e.to_string()));
                    crate::say!(
                        "⚠️ [bold red]Not applied. Please fix the problem (YAML uses spaces, not tabs).[/]"
                    );
                    let retry = prompt::confirm("🔁 [yellow]Re-open the editor to fix it? (Y/n): [/]", true)
                        .unwrap_or(false);
                    if !retry {
                        return Err(e);
                    }
                }
            }
        }
    }
}

/// Poll `path` until it changed and settled, the user pressed Enter, or `opts.timeout` hit.
pub fn monitor(path: &Path, original: Option<&str>, opts: &EditOptions) -> Result<bool> {
    crate::say!("⏱️ [yellow]Monitoring file for changes...[/]");
    crate::say!("💡 [cyan]Save and close the editor when done[/]");
    let done = Arc::new(AtomicBool::new(false));
    if opts.interactive && std::io::stdin().is_terminal() {
        crate::say!("   [dim](or press Enter here to finish)[/]");
        let flag = Arc::clone(&done);
        std::thread::spawn(move || {
            let mut buf = [0u8; 1];
            let _ = std::io::stdin().read(&mut buf);
            flag.store(true, Ordering::SeqCst);
        });
    }
    let start = Instant::now();
    let mut last_seen = original.map(str::to_string);
    let mut last_change: Option<Instant> = None;
    let mut announced = false;
    loop {
        std::thread::sleep(opts.poll);
        let cur = file_hash(path);
        if cur != last_seen {
            last_seen = cur;
            last_change = Some(Instant::now());
            if !announced {
                announced = true;
                crate::say!("✅ [green]File change detected![/]");
                crate::say!(
                    "⏳ [cyan]Waiting {} seconds for additional changes...[/]",
                    opts.settle.as_secs()
                );
            }
        }
        if done.load(Ordering::SeqCst) {
            break;
        }
        if last_change.is_some_and(|t| t.elapsed() >= opts.settle) && last_seen.as_deref() != original {
            break;
        }
        if start.elapsed() > opts.timeout {
            crate::say!("⏰ [yellow]Monitoring timeout ({} minutes)[/]", opts.timeout.as_secs() / 60);
            break;
        }
    }
    let changed = file_hash(path).as_deref() != original;
    if changed {
        crate::say!("✅ [green]Changes saved successfully![/]");
    } else {
        crate::say!("ℹ️ [yellow]No final changes detected[/]");
    }
    Ok(changed)
}

/// Remove stale temp files from earlier sessions (`~/.ddf_temp/edit_*`, `$TMP/ddf-edit-*`).
/// Returns how many files were deleted.
pub fn cleanup_temp_files(max_age: Duration) -> usize {
    let mut removed = 0;
    let now = SystemTime::now();
    let sweep = |dir: PathBuf, prefix: &str, removed: &mut usize| {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with(prefix) {
                continue;
            }
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|m| now.duration_since(m).ok())
                .is_some_and(|age| age > max_age);
            if old && e.path().is_file() && fs::remove_file(e.path()).is_ok() {
                *removed += 1;
            }
        }
    };
    sweep(util::scratch_dir(), "edit_", &mut removed);
    sweep(std::env::temp_dir(), "ddf-edit-", &mut removed);
    if removed > 0 {
        crate::say!("🧹 [cyan]Cleaned up {removed} old temporary files[/]");
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn classification_matches_original_lists() {
        assert_eq!(classify("nano"), Strategy::Terminal);
        assert_eq!(classify("/usr/bin/nvim"), Strategy::Terminal);
        assert_eq!(classify(r"c:\msys64\usr\bin\nano.exe"), Strategy::Terminal);
        assert_eq!(classify("subl"), Strategy::WaitFlag("--wait"));
        assert_eq!(classify("Code.exe"), Strategy::WaitFlag("--wait"));
        assert_eq!(classify("notepad++"), Strategy::Monitor);
        assert_eq!(classify("scite"), Strategy::Unknown);
        assert_eq!(classify("neovim-qt-vim"), Strategy::Terminal);
    }

    #[test]
    fn terminal_commands_per_platform() {
        let words = vec!["nvim".to_string()];
        let (p, a) = terminal_command("windows", &words, "C:\\a b\\f.yml", &|_| true).unwrap();
        assert_eq!(p, "cmd");
        assert_eq!(a.last().unwrap(), "C:\\a b\\f.yml");
        let (p, a) = terminal_command("macos", &words, "/tmp/it's.yml", &|_| true).unwrap();
        assert_eq!(p, "osascript");
        assert!(a[1].contains("do script \"nvim '/tmp/it'\\\\''s.yml'\""), "{}", a[1]);
        let (p, a) = terminal_command("linux", &words, "/tmp/f", &|t| t == "konsole").unwrap();
        assert_eq!((p.as_str(), a), ("konsole", vec!["-e".to_string(), "nvim".into(), "/tmp/f".into()]));
        assert!(terminal_command("linux", &words, "/tmp/f", &|_| false).is_none());
    }

    #[test]
    fn shell_quote_rules() {
        assert_eq!(shell_quote("a/b-c.txt"), "a/b-c.txt");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote(""), "''");
    }

    fn fast() -> EditOptions {
        EditOptions {
            detached: false,
            timeout: Duration::from_secs(5),
            settle: Duration::from_millis(120),
            poll: Duration::from_millis(20),
            interactive: false,
        }
    }

    #[test]
    fn monitor_detects_change_and_settles() {
        let dir = TempDir::new();
        let f = dir.write("f.yml", "a: 1\n");
        let original = file_hash(&f);
        let f2 = f.clone();
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            fs::write(&f2, "a: 2\n").unwrap();
        });
        assert!(monitor(&f, original.as_deref(), &fast()).unwrap());
        h.join().unwrap();
    }

    #[test]
    fn monitor_times_out_without_change() {
        let dir = TempDir::new();
        let f = dir.write("f.yml", "a: 1\n");
        let mut o = fast();
        o.timeout = Duration::from_millis(150);
        assert!(!monitor(&f, file_hash(&f).as_deref(), &o).unwrap());
    }

    #[cfg(unix)]
    fn script(dir: &TempDir, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.write(name, &format!("#!/bin/sh\n{body}\n"));
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[cfg(unix)]
    #[test]
    fn blocking_editor_roundtrip() {
        let dir = TempDir::new();
        let ed = script(&dir, "vim", "echo edited >> \"$1\"");
        let f = dir.write("t.yml", "a: 1\n");
        let editor = Editor::new(vec!["definitely-missing-editor".into(), ed.display().to_string()]);
        assert!(editor.edit(&f, &fast()).unwrap());
        assert!(fs::read_to_string(&f).unwrap().contains("edited"));
    }

    #[cfg(unix)]
    #[test]
    fn blocking_editor_without_change_reports_unchanged() {
        let dir = TempDir::new();
        let ed = script(&dir, "nano", "true");
        let f = dir.write("t.yml", "a: 1\n");
        assert!(!Editor::new(vec![ed.display().to_string()]).edit(&f, &fast()).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn failing_editor_is_an_error_not_a_silent_fallback() {
        let dir = TempDir::new();
        let ed = script(&dir, "vim", "exit 3");
        let f = dir.write("t.yml", "x");
        let e = Editor::new(vec![ed.display().to_string()]).edit(&f, &fast()).unwrap_err();
        assert!(e.to_string().contains("exited"), "{e}");
    }

    #[test]
    fn no_editor_is_reported() {
        let dir = TempDir::new();
        let f = dir.write("t.yml", "x");
        let e = Editor::new(vec!["no-such-editor-xyz".into()]).edit(&f, &fast()).unwrap_err();
        assert!(e.to_string().contains("No suitable editor"));
    }

    #[cfg(unix)]
    #[test]
    fn validated_edit_applies_valid_text_and_skips_unchanged() {
        let dir = TempDir::new();
        let ed = script(&dir, "vim", "printf 'b: 2\\n' > \"$1\"");
        let editor = Editor::new(vec![ed.display().to_string()]);
        let got =
            editor.edit_text_validated("a: 1\n", ".yml", &fast(), &|t| Ok(t.trim().to_string())).unwrap();
        assert_eq!(got.as_deref(), Some("b: 2"));
        let noop = script(&dir, "nano", "true");
        let editor = Editor::new(vec![noop.display().to_string()]);
        let got = editor.edit_text_validated("a: 1\n", ".yml", &fast(), &|t| Ok(t.to_string())).unwrap();
        assert!(got.is_none());
    }

    #[test]
    fn cleanup_ignores_fresh_files() {
        assert_eq!(cleanup_temp_files(Duration::from_secs(3600 * 24 * 365)), 0);
    }
}
