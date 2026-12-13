//! Smart log reading: classify and colorize container logs.
//!
//! A naive highlighter paints every line that *contains* the word "error" red - including
//! `Installing error-ex@1.3.2`, `GET /error.log 200` or `0 errors`. This module decides in
//! layers, from the most to the least reliable signal, and never looks at bare words inside
//! a message:
//!
//! 1. **structured** lines: JSON (`level`, `severity`, `lvl`, numeric pino/bunyan levels) and
//!    logfmt (`level=error`);
//! 2. a **level token in the level position**: after the timestamp and a few metadata tokens
//!    (`[main]`, `[pid 1]`, `c.f.Bar -`), as in `2026-12-13 05:06:01 ERROR [main] ...`,
//!    `[error]` (nginx), `ERROR:root:` (Python), `E1213 ...` (glog), `<3>` (syslog), `npm ERR!`;
//! 3. **context**: stack traces (`Traceback`, `at x.y(Z.java:1)`, `Caused by:`, goroutines),
//!    exception lines (`ValueError: ...`), indented continuation lines inherit the level of the
//!    entry they belong to;
//! 4. **semantics**: HTTP access logs are judged by status code (5xx error, 4xx warning),
//!    `exited with code N`, OOM/segfault, lifecycle (starting/listening/shutting down) and
//!    package-manager/build output (`Installing`, `Collecting`, `Setting up`) which is
//!    recognised as *installation progress* and therefore never an error;
//! 5. **strong failure phrases** (`: connection refused`, `: permission denied`) are shown as a
//!    *suspect* (🟠) - not claimed to be an ERROR.
//!
//! Anything else stays unclassified and is printed plainly. Std-only: no regex.

use std::collections::HashMap;

use crate::ui::esc;

/// Severity, ordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    /// Finest detail.
    Trace,
    /// Debugging.
    Debug,
    /// Normal operation.
    Info,
    /// Normal but significant.
    Notice,
    /// Something is off.
    Warn,
    /// Something failed.
    Error,
    /// The process cannot continue.
    Fatal,
}

impl Level {
    /// Parse a level name (`warn`, `WARNING`, `err`, `crit`, ...), case-insensitive.
    pub fn parse(word: &str) -> Option<Self> {
        let w = word.trim();
        if w.len() > 9 {
            return None;
        }
        Some(match w.to_ascii_lowercase().as_str() {
            "trace" | "trc" | "verbose" | "silly" => Self::Trace,
            "debug" | "dbg" | "debu" | "dbug" => Self::Debug,
            "info" | "inf" | "information" | "informational" | "log" => Self::Info,
            "notice" | "note" => Self::Notice,
            "warn" | "warning" | "wrn" | "warnin" => Self::Warn,
            "error" | "err" | "severe" | "crit" | "critical" | "failure" => Self::Error,
            "fatal" | "ftl" | "panic" | "alert" | "emerg" | "emergency" => Self::Fatal,
            _ => return None,
        })
    }

    /// Three-letter tag.
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Trace => "TRC",
            Self::Debug => "DBG",
            Self::Info => "INF",
            Self::Notice => "NTC",
            Self::Warn => "WRN",
            Self::Error => "ERR",
            Self::Fatal => "FTL",
        }
    }

    /// Lower-case name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Notice => "notice",
            Self::Warn => "warn",
            Self::Error => "error",
            Self::Fatal => "fatal",
        }
    }

    /// Emoji.
    pub const fn icon(self) -> &'static str {
        match self {
            Self::Trace => "🔬",
            Self::Debug => "🐞",
            Self::Info => "ℹ️ ",
            Self::Notice => "📢",
            Self::Warn => "⚠️ ",
            Self::Error => "❌",
            Self::Fatal => "🔥",
        }
    }

    fn style(self) -> &'static str {
        match self {
            Self::Trace => "dim",
            Self::Debug => "dim #8FA3B8",
            Self::Info => "#7CD0FF",
            Self::Notice => "bold #7CD0FF",
            Self::Warn => "bold #FFCC00",
            Self::Error => "bold #FF5555",
            Self::Fatal => "bold white on #B00020",
        }
    }

    fn text_style(self) -> &'static str {
        match self {
            Self::Trace => "dim",
            Self::Debug => "dim #8FA3B8",
            Self::Info | Self::Notice => "",
            Self::Warn => "#FFDD66",
            Self::Error => "#FF7777",
            Self::Fatal => "bold #FF5555",
        }
    }
}

/// What kind of line this is (drives the emoji when there is no explicit level).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Ordinary text.
    Plain,
    /// JSON object per line.
    Json,
    /// `key=value` pairs.
    Logfmt,
    /// HTTP access log with this status.
    Access(u16),
    /// Stack trace / exception text.
    Stack,
    /// Process start / ready.
    Start,
    /// Shutdown / stop.
    Stop,
    /// Package manager / image build progress.
    Install,
    /// Successful completion of a build/install step.
    Success,
    /// Process exit / crash.
    Exit,
    /// Looks like a failure but has no level marker.
    Suspect,
}

impl Kind {
    /// Short name for machine readable output.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::Json => "json",
            Self::Logfmt => "logfmt",
            Self::Access(_) => "access",
            Self::Stack => "stack",
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Install => "install",
            Self::Success => "success",
            Self::Exit => "exit",
            Self::Suspect => "suspect",
        }
    }
}

/// A classified log line.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Compose container/service prefix (`web-1`).
    pub container: Option<String>,
    /// Detected severity (`None`: unclassified).
    pub level: Option<Level>,
    /// Kind of line.
    pub kind: Kind,
    /// Continuation of the previous entry (stack frame, wrapped text).
    pub continuation: bool,
    /// Timestamp text, when one was recognised.
    pub time: Option<String>,
    /// Message (level token and timestamp removed; JSON: its message field).
    pub message: String,
    /// Extra structured fields (JSON / logfmt).
    pub fields: Vec<(String, String)>,
}

// ---------------------------------------------------------------- scanning helpers

