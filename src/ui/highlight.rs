//! Lightweight syntax highlighting for the file viewers (`-d`, `-r`, `-en`, `-rf`).
//!
//! The Python tool used `rich.syntax.Syntax` with the Pygments `fruity` theme. This
//! module provides a dependency-free approximation: a per-line tokenizer for YAML,
//! Dockerfile, shell, INI, JSON, Python, JavaScript/TypeScript and Markdown plus
//! three themes (`fruity` - the default - `monokai` and `plain`).

use std::path::Path;

use super::{ColorSystem, Style};

/// Supported languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    /// YAML (compose files).
    Yaml,
    /// Dockerfile.
    Dockerfile,
    /// Shell scripts and `.env` files.
    Bash,
    /// INI / conf files.
    Ini,
    /// JSON.
    Json,
    /// Python.
    Python,
    /// JavaScript.
    JavaScript,
    /// TypeScript.
    TypeScript,
    /// Markdown.
    Markdown,
    /// No highlighting.
    Plain,
}

impl Lang {
    /// Look up a language by its Pygments/rich style name.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() {
            "yaml" | "yml" => Self::Yaml,
            "dockerfile" | "docker" => Self::Dockerfile,
            "bash" | "sh" | "shell" | "zsh" => Self::Bash,
            "ini" | "conf" | "cfg" => Self::Ini,
            "json" => Self::Json,
            "python" | "py" => Self::Python,
            "javascript" | "js" => Self::JavaScript,
            "typescript" | "ts" => Self::TypeScript,
            "markdown" | "md" => Self::Markdown,
            "text" | "txt" | "plain" => Self::Plain,
            _ => return None,
        })
    }

    /// Guess from a file name (same table as the original `read_file`).
    pub fn from_path(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
        if name == ".env" || name.ends_with(".env") {
            return Some(Self::Bash);
        }
        if name.contains("dockerfile") {
            return Some(Self::Dockerfile);
        }
        let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
        Some(match ext.as_str() {
            "sh" => Self::Bash,
            "py" => Self::Python,
            "yml" | "yaml" => Self::Yaml,
            "conf" | "ini" => Self::Ini,
            "json" => Self::Json,
            "js" => Self::JavaScript,
            "ts" => Self::TypeScript,
            "txt" => Self::Plain,
            "md" => Self::Markdown,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tok {
    Plain,
    Comment,
    Keyword,
    Str,
    Number,
    Key,
    Builtin,
    Var,
}

/// A color theme.
#[derive(Debug, Clone)]
pub struct Theme {
    /// Theme name.
    pub name: &'static str,
    bg: Option<(u8, u8, u8)>,
    plain: Style,
    comment: Style,
    keyword: Style,
    string: Style,
    number: Style,
    key: Style,
    builtin: Style,
    var: Style,
    lineno: Style,
}

/// Names accepted by `--theme`.
pub const THEME_NAMES: [&str; 3] = ["fruity", "monokai", "plain"];

impl Theme {
    /// Resolve a theme by name; unknown names fall back to `fruity`.
    pub fn get(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "monokai" => Self::monokai(),
            "plain" | "none" | "text" => Self::plain_theme(),
            _ => Self::fruity(),
        }
    }

    fn with_bg(bg: Option<(u8, u8, u8)>, s: Style) -> Style {
        match bg {
            Some((r, g, b)) => s.on(r, g, b),
            None => s,
        }
    }

    fn fruity() -> Self {
        let bg = Some((0x11, 0x11, 0x11));
        let w = |s: Style| Self::with_bg(bg, s);
        Self {
            name: "fruity",
            bg,
            plain: w(Style::rgb(0xff, 0xff, 0xff)),
            comment: w(Style::rgb(0x00, 0x88, 0x00).bold().italic()),
            keyword: w(Style::rgb(0xfb, 0x66, 0x0a).bold()),
            string: w(Style::rgb(0x00, 0x86, 0xd2)),
            number: w(Style::rgb(0x00, 0x86, 0xf7).bold()),
            key: w(Style::rgb(0xfb, 0x66, 0x0a).bold()),
            builtin: w(Style::rgb(0xff, 0x00, 0x86).bold()),
            var: w(Style::rgb(0xfb, 0x66, 0x0a)),
            lineno: w(Style::rgb(0x6c, 0x6c, 0x6c)),
        }
    }

    fn monokai() -> Self {
        let bg = Some((0x27, 0x28, 0x22));
        let w = |s: Style| Self::with_bg(bg, s);
        Self {
            name: "monokai",
            bg,
            plain: w(Style::rgb(0xf8, 0xf8, 0xf2)),
            comment: w(Style::rgb(0x75, 0x71, 0x5e)),
            keyword: w(Style::rgb(0xf9, 0x26, 0x72)),
            string: w(Style::rgb(0xe6, 0xdb, 0x74)),
            number: w(Style::rgb(0xae, 0x81, 0xff)),
            key: w(Style::rgb(0xa6, 0xe2, 0x2e)),
            builtin: w(Style::rgb(0x66, 0xd9, 0xef)),
            var: w(Style::rgb(0xfd, 0x97, 0x1f)),
            lineno: w(Style::rgb(0x75, 0x71, 0x5e)),
        }
    }

    fn plain_theme() -> Self {
        let s = Style::default();
        Self {
            name: "plain",
            bg: None,
            plain: s,
            comment: s,
            keyword: s,
            string: s,
            number: s,
            key: s,
            builtin: s,
            var: s,
            lineno: Style { dim: true, ..s },
        }
    }

    fn style(&self, t: Tok) -> Style {
        match t {
            Tok::Plain => self.plain,
            Tok::Comment => self.comment,
            Tok::Keyword => self.keyword,
            Tok::Str => self.string,
            Tok::Number => self.number,
            Tok::Key => self.key,
            Tok::Builtin => self.builtin,
            Tok::Var => self.var,
        }
    }
}

/// Rendering options.
#[derive(Debug, Clone)]
pub struct Options<'a> {
    /// Language to tokenize.
    pub lang: Lang,
    /// Theme name (see [`THEME_NAMES`]).
    pub theme: &'a str,
    /// Show line numbers.
    pub line_numbers: bool,
}

// ---------------------------------------------------------------------------
// Tokenizer
// ---------------------------------------------------------------------------

const DOCKER_INSTRUCTIONS: &[&str] = &[
    "FROM",
    "RUN",
    "CMD",
    "LABEL",
    "MAINTAINER",
    "EXPOSE",
    "ENV",
    "ADD",
    "COPY",
    "ENTRYPOINT",
    "VOLUME",
    "USER",
    "WORKDIR",
    "ARG",
    "ONBUILD",
    "STOPSIGNAL",
    "HEALTHCHECK",
    "SHELL",
];
const BASH_KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac", "function",
    "in", "return", "exit", "export", "local", "readonly", "set", "unset", "source", "select", "time",
];
const BASH_BUILTINS: &[&str] = &[
    "echo", "cd", "ls", "cat", "grep", "sed", "awk", "exec", "test", "printf", "read", "shift", "trap",
    "eval", "mkdir", "rm", "cp", "mv", "chmod", "chown", "sleep", "kill", "wait", "true", "false",
];
const PY_KEYWORDS: &[&str] = &[
    "def", "class", "import", "from", "as", "if", "elif", "else", "for", "while", "return", "yield", "try",
    "except", "finally", "raise", "with", "lambda", "pass", "break", "continue", "in", "is", "not", "and",
    "or", "None", "True", "False", "async", "await",
];
const PY_BUILTINS: &[&str] = &["print", "len", "range", "str", "int", "dict", "list", "set", "open", "self"];
const JS_KEYWORDS: &[&str] = &[
    "function",
    "const",
    "let",
    "var",
    "if",
    "else",
    "for",
    "while",
    "return",
    "class",
    "import",
    "export",
    "from",
    "new",
    "this",
    "async",
    "await",
    "try",
    "catch",
    "throw",
    "switch",
    "case",
    "break",
    "default",
    "true",
    "false",
    "null",
    "undefined",
    "interface",
    "type",
    "extends",
    "implements",
];
const LITERALS: &[&str] = &["true", "false", "null", "yes", "no", "on", "off", "True", "False", "Null", "~"];

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn push(out: &mut Vec<(Tok, String)>, tok: Tok, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some((last, s)) = out.last_mut() {
        if *last == tok {
            s.push_str(text);
            return;
        }
    }
    out.push((tok, text.to_string()));
}

