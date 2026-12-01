//! Terminal output layer.
//!
//! The original tool printed with `rich` markup such as `[bold #FFFF00]text[/]`.
//! This module implements the same mini markup language on top of plain ANSI
//! escape sequences so every color, style and emoji of the Python version is
//! reproduced exactly, with graceful degradation:
//!
//! * truecolor (`COLORTERM=truecolor`) -> 24-bit colors,
//! * `TERM=*256color*` -> xterm-256 palette,
//! * otherwise -> the 16 standard colors,
//! * pipes, `NO_COLOR`, `TERM=dumb`, `--color never` -> plain text.
//!
//! # Markup
//!
//! `[bold #FFFF00]text[/]`, `[white on #0000FF]x[/]`, `[dim green]x[/]`.
//! Tokens: `bold dim italic underline`, named colors (`red`, `bright_blue`, ...),
//! `#rrggbb`/`#rgb`, and `on <color>` for the background. `[/]` closes the most
//! recent tag. Bracketed text that is not a valid style (e.g. `[1]`) is left
//! untouched; use [`esc`] for untrusted text.

pub mod highlight;
pub mod prompt;

use std::fmt::Write as _;
use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicU8, Ordering};

/// User preference for colored output (`--color`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorChoice {
    /// Color when stdout is a terminal.
    #[default]
    Auto,
    /// Always emit escape sequences.
    Always,
    /// Never emit escape sequences.
    Never,
}

/// Capability level of the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorSystem {
    /// No colors at all.
    None,
    /// 16 ANSI colors.
    Standard,
    /// xterm 256-color palette.
    EightBit,
    /// 24-bit colors.
    TrueColor,
}

impl ColorSystem {
    fn to_u8(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Standard => 1,
            Self::EightBit => 2,
            Self::TrueColor => 3,
        }
    }
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::None),
            1 => Some(Self::Standard),
            2 => Some(Self::EightBit),
            3 => Some(Self::TrueColor),
            _ => None,
        }
    }
}

const UNSET: u8 = 255;
static SYSTEM: AtomicU8 = AtomicU8::new(UNSET);

/// Environment inputs for color detection (injectable for tests).
#[derive(Debug, Default, Clone)]
pub struct DetectEnv {
    /// `NO_COLOR` is set.
    pub no_color: bool,
    /// `FORCE_COLOR` is set.
    pub force_color: bool,
    /// `TERM`.
    pub term: Option<String>,
    /// `COLORTERM`.
    pub colorterm: Option<String>,
    /// `WT_SESSION` (Windows Terminal) is set.
    pub windows_terminal: bool,
    /// stdout is a terminal.
    pub is_tty: bool,
}

impl DetectEnv {
    /// Capture the real environment.
    pub fn capture() -> Self {
        Self {
            no_color: std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()),
            force_color: std::env::var_os("FORCE_COLOR").is_some_and(|v| !v.is_empty() && v != "0"),
            term: std::env::var("TERM").ok(),
            colorterm: std::env::var("COLORTERM").ok(),
            windows_terminal: std::env::var_os("WT_SESSION").is_some(),
            is_tty: io::stdout().is_terminal(),
        }
    }
}

/// Decide the color system for `choice` in `env`.
pub fn detect(choice: ColorChoice, env: &DetectEnv) -> ColorSystem {
    match choice {
        ColorChoice::Never => return ColorSystem::None,
        ColorChoice::Auto => {
            if env.no_color {
                return ColorSystem::None;
            }
            if !env.is_tty && !env.force_color {
                return ColorSystem::None;
            }
            if env.term.as_deref() == Some("dumb") {
                return ColorSystem::None;
            }
        }
        ColorChoice::Always => {}
    }
    let ct = env.colorterm.as_deref().unwrap_or("").to_ascii_lowercase();
    if ct.contains("truecolor") || ct.contains("24bit") || env.windows_terminal {
        return ColorSystem::TrueColor;
    }
    if cfg!(windows) {
        return ColorSystem::TrueColor;
    }
    match env.term.as_deref() {
        Some(t) if t.contains("256color") => ColorSystem::EightBit,
        Some(t) if t.contains("direct") => ColorSystem::TrueColor,
        _ => ColorSystem::Standard,
    }
}