/// Remove ANSI escape sequences and carriage-return progress rewrites.
pub fn clean(line: &str) -> String {
    let line = line.trim_end_matches(['\n', '\r']);
    let line = line.rsplit('\r').next().unwrap_or(line);
    if !line.contains('\u{1b}') {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len());
    let mut it = line.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            if it.peek() == Some(&'[') {
                it.next();
                for n in it.by_ref() {
                    if n.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Split a compose prefix (`web-1  | `) from the line.
pub fn split_prefix(line: &str) -> (Option<&str>, &str) {
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'_' | b'.' | b'-')) {
        i += 1;
    }
    if i == 0 {
        return (None, line);
    }
    let mut j = i;
    while j < b.len() && b[j] == b' ' {
        j += 1;
    }
    if j < b.len() && b[j] == b'|' && (j + 1 == b.len() || b[j + 1] == b' ') {
        let rest = if j + 1 < b.len() { &line[j + 2..] } else { "" };
        return (Some(&line[..i]), rest);
    }
    (None, line)
}

fn digits(b: &[u8], i: usize, n: usize) -> bool {
    b.len() >= i + n && b[i..i + n].iter().all(u8::is_ascii_digit)
}

const MONTHS: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn is_month(s: &str) -> bool {
    MONTHS.contains(&s)
}

/// Length of a clock `hh:mm:ss[.fff]` at `i` (0 when absent).
fn clock_len(b: &[u8], i: usize) -> usize {
    if !(digits(b, i, 2)
        && b.get(i + 2) == Some(&b':')
        && digits(b, i + 3, 2)
        && b.get(i + 5) == Some(&b':')
        && digits(b, i + 6, 2))
    {
        return 0;
    }
    let mut e = i + 8;
    if matches!(b.get(e), Some(b'.' | b',')) && b.get(e + 1).is_some_and(u8::is_ascii_digit) {
        e += 1;
        while b.get(e).is_some_and(u8::is_ascii_digit) {
            e += 1;
        }
    }
    e - i
}

/// Leading timestamp; returns `(timestamp, rest)`.
pub fn split_timestamp(s: &str) -> (Option<&str>, &str) {
    let t = s.trim_start();
    let b = t.as_bytes();
    let bracket = b.first() == Some(&b'[');
    let st = usize::from(bracket);
    let mut e = 0;
    if digits(b, st, 4)
        && matches!(b.get(st + 4), Some(b'-' | b'/'))
        && digits(b, st + 5, 2)
        && b.get(st + 7) == b.get(st + 4)
        && digits(b, st + 8, 2)
    {
        e = st + 10;
        if matches!(b.get(e), Some(b'T' | b' ')) {
            let c = clock_len(b, e + 1);
            if c > 0 {
                e += 1 + c;
                // zone: Z, +hh:mm, +hhmm, " UTC"
                match b.get(e) {
                    Some(b'Z') => e += 1,
                    Some(b'+' | b'-') if digits(b, e + 1, 2) => {
                        e += 3;
                        if b.get(e) == Some(&b':') {
                            e += 1;
                        }
                        if digits(b, e, 2) {
                            e += 2;
                        }
                    }
                    _ => {
                        if t[e..].starts_with(" UTC") {
                            e += 4;
                        }
                    }
                }
            }
        }
    } else if bracket
        && digits(b, 1, 2)
        && b.get(3) == Some(&b'/')
        && t.get(4..7).is_some_and(is_month)
        && b.get(7) == Some(&b'/')
    {
        // [13/Dec/2026:05:06:01 +0700]
        if let Some(close) = t.find(']') {
            e = close;
        }
    } else if let c @ 1.. = clock_len(b, st) {
        e = st + c;
    } else if t.get(..3).is_some_and(is_month) && b.get(3) == Some(&b' ') {
        // Dec 13 05:06:01
        let mut k = 4;
        while b.get(k) == Some(&b' ') {
            k += 1;
        }
        if digits(b, k, 1) {
            while b.get(k).is_some_and(u8::is_ascii_digit) {
                k += 1;
            }
            if b.get(k) == Some(&b' ') {
                let c = clock_len(b, k + 1);
                if c > 0 {
                    e = k + 1 + c;
                }
            }
        }
    }
    if e == 0 {
        return (None, s);
    }
    if bracket && b.get(e) == Some(&b']') {
        e += 1;
    }
    let ts = &t[..e];
    let rest = t[e..].trim_start_matches([' ', '\t', '|']);
    (Some(ts.trim_matches(['[', ']'])), rest)
}

fn is_upper_level(w: &str) -> Option<Level> {
    if w.is_empty() || !w.bytes().all(|c| c.is_ascii_uppercase()) {
        return None;
    }
    Level::parse(w)
}

/// Is `tok` a level marker at token position `idx`?
fn level_token(tok: &str, idx: usize) -> Option<Level> {
    let bracketed = tok.starts_with(['[', '(', '<']);
    let inner = tok.trim_start_matches(['[', '(', '<']);
    let head_end = inner.find([':', '[', ']', ')', '>', ',', '=']).unwrap_or(inner.len());
    let head = &inner[..head_end];
    let after = &inner[head_end..];
    if head.is_empty() {
        return None;
    }
    if let Some(l) = is_upper_level(head) {
        return Some(l);
    }
    // lower/Capitalised words only with a real marker: [error]  error:  Error:  error[E0432]:
    let marked = bracketed || (idx == 0 && (after.starts_with(':') || after.starts_with('[')));
    if marked {
        let ambiguous = ["log", "note", "failure", "alert"].iter().any(|w| head.eq_ignore_ascii_case(w));
        if !ambiguous || bracketed {
            return Level::parse(head);
        }
    }
    None
}

/// A token that may sit between the timestamp and the level (thread, pid, logger name).
fn is_meta(tok: &str) -> bool {
    matches!(tok, "-" | "--" | "---" | "|")
        || tok.starts_with(['[', '(', '<'])
        || tok.contains('#')
        || tok.contains('/')
        || (tok.contains('.') && !tok.ends_with('.'))
        || tok.bytes().all(|c| c.is_ascii_digit() || matches!(c, b':' | b'.' | b'-'))
}

struct Found {
    level: Level,
    rest: String,
}

fn found(level: Level, rest: &str) -> Option<Found> {
    Some(Found { level, rest: rest.trim().to_string() })
}

/// Find a level token in the level position of `s` (the text after the timestamp).
fn find_level(s: &str) -> Option<Found> {
    let s = s.trim_start();
    // syslog <3>
    if let Some(r) = s.strip_prefix('<') {
        let n: String = r.chars().take_while(char::is_ascii_digit).collect();
        if !n.is_empty() && r[n.len()..].starts_with('>') {
            let pri: u32 = n.parse().ok()?;
            let level = match pri & 7 {
                0 | 1 => Level::Fatal,
                2 | 3 => Level::Error,
                4 => Level::Warn,
                5 => Level::Notice,
                6 => Level::Info,
                _ => Level::Debug,
            };
            return found(level, &r[n.len() + 1..]);
        }
    }
    // glog: E1213 05:06:01.123456 1 file.go:12] msg
    let b = s.as_bytes();
    if b.len() > 6
        && matches!(b[0], b'I' | b'W' | b'E' | b'F')
        && digits(b, 1, 4)
        && b[5] == b' '
        && clock_len(b, 6) > 0
    {
        let level = match b[0] {
            b'I' => Level::Info,
            b'W' => Level::Warn,
            b'E' => Level::Error,
            _ => Level::Fatal,
        };
        let after = &s[6 + clock_len(b, 6)..];
        let rest = after.find("] ").map_or(after, |i| &after[i + 2..]);
        return found(level, rest);
    }
    // tool prefixes
    for (p, l) in [
        ("npm ERR!", Level::Error),
        ("npm error", Level::Error),
        ("npm WARN", Level::Warn),
        ("npm warn", Level::Warn),
        ("npm notice", Level::Info),
        ("E: ", Level::Error),
        ("W: ", Level::Warn),
    ] {
        if let Some(r) = s.strip_prefix(p) {
            if r.is_empty() || r.starts_with(' ') || p.ends_with(' ') {
                return found(l, r);
            }
        }
    }
    if let Some(r) = s.strip_prefix("PHP ") {
        return find_level(r);
    }
    if let Some(r) = s.strip_prefix("Fatal error:") {
        return found(Level::Fatal, r);
    }
    // redis: `1:M 13 Dec 05:06:01.123 * Ready`
    if let Some((pid, r)) = s.split_once(' ') {
        let mut it = pid.split(':');
        if let (Some(n), Some(role), None) = (it.next(), it.next(), it.next()) {
            if !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()) && matches!(role, "M" | "S" | "C" | "X")
            {
                let toks: Vec<&str> = r.split_whitespace().collect();
                if toks.len() > 4 && is_month(toks[1]) {
                    let level = match toks[3] {
                        "#" => Level::Warn,
                        "*" => Level::Notice,
                        "-" => Level::Debug,
                        "." => Level::Trace,
                        _ => return None,
                    };
                    return found(level, &toks[4..].join(" "));
                }
            }
        }
    }
    // generic: the first few tokens
    let mut pos = 0;
    for (idx, tok) in s.split([' ', '\t']).filter(|t| !t.is_empty()).take(6).enumerate() {
        let start = s[pos..].find(tok).map_or(pos, |o| pos + o);
        let end = start + tok.len();
        if let Some(level) = level_token(tok, idx) {
            let rest = match tok.find(':') {
                // ERROR:root:message -> drop only "ERROR:"
                Some(i) if i + 1 < tok.len() => &s[start + i + 1..],
                _ => s[end..].trim_start_matches([' ', '\t', ':', '-', '|']),
            };
            return found(level, rest);
        }
        if !is_meta(tok) {
            return None;
        }
        pos = end;
    }
    None
}