fn collect(chars: &[char], a: usize, b: usize) -> String {
    chars[a..b].iter().collect()
}

fn yaml_key_end(chars: &[char], start: usize) -> Option<usize> {
    let n = chars.len();
    let mut j = start;
    if j < n && (chars[j] == '"' || chars[j] == '\'') {
        let q = chars[j];
        j += 1;
        while j < n && chars[j] != q {
            j += 1;
        }
        j += 1;
    } else {
        while j < n && !chars[j].is_whitespace() && chars[j] != ':' && chars[j] != '#' {
            j += 1;
        }
    }
    if j == start || j > n {
        return None;
    }
    (j < n && chars[j] == ':' && (j + 1 == n || chars[j + 1].is_whitespace())).then_some(j)
}

fn scan_string(chars: &[char], start: usize) -> usize {
    let q = chars[start];
    let mut j = start + 1;
    while j < chars.len() {
        if chars[j] == '\\' && q == '"' {
            j += 2;
            continue;
        }
        if chars[j] == q {
            return j + 1;
        }
        j += 1;
    }
    chars.len()
}

fn is_comment_start(lang: Lang, chars: &[char], i: usize) -> bool {
    let c = chars[i];
    let after_space = i == 0 || chars[i - 1].is_whitespace();
    match lang {
        Lang::Yaml | Lang::Dockerfile | Lang::Bash => c == '#' && after_space,
        Lang::Ini => (c == '#' || c == ';') && after_space,
        Lang::Python => c == '#',
        Lang::JavaScript | Lang::TypeScript => c == '/' && chars.get(i + 1) == Some(&'/'),
        _ => false,
    }
}

