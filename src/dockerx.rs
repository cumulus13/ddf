//! Talking to Docker: `docker compose exec` with shell fallback and live service status.
//!
//! This is the logic of the original `dss` script (connect to a service container trying
//! `fish`, `zsh`, `bash`, `sh` in turn, show running/stopped status) rebuilt on top of
//! DDF's service selection. Differences from the script, all deliberate:
//!
//! * the next shell is tried only when the shell **does not exist** in the container
//!   (exit status 126/127). The script also retried after a normal `exit 3`, which opened a
//!   second shell right after you left the first one;
//! * extra shells given with `-s` are tried **first** (appended to the defaults they could
//!   never be reached, because `sh` exists almost everywhere);
//! * status needs a single `compose ps` call instead of one process per service, which
//!   matters with hundreds of services;
//! * `docker compose` (v2) is detected automatically, `docker-compose` is the fallback.

use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{DdfError, Result};
use crate::ui::esc;

/// Shells tried in order when none is configured.
pub const DEFAULT_SHELLS: [&str; 4] = ["fish", "zsh", "bash", "sh"];

/// How to invoke Compose: `docker compose` or `docker-compose` (or a configured binary).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposeCmd {
    program: String,
    args: Vec<String>,
}

impl ComposeCmd {
    /// Parse a command line such as `docker compose` or `/usr/local/bin/docker-compose`.
    pub fn parse(spec: &str) -> Option<Self> {
        let mut it = spec.split_whitespace().map(|w| w.trim_matches(['"', '\'']).to_string());
        let program = it.next().filter(|p| !p.is_empty())?;
        Some(Self { program, args: it.collect() })
    }

    /// `docker compose` when the plugin works, otherwise `docker-compose`.
    pub fn detect(env: &[(String, String)]) -> Self {
        let mut c = Command::new("docker");
        c.args(["compose", "version"]).envs(env.iter().map(|(k, v)| (k, v)));
        match run_capture(c, Duration::from_secs(8)) {
            Ok(out) if out.code == Some(0) => Self { program: "docker".into(), args: vec!["compose".into()] },
            _ => Self { program: "docker-compose".into(), args: Vec::new() },
        }
    }

    /// Use the configured command, or detect one.
    pub fn resolve(spec: Option<&str>, env: &[(String, String)]) -> Self {
        spec.and_then(Self::parse).unwrap_or_else(|| Self::detect(env))
    }

    /// Human readable form (`docker compose`).
    pub fn display(&self) -> String {
        std::iter::once(self.program.as_str())
            .chain(self.args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn command(&self, file: &Path, env: &[(String, String)]) -> Command {
        let mut c = Command::new(&self.program);
        c.args(&self.args).arg("-f").arg(file).envs(env.iter().map(|(k, v)| (k, v)));
        c
    }
}

/// Result of a captured process.
#[derive(Debug)]
pub struct Captured {
    /// Exit code (`None`: killed by timeout or signal).
    pub code: Option<i32>,
    /// Standard output.
    pub stdout: String,
    /// Standard error.
    pub stderr: String,
    /// The process was killed because it ran too long.
    pub timed_out: bool,
}

/// Run a command to completion capturing output; kill it after `timeout`.
/// Output is drained on threads so large listings cannot block the child.
pub fn run_capture(mut cmd: Command, timeout: Duration) -> std::io::Result<Captured> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let drain = |s: Option<Box<dyn Read + Send>>| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = s {
                let _ = r.read_to_end(&mut buf);
            }
            String::from_utf8_lossy(&buf).into_owned()
        })
    };
    let out = drain(child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let err = drain(child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let deadline = Instant::now() + timeout;
    let (code, timed_out) = loop {
        if let Some(status) = child.try_wait()? {
            break (status.code(), false);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break (None, true);
        }
        thread::sleep(Duration::from_millis(15));
    };
    if timed_out {
        // a grandchild may still hold the pipes open; do not wait for the reader threads
        return Ok(Captured { code, stdout: String::new(), stderr: String::new(), timed_out });
    }
    Ok(Captured {
        code,
        stdout: out.join().unwrap_or_default(),
        stderr: err.join().unwrap_or_default(),
        timed_out,
    })
}

/// Service names printed one per line by `compose ps --services`.
pub fn parse_service_lines(out: &str) -> HashSet<String> {
    out.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect()
}

/// Names of services that have a running container (`None`: Docker could not be asked).
pub fn running_services(cmd: &ComposeCmd, file: &Path, env: &[(String, String)]) -> Option<HashSet<String>> {
    for flags in [["--status", "running"], ["--filter", "status=running"]] {
        let mut c = cmd.command(file, env);
        c.args(["ps", "--services"]).args(flags);
        match run_capture(c, Duration::from_secs(20)) {
            Ok(o) if o.code == Some(0) => return Some(parse_service_lines(&o.stdout)),
            Ok(o) => crate::debug!("`{} ps {flags:?}` failed: {}", cmd.display(), o.stderr.trim()),
            Err(e) => {
                crate::debug!("cannot run {}: {e}", cmd.display());
                return None;
            }
        }
    }
    None
}

/// One line from a streamed process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// Standard output.
    Out(String),
    /// Standard error.
    Err(String),
}