// ---------------------------------------------------------------- structured lines

fn level_from_json(key: &str, v: &serde_json::Value) -> Option<Level> {
    if let Some(s) = v.as_str() {
        return Level::parse(s);
    }
    let n = v.as_i64()?;
    match n {
        10 => Some(Level::Trace),
        20 => Some(Level::Debug),
        30 => Some(Level::Info),
        40 => Some(Level::Warn),
        50 => Some(Level::Error),
        60 => Some(Level::Fatal),
        0 | 1 if key == "severity" => Some(Level::Fatal),
        2 | 3 if key == "severity" => Some(Level::Error),
        4 if key == "severity" => Some(Level::Warn),
        5 | 6 if key == "severity" => Some(Level::Info),
        7 if key == "severity" => Some(Level::Debug),
        _ => None,
    }
}

const LEVEL_KEYS: [&str; 7] = ["level", "severity", "lvl", "levelname", "log.level", "loglevel", "log_level"];
const MESSAGE_KEYS: [&str; 6] = ["message", "msg", "text", "log", "event", "@m"];
const TIME_KEYS: [&str; 7] = ["time", "timestamp", "ts", "@timestamp", "asctime", "datetime", "t"];

fn json_text(v: &serde_json::Value) -> String {
    v.as_str().map_or_else(|| serde_json::to_string(v).unwrap_or_default(), str::to_string)
}

fn shorten(s: String, max: usize) -> String {
    if s.chars().count() <= max {
        return s;
    }
    let cut: String = s.chars().take(max).collect();
    format!("{cut}…")
}

/// One JSON object per line.
type JsonLine = (Option<Level>, Option<String>, String, Vec<(String, String)>);

fn parse_json_line(t: &str) -> Option<JsonLine> {
    if !(t.starts_with('{') && t.ends_with('}')) {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(t).ok()?;
    let obj = v.as_object()?;
    let mut level = None;
    let mut message = None;
    let mut time = None;
    let mut used: Vec<&str> = Vec::new();
    for k in LEVEL_KEYS {
        if let Some(x) = obj.get(k) {
            level = level_from_json(k, x);
            used.push(k);
            if level.is_some() {
                break;
            }
        }
    }
    for k in MESSAGE_KEYS {
        if let Some(x) = obj.get(k) {
            message = Some(json_text(x));
            used.push(k);
            break;
        }
    }
    for k in TIME_KEYS {
        if let Some(x) = obj.get(k) {
            time = Some(json_text(x));
            used.push(k);
            break;
        }
    }
    let fields: Vec<(String, String)> = obj
        .iter()
        .filter(|(k, _)| !used.contains(&k.as_str()) && !LEVEL_KEYS.contains(&k.as_str()))
        .take(8)
        .map(|(k, x)| (k.clone(), shorten(json_text(x), 80)))
        .collect();
    Some((level, time, message.unwrap_or_default(), fields))
}

/// Parse `key=value key2="quoted value"` pairs. `None` unless it really looks like logfmt.
fn parse_logfmt(t: &str) -> Option<Vec<(String, String)>> {
    let mut pairs = Vec::new();
    let b: Vec<char> = t.chars().collect();
    let mut i = 0;
    let mut first_at_start = false;
    while i < b.len() {
        while i < b.len() && b[i] == ' ' {
            i += 1;
        }
        let ks = i;
        while i < b.len() && (b[i].is_alphanumeric() || matches!(b[i], '_' | '.' | '-' | '@')) {
            i += 1;
        }
        if i == ks || i >= b.len() || b[i] != '=' {
            // not a pair: skip this word
            while i < b.len() && b[i] != ' ' {
                i += 1;
            }
            continue;
        }
        let key: String = b[ks..i].iter().collect();
        i += 1;
        let mut val = String::new();
        if i < b.len() && b[i] == '"' {
            i += 1;
            while i < b.len() && b[i] != '"' {
                if b[i] == '\\' && i + 1 < b.len() {
                    i += 1;
                }
                val.push(b[i]);
                i += 1;
            }
            i += 1;
        } else {
            while i < b.len() && b[i] != ' ' {
                val.push(b[i]);
                i += 1;
            }
        }
        if pairs.is_empty() && ks == 0 {
            first_at_start = true;
        }
        pairs.push((key, val));
    }
    let has_level = pairs.iter().any(|(k, _)| LEVEL_KEYS.contains(&k.as_str()));
    (pairs.len() >= 2 && (has_level || (first_at_start && pairs.len() >= 3))).then_some(pairs)
}

// ---------------------------------------------------------------- semantic heuristics

const METHODS: [&str; 7] = ["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"];

fn status_at(s: &str) -> Option<u16> {
    let s = s.trim_start();
    let n: String = s.chars().take_while(char::is_ascii_digit).collect();
    if n.len() == 3 && s[3..].chars().next().map_or(true, |c| c == ' ' || c == '"') {
        let v: u16 = n.parse().ok()?;
        return (100..600).contains(&v).then_some(v);
    }
    None
}

/// Status code of an HTTP access-log line (`"GET / HTTP/1.1" 200`, `| 404 | ... | GET "/x"`).
pub fn http_status(msg: &str) -> Option<u16> {
    if let Some(i) = msg.find(" HTTP/") {
        let after = &msg[i + 6..];
        let ver_end = after.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(after.len());
        let tail = after[ver_end..].trim_start_matches('"').trim_start();
        if !msg[..i].is_empty() && METHODS.iter().any(|m| msg[..i].contains(m)) {
            if let Some(st) = status_at(tail) {
                return Some(st);
            }
        }
    }
    if msg.contains('|') {
        let segs: Vec<&str> = msg.split('|').map(str::trim).collect();
        if segs.iter().any(|s| s.split_whitespace().next().is_some_and(|w| METHODS.contains(&w))) {
            for seg in &segs {
                if seg.len() == 3 {
                    if let Some(st) = status_at(seg) {
                        return Some(st);
                    }
                }
            }
        }
    }
    None
}

fn exit_code(lower: &str) -> Option<i32> {
    for key in [
        "exited with code ",
        "exit code ",
        "exited with status ",
        "non-zero code: ",
        "exited (",
        "exit status ",
    ] {
        if let Some(i) = lower.find(key) {
            let n: String =
                lower[i + key.len()..].chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
            if let Ok(v) = n.parse() {
                return Some(v);
            }
        }
    }
    None
}

fn is_identifier(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '$'))
}