fn classify_word(lang: Lang, word: &str) -> Tok {
    let hit = |set: &[&str]| set.contains(&word);
    match lang {
        Lang::Yaml | Lang::Ini | Lang::Json if hit(LITERALS) => Tok::Keyword,
        Lang::Dockerfile if word == "AS" => Tok::Keyword,
        Lang::Bash if hit(BASH_KEYWORDS) => Tok::Keyword,
        Lang::Bash if hit(BASH_BUILTINS) => Tok::Builtin,
        Lang::Python if hit(PY_KEYWORDS) => Tok::Keyword,
        Lang::Python if hit(PY_BUILTINS) => Tok::Builtin,
        Lang::JavaScript | Lang::TypeScript if hit(JS_KEYWORDS) => Tok::Keyword,
        _ => Tok::Plain,
    }
}

fn tokenize_line(line: &str, lang: Lang) -> Vec<(Tok, String)> {
    let chars: Vec<char> = line.chars().collect();
    let n = chars.len();
    let mut out: Vec<(Tok, String)> = Vec::new();
    let mut i = chars.iter().take_while(|c| c.is_whitespace()).count();
    push(&mut out, Tok::Plain, &collect(&chars, 0, i));

    match lang {
        Lang::Plain => {
            push(&mut out, Tok::Plain, &collect(&chars, i, n));
            return out;
        }
        Lang::Markdown => {
            let tok = if chars.get(i) == Some(&'#') { Tok::Keyword } else { Tok::Plain };
            push(&mut out, tok, &collect(&chars, i, n));
            return out;
        }
        Lang::Yaml => {
            while chars.get(i) == Some(&'-') && chars.get(i + 1).map_or(true, |c| c.is_whitespace()) {
                let mut j = i + 1;
                while j < n && chars[j].is_whitespace() {
                    j += 1;
                }
                push(&mut out, Tok::Plain, &collect(&chars, i, j));
                i = j;
            }
            if let Some(end) = yaml_key_end(&chars, i) {
                push(&mut out, Tok::Key, &collect(&chars, i, end));
                i = end;
            }
        }
        Lang::Dockerfile => {
            let mut j = i;
            while j < n && chars[j].is_alphabetic() {
                j += 1;
            }
            let word = collect(&chars, i, j);
            if DOCKER_INSTRUCTIONS.contains(&word.to_ascii_uppercase().as_str()) {
                push(&mut out, Tok::Keyword, &word);
                i = j;
            }
        }
        Lang::Ini => {
            if chars.get(i) == Some(&'[') {
                push(&mut out, Tok::Builtin, &collect(&chars, i, n));
                return out;
            }
            if let Some(eq) = chars[i..].iter().position(|c| *c == '=' || *c == ':') {
                let key = collect(&chars, i, i + eq);
                if !key.contains('#') && !key.contains(';') && !key.trim().is_empty() {
                    push(&mut out, Tok::Key, &key);
                    i += eq;
                }
            }
        }
        _ => {}
    }

    while i < n {
        let c = chars[i];
        if is_comment_start(lang, &chars, i) {
            push(&mut out, Tok::Comment, &collect(&chars, i, n));
            break;
        }
        if c == '"' || c == '\'' {
            let j = scan_string(&chars, i);
            let mut tok = Tok::Str;
            if lang == Lang::Json {
                let mut k = j;
                while k < n && chars[k].is_whitespace() {
                    k += 1;
                }
                if chars.get(k) == Some(&':') {
                    tok = Tok::Key;
                }
            }
            push(&mut out, tok, &collect(&chars, i, j));
            i = j;
            continue;
        }
        if c.is_ascii_digit() && (i == 0 || !is_word(chars[i - 1])) {
            let mut j = i;
            while j < n && (chars[j].is_ascii_alphanumeric() || chars[j] == '.') {
                j += 1;
            }
            push(&mut out, Tok::Number, &collect(&chars, i, j));
            i = j;
            continue;
        }
        if c == '$' && matches!(lang, Lang::Bash | Lang::Dockerfile | Lang::Yaml | Lang::Ini) && i + 1 < n {
            let next = chars[i + 1];
            if next == '{' {
                let j = chars[i..].iter().position(|x| *x == '}').map_or(n, |p| i + p + 1);
                push(&mut out, Tok::Var, &collect(&chars, i, j));
                i = j;
                continue;
            }
            if next.is_alphabetic() || next == '_' {
                let mut j = i + 1;
                while j < n && is_word(chars[j]) {
                    j += 1;
                }
                push(&mut out, Tok::Var, &collect(&chars, i, j));
                i = j;
                continue;
            }
        }
        if lang == Lang::Yaml && (c == '&' || c == '*') && chars.get(i + 1).is_some_and(|x| is_word(*x)) {
            let mut j = i + 1;
            while j < n && (is_word(chars[j]) || chars[j] == '-') {
                j += 1;
            }
            push(&mut out, Tok::Var, &collect(&chars, i, j));
            i = j;
            continue;
        }
        if lang == Lang::Dockerfile && c == '-' && chars.get(i + 1) == Some(&'-') {
            let mut j = i + 2;
            while j < n && (chars[j].is_alphanumeric() || chars[j] == '-') {
                j += 1;
            }
            push(&mut out, Tok::Builtin, &collect(&chars, i, j));
            i = j;
            continue;
        }
        if is_word(c) {
            let mut j = i;
            while j < n && is_word(chars[j]) {
                j += 1;
            }
            let word = collect(&chars, i, j);
            push(&mut out, classify_word(lang, &word), &word);
            i = j;
            continue;
        }
        push(&mut out, Tok::Plain, &c.to_string());
        i += 1;
    }
    out
}