/// Terminal width in columns (`COLUMNS`, then `stty size` / `mode con`, default 80; cached).
pub fn terminal_cols() -> usize {
    static COLS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *COLS.get_or_init(|| {
        if let Some(n) =
            std::env::var("COLUMNS").ok().and_then(|v| v.trim().parse::<usize>().ok()).filter(|n| *n >= 20)
        {
            return n;
        }
        let out = if cfg!(windows) {
            std::process::Command::new("cmd").args(["/c", "mode", "con"]).output().ok()
        } else {
            std::process::Command::new("stty").arg("size").stdin(std::process::Stdio::inherit()).output().ok()
        };
        let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        let parsed = if cfg!(windows) {
            text.lines()
                .find(|l| l.contains("Columns") || l.contains("Kolom"))
                .and_then(|l| l.rsplit(':').next())
                .and_then(|v| v.trim().parse::<usize>().ok())
        } else {
            text.split_whitespace().nth(1).and_then(|v| v.parse::<usize>().ok())
        };
        parsed.filter(|n| *n >= 20).unwrap_or(80)
    })
}

/// Initialise global color handling. Call once at start-up.
pub fn init(choice: ColorChoice) {
    let sys = detect(choice, &DetectEnv::capture());
    SYSTEM.store(sys.to_u8(), Ordering::Relaxed);
    if sys != ColorSystem::None {
        enable_windows_vt();
    }
}

/// Force a color system (used by tests and `--color`).
pub fn set_color_system(sys: ColorSystem) {
    SYSTEM.store(sys.to_u8(), Ordering::Relaxed);
}

/// Current color system (auto-detected on first use).
pub fn color_system() -> ColorSystem {
    if let Some(s) = ColorSystem::from_u8(SYSTEM.load(Ordering::Relaxed)) {
        return s;
    }
    let s = detect(ColorChoice::Auto, &DetectEnv::capture());
    SYSTEM.store(s.to_u8(), Ordering::Relaxed);
    s
}

/// Legacy Windows consoles need virtual-terminal processing switched on. Spawning
/// `cmd /c` is the well known dependency-free way to toggle it.
fn enable_windows_vt() {
    #[cfg(windows)]
    {
        if std::env::var_os("WT_SESSION").is_none() {
            let _ = std::process::Command::new("cmd")
                .args(["/C", ""])
                .stdout(std::process::Stdio::null())
                .status();
        }
    }
}

// ---------------------------------------------------------------------------
// Styles
// ---------------------------------------------------------------------------

/// A foreground/background color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    /// One of the 16 ANSI colors (0-15).
    Ansi(u8),
    /// 24-bit color.
    Rgb(u8, u8, u8),
}

impl Color {
    /// Parse `#rrggbb`, `#rgb` or a color name.
    pub fn parse(s: &str) -> Option<Self> {
        if let Some(hex) = s.strip_prefix('#') {
            let v = |i: usize, n: usize| u8::from_str_radix(hex.get(i..i + n)?, 16).ok();
            return match hex.len() {
                6 => Some(Self::Rgb(v(0, 2)?, v(2, 2)?, v(4, 2)?)),
                3 => {
                    let d = |i: usize| v(i, 1).map(|x| x * 17);
                    Some(Self::Rgb(d(0)?, d(1)?, d(2)?))
                }
                _ => None,
            };
        }
        let (bright, name) = match s.strip_prefix("bright_") {
            Some(rest) => (8u8, rest),
            None => (0u8, s),
        };
        let idx = match name {
            "black" => 0,
            "red" => 1,
            "green" => 2,
            "yellow" => 3,
            "blue" => 4,
            "magenta" => 5,
            "cyan" => 6,
            "white" => 7,
            "grey" | "gray" if bright == 0 => return Some(Self::Ansi(8)),
            _ => return None,
        };
        Some(Self::Ansi(idx + bright))
    }

    fn fg_code(self, sys: ColorSystem) -> String {
        self.code(sys, false)
    }

    fn bg_code(self, sys: ColorSystem) -> String {
        self.code(sys, true)
    }