const STACK_HEADS: [&str; 9] = [
    "Traceback (most recent call last)",
    "Caused by:",
    "Exception in thread",
    "stack backtrace:",
    "Unhandled exception",
    "Unhandled rejection",
    "UnhandledPromiseRejection",
    "Uncaught ",
    "unhandled exception",
];

const CONTINUATION_WORDS: [&str; 6] = ["DETAIL:", "HINT:", "STATEMENT:", "CONTEXT:", "QUERY:", "LOCATION:"];

const INSTALL_STARTS: [&str; 30] = [
    "step ",
    "get:",
    "hit:",
    "ign:",
    "reading package lists",
    "building dependency tree",
    "reading state information",
    "unpacking ",
    "setting up ",
    "selecting previously",
    "preparing to unpack",
    "collecting ",
    "downloading ",
    "installing ",
    "installing collected packages",
    "using cached",
    "requirement already satisfied",
    "removing intermediate container",
    "fetched ",
    "processing triggers",
    "need to get",
    "after this operation",
    "the following ",
    "up to date",
    "audited ",
    "found 0 vulnerabilities",
    "building wheel",
    "obtaining ",
    "resolving ",
    "extracting ",
];

const START_WORDS: [&str; 10] = [
    "starting",
    "started",
    "listening",
    "server started",
    "server running",
    "running on",
    "ready",
    "application startup complete",
    "accepting connections",
    "now listening",
];
const STOP_WORDS: [&str; 10] = [
    "shutting down",
    "shutdown",
    "stopping",
    "stopped",
    "received sigterm",
    "received signal",
    "caught signal",
    "terminating",
    "exiting",
    "gracefully",
];

const SUSPECT_PHRASES: [&str; 14] = [
    ": connection refused",
    ": permission denied",
    ": no such file or directory",
    ": no route to host",
    ": connection reset by peer",
    ": i/o timeout",
    ": name or service not known",
    ": network is unreachable",
    "could not connect to server",
    "cannot connect to",
    "unable to connect to",
    "command not found",
    "failed to start",
    "exec format error",
];

/// Classify text that carries no level marker.
fn semantic(text: &str) -> Option<(Kind, Option<Level>, bool)> {
    // returns (kind, level, is_continuation_frame)
    let t = text.trim();
    let indented = text.starts_with([' ', '\t']);
    if t.is_empty() {
        return None;
    }
    if t.starts_with("panic:")
        || t.starts_with("fatal error:")
        || (t.starts_with("thread '") && t.contains("panicked at"))
    {
        return Some((Kind::Stack, Some(Level::Fatal), false));
    }
    if STACK_HEADS.iter().any(|h| t.starts_with(h)) {
        return Some((Kind::Stack, Some(Level::Error), false));
    }
    if CONTINUATION_WORDS.iter().any(|w| t.starts_with(w)) {
        return Some((Kind::Plain, None, true));
    }
    if indented
        && (t.starts_with("at ") && (t.contains('(') || t.contains(':'))
            || (t.starts_with("File \"") && t.contains(", line ")))
        || (t.starts_with("... ") && t.ends_with(" more"))
        || (indented && t.contains(".go:") && t.contains("+0x"))
        || (t.starts_with("goroutine ") && t.ends_with(':'))
    {
        return Some((Kind::Stack, None, true));
    }
    let first = t.split([' ', ':']).next().unwrap_or("");
    if first.len() >= 6
        && is_identifier(first)
        && ["Error", "Exception", "Fault", "Panic"].iter().any(|s| first.ends_with(s))
        && t[first.len()..].is_empty_or_starts(':')
    {
        return Some((Kind::Stack, Some(Level::Error), false));
    }
    if let Some(st) = http_status(t) {
        let lvl = if st >= 500 {
            Level::Error
        } else if st >= 400 {
            Level::Warn
        } else {
            Level::Info
        };
        return Some((Kind::Access(st), Some(lvl), false));
    }
    let lower = t.to_ascii_lowercase();
    if let Some(code) = exit_code(&lower) {
        return Some((Kind::Exit, Some(if code == 0 { Level::Info } else { Level::Error }), false));
    }
    if lower.contains("out of memory")
        || lower.contains("oomkilled")
        || lower.contains("segmentation fault")
        || lower.contains("core dumped")
        || t == "Killed"
    {
        return Some((Kind::Exit, Some(Level::Fatal), false));
    }
    if lower.starts_with("successfully ") || (lower.starts_with("added ") && lower.contains(" package")) {
        return Some((Kind::Success, Some(Level::Info), false));
    }
    let hash_step = lower
        .strip_prefix('#')
        .is_some_and(|r| r.chars().next().is_some_and(|c| c.is_ascii_digit()) && r.contains(' '));
    if hash_step || INSTALL_STARTS.iter().any(|p| lower.starts_with(p)) {
        return Some((Kind::Install, Some(Level::Info), false));
    }
    if START_WORDS.iter().any(|p| lower.starts_with(p)) {
        return Some((Kind::Start, Some(Level::Info), false));
    }
    if STOP_WORDS.iter().any(|p| lower.starts_with(p)) {
        return Some((Kind::Stop, Some(Level::Info), false));
    }
    if SUSPECT_PHRASES.iter().any(|p| lower.contains(p)) {
        return Some((Kind::Suspect, Some(Level::Warn), false));
    }
    None
}

trait EmptyOrStarts {
    fn is_empty_or_starts(&self, c: char) -> bool;
}
impl EmptyOrStarts for str {
    fn is_empty_or_starts(&self, c: char) -> bool {
        self.is_empty() || self.starts_with(c)
    }
}

// ---------------------------------------------------------------- classifier

/// Stateful classifier (continuation lines depend on the previous line of the same container).
#[derive(Debug, Default)]
pub struct Classifier {
    last: HashMap<String, Level>,
}

impl Classifier {
    /// New classifier.
    pub fn new() -> Self {
        Self::default()
    }

