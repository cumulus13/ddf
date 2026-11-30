//! Clipboard access without GUI dependencies.
//!
//! Tries the platform tool (`pbcopy`, `clip`, `wl-copy`, `xclip`, `xsel`) and finally the
//! OSC 52 terminal escape, which works over SSH and inside most modern terminals.

use std::io::{IsTerminal, Write};
use std::process::{Command, Stdio};

use crate::error::{DdfError, Result};
use crate::util;

/// Standard base64 (RFC 4648) encoding.
pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(char::from(T[(n >> 18) as usize & 63]));
        out.push(char::from(T[(n >> 12) as usize & 63]));
        out.push(if chunk.len() > 1 { char::from(T[(n >> 6) as usize & 63]) } else { '=' });
        out.push(if chunk.len() > 2 { char::from(T[n as usize & 63]) } else { '=' });
    }
    out
}

/// OSC 52 sequence that asks the terminal to set the clipboard.
pub fn osc52(text: &str) -> String {
    format!("\u{1b}]52;c;{}\u{7}", base64(text.as_bytes()))
}

fn candidates() -> Vec<(&'static str, &'static [&'static str])> {
    let mut v: Vec<(&'static str, &'static [&'static str])> = Vec::new();
    if cfg!(target_os = "macos") {
        v.push(("pbcopy", &[]));
    } else if cfg!(windows) {
        v.push(("clip", &[]));
    } else {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            v.push(("wl-copy", &[]));
        }
        v.push(("xclip", &["-selection", "clipboard"]));
        v.push(("xsel", &["--clipboard", "--input"]));
        v.push(("wl-copy", &[]));
    }
    v
}

/// Copy `text` to the clipboard; returns the name of the method used.
pub fn copy(text: &str) -> Result<&'static str> {
    for (prog, args) in candidates() {
        if util::which(prog).is_none() {
            continue;
        }
        let spawned = Command::new(prog)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = spawned else { continue };
        if let Some(mut stdin) = child.stdin.take() {
            if stdin.write_all(text.as_bytes()).is_err() {
                continue;
            }
        }
        if child.wait().is_ok_and(|s| s.success()) {
            return Ok(prog);
        }
    }
    if std::io::stdout().is_terminal() {
        let mut out = std::io::stdout().lock();
        if out.write_all(osc52(text).as_bytes()).and_then(|()| out.flush()).is_ok() {
            return Ok("osc52");
        }
    }
    Err(DdfError::invalid(
        "No clipboard tool available (install xclip, xsel or wl-clipboard, or use a terminal with OSC 52 support).",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn osc52_shape() {
        assert_eq!(osc52("hi"), "\u{1b}]52;c;aGk=\u{7}");
    }
}
