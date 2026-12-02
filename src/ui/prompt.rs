//! Interactive prompts (plain stdin/stdout, no TTY tricks).

use std::io::{self, BufRead};

use crate::error::{DdfError, Result};
use crate::ui;

/// Print `prompt` (markup) and read one trimmed line. EOF counts as cancellation.
pub fn ask(prompt: &str) -> Result<String> {
    ui::print_markup(prompt);
    let mut line = String::new();
    let n = io::stdin().lock().read_line(&mut line).map_err(|e| DdfError::io("reading input", e))?;
    if n == 0 {
        return Err(DdfError::Cancelled);
    }
    Ok(line.trim_matches(|c: char| c.is_whitespace() || c.is_control() || c == '\u{feff}').to_string())
}

/// Yes/no question. Empty input selects `default`.
pub fn confirm(prompt: &str, default: bool) -> Result<bool> {
    let answer = ask(prompt)?;
    Ok(parse_yes_no(&answer, default))
}

/// Interpret a yes/no answer.
pub fn parse_yes_no(answer: &str, default: bool) -> bool {
    match answer.trim().to_ascii_lowercase().as_str() {
        "" => default,
        "y" | "yes" | "ok" | "1" | "true" => true,
        _ => false,
    }
}

/// Parse a 1-based menu choice into a 0-based index.
pub fn parse_choice(answer: &str, count: usize) -> Option<usize> {
    let n: usize = answer.trim().parse().ok()?;
    (1..=count).contains(&n).then(|| n - 1)
}

/// Ask for a 1-based choice among `count` items and return the 0-based index.
pub fn choose(prompt: &str, count: usize) -> Result<usize> {
    let answer = ask(prompt)?;
    parse_choice(&answer, count).ok_or_else(|| DdfError::invalid("Invalid selection."))
}

/// Resolve a menu answer: a 1-based number, an exact (case-insensitive) name, or a unique
/// substring of a name.
pub fn parse_named_choice(answer: &str, names: &[String]) -> Option<usize> {
    if let Some(i) = parse_choice(answer, names.len()) {
        return Some(i);
    }
    let a = answer.trim().to_ascii_lowercase();
    if a.is_empty() {
        return None;
    }
    if let Some(i) = names.iter().position(|n| n.to_ascii_lowercase() == a) {
        return Some(i);
    }
    let hits: Vec<usize> = names
        .iter()
        .enumerate()
        .filter(|(_, n)| n.to_ascii_lowercase().contains(&a))
        .map(|(i, _)| i)
        .collect();
    (hits.len() == 1).then(|| hits[0])
}

/// Like [`choose`] but accepts names too and re-asks up to three times.
/// Empty input, `q` or EOF cancels.
pub fn choose_named(prompt: &str, names: &[String]) -> Result<usize> {
    for attempt in 0..3 {
        let answer = ask(prompt)?;
        if answer.is_empty() || answer.eq_ignore_ascii_case("q") {
            return Err(DdfError::Cancelled);
        }
        if let Some(i) = parse_named_choice(&answer, names) {
            return Ok(i);
        }
        if attempt < 2 {
            ui::println_markup(&format!(
                "❌ [red]Invalid selection '{}'. Enter 1-{}, a name, or q to cancel.[/]",
                ui::esc(&answer),
                names.len()
            ));
        }
    }
    Err(DdfError::invalid("Invalid selection."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices() {
        assert_eq!(parse_choice("1", 3), Some(0));
        assert_eq!(parse_choice(" 3 ", 3), Some(2));
        assert_eq!(parse_choice("0", 3), None);
        assert_eq!(parse_choice("4", 3), None);
        assert_eq!(parse_choice("x", 3), None);
        assert_eq!(parse_choice("", 3), None);
    }

    #[test]
    fn named_choices() {
        let n: Vec<String> = ["hadiocr-web", "hadi", "api"].iter().map(|s| (*s).to_string()).collect();
        assert_eq!(parse_named_choice("2", &n), Some(1));
        assert_eq!(parse_named_choice("HADI", &n), Some(1)); // exact beats substring
        assert_eq!(parse_named_choice("ocr", &n), Some(0)); // unique substring
        assert_eq!(parse_named_choice("had", &n), None); // ambiguous
        assert_eq!(parse_named_choice("9", &n), None);
        assert_eq!(parse_named_choice("", &n), None);
    }

    #[test]
    fn yes_no() {
        assert!(parse_yes_no("Y", false));
        assert!(parse_yes_no("", true));
        assert!(!parse_yes_no("", false));
        assert!(!parse_yes_no("nope", true));
    }
}