    /// Classify one raw line. `with_prefix`: the line may start with a compose `name | ` prefix.
    pub fn classify(&mut self, raw: &str, with_prefix: bool) -> Entry {
        let cleaned = clean(raw);
        let (container, text) = if with_prefix {
            let (c, r) = split_prefix(&cleaned);
            (c.map(str::to_string), r)
        } else {
            (None, cleaned.as_str())
        };
        let key = container.clone().unwrap_or_default();
        let t = text.trim();
        let mut e = Entry {
            container,
            level: None,
            kind: Kind::Plain,
            continuation: false,
            time: None,
            message: t.to_string(),
            fields: Vec::new(),
        };
        if t.is_empty() {
            return e;
        }

        let (time, rest) = split_timestamp(t);
        e.time = time.map(str::to_string);

        // 1. structured
        let candidate = if rest.starts_with('{') { rest } else { t };
        if let Some((level, jtime, msg, fields)) = parse_json_line(candidate) {
            e.kind = Kind::Json;
            e.level = level;
            e.time = jtime.or(e.time);
            e.message = msg;
            e.fields = fields;
            self.remember(&key, &e);
            return e;
        }

        // 2. level token in the level position
        let mut message = rest.to_string();
        if let Some(f) = find_level(rest) {
            e.level = Some(f.level);
            message = f.rest;
        } else if let Some(pairs) = parse_logfmt(rest) {
            e.kind = Kind::Logfmt;
            let mut msg = None;
            for (k, v) in &pairs {
                if e.level.is_none() && LEVEL_KEYS.contains(&k.as_str()) {
                    e.level = Level::parse(v);
                } else if msg.is_none() && MESSAGE_KEYS.contains(&k.as_str()) {
                    msg = Some(v.clone());
                } else if e.time.is_none() && TIME_KEYS.contains(&k.as_str()) {
                    e.time = Some(v.clone());
                } else if !LEVEL_KEYS.contains(&k.as_str()) {
                    e.fields.push((k.clone(), shorten(v.clone(), 80)));
                }
            }
            e.fields.truncate(8);
            message = msg.unwrap_or_default();
        }
        e.message = message;

        // 3. context + semantics (only without an explicit level, or to label the kind)
        let sem_text = if e.time.is_some() || e.level.is_some() { e.message.as_str() } else { text };
        if e.level.is_none() {
            if let Some((kind, level, frame)) = semantic(sem_text) {
                if kind != Kind::Plain {
                    e.kind = kind;
                }
                e.level = level;
                if frame {
                    e.continuation = true;
                    e.level = e.level.or_else(|| self.last.get(&key).copied());
                    if e.level.is_none() && kind == Kind::Stack {
                        e.level = Some(Level::Error);
                    }
                }
            } else if text.starts_with([' ', '\t']) && self.last.get(&key).is_some_and(|l| *l >= Level::Warn)
            {
                e.continuation = true;
                e.level = self.last.get(&key).copied();
            }
        }
        if !e.continuation {
            self.remember(&key, &e);
        }
        e
    }

    fn remember(&mut self, key: &str, e: &Entry) {
        match e.level {
            Some(l) => {
                self.last.insert(key.to_string(), l);
            }
            None => {
                self.last.remove(key);
            }
        }
    }
}

// ---------------------------------------------------------------- rendering

const PALETTE: [&str; 10] = [
    "#FF8A65", "#4DD0E1", "#AED581", "#BA68C8", "#FFD54F", "#4FC3F7", "#F06292", "#81C784", "#FFB74D",
    "#7986CB",
];

fn color_of(name: &str) -> &'static str {
    let mut h: u32 = 2_166_136_261;
    for b in name.bytes() {
        h = (h ^ u32::from(b)).wrapping_mul(16_777_619);
    }
    PALETTE[(h as usize) % PALETTE.len()]
}

fn is_ipv4(tok: &str) -> bool {
    let host = tok.split(':').next().unwrap_or(tok);
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|p| !p.is_empty() && p.len() <= 3 && p.bytes().all(|c| c.is_ascii_digit()))
}

fn is_measure(tok: &str) -> bool {
    let t = tok.trim_end_matches([',', ')']);
    for unit in ["ms", "µs", "us", "ns", "KB", "MB", "GB", "KiB", "MiB", "GiB", "%", "s"] {
        if let Some(n) = t.strip_suffix(unit) {
            if !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
                return true;
            }
        }
    }
    false
}

fn wrap(style: &str, text: &str) -> String {
    if style.is_empty() {
        esc(text)
    } else {
        format!("[{style}]{}[/]", esc(text))
    }
}

/// Markup for message text: URLs, `key=value`, IPs and measurements stand out.
fn highlight(msg: &str, base: &str) -> String {
    let mut out = String::with_capacity(msg.len() + 16);
    let mut run = String::new();
    let flush = |out: &mut String, run: &mut String| {
        if !run.is_empty() {
            out.push_str(&wrap(base, run));
            run.clear();
        }
    };
    let mut first = true;
    for tok in msg.split(' ') {
        if !first {
            run.push(' ');
        }
        first = false;
        let special = if tok.starts_with("http://") || tok.starts_with("https://") {
            Some(format!("[underline #5AC8FA]{}[/]", esc(tok)))
        } else if let Some((k, v)) = tok.split_once('=') {
            (!k.is_empty() && k.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.')))
                .then(|| format!("[#C792EA]{}[/][dim]=[/]{}", esc(k), wrap(base, v)))
        } else if is_ipv4(tok) {
            Some(format!("[#5AC8FA]{}[/]", esc(tok)))
        } else if is_measure(tok) {
            Some(format!("[#F78C6C]{}[/]", esc(tok)))
        } else {
            None
        };
        match special {
            Some(m) => {
                // the separating space belongs to the previous plain run
                flush(&mut out, &mut run);
                out.push_str(&m);
            }
            None => run.push_str(tok),
        }
    }
    flush(&mut out, &mut run);
    out
}

fn status_style(st: u16) -> &'static str {
    match st {
        500.. => "bold #FF5555",
        400..=499 => "bold #FFCC00",
        300..=399 => "#5AC8FA",
        _ => "bold #66DD88",
    }
}

fn kind_icon(k: Kind) -> Option<&'static str> {
    match k {
        Kind::Access(_) => Some("🌐"),
        Kind::Start => Some("🚀"),
        Kind::Stop => Some("🛑"),
        Kind::Install => Some("📦"),
        Kind::Success => Some("✅"),
        Kind::Exit => Some("💥"),
        Kind::Suspect => Some("🟠"),
        _ => None,
    }
}

/// Render an entry to markup. `width` pads the container name.
pub fn render(e: &Entry, width: usize) -> String {
    let mut s = String::new();
    if let Some(c) = &e.container {
        let pad = width.saturating_sub(c.chars().count());
        s.push_str(&format!("[bold {}]{}[/]{} [dim]│[/] ", color_of(c), esc(c), " ".repeat(pad)));
    }
    if e.message.is_empty() && e.fields.is_empty() && e.level.is_none() {
        return s.trim_end().to_string();
    }
    let level = e.level;
    // lead: icon + tag
    if e.continuation {
        s.push_str("[dim]  ↳ [/]");
    } else if let Kind::Access(st) = e.kind {
        s.push_str(&format!("🌐 [{}]{st}[/] ", status_style(st)));
    } else if let Some(l) = level {
        let icon = match e.kind {
            Kind::Plain | Kind::Json | Kind::Logfmt | Kind::Stack => l.icon(),
            k => kind_icon(k).unwrap_or(l.icon()),
        };
        let tag = if e.kind == Kind::Suspect { "SUS" } else { l.tag() };
        let style = if e.kind == Kind::Suspect { "bold #FF9800" } else { l.style() };
        // the pad goes inside the tag so a filled background covers it
        s.push_str(&format!("{icon} [{style}] {tag} [/] "));
    } else {
        s.push_str("   ");
    }
    if let Some(t) = &e.time {
        s.push_str(&format!("[dim]{}[/] ", esc(t)));
    }
    let base = match (e.kind, level) {
        (Kind::Install | Kind::Success, _) => "dim #80CBC4",
        (Kind::Suspect, _) => "#FFB74D",
        (_, Some(l)) => l.text_style(),
        _ => "",
    };
    let base = if e.continuation { "dim" } else { base };
    s.push_str(&highlight(&e.message, base));
    for (k, v) in &e.fields {
        s.push_str(&format!(" [dim #C792EA]{}[/][dim]={}[/]", esc(k), esc(v)));
    }
    s
}