/// Highlight `code`. Lines are joined with `\n` (no trailing newline).
pub fn render(code: &str, opts: &Options<'_>, sys: ColorSystem) -> String {
    render_cols(code, opts, sys, super::terminal_cols())
}

/// Like [`render`] with an explicit terminal width. Background padding never reaches the
/// last column: a line that exactly fills the terminal makes Windows consoles and many
/// emulators wrap early, which showed up as an extra blank line after every line.
pub fn render_cols(code: &str, opts: &Options<'_>, sys: ColorSystem, cols: usize) -> String {
    let theme = Theme::get(opts.theme);
    let lines: Vec<String> = code.lines().map(|l| l.trim_end_matches('\r').replace('\t', "    ")).collect();
    let digits = lines.len().max(1).to_string().len();
    let gutter = if opts.line_numbers { digits + 3 } else { 0 };
    let budget = cols.saturating_sub(1 + gutter); // keep the last column free
    let max_width = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0).min(budget);
    let colored = sys != ColorSystem::None;
    let mut out: Vec<String> = Vec::with_capacity(lines.len());

    for (idx, line) in lines.iter().enumerate() {
        let mut buf = String::new();
        if opts.line_numbers {
            let label = format!(" {:>digits$}  ", idx + 1);
            if colored {
                buf.push_str(&theme.lineno.paint(&label, sys));
            } else {
                buf.push_str(&label);
            }
        }
        if colored {
            for (tok, text) in tokenize_line(line, opts.lang) {
                buf.push_str(&theme.style(tok).paint(&text, sys));
            }
            if theme.bg.is_some() {
                let pad = max_width.saturating_sub(line.chars().count());
                if pad > 0 {
                    buf.push_str(&theme.plain.paint(&" ".repeat(pad), sys));
                }
            }
        } else {
            buf.push_str(line);
        }
        out.push(buf);
    }
    out.join("\n")
}

