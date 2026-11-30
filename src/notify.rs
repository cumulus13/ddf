//! Notifications: native desktop toasts and Growl (GNTP).
//!
//! The Python tool used `plyer`, a tray balloon and `gntplib`. Here the desktop toast is
//! produced by the platform's own tool (`notify-send`, `osascript`, PowerShell) and Growl
//! is spoken directly over GNTP/1.0.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::config::NotifySettings;
use crate::util;

/// Notification types announced to Growl (same list as the original tool).
pub const GROWL_TYPES: [&str; 9] =
    ["info", "success", "error", "warning", "notice", "alert", "emergency", "debug", "critical"];

fn one_line(s: &str) -> String {
    s.replace(['\r', '\n'], " ")
}

/// GNTP `REGISTER` message.
pub fn gntp_register() -> String {
    let mut m = format!(
        "GNTP/1.0 REGISTER NONE\r\nApplication-Name: DDF\r\nNotifications-Count: {}\r\n\r\n",
        GROWL_TYPES.len()
    );
    for t in GROWL_TYPES {
        m.push_str(&format!(
            "Notification-Name: {t}\r\nNotification-Display-Name: {t}\r\nNotification-Enabled: True\r\n\r\n"
        ));
    }
    m
}

/// GNTP `NOTIFY` message.
pub fn gntp_notify(level: &str, title: &str, message: &str) -> String {
    let level = if GROWL_TYPES.contains(&level) { level } else { "info" };
    format!(
        "GNTP/1.0 NOTIFY NONE\r\nApplication-Name: DDF\r\nNotification-Name: {level}\r\nNotification-Title: {}\r\nNotification-Text: {}\r\n\r\n",
        one_line(title),
        one_line(message)
    )
}

fn gntp_send(host: &str, port: u16, payload: &str) -> std::io::Result<()> {
    let addr = (host, port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no address"))?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(500))?;
    s.set_read_timeout(Some(Duration::from_millis(500)))?;
    s.set_write_timeout(Some(Duration::from_millis(500)))?;
    s.write_all(payload.as_bytes())?;
    let mut sink = [0u8; 512];
    let _ = s.read(&mut sink);
    Ok(())
}

/// Program + arguments of the desktop notification command for Linux (`notify-send`).
pub fn linux_command(title: &str, message: &str, level: &str) -> (String, Vec<String>) {
    let urgency = match level {
        "error" | "critical" | "alert" | "emergency" => "critical",
        "debug" | "info" => "low",
        _ => "normal",
    };
    (
        "notify-send".into(),
        vec![
            "-a".into(),
            "ddf".into(),
            "-u".into(),
            urgency.into(),
            "-t".into(),
            "5000".into(),
            title.into(),
            message.into(),
        ],
    )
}

fn applescript_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// `osascript` command for macOS.
pub fn mac_command(title: &str, message: &str) -> (String, Vec<String>) {
    let script = format!(
        "display notification \"{}\" with title \"{}\"",
        applescript_escape(&one_line(message)),
        applescript_escape(&one_line(title))
    );
    ("osascript".into(), vec!["-e".into(), script])
}

/// PowerShell balloon-tip command for Windows.
pub fn windows_command(title: &str, message: &str) -> (String, Vec<String>) {
    let q = |s: &str| one_line(s).replace('\'', "''");
    let script = format!(
        "Add-Type -AssemblyName System.Windows.Forms; Add-Type -AssemblyName System.Drawing; \
         $n = New-Object System.Windows.Forms.NotifyIcon; \
         $n.Icon = [System.Drawing.SystemIcons]::Information; $n.Visible = $true; \
         $n.ShowBalloonTip(5000, '{}', '{}', [System.Windows.Forms.ToolTipIcon]::Info); \
         Start-Sleep -Seconds 6; $n.Dispose()",
        q(title),
        q(message)
    );
    (
        "powershell".into(),
        vec!["-NoProfile".into(), "-WindowStyle".into(), "Hidden".into(), "-Command".into(), script],
    )
}

fn desktop(title: &str, message: &str, level: &str) {
    let (prog, args) = if cfg!(target_os = "macos") {
        mac_command(title, message)
    } else if cfg!(windows) {
        windows_command(title, message)
    } else {
        linux_command(title, message, level)
    };
    if util::which(&prog).is_none() {
        crate::debug!("desktop notifier `{prog}` not found");
        return;
    }
    let spawned = Command::new(&prog)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Err(e) = spawned {
        crate::debug!("desktop notification failed: {e}");
    }
}

/// Send a notification through every enabled channel. Never fails the caller.
pub fn notify(settings: &NotifySettings, title: &str, message: &str, level: &str) {
    let message = util::truncate_chars(message, 200);
    if settings.desktop {
        desktop(title, &message, level);
    }
    if settings.growl {
        let host = settings.growl_host.as_str();
        let port = settings.growl_port;
        if gntp_send(host, port, &gntp_register()).is_ok() {
            if let Err(e) = gntp_send(host, port, &gntp_notify(level, title, &message)) {
                crate::debug!("growl notify failed: {e}");
            }
        } else {
            crate::debug!("growl not reachable at {host}:{port}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gntp_messages_are_well_formed() {
        let r = gntp_register();
        assert!(r.starts_with("GNTP/1.0 REGISTER NONE\r\n"));
        assert!(r.contains("Notifications-Count: 9"));
        assert_eq!(r.matches("Notification-Enabled: True").count(), 9);
        assert!(r.ends_with("\r\n\r\n"));
        let n = gntp_notify("success", "Task\nCompleted", "ok\r\ndone");
        assert!(n.contains("Notification-Name: success"));
        assert!(n.contains("Notification-Title: Task Completed"));
        assert!(n.contains("Notification-Text: ok  done"));
        assert!(gntp_notify("weird", "t", "m").contains("Notification-Name: info"));
    }

    #[test]
    fn platform_commands_escape_quotes() {
        let (_, a) = mac_command("T \"x\"", "back\\slash");
        assert!(a[1].contains("\\\"x\\\"") && a[1].contains("back\\\\slash"));
        let (_, a) = windows_command("it's", "m");
        assert!(a.last().unwrap().contains("'it''s'"));
        let (p, a) = linux_command("T", "M", "error");
        assert_eq!(p, "notify-send");
        assert!(a.contains(&"critical".to_string()));
    }
}