// ---------------------------------------------------------------- printer

/// Text filter for `--grep`.
#[derive(Debug)]
pub enum Grep {
    /// Regular expression.
    Re(regex::Regex),
    /// Case-insensitive substring (used when the pattern is not a valid regex).
    Text(String),
}

impl Grep {
    /// Build from user input.
    pub fn new(pattern: &str) -> Self {
        regex::Regex::new(pattern).map_or_else(|_| Self::Text(pattern.to_lowercase()), Self::Re)
    }

    fn is_match(&self, text: &str) -> bool {
        match self {
            Self::Re(r) => r.is_match(text),
            Self::Text(t) => text.to_lowercase().contains(t),
        }
    }
}

/// Filters for the log viewer.
#[derive(Debug, Default)]
pub struct LogFilter {
    /// Hide entries below this level (unclassified lines count as info).
    pub min_level: Option<Level>,
    /// Keep only lines matching this.
    pub grep: Option<Grep>,
}

/// Classifies, filters and renders a stream of lines.
#[derive(Debug, Default)]
pub struct Printer {
    classifier: Classifier,
    filter: LogFilter,
    width: usize,
    visible: HashMap<String, bool>,
    counts: [usize; 7],
    suspects: usize,
    unclassified: usize,
    total: usize,
}

fn level_index(l: Level) -> usize {
    l as usize
}

impl Printer {
    /// New printer.
    pub fn new(filter: LogFilter) -> Self {
        Self { filter, ..Self::default() }
    }

    /// Process one raw line; returns the entry and its markup when it passes the filters.
    pub fn process(&mut self, raw: &str, with_prefix: bool) -> Option<(Entry, String)> {
        let e = self.classifier.classify(raw, with_prefix);
        self.total += 1;
        match (e.level, e.kind) {
            (Some(l), _) if !e.continuation => self.counts[level_index(l)] += 1,
            (None, _) if !e.message.is_empty() => self.unclassified += 1,
            _ => {}
        }
        if e.kind == Kind::Suspect {
            self.suspects += 1;
        }
        let key = e.container.clone().unwrap_or_default();
        let shown = if e.continuation {
            self.visible.get(&key).copied().unwrap_or(true)
        } else {
            let v = self.passes(&e, raw);
            self.visible.insert(key, v);
            v
        };
        if !shown {
            return None;
        }
        if let Some(c) = &e.container {
            self.width = self.width.max(c.chars().count());
        }
        let md = render(&e, self.width);
        Some((e, md))
    }

    fn passes(&self, e: &Entry, raw: &str) -> bool {
        if let Some(min) = self.filter.min_level {
            if e.message.is_empty() && e.fields.is_empty() {
                return false;
            }
            if e.level.unwrap_or(Level::Info) < min {
                return false;
            }
        }
        if let Some(g) = &self.filter.grep {
            let text = clean(raw);
            if !g.is_match(&text) {
                return false;
            }
        }
        true
    }

    /// One-line summary (`None` when nothing was read).
    pub fn summary(&self) -> Option<String> {
        if self.total == 0 {
            return None;
        }
        let mut parts = Vec::new();
        for l in
            [Level::Fatal, Level::Error, Level::Warn, Level::Notice, Level::Info, Level::Debug, Level::Trace]
        {
            let n = self.counts[level_index(l)];
            if n > 0 {
                parts.push(format!("{} [{}]{n} {}[/]", l.icon().trim(), l.style(), l.tag()));
            }
        }
        if self.suspects > 0 {
            parts.push(format!("🟠 [bold #FF9800]{} suspect[/]", self.suspects));
        }
        if self.unclassified > 0 {
            parts.push(format!("[dim]{} plain[/]", self.unclassified));
        }
        Some(format!("📊 [bold]Summary:[/] {} [dim]· {} lines[/]", parts.join(" [dim]·[/] "), self.total))
    }

