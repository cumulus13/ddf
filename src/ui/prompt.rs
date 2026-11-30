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
    Ok(line.trim().to_string())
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
    fn yes_no() {
        assert!(parse_yes_no("Y", false));
        assert!(parse_yes_no("", true));
        assert!(!parse_yes_no("", false));
        assert!(!parse_yes_no("nope", true));
    }
}