/// Arguments after the compose prefix for `logs`.
pub fn logs_args(tail: Option<&str>, follow: bool, since: Option<&str>, services: &[String]) -> Vec<String> {
    let mut a = vec!["logs".to_string(), "--no-color".to_string()];
    if let Some(t) = tail {
        a.push("--tail".into());
        a.push(t.into());
    }
    if follow {
        a.push("-f".into());
    }
    if let Some(s) = since {
        a.push("--since".into());
        a.push(s.into());
    }
    a.extend(services.iter().cloned());
    a
}

fn pump<R: Read + Send + 'static>(r: R, tx: std::sync::mpsc::Sender<Line>, is_err: bool) {
    thread::spawn(move || {
        let mut r = std::io::BufReader::new(r);
        let mut buf = Vec::new();
        while {
            buf.clear();
            std::io::BufRead::read_until(&mut r, b'\n', &mut buf).is_ok_and(|n| n > 0)
        } {
            let text = String::from_utf8_lossy(&buf).trim_end_matches(['\n', '\r']).to_string();
            let line = if is_err { Line::Err(text) } else { Line::Out(text) };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
}

/// Run `compose logs ...` and hand every line to `on_line` as it arrives. `on_line` returns
/// `false` to stop early (closed pipe); the child is then killed. Returns the exit code.
pub fn stream_logs(
    cmd: &ComposeCmd,
    file: &Path,
    args: &[String],
    env: &[(String, String)],
    mut on_line: impl FnMut(Line) -> bool,
) -> Result<i32> {
    let mut c = cmd.command(file, env);
    c.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().map_err(|e| {
        DdfError::invalid(format!(
            "Could not run `{}`: {e}. Is Docker installed? (set [docker-compose] bin or use -b)",
            cmd.display()
        ))
    })?;
    let (tx, rx) = std::sync::mpsc::channel();
    if let Some(o) = child.stdout.take() {
        pump(o, tx.clone(), false);
    }
    if let Some(e) = child.stderr.take() {
        pump(e, tx.clone(), true);
    }
    drop(tx);
    let mut stopped = false;
    for line in rx {
        if !on_line(line) {
            stopped = true;
            let _ = child.kill();
            break;
        }
    }
    let status = child.wait().map_err(|e| DdfError::io("waiting for docker", e))?;
    Ok(if stopped { 0 } else { status.code().unwrap_or(1) })
}

/// Shells to try: explicit/configured ones first, then the defaults; duplicates removed.
pub fn shell_order(extra: &[String], configured: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in extra.iter().chain(configured).map(String::as_str).chain(DEFAULT_SHELLS) {
        let s = s.trim();
        if !s.is_empty() && !out.iter().any(|o| o == s) {
            out.push(s.to_string());
        }
    }
    out
}

/// What to do after a shell exited with `code`.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    /// Finished; this is the exit code.
    Done(i32),
    /// The shell is not in the image: try the next one.
    TryNext,
}

/// 126/127 mean "cannot execute / not found"; anything else was a real session.
pub fn next_after(code: i32) -> Next {
    match code {
        126 | 127 => Next::TryNext,
        c => Next::Done(c),
    }
}

/// Arguments after the compose prefix for `exec -it [-u USER] SERVICE SHELL`.
pub fn exec_args(user: Option<&str>, service: &str, shell: &str) -> Vec<String> {
    let mut a = vec!["exec".to_string(), "-it".to_string()];
    if let Some(u) = user.filter(|u| !u.is_empty()) {
        a.push("-u".into());
        a.push(u.into());
    }
    a.push(service.into());
    a.push(shell.into());
    a
}

/// Open an interactive shell in `service`, trying each shell in turn. Returns the exit code.
pub fn exec_shell(
    cmd: &ComposeCmd,
    file: &Path,
    service: &str,
    user: Option<&str>,
    shells: &[String],
    env: &[(String, String)],
) -> Result<i32> {
    for (i, shell) in shells.iter().enumerate() {
        crate::say!(
            "🚀 [bold green]Executing in[/] [bold #FFAA00]{}[/] [bold green]with[/] [cyan]{}[/]",
            esc(service),
            esc(shell)
        );
        let mut c = cmd.command(file, env);
        c.args(exec_args(user, service, shell));
        let status = c.status().map_err(|e| {
            DdfError::invalid(format!(
                "Could not run `{}`: {e}. Is Docker installed? (set [docker-compose] bin or use -b)",
                cmd.display()
            ))
        })?;
        let code = status.code().unwrap_or(1);
        match next_after(code) {
            Next::Done(c) => return Ok(c),
            Next::TryNext if i + 1 < shells.len() => {
                crate::say!(
                    "⚠️ [yellow]{} is not available in the container (exit {code}), trying next shell...[/]",
                    esc(shell)
                );
            }
            Next::TryNext => {
                return Err(DdfError::invalid(format!(
                    "None of the shells ({}) could be started in '{service}' (last exit code {code}). Use -s to name another shell.",
                    shells.join(", ")
                )));
            }
        }
    }
    Err(DdfError::invalid("No shell to try."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compose_command_parsing() {
        let c = ComposeCmd::parse("docker compose").unwrap();
        assert_eq!((c.program.as_str(), c.args.as_slice()), ("docker", ["compose".to_string()].as_slice()));
        assert_eq!(c.display(), "docker compose");
        assert_eq!(ComposeCmd::parse("  \"docker-compose\" ").unwrap().display(), "docker-compose");
        assert!(ComposeCmd::parse("   ").is_none());
    }

    #[test]
    fn shell_order_puts_explicit_first_and_dedupes() {
        assert_eq!(shell_order(&[], &[]), ["fish", "zsh", "bash", "sh"]);
        assert_eq!(shell_order(&["ash".into(), "bash".into()], &[]), ["ash", "bash", "fish", "zsh", "sh"]);
        assert_eq!(shell_order(&[], &["ksh".into(), " ".into()]), ["ksh", "fish", "zsh", "bash", "sh"]);
    }

    #[test]
    fn only_missing_shells_fall_through() {
        assert_eq!(next_after(0), Next::Done(0));
        assert_eq!(next_after(3), Next::Done(3));
        assert_eq!(next_after(130), Next::Done(130));
        assert_eq!(next_after(126), Next::TryNext);
        assert_eq!(next_after(127), Next::TryNext);
    }

    #[test]
    fn exec_args_with_and_without_user() {
        assert_eq!(exec_args(None, "web", "bash"), ["exec", "-it", "web", "bash"]);
        assert_eq!(exec_args(Some("root"), "web", "sh"), ["exec", "-it", "-u", "root", "web", "sh"]);
        assert_eq!(exec_args(Some(""), "web", "sh"), ["exec", "-it", "web", "sh"]);
    }

    #[test]
    fn logs_args_are_built_in_order() {
        assert_eq!(logs_args(None, false, None, &[]), ["logs", "--no-color"]);
        assert_eq!(
            logs_args(Some("50"), true, Some("10m"), &["web".into(), "db".into()]),
            ["logs", "--no-color", "--tail", "50", "-f", "--since", "10m", "web", "db"]
        );
    }

    #[test]
    fn service_lines_are_parsed() {
        let s = parse_service_lines("web\r\n\n  db \napi\n");
        assert_eq!(s.len(), 3);
        assert!(s.contains("web") && s.contains("db") && s.contains("api"));
    }

    #[cfg(unix)]
    #[test]
    fn capture_collects_output_and_enforces_timeout() {
        let mut c = Command::new("sh");
        c.args(["-c", "echo hi; echo err >&2; exit 3"]);
        let o = run_capture(c, Duration::from_secs(5)).unwrap();
        assert_eq!((o.code, o.stdout.trim(), o.stderr.trim(), o.timed_out), (Some(3), "hi", "err", false));
        let mut c = Command::new("sh");
        c.args(["-c", "sleep 5"]);
        let t = Instant::now();
        let o = run_capture(c, Duration::from_millis(150)).unwrap();
        assert!(o.timed_out && o.code.is_none());
        assert!(t.elapsed() < Duration::from_secs(3));
        let mut big = Command::new("sh");
        big.args(["-c", "i=0; while [ $i -lt 20000 ]; do echo service-$i; i=$((i+1)); done"]);
        let o = run_capture(big, Duration::from_secs(20)).unwrap();
        assert_eq!(o.stdout.lines().count(), 20000, "large output must not deadlock");
    }

    #[test]
    fn missing_binary_is_an_error_not_a_panic() {
        let c = Command::new("definitely-not-a-binary-xyz");
        assert!(run_capture(c, Duration::from_secs(1)).is_err());
    }
}