    fn code(self, sys: ColorSystem, bg: bool) -> String {
        let base = if bg { 40 } else { 30 };
        match (self, sys) {
            (_, ColorSystem::None) => String::new(),
            (Self::Ansi(n), _) => {
                if n < 8 {
                    format!("{}", base + u32::from(n))
                } else {
                    format!("{}", base + 60 + u32::from(n - 8))
                }
            }
            (Self::Rgb(r, g, b), ColorSystem::TrueColor) => {
                format!("{};2;{r};{g};{b}", base + 8)
            }
            (Self::Rgb(r, g, b), ColorSystem::EightBit) => {
                format!("{};5;{}", base + 8, rgb_to_256(r, g, b))
            }
            (Self::Rgb(r, g, b), ColorSystem::Standard) => {
                let n = rgb_to_16(r, g, b);
                if n < 8 {
                    format!("{}", base + u32::from(n))
                } else {
                    format!("{}", base + 60 + u32::from(n - 8))
                }
            }
        }
    }
}

fn rgb_to_256(r: u8, g: u8, b: u8) -> u8 {
    if r == g && g == b {
        return if r < 8 {
            16
        } else if r > 248 {
            231
        } else {
            232 + ((u16::from(r) - 8) * 24 / 247) as u8
        };
    }
    let c = |x: u8| (u16::from(x) * 5 / 255) as u8;
    16 + 36 * c(r) + 6 * c(g) + c(b)
}

fn rgb_to_16(r: u8, g: u8, b: u8) -> u8 {
    let idx = u8::from(r > 127) | (u8::from(g > 127) << 1) | (u8::from(b > 127) << 2);
    let max = r.max(g).max(b);
    if max == 0 {
        0
    } else if idx == 0 {
        8
    } else if max >= 200 {
        idx + 8
    } else {
        idx
    }
}

/// A text style (colors plus attributes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    /// Foreground color.
    pub fg: Option<Color>,
    /// Background color.
    pub bg: Option<Color>,
    /// Bold.
    pub bold: bool,
    /// Dim / faint.
    pub dim: bool,
    /// Italic.
    pub italic: bool,
    /// Underline.
    pub underline: bool,
}

impl Style {
    /// Parse a markup tag body such as `bold #FFFF00` or `white on red`.
    pub fn parse(spec: &str) -> Option<Self> {
        let mut style = Self::default();
        let mut tokens = spec.split_whitespace().peekable();
        let mut any = false;
        while let Some(tok) = tokens.next() {
            any = true;
            match tok {
                "bold" => style.bold = true,
                "dim" => style.dim = true,
                "italic" => style.italic = true,
                "underline" => style.underline = true,
                "on" => style.bg = Some(Color::parse(tokens.next()?)?),
                other => style.fg = Some(Color::parse(other)?),
            }
        }
        any.then_some(style)
    }

    /// Foreground-only style from RGB.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self {
            fg: Some(Color::Rgb(r, g, b)),
            bg: None,
            bold: false,
            dim: false,
            italic: false,
            underline: false,
        }
    }

    /// Same style, bold.
    pub const fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    /// Same style, italic.
    pub const fn italic(mut self) -> Self {
        self.italic = true;
        self
    }

    /// Same style with a background color.
    pub const fn on(mut self, r: u8, g: u8, b: u8) -> Self {
        self.bg = Some(Color::Rgb(r, g, b));
        self
    }

    /// Combine `other` on top of `self` (colors override, attributes accumulate).
    pub fn merge(self, other: Self) -> Self {
        Self {
            fg: other.fg.or(self.fg),
            bg: other.bg.or(self.bg),
            bold: self.bold || other.bold,
            dim: self.dim || other.dim,
            italic: self.italic || other.italic,
            underline: self.underline || other.underline,
        }
    }

    /// SGR escape sequence for this style (empty when the style is empty or colors are off).
    pub fn sgr(&self, sys: ColorSystem) -> String {
        if sys == ColorSystem::None {
            return String::new();
        }
        let mut codes: Vec<String> = Vec::new();
        if self.bold {
            codes.push("1".into());
        }
        if self.dim {
            codes.push("2".into());
        }
        if self.italic {
            codes.push("3".into());
        }
        if self.underline {
            codes.push("4".into());
        }
        if let Some(c) = self.fg {
            codes.push(c.fg_code(sys));
        }
        if let Some(c) = self.bg {
            codes.push(c.bg_code(sys));
        }
        if codes.is_empty() {
            String::new()
        } else {
            format!("\u{1b}[{}m", codes.join(";"))
        }
    }

    /// Wrap `text` in this style.
    pub fn paint(&self, text: &str, sys: ColorSystem) -> String {
        let sgr = self.sgr(sys);
        if sgr.is_empty() {
            text.to_string()
        } else {
            format!("{sgr}{text}\u{1b}[0m")
        }
    }
}

