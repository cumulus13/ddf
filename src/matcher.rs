//! Service-name matching: glob (`fnmatch`), substring and regex.
//!
//! The Python tool matched a service when the pattern was a glob match **or** a
//! substring of its name; `-F` filters additionally accepted regular expressions.
//! The same rules live here, in one place.

use std::collections::BTreeSet;

use regex::Regex;

/// `fnmatch`-style glob: `*`, `?`, `[abc]`, `[a-z]`, `[!abc]`.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    glob_chars(&p, &t)
}

/// Parse a `[...]` class starting at `p[start] == '['`. Returns `(matched, index_after_class)`.
fn class_match(p: &[char], start: usize, ch: char) -> Option<(bool, usize)> {
    let mut i = start + 1;
    let negate = matches!(p.get(i), Some('!' | '^'));
    if negate {
        i += 1;
    }
    let mut matched = false;
    let mut first = true;
    loop {
        let c = *p.get(i)?;
        if c == ']' && !first {
            return Some((matched != negate, i + 1));
        }
        first = false;
        if p.get(i + 1) == Some(&'-') && p.get(i + 2).is_some_and(|e| *e != ']') {
            let end = p[i + 2];
            if c <= ch && ch <= end {
                matched = true;
            }
            i += 3;
        } else {
            if c == ch {
                matched = true;
            }
            i += 1;
        }
    }
}

fn glob_chars(p: &[char], t: &[char]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        let step = if pi < p.len() {
            match p[pi] {
                '*' => {
                    star = Some((pi, ti));
                    pi += 1;
                    continue;
                }
                '?' => true,
                '[' => match class_match(p, pi, t[ti]) {
                    Some((true, next)) => {
                        pi = next - 1;
                        true
                    }
                    Some((false, _)) => false,
                    None => t[ti] == '[',
                },
                c => c == t[ti],
            }
        } else {
            false
        };
        if step {
            pi += 1;
            ti += 1;
            continue;
        }
        if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
            continue;
        }
        return false;
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Does `name` match `pattern` (glob **or** substring)?
pub fn matches_service(name: &str, pattern: &str) -> bool {
    glob_match(pattern, name) || name.contains(pattern)
}

/// Apply `-F` filters: a name is kept when any filter matches it as a regex (search),
/// a glob, or a substring. The result is sorted and de-duplicated; with no filters the
/// original order is preserved.
pub fn filter_names(names: &[String], filters: &[String]) -> Vec<String> {
    if filters.is_empty() {
        return names.to_vec();
    }
    let mut hits: BTreeSet<String> = BTreeSet::new();
    for f in filters {
        let re = Regex::new(f).ok();
        for n in names {
            let regex_hit = re.as_ref().is_some_and(|r| r.is_match(n));
            if regex_hit || glob_match(f, n) || n.contains(f.as_str()) {
                hits.insert(n.clone());
            }
        }
    }
    hits.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(glob_match("web*", "webapp"));
        assert!(glob_match("*app", "webapp"));
        assert!(glob_match("w?bapp", "webapp"));
        assert!(glob_match("web[a-z]pp", "webapp"));
        assert!(!glob_match("web[!a]pp", "webapp"));
        assert!(glob_match("web[!x]pp", "webapp"));
        assert!(glob_match("*", ""));
        assert!(glob_match("a*b*c", "aXXbYYc"));
        assert!(!glob_match("a*b*c", "aXXbYY"));
        assert!(glob_match("[]]x", "]x"));
        assert!(glob_match("[", "["));
        assert!(!glob_match("web", "webapp"));
        assert!(glob_match("", ""));
        assert!(!glob_match("", "a"));
    }

    #[test]
    fn service_matching_is_glob_or_substring() {
        assert!(matches_service("webapp", "app"));
        assert!(matches_service("webapp", "web*"));
        assert!(!matches_service("webapp", "db"));
    }

    #[test]
    fn filters_combine_regex_glob_substring() {
        let names: Vec<String> =
            ["web", "webapp", "api-gateway", "db", "cache"].iter().map(|s| (*s).to_string()).collect();
        assert_eq!(filter_names(&names, &[]), names);
        assert_eq!(filter_names(&names, &["^web.*$".into()]), ["web", "webapp"]);
        assert_eq!(filter_names(&names, &["api-*".into()]), ["api-gateway"]);
        assert_eq!(filter_names(&names, &["cache".into(), "db".into()]), ["cache", "db"]);
        // invalid regex falls back to glob / substring
        assert_eq!(filter_names(&names, &["(".into()]), Vec::<String>::new());
        assert_eq!(filter_names(&names, &["[a".into()]), Vec::<String>::new());
    }
}
