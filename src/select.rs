//! Service selection: exact names, patterns and interactive disambiguation.

use crate::compose::ComposeFile;
use crate::error::{DdfError, Result};
use crate::matcher;
use crate::ui::{esc, prompt};

/// All services matching `pattern` (glob or substring), in file order.
pub fn matches(compose: &ComposeFile, pattern: &str) -> Vec<String> {
    compose.service_names().into_iter().filter(|n| matcher::matches_service(n, pattern)).collect()
}

/// Like `matches` but an empty result is an error with the original message.
pub fn matches_or_err(compose: &ComposeFile, pattern: &str) -> Result<Vec<String>> {
    let m = matches(compose, pattern);
    if m.is_empty() {
        let hint = matcher::suggest(&compose.service_names(), pattern, 3);
        let did =
            if hint.is_empty() { String::new() } else { format!(" Did you mean: {}?", hint.join(", ")) };
        Err(DdfError::not_found(format!("Service pattern '{pattern}' not found.{did}")))
    } else {
        Ok(m)
    }
}

/// Pick exactly one service for `pattern`.
///
/// An exact name wins (case-sensitive, then case-insensitive) even if other services
/// contain it as a substring; a single pattern match is used directly; several matches
/// are listed and the user chooses by number with `prompt_markup`.
pub fn select_one(compose: &ComposeFile, pattern: &str, prompt_markup: &str) -> Result<String> {
    let names = compose.service_names();
    if names.iter().any(|n| n == pattern) {
        return Ok(pattern.to_string());
    }
    if let Some(n) = names.iter().find(|n| n.eq_ignore_ascii_case(pattern)) {
        return Ok(n.clone());
    }
    let found = matches_or_err(compose, pattern)?;
    if found.len() == 1 {
        return Ok(found[0].clone());
    }
    let width = found.len().to_string().len();
    crate::say!(
        "\n🍁 [bold #FFFF00]There is[/] [bold #00FFFF]{}[/] [bold #FFFF00]services found ![/]",
        found.len()
    );
    for (i, name) in found.iter().enumerate() {
        crate::say!("    [bold #AAAAFF]{:0>width$}.[/] [bold #FFAA00]{}[/]", i + 1, esc(name));
    }
    let idx = prompt::choose_named(prompt_markup, &found)?;
    Ok(found[idx].clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn c() -> ComposeFile {
        ComposeFile::from_text(
            Path::new("c.yml"),
            "services:\n  web: {}\n  webapp: {}\n  api: {}\n  Cache: {}\n",
        )
        .unwrap()
    }

    #[test]
    fn exact_name_beats_substring_matches() {
        assert_eq!(select_one(&c(), "web", "").unwrap(), "web");
        assert_eq!(select_one(&c(), "cache", "").unwrap(), "Cache");
    }

    #[test]
    fn unique_pattern_resolves_without_prompting() {
        assert_eq!(select_one(&c(), "ap*", "").unwrap(), "api");
        assert_eq!(select_one(&c(), "pp", "").unwrap(), "webapp");
    }

    #[test]
    fn missing_pattern_is_not_found() {
        let e = select_one(&c(), "zzz", "").unwrap_err().to_string();
        assert_eq!(e, "Service pattern 'zzz' not found.");
    }

    #[test]
    fn matches_keeps_file_order() {
        assert_eq!(matches(&c(), "web*"), ["web", "webapp"]);
        assert_eq!(matches(&c(), "e"), ["web", "webapp", "Cache"]);
    }
}