// ---------------------------------------------------------------------------
// Markup
// ---------------------------------------------------------------------------

/// Escape `[` so untrusted text is never interpreted as markup.
pub fn esc(text: &str) -> String {
    text.replace('[', "\\[")
}

/// Render markup using the active color system.
pub fn render(markup: &str) -> String {
    render_with(markup, color_system())
}

/// Render markup to plain text (no escape sequences).
pub fn plain(markup: &str) -> String {
    render_with(markup, ColorSystem::None)
}

/// Visible width (in chars) of a markup string.
pub fn width(markup: &str) -> usize {
    plain(markup).chars().count()
}

/// Render markup for an explicit color system.
pub fn render_with(markup: &str, sys: ColorSystem) -> String {
    let mut out = String::with_capacity(markup.len() + 16);
    let mut stack: Vec<Style> = Vec::new();
    let mut dirty = false; // style changed since last text was emitted
    let mut active = false; // an SGR sequence is currently in effect
    let chars: Vec<char> = markup.chars().collect();
    let mut i = 0;

    let flush = |out: &mut String, stack: &[Style], dirty: &mut bool, active: &mut bool| {
        if !*dirty {
            return;
        }
        *dirty = false;
        if sys == ColorSystem::None {
            return;
        }
        let merged = stack.iter().fold(Style::default(), |a, s| a.merge(*s));
        let sgr = merged.sgr(sys);
        if *active {
            out.push_str("\u{1b}[0m");
            *active = false;
        }
        if !sgr.is_empty() {
            out.push_str(&sgr);
            *active = true;
        }
    };

    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && chars.get(i + 1) == Some(&'[') {
            flush(&mut out, &stack, &mut dirty, &mut active);
            out.push('[');
            i += 2;
            continue;
        }
        if c == '[' {
            // find the closing bracket without crossing another '['
            let mut j = i + 1;
            while j < chars.len() && chars[j] != ']' && chars[j] != '[' {
                j += 1;
            }
            if j < chars.len() && chars[j] == ']' {
                let tag: String = chars[i + 1..j].iter().collect();
                if tag.starts_with('/') {
                    if stack.pop().is_some() {
                        dirty = true;
                        i = j + 1;
                        continue;
                    }
                } else if let Some(style) = Style::parse(&tag) {
                    stack.push(style);
                    dirty = true;
                    i = j + 1;
                    continue;
                }
            }
        }
        flush(&mut out, &stack, &mut dirty, &mut active);
        out.push(c);
        i += 1;
    }
    if active {
        out.push_str("\u{1b}[0m");
    }
    out
}

/// Print markup + newline to stdout, ignoring broken pipes.
pub fn println_markup(markup: &str) {
    let out = render(markup);
    let mut lock = io::stdout().lock();
    let _ = writeln!(lock, "{out}");
}

/// Print an already rendered string (escape sequences included) + newline to stdout.
pub fn println_markup_raw(rendered: &str) {
    let mut lock = io::stdout().lock();
    let _ = writeln!(lock, "{rendered}");
}

/// Print markup (no newline) to stdout and flush.
pub fn print_markup(markup: &str) {
    let out = render(markup);
    let mut lock = io::stdout().lock();
    let _ = write!(lock, "{out}");
    let _ = lock.flush();
}

/// Print markup + newline to stderr, ignoring broken pipes.
pub fn eprintln_markup(markup: &str) {
    let sys = if io::stderr().is_terminal() { color_system() } else { ColorSystem::None };
    let out = render_with(markup, sys);
    let _ = writeln!(io::stderr().lock(), "{out}");
}

/// `say!("🔍 [bold #FFFF00]{}[/]", x)` - markup `println!`.
#[macro_export]
macro_rules! say {
    () => { $crate::ui::println_markup("") };
    ($($arg:tt)*) => { $crate::ui::println_markup(&format!($($arg)*)) };
}

/// `esay!(...)` - markup `eprintln!`.
#[macro_export]
macro_rules! esay {
    ($($arg:tt)*) => { $crate::ui::eprintln_markup(&format!($($arg)*)) };
}