    /// Counts of classified entries per level (error, warn).
    pub fn counts(&self, l: Level) -> usize {
        self.counts[level_index(l)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lvl(line: &str) -> Option<Level> {
        Classifier::new().classify(line, false).level
    }

    fn kind(line: &str) -> Kind {
        Classifier::new().classify(line, false).kind
    }

    #[test]
    fn explicit_levels_in_common_formats() {
        let cases: [(&str, Level); 24] = [
            ("2026-12-13 05:06:01,123 ERROR [main] c.f.Bar - boom", Level::Error),
            ("2026-12-13T05:06:01.123Z INFO starting", Level::Info),
            ("2026-12-13T05:06:01.123+07:00 WARN cache miss", Level::Warn),
            ("05:06:01.123 [main] DEBUG c.f.Bar - x", Level::Debug),
            ("2026/12/13 05:06:01 [error] 29#29: *1 open() failed", Level::Error),
            ("2026/12/13 05:06:01 [warn] 29#29: upstream slow", Level::Warn),
            ("2026/12/13 05:06:01 [notice] 1#1: start worker", Level::Notice),
            ("ERROR:root:something failed", Level::Error),
            ("INFO:     127.0.0.1:5000 - \"GET / HTTP/1.1\" 200 OK", Level::Info),
            ("E1213 05:06:01.123456       1 reflector.go:12] failed to list", Level::Error),
            ("W1213 05:06:01.123456       1 x.go:1] deprecated", Level::Warn),
            ("<3>kernel: oops", Level::Error),
            ("npm ERR! code ELIFECYCLE", Level::Error),
            ("npm WARN deprecated error-ex@1.0.0: use something else", Level::Warn),
            ("E: Unable to locate package foo", Level::Error),
            ("error[E0432]: unresolved import", Level::Error),
            ("Error: connect ECONNREFUSED 127.0.0.1:5432", Level::Error),
            ("Warning: Undefined variable $x in /app/x.php", Level::Warn),
            ("PHP Fatal error:  Uncaught Exception", Level::Fatal),
            ("2026-12-13 05:06:01.123 UTC [1] LOG:  database system is ready", Level::Info),
            ("2026-12-13 05:06:01 ERROR 1 --- [main] o.s.Boot : failed", Level::Error),
            ("2026-12-13T05:06:01Z\tERROR\tmain.go:12\tboom", Level::Error),
            ("1:M 13 Dec 05:06:01.123 # Warning: no config file", Level::Warn),
            ("1:M 13 Dec 05:06:01.123 * Ready to accept connections", Level::Notice),
        ];
        for (line, want) in cases {
            assert_eq!(lvl(line), Some(want), "{line}");
        }
    }

    #[test]
    fn the_word_error_inside_a_message_is_not_an_error() {
        let plain = [
            "Installing error-ex@1.3.2",
            "Collecting py-error==1.0.0",
            "Downloading error_handler-2.0-py3-none-any.whl (12 kB)",
            "Setting up libssl-dev:amd64 (3.0.11-1) ...",
            "Successfully installed error-handler-1.0 warning-lib-2.0",
            "added 120 packages, and audited 121 packages in 3s",
            "Processing error-page template",
            "ErrorBoundary rendered fallback",
            "0 errors, 0 warnings",
            "Server started, error log at /var/log/error.log",
            "the fatal flaw is documented in README",
            "Error handling is configured",
            "Compiling error-chain v0.12.4",
            "debug logging enabled for module error_reporter",
            "Reading package lists...",
        ];
        for line in plain {
            let e = Classifier::new().classify(line, false);
            assert!(
                !matches!(e.level, Some(Level::Error | Level::Fatal | Level::Warn)),
                "falsely escalated: {line} -> {:?} {:?}",
                e.level,
                e.kind
            );
        }
        // and the install lines are recognised as install progress
        assert_eq!(kind("Installing error-ex@1.3.2"), Kind::Install);
        assert_eq!(kind("Setting up libssl-dev:amd64 (3.0.11-1) ..."), Kind::Install);
        assert_eq!(kind("Successfully installed error-handler-1.0"), Kind::Success);
        assert_eq!(kind("added 3 packages in 2s"), Kind::Success);
    }

    #[test]
    fn structured_levels_beat_message_content() {
        assert_eq!(lvl(r#"{"level":"info","msg":"error handler registered"}"#), Some(Level::Info));
        assert_eq!(lvl(r#"level=info msg="no errors found, error rate 0""#), Some(Level::Info));
        assert_eq!(lvl(r#"{"level":"error","msg":"all good"}"#), Some(Level::Error));
        assert_eq!(lvl(r#"{"level":50,"msg":"pino"}"#), Some(Level::Error));
        assert_eq!(lvl(r#"{"severity":"WARNING","message":"m"}"#), Some(Level::Warn));
        assert_eq!(lvl(r#"{"lvl":"DEBUG"}"#), Some(Level::Debug));
        assert_eq!(lvl(r#"time="2026-12-13T05:06:01Z" level=warning msg="disk 91%""#), Some(Level::Warn));
        assert_eq!(lvl(r#"{"msg":"no level here"}"#), None);
        let e = Classifier::new().classify(
            r#"{"level":"info","time":"2026-12-13T05:06:01Z","msg":"hello","user":"bob","n":3}"#,
            false,
        );
        assert_eq!(
            (e.kind, e.message.as_str(), e.time.as_deref()),
            (Kind::Json, "hello", Some("2026-12-13T05:06:01Z"))
        );
        assert_eq!(e.fields, [("user".to_string(), "bob".to_string()), ("n".to_string(), "3".to_string())]);
    }

    #[test]
    fn http_access_logs_are_judged_by_status() {
        assert_eq!(lvl("10.0.0.1 - - [13/Dec/2026:05:06:01 +0700] \"GET /index.html HTTP/1.1\" 200 612 \"-\" \"curl\""), Some(Level::Info));
        assert_eq!(
            lvl("10.0.0.1 - - [13/Dec/2026:05:06:01 +0700] \"GET /error.log HTTP/1.1\" 200 612"),
            Some(Level::Info)
        );
        assert_eq!(
            lvl("10.0.0.1 - - [13/Dec/2026:05:06:01 +0700] \"POST /api HTTP/1.1\" 404 12"),
            Some(Level::Warn)
        );
        assert_eq!(
            lvl("10.0.0.1 - - [13/Dec/2026:05:06:01 +0700] \"POST /api HTTP/1.1\" 502 12"),
            Some(Level::Error)
        );
        assert_eq!(kind("\"GET / HTTP/1.1\" 503 x"), Kind::Access(503));
        assert_eq!(
            lvl("[GIN] 2026/12/13 - 05:06:01 | 500 |  1.2ms | 10.0.0.1 | GET \"/x\""),
            Some(Level::Error)
        );
        assert_eq!(http_status("GET /a HTTP/1.1 and nothing else"), None);
        assert_eq!(http_status("order 404 not about http"), None);
    }

    #[test]
    fn stack_traces_inherit_and_end() {
        let mut c = Classifier::new();
        let lines = [
            "Traceback (most recent call last):",
            "  File \"/app/x.py\", line 3, in <module>",
            "    run()",
            "ValueError: bad input",
            "INFO next request",
        ];
        let e: Vec<Entry> = lines.iter().map(|l| c.classify(l, false)).collect();
        assert_eq!(e[0].level, Some(Level::Error));
        assert!(e[1].continuation && e[1].level == Some(Level::Error));
        assert!(
            e[2].continuation && e[2].level == Some(Level::Error),
            "indented code line belongs to the trace"
        );
        assert_eq!(e[3].level, Some(Level::Error), "exception line");
        assert_eq!(e[4].level, Some(Level::Info));
        assert!(!e[4].continuation);

        let mut c = Classifier::new();
        let e0 = c.classify("2026-12-13 05:06:01 ERROR job failed", false);
        let e1 = c.classify("\tat com.foo.Bar.run(Bar.java:42)", false);
        let e2 = c.classify("Caused by: java.io.IOException: disk", false);
        let e3 = c.classify("    ... 12 more", false);
        assert_eq!(e0.level, Some(Level::Error));
        assert!(e1.continuation && e1.level == Some(Level::Error));
        assert_eq!(e2.level, Some(Level::Error));
        assert!(e3.continuation);
        // a plain, non-indented line after the trace is not part of it
        let e4 = c.classify("done", false);
        assert_eq!(e4.level, None);
        assert!(!e4.continuation);
        // an indented plain line after an INFO line is not a continuation
        let mut c = Classifier::new();
        c.classify("INFO ready", false);
        assert!(!c.classify("   indented text", false).continuation);
    }

    #[test]
    fn go_panic_and_rust_panic() {
        assert_eq!(lvl("panic: runtime error: index out of range [3] with length 3"), Some(Level::Fatal));
        assert_eq!(lvl("thread 'main' panicked at src/main.rs:4:5:"), Some(Level::Fatal));
        assert_eq!(lvl("TypeError: Cannot read properties of undefined"), Some(Level::Error));
        assert_eq!(lvl("java.lang.NullPointerException: x"), Some(Level::Error));
        assert_eq!(lvl("NoSuchThing is mentioned here"), None);
    }

    #[test]
    fn exits_lifecycle_and_suspects() {
        assert_eq!(lvl("worker exited with code 137"), Some(Level::Error));
        assert_eq!(lvl("worker exited with code 0"), Some(Level::Info));
        assert_eq!(kind("worker exited with code 1"), Kind::Exit);
        assert_eq!(lvl("Out of memory: Killed process 123 (java)"), Some(Level::Fatal));
        assert_eq!(kind("Listening on 0.0.0.0:8080"), Kind::Start);
        assert_eq!(kind("Shutting down gracefully"), Kind::Stop);
        assert_eq!(kind("dial tcp 10.0.0.5:5432: connect: connection refused"), Kind::Suspect);
        assert_eq!(lvl("dial tcp 10.0.0.5:5432: connect: connection refused"), Some(Level::Warn));
        // mentioning the words without the failure shape is not a suspect
        assert_eq!(kind("connection refused handling is covered by retries"), Kind::Plain);
        assert_eq!(kind("permission denied page template loaded"), Kind::Plain);
    }

    #[test]
    fn compose_prefix_and_ansi_and_carriage_returns() {
        let mut c = Classifier::new();
        let e = c.classify("web-1  | \u{1b}[31m2026-12-13 05:06:01 ERROR\u{1b}[0m boom", true);
        assert_eq!(e.container.as_deref(), Some("web-1"));
        assert_eq!(e.level, Some(Level::Error));
        assert_eq!(e.message, "boom");
        assert_eq!(e.time.as_deref(), Some("2026-12-13 05:06:01"));
        let e = c.classify("db  | progress 10%\rprogress 100%", true);
        assert_eq!(e.message, "progress 100%");
        // not a prefix
        assert_eq!(c.classify("a | b", false).container, None);
        // state is per container
        let mut c = Classifier::new();
        c.classify("a-1  | ERROR failed", true);
        assert!(!c.classify("b-1  |   indented", true).continuation);
        assert!(c.classify("a-1  |   indented", true).continuation);
    }

    #[test]
    fn timestamps_are_recognised() {
        for (s, want) in [
            ("2026-12-13T05:06:01.123456Z rest", "2026-12-13T05:06:01.123456Z"),
            ("2026-12-13 05:06:01,123 rest", "2026-12-13 05:06:01,123"),
            ("2026/12/13 05:06:01 rest", "2026/12/13 05:06:01"),
            ("2026-12-13T05:06:01+07:00 rest", "2026-12-13T05:06:01+07:00"),
            ("[2026-12-13 05:06:01] rest", "2026-12-13 05:06:01"),
            ("05:06:01.123 rest", "05:06:01.123"),
            ("Dec 13 05:06:01 rest", "Dec 13 05:06:01"),
        ] {
            let (t, rest) = split_timestamp(s);
            assert_eq!(t, Some(want), "{s}");
            assert_eq!(rest, "rest", "{s}");
        }
        assert_eq!(split_timestamp("no timestamp here").0, None);
        assert_eq!(split_timestamp("12:34 not a clock").0, None);
    }

    #[test]
    fn printer_filters_and_summarises() {
        let mut p = Printer::new(LogFilter { min_level: Some(Level::Warn), grep: None });
        let lines = [
            "a-1  | INFO ok",
            "a-1  | WARN careful",
            "a-1  | ERROR failed",
            "a-1  |   at x.y(Z.java:1)",
            "a-1  | plain text",
            "a-1  | INFO fine",
            "a-1  |   indented after info",
        ];
        let shown: Vec<bool> = lines.iter().map(|l| p.process(l, true).is_some()).collect();
        assert_eq!(shown, [false, true, true, true, false, false, false]);
        assert_eq!(p.counts(Level::Error), 1);
        let s = p.summary().unwrap();
        assert!(s.contains("ERR") && s.contains("WRN") && s.contains("7 lines"), "{s}");

        let mut p = Printer::new(LogFilter { min_level: None, grep: Some(Grep::new("fail")) });
        assert!(p.process("ERROR failed here", false).is_some());
        assert!(p.process("\tat a.b(C.java:1)", false).is_some(), "continuation follows its header");
        assert!(p.process("INFO nothing", false).is_none());
        // invalid regex falls back to a substring
        let mut p = Printer::new(LogFilter { min_level: None, grep: Some(Grep::new("a[")) });
        assert!(p.process("x a[ y", false).is_some());
    }

    #[test]
    fn rendering_is_markup_safe_and_colored_by_level() {
        let mut c = Classifier::new();
        let e = c.classify(
            "web-1  | 2026-12-13 05:06:01 ERROR [boom] call [bold]x[/] failed url=http://a.b/c 12ms",
            true,
        );
        let md = render(&e, 8);
        let plain = crate::ui::plain(&md);
        assert!(plain.contains("web-1"), "{plain}");
        assert!(plain.contains("ERR"), "{plain}");
        assert!(plain.contains("[bold]x[/]"), "user text must survive literally: {plain}");
        assert!(plain.contains("http://a.b/c") && plain.contains("12ms"), "{plain}");
        assert!(md.contains('❌'));
        let w = c.classify("WARN slow", false);
        assert!(render(&w, 0).contains('⚠'));
        let a = c.classify("\"GET / HTTP/1.1\" 503 1", false);
        assert!(render(&a, 0).contains("503") && render(&a, 0).contains('🌐'));
        assert_eq!(render(&c.classify("", false), 0), "");
    }

    #[test]
    fn fast_enough_for_big_logs() {
        let mut p = Printer::new(LogFilter::default());
        let t = std::time::Instant::now();
        for i in 0..50_000 {
            let line = format!(
                "web-1  | 2026-12-13 05:06:01 INFO request {i} took 12ms from 10.0.0.{} url=http://x/y",
                i % 255
            );
            assert!(p.process(&line, true).is_some());
        }
        assert!(t.elapsed() < std::time::Duration::from_secs(8), "{:?}", t.elapsed());
    }
}

#[cfg(test)]
mod preview {
    use super::*;

    /// Run with `--nocapture` to eyeball the rendering.
    #[test]
    fn preview_plain_rendering() {
        let lines = [
            "web-1  | 2026-12-13 05:06:01 INFO starting server on 0.0.0.0:8080",
            "web-1  | Installing error-ex@1.3.2",
            "web-1  | 10.0.0.1 - - [13/Dec/2026:05:06:01 +0700] \"GET /error.log HTTP/1.1\" 200 12",
            "web-1  | 10.0.0.1 - - [13/Dec/2026:05:06:02 +0700] \"POST /api HTTP/1.1\" 502 12",
            "db-1   | 2026-12-13 05:06:02 ERROR connection lost url=http://db:5432 after 12ms",
            "db-1   |   at pool.connect(pool.js:12)",
            "web-1  | {\"level\":\"warn\",\"time\":\"2026-12-13T05:06:03Z\",\"msg\":\"slow query\",\"ms\":812}",
            "web-1  | dial tcp 10.0.0.5:5432: connect: connection refused",
            "web-1  | worker exited with code 137",
            "web-1  | plain text line",
        ];
        let mut p = Printer::new(LogFilter::default());
        let mut shown = 0;
        for l in lines {
            if let Some((_, md)) = p.process(l, true) {
                println!("{}", crate::ui::plain(&md));
                shown += 1;
            }
        }
        assert_eq!(shown, lines.len());
        println!("{}", crate::ui::plain(&p.summary().unwrap()));
    }
}
