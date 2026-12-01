//! Platform-independent path text handling.
//!
//! Paths coming from `ddf.ini`, environment variables, the command line or compose files
//! are *text* written by people: quoted, with `~`, `%USERPROFILE%`, `$HOME`, mixed `/` and
//! `\` separators and doubled backslashes. These helpers clean such text up. They take the
//! target platform as a parameter so Windows behavior is unit-tested on every OS.

use std::path::{Path, PathBuf};

/// Environment lookup function.
pub type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

/// Remove one pair of matching surrounding quotes (after trimming whitespace).
pub fn strip_quotes(s: &str) -> &str {
    let s = s.trim();
    for q in ['"', '\''] {
        if s.len() >= 2 && s.starts_with(q) && s.ends_with(q) {
            return &s[1..s.len() - 1];
        }
    }
    s
}

/// Does `s` name an absolute location on *any* platform (`C:\x`, `C:/x`, `\\srv\share`, `/x`)?
pub fn is_rooted(s: &str) -> bool {
    let b = s.as_bytes();
    if b.first().is_some_and(|c| *c == b'/' || *c == b'\\') {
        return true;
    }
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\')
}

/// Expand `%NAME%`, `${NAME}` and `$NAME`. Unknown variables are left untouched.
pub fn expand_vars(s: &str, get: Env<'_>) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let is_name = |ch: char| ch.is_ascii_alphanumeric() || ch == '_';
        if c == '%' {
            if let Some(end) = chars[i + 1..].iter().position(|x| *x == '%') {
                let name: String = chars[i + 1..i + 1 + end].iter().collect();
                if !name.is_empty() && name.chars().all(|x| is_name(x) || x == '(' || x == ')') {
                    if let Some(v) = get(&name) {
                        out.push_str(&v);
                        i += end + 2;
                        continue;
                    }
                }
            }
        } else if c == '$' {
            if chars.get(i + 1) == Some(&'{') {
                if let Some(end) = chars[i + 2..].iter().position(|x| *x == '}') {
                    let name: String = chars[i + 2..i + 2 + end].iter().collect();
                    if let Some(v) = get(&name) {
                        out.push_str(&v);
                        i += end + 3;
                        continue;
                    }
                }
            } else {
                let name: String = chars[i + 1..].iter().take_while(|x| is_name(**x)).collect();
                if !name.is_empty() && !name.chars().next().is_some_and(|x| x.is_ascii_digit()) {
                    if let Some(v) = get(&name) {
                        out.push_str(&v);
                        i += name.chars().count() + 1;
                        continue;
                    }
                }
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Normalise separators for the target platform.
///
/// On Windows `/` becomes `\` and runs of `\` collapse to one (a leading `\\` for UNC paths
/// and the `\\?\` prefix are kept). On other platforms the text is returned unchanged.
pub fn tidy_separators(s: &str, windows: bool) -> String {
    if !windows {
        return s.to_string();
    }
    let t = s.replace('/', "\\");
    let (prefix, rest) = if let Some(r) = t.strip_prefix("\\\\?\\") {
        ("\\\\?\\", r)
    } else if t.starts_with("\\\\") && !t[2..].starts_with('\\') {
        ("\\\\", &t[2..])
    } else {
        ("", t.as_str())
    };
    let mut out = String::from(prefix);
    let mut last_sep = false;
    for ch in rest.chars() {
        if ch == '\\' {
            if !last_sep {
                out.push(ch);
            }
            last_sep = true;
        } else {
            out.push(ch);
            last_sep = false;
        }
    }
    out
}

/// Full expansion pipeline for user supplied path text:
/// trim → unquote → `~` → variables → separators.
pub fn expand(input: &str, windows: bool, home: Option<&str>, get: Env<'_>) -> String {
    let s = strip_quotes(input);
    let s = match (s, home) {
        ("~", Some(h)) => h.to_string(),
        (_, Some(h)) if s.starts_with("~/") || s.starts_with("~\\") => format!("{h}/{}", &s[2..]),
        _ => s.to_string(),
    };
    tidy_separators(&expand_vars(&s, get), windows)
}

/// `\\?\C:\x` → `C:\x`, `\\?\UNC\srv\share` → `\\srv\share` (what `canonicalize` returns on
/// Windows; many tools cannot handle the verbatim form).
pub fn simplify_verbatim(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix("\\\\?\\UNC\\") {
        return PathBuf::from(format!("\\\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix("\\\\?\\") {
        let b = rest.as_bytes();
        if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
            return PathBuf::from(rest);
        }
    }
    p.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(k: &str) -> Option<String> {
        match k {
            "USERPROFILE" => Some("C:\\Users\\Admin".into()),
            "HOME" => Some("/home/me".into()),
            "APPDATA" => Some("C:\\Users\\Admin\\AppData\\Roaming".into()),
            "X" => Some("x".into()),
            _ => None,
        }
    }

    #[test]
    fn quotes() {
        assert_eq!(strip_quotes("  \"C:\\a b\"  "), "C:\\a b");
        assert_eq!(strip_quotes("'x'"), "x");
        assert_eq!(strip_quotes("\"x"), "\"x");
    }

    #[test]
    fn rooted_detection() {
        for p in ["C:\\x", "c:/x", "\\\\srv\\share", "/etc", "\\x"] {
            assert!(is_rooted(p), "{p}");
        }
        for p in ["x", ".\\x", "./x", "..", "C:x", "c:", ""] {
            assert!(!is_rooted(p), "{p}");
        }
    }

    #[test]
    fn variables() {
        assert_eq!(expand_vars("%APPDATA%\\ddf", &env), "C:\\Users\\Admin\\AppData\\Roaming\\ddf");
        assert_eq!(expand_vars("$HOME/x/${X}y", &env), "/home/me/x/xy");
        assert_eq!(expand_vars("%NOPE%/$NOPE/${NOPE}", &env), "%NOPE%/$NOPE/${NOPE}");
        assert_eq!(expand_vars("100%", &env), "100%");
        assert_eq!(expand_vars("a$1", &env), "a$1");
    }

    #[test]
    fn windows_separators() {
        assert_eq!(tidy_separators("C:/PROJECTS//a\\\\b/c", true), "C:\\PROJECTS\\a\\b\\c");
        assert_eq!(tidy_separators("\\\\srv\\\\share//x", true), "\\\\srv\\share\\x");
        assert_eq!(tidy_separators("//srv/share", true), "\\\\srv\\share");
        assert_eq!(tidy_separators("\\\\?\\C:\\a", true), "\\\\?\\C:\\a");
        assert_eq!(tidy_separators("C:\\a\\\\b", false), "C:\\a\\\\b"); // untouched off-Windows
    }

    #[test]
    fn full_expansion() {
        assert_eq!(expand("\"C:\\\\PROJECTS\\\\x.yml\"", true, None, &env), "C:\\PROJECTS\\x.yml");
        assert_eq!(
            expand("~/proj/c.yml", true, Some("C:\\Users\\Admin"), &env),
            "C:\\Users\\Admin\\proj\\c.yml"
        );
        assert_eq!(expand("~\\proj", false, Some("/home/me"), &env), "/home/me/proj");
        assert_eq!(expand("~", false, Some("/home/me"), &env), "/home/me");
        assert_eq!(expand("~other/x", false, Some("/home/me"), &env), "~other/x");
        assert_eq!(expand("%USERPROFILE%/p", true, None, &env), "C:\\Users\\Admin\\p");
    }

    #[test]
    fn verbatim_prefix_is_removed() {
        assert_eq!(simplify_verbatim(Path::new("\\\\?\\C:\\a\\b")), PathBuf::from("C:\\a\\b"));
        assert_eq!(simplify_verbatim(Path::new("\\\\?\\UNC\\srv\\s\\a")), PathBuf::from("\\\\srv\\s\\a"));
        assert_eq!(simplify_verbatim(Path::new("/usr/bin")), PathBuf::from("/usr/bin"));
    }
}