/// Highlight and print to stdout using the active color system.
pub fn print(code: &str, opts: &Options<'_>) {
    super::println_markup_raw(&render(code, opts, super::color_system()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(line: &str, lang: Lang) -> Vec<(Tok, String)> {
        tokenize_line(line, lang)
    }

    #[test]
    fn background_padding_never_fills_the_terminal_width() {
        let code = "short\nthis is a considerably longer line of text\nx\n";
        let o = Options { lang: Lang::Plain, theme: "fruity", line_numbers: true };
        for cols in [20usize, 30, 40, 80] {
            let out = render_cols(code, &o, ColorSystem::TrueColor, cols);
            let first = crate::util::strip_ansi(out.lines().next().unwrap());
            assert!(crate::ui::width(&first) < cols, "cols={cols}: {first:?}");
        }
    }

    #[test]
    fn crlf_input_gives_one_line_per_line() {
        let o = Options { lang: Lang::Dockerfile, theme: "plain", line_numbers: false };
        let out = render_cols("FROM a\r\nRUN b\r\n\r\nCMD c\r\n", &o, ColorSystem::None, 80);
        assert_eq!(out, "FROM a\nRUN b\n\nCMD c");
    }

    #[test]
    fn yaml_key_value_and_comment() {
        let t = kinds("  image: nginx:1.25 # web", Lang::Yaml);
        assert!(t.contains(&(Tok::Key, "image".to_string())));
        assert!(t.iter().any(|(k, s)| *k == Tok::Comment && s == "# web"));
    }

    #[test]
    fn yaml_list_ports_are_numbers_not_keys() {
        let t = kinds("    - 8080:80", Lang::Yaml);
        assert!(t.iter().all(|(k, _)| *k != Tok::Key));
        assert!(t.iter().any(|(k, s)| *k == Tok::Number && s == "8080"));
    }

    #[test]
    fn yaml_literals_and_anchors() {
        let t = kinds("tty: true", Lang::Yaml);
        assert!(t.contains(&(Tok::Keyword, "true".to_string())));
        let t = kinds("x: &base", Lang::Yaml);
        assert!(t.contains(&(Tok::Var, "&base".to_string())));
    }

    #[test]
    fn dockerfile_instruction_and_flag() {
        let t = kinds("COPY --from=build /a /b", Lang::Dockerfile);
        assert_eq!(t[0], (Tok::Keyword, "COPY".to_string()));
        assert!(t.iter().any(|(k, s)| *k == Tok::Builtin && s == "--from"));
        let t = kinds("# comment", Lang::Dockerfile);
        assert_eq!(t[0].0, Tok::Comment);
    }

    #[test]
    fn bash_vars_and_keywords() {
        let t = kinds("if [ -z \"$HOME\" ]; then echo ${X}; fi", Lang::Bash);
        assert!(t.contains(&(Tok::Keyword, "if".to_string())));
        assert!(t.iter().any(|(k, s)| *k == Tok::Var && s == "${X}"));
        assert!(t.iter().any(|(k, s)| *k == Tok::Builtin && s == "echo"));
    }

    #[test]
    fn ini_sections_and_keys() {
        assert_eq!(kinds("[editor]", Lang::Ini)[0], (Tok::Builtin, "[editor]".to_string()));
        let t = kinds("names = nvim", Lang::Ini);
        assert_eq!(t[0].0, Tok::Key);
    }

    #[test]
    fn json_keys() {
        let t = kinds("  \"a\": \"b\",", Lang::Json);
        assert!(t.contains(&(Tok::Key, "\"a\"".to_string())));
        assert!(t.contains(&(Tok::Str, "\"b\"".to_string())));
    }

    #[test]
    fn language_detection_matches_original_table() {
        assert_eq!(Lang::from_path(Path::new("a/entrypoint.sh")), Some(Lang::Bash));
        assert_eq!(Lang::from_path(Path::new("Dockerfile-web")), Some(Lang::Dockerfile));
        assert_eq!(Lang::from_path(Path::new("x/.env")), Some(Lang::Bash));
        assert_eq!(Lang::from_path(Path::new("app.conf")), Some(Lang::Ini));
        assert_eq!(Lang::from_path(Path::new("mystery.bin")), None);
        assert_eq!(Lang::from_name("YAML"), Some(Lang::Yaml));
    }

    #[test]
    fn plain_render_has_line_numbers() {
        let opts = Options { lang: Lang::Yaml, theme: "fruity", line_numbers: true };
        let s = render("a: 1\nb: 2\n", &opts, ColorSystem::None);
        assert_eq!(s, " 1  a: 1\n 2  b: 2");
        let opts = Options { line_numbers: false, ..opts };
        assert_eq!(render("a: 1", &opts, ColorSystem::None), "a: 1");
    }

    #[test]
    fn colored_render_uses_fruity_palette() {
        let opts = Options { lang: Lang::Yaml, theme: "fruity", line_numbers: false };
        let s = render("tty: true", &opts, ColorSystem::TrueColor);
        // key color #fb660a bold on #111111
        assert!(s.contains("38;2;251;102;10"), "{s:?}");
        assert!(s.contains("48;2;17;17;17"), "{s:?}");
    }
}