/// Left-aligned table without borders; cells are markup strings.
pub fn table(rows: &[Vec<String>]) -> Vec<String> {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut widths = vec![0usize; cols];
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(width(cell));
        }
    }
    rows.iter()
        .map(|row| {
            let mut line = String::new();
            for (i, cell) in row.iter().enumerate() {
                line.push_str(cell);
                if i + 1 < row.len() {
                    let pad = widths[i] - width(cell) + 1;
                    let _ = write!(line, "{}", " ".repeat(pad));
                }
            }
            line
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TC: ColorSystem = ColorSystem::TrueColor;

    #[test]
    fn plain_text_passes_through() {
        assert_eq!(render_with("hello", TC), "hello");
        assert_eq!(plain("[bold]x[/] y"), "x y");
    }

    #[test]
    fn truecolor_bold_hex() {
        assert_eq!(render_with("[bold #FFFF00]hi[/]", TC), "\u{1b}[1;38;2;255;255;0mhi\u{1b}[0m");
    }

    #[test]
    fn background_and_foreground() {
        assert_eq!(render_with("[white on #0000FF]8080[/]", TC), "\u{1b}[37;48;2;0;0;255m8080\u{1b}[0m");
    }

    #[test]
    fn nested_tags_merge_and_restore() {
        let s = render_with("[bold]a[#00FFFF]b[/]c[/]", TC);
        assert_eq!(s, "\u{1b}[1ma\u{1b}[0m\u{1b}[1;38;2;0;255;255mb\u{1b}[0m\u{1b}[1mc\u{1b}[0m");
    }

    #[test]
    fn unknown_brackets_are_literal() {
        assert_eq!(plain("[1] and [not a style] [x"), "[1] and [not a style] [x");
        assert_eq!(plain("ports: \\[\"8080:80\"]"), "ports: [\"8080:80\"]");
    }

    #[test]
    fn esc_neutralises_markup() {
        let evil = "[bold red]boom[/]";
        assert_eq!(plain(&esc(evil)), evil);
        assert_eq!(plain(&format!("x {} y", esc("C:\\[a]"))), "x C:\\[a] y");
    }

    #[test]
    fn standard_and_256_degradation() {
        assert_eq!(render_with("[#FFFF00]x[/]", ColorSystem::Standard), "\u{1b}[93mx\u{1b}[0m");
        assert_eq!(render_with("[#00AAFF]x[/]", ColorSystem::EightBit), "\u{1b}[38;5;39mx\u{1b}[0m");
        assert_eq!(render_with("[red]x[/]", ColorSystem::Standard), "\u{1b}[31mx\u{1b}[0m");
        assert_eq!(render_with("[bold #FFFF00]x[/]", ColorSystem::None), "x");
    }

    #[test]
    fn style_parse_validity() {
        assert!(Style::parse("bold underline").is_some());
        assert!(Style::parse("black on #FFFF00").is_some());
        assert!(Style::parse("on").is_none());
        assert!(Style::parse("#12345").is_none());
        assert!(Style::parse("").is_none());
        assert!(Style::parse("notacolor").is_none());
        assert_eq!(Color::parse("#fa0"), Some(Color::Rgb(255, 170, 0)));
    }

    #[test]
    fn detection_rules() {
        let mut env = DetectEnv { is_tty: true, term: Some("xterm-256color".into()), ..DetectEnv::default() };
        assert_eq!(detect(ColorChoice::Auto, &env), ColorSystem::EightBit);
        env.colorterm = Some("truecolor".into());
        assert_eq!(detect(ColorChoice::Auto, &env), ColorSystem::TrueColor);
        env.no_color = true;
        assert_eq!(detect(ColorChoice::Auto, &env), ColorSystem::None);
        assert_eq!(detect(ColorChoice::Always, &env), ColorSystem::TrueColor);
        env.no_color = false;
        env.is_tty = false;
        assert_eq!(detect(ColorChoice::Auto, &env), ColorSystem::None);
        env.force_color = true;
        assert_ne!(detect(ColorChoice::Auto, &env), ColorSystem::None);
        assert_eq!(detect(ColorChoice::Never, &env), ColorSystem::None);
    }

    #[test]
    fn table_aligns_by_visible_width() {
        let rows = vec![
            vec!["[bold]web[/]".to_string(), "hostname:".to_string(), "a".to_string()],
            vec!["database".to_string(), "hostname:".to_string(), "b".to_string()],
        ];
        let lines: Vec<String> = table(&rows).iter().map(|l| plain(l)).collect();
        assert_eq!(lines[0], "web      hostname: a");
        assert_eq!(lines[1], "database hostname: b");
    }
}
