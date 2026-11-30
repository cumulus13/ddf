//! Headless server mode.
//!
//! Editors and terminals are awkward when DDF is started from a context without a TTY
//! (IDE tasks, hotkeys, remote shells). In server mode a long-running `ddf --server-mode`
//! listens on a loopback TCP port; client invocations forward editing commands to it and
//! the server runs them in a child process with `DDF_NO_FORWARD=1 --detach`.
//!
//! Wire protocol: one JSON object per line, one request and one response per connection.
//!
//! ```text
//! -> {"token":"..","cmd":"run","args":["-E","web"],"cwd":"/proj"}
//! <- {"ok":true,"code":0,"message":"done"}
//! ```
//!
//! Commands: `health`, `run`, `shutdown`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::config::{NotifySettings, ServerSettings};
use crate::error::{DdfError, Result};
use crate::util;

/// Maximum accepted request size.
const MAX_LINE: u64 = 64 * 1024;
/// Environment variable set on the child to stop it from forwarding again.
pub const NO_FORWARD_ENV: &str = "DDF_NO_FORWARD";

/// A client request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// Shared secret (empty when the server has none).
    pub token: String,
    /// `health`, `run` or `shutdown`.
    pub cmd: String,
    /// Command line arguments (without the program name) for `run`.
    pub args: Vec<String>,
    /// Working directory for `run`.
    pub cwd: String,
}

/// A server response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// Did the request succeed?
    pub ok: bool,
    /// Exit code of the child for `run`.
    pub code: i32,
    /// Human readable message.
    pub message: String,
}

impl Request {
    /// Serialize as one JSON line (no trailing newline).
    pub fn encode(&self) -> String {
        let args: Vec<serde_json::Value> =
            self.args.iter().map(|a| serde_json::Value::from(a.as_str())).collect();
        let v = serde_json::json!({
            "token": self.token.clone(), "cmd": self.cmd.clone(),
            "args": serde_json::Value::from(args), "cwd": self.cwd.clone()
        });
        serde_json::to_string(&v).unwrap_or_default()
    }

    /// Parse one JSON line.
    pub fn decode(line: &str) -> Result<Self> {
        let v: serde_json::Value =
            serde_json::from_str(line).map_err(|e| DdfError::server(format!("bad request: {e}")))?;
        let text = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let args = v
            .get("args")
            .and_then(|a| a.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let cmd = text("cmd");
        if cmd.is_empty() {
            return Err(DdfError::server("bad request: missing 'cmd'"));
        }
        Ok(Self { token: text("token"), cmd, args, cwd: text("cwd") })
    }
}

impl Response {
    /// Successful response.
    pub fn ok(message: impl Into<String>) -> Self {
        Self { ok: true, code: 0, message: message.into() }
    }

    /// Failed response.
    pub fn err(message: impl Into<String>) -> Self {
        Self { ok: false, code: 1, message: message.into() }
    }

    /// Serialize as one JSON line.
    pub fn encode(&self) -> String {
        let v = serde_json::json!({ "ok": self.ok, "code": self.code, "message": self.message.clone() });
        serde_json::to_string(&v).unwrap_or_default()
    }

    /// Parse one JSON line.
    pub fn decode(line: &str) -> Result<Self> {
        let v: serde_json::Value =
            serde_json::from_str(line).map_err(|e| DdfError::server(format!("bad response: {e}")))?;
        Ok(Self {
            ok: v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false),
            code: v.get("code").and_then(|x| x.as_i64()).and_then(|c| i32::try_from(c).ok()).unwrap_or(1),
            message: v.get("message").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        })
    }
}

/// Constant-time-ish string comparison for tokens.
pub fn token_matches(expected: &str, given: &str) -> bool {
    let (a, b) = (expected.as_bytes(), given.as_bytes());
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

/// Request handler for `run` commands.
pub type Handler = dyn Fn(&Request) -> Response + Send + Sync;

fn read_line(stream: &TcpStream) -> Result<String> {
    let mut line = String::new();
    BufReader::new(stream.take(MAX_LINE))
        .read_line(&mut line)
        .map_err(|e| DdfError::server(format!("read failed: {e}")))?;
    Ok(line.trim().to_string())
}

fn write_response(mut stream: &TcpStream, r: &Response) {
    let _ = writeln!(stream, "{}", r.encode());
    let _ = stream.flush();
}

fn handle(stream: TcpStream, settings: &ServerSettings, handler: &Handler, stop: &AtomicBool) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let req = match read_line(&stream).and_then(|l| Request::decode(&l)) {
        Ok(r) => r,
        Err(e) => return write_response(&stream, &Response::err(e.to_string())),
    };
    if let Some(expected) = settings.token.as_deref().filter(|t| !t.is_empty()) {
        if !token_matches(expected, &req.token) {
            crate::warn!("rejected request with bad token");
            return write_response(&stream, &Response::err("unauthorized"));
        }
    }
    let resp = match req.cmd.as_str() {
        "health" => Response::ok("healthy"),
        "shutdown" => {
            stop.store(true, Ordering::SeqCst);
            Response::ok("shutting down")
        }
        "run" => handler(&req),
        other => Response::err(format!("unknown command '{other}'")),
    };
    write_response(&stream, &resp);
    let _ = stream.shutdown(Shutdown::Both);
}

/// Lock file recording the running server (`pid`, `port`).
pub fn lock_path() -> PathBuf {
    util::data_dir().join("ddf-server.lock")
}

/// Run the accept loop until a `shutdown` request arrives. Blocks.
pub fn serve(settings: &ServerSettings, handler: Arc<Handler>) -> Result<()> {
    let listener = TcpListener::bind((settings.host.as_str(), settings.port))
        .map_err(|e| DdfError::server(format!("cannot bind {}:{}: {e}", settings.host, settings.port)))?;
    serve_on(listener, settings, handler, true)
}

/// Like [`serve`] on an existing listener (used by tests, which bind port 0).
pub fn serve_on(
    listener: TcpListener,
    settings: &ServerSettings,
    handler: Arc<Handler>,
    lock: bool,
) -> Result<()> {
    listener.set_nonblocking(true).map_err(|e| DdfError::server(e.to_string()))?;
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(settings.port);
    if lock {
        let _ = util::atomic_write(&lock_path(), format!("{}\n{port}\n", std::process::id()).as_bytes());
    }
    let stop = Arc::new(AtomicBool::new(false));
    let settings = Arc::new(settings.clone());
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                let (h, st, cfg) = (Arc::clone(&handler), Arc::clone(&stop), Arc::clone(&settings));
                thread::spawn(move || {
                    let _ = stream.set_nonblocking(false);
                    handle(stream, &cfg, &*h, &st);
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(40)),
            Err(e) => return Err(DdfError::server(format!("accept failed: {e}"))),
        }
    }
    if lock {
        let _ = std::fs::remove_file(lock_path());
    }
    Ok(())
}

/// Send one request and wait for the response (`timeout` bounds connect and read).
pub fn send(host: &str, port: u16, req: &Request, timeout: Option<Duration>) -> Result<Response> {
    let addr = (host, port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
        .ok_or_else(|| DdfError::server(format!("cannot resolve {host}:{port}")))?;
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
        .map_err(|e| DdfError::server(format!("server not reachable at {host}:{port}: {e}")))?;
    let _ = stream.set_read_timeout(timeout);
    let mut w = &stream;
    writeln!(w, "{}", req.encode()).map_err(|e| DdfError::server(format!("send failed: {e}")))?;
    let line = read_line(&stream)?;
    Response::decode(&line)
}

/// Is a server answering `health` at the configured address?
pub fn is_running(settings: &ServerSettings) -> bool {
    let req = Request {
        token: settings.token.clone().unwrap_or_default(),
        cmd: "health".into(),
        args: vec![],
        cwd: String::new(),
    };
    send(&settings.host, settings.port, &req, Some(Duration::from_secs(2))).is_ok_and(|r| r.ok)
}

/// Spawn `ddf --server-mode` in the background and wait until it answers.
pub fn start_background(settings: &ServerSettings, passthrough: &[String]) -> Result<()> {
    let exe =
        std::env::current_exe().map_err(|e| DdfError::server(format!("cannot locate executable: {e}")))?;
    let mut cmd = Command::new(exe);
    cmd.arg("--server-mode")
        .args(passthrough)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.spawn().map_err(|e| DdfError::server(format!("cannot start server: {e}")))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if is_running(settings) {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err(DdfError::server("server did not become ready in time"))
}

/// Ask a running server to stop.
pub fn stop(settings: &ServerSettings) -> Result<Response> {
    let req = Request {
        token: settings.token.clone().unwrap_or_default(),
        cmd: "shutdown".into(),
        args: vec![],
        cwd: String::new(),
    };
    send(&settings.host, settings.port, &req, Some(Duration::from_secs(3)))
}

/// Handler that executes the request in a child `ddf` process and notifies the user.
pub fn process_handler(notify: NotifySettings) -> Arc<Handler> {
    Arc::new(move |req: &Request| {
        let exe = match std::env::current_exe() {
            Ok(e) => e,
            Err(e) => return Response::err(format!("cannot locate executable: {e}")),
        };
        let mut cmd = Command::new(exe);
        cmd.args(&req.args).arg("--detach").env(NO_FORWARD_ENV, "1").stdin(Stdio::null());
        if !req.cwd.is_empty() && std::path::Path::new(&req.cwd).is_dir() {
            cmd.current_dir(&req.cwd);
        }
        let title = format!("ddf {}", req.args.join(" "));
        match cmd.output() {
            Ok(out) => {
                let code = out.status.code().unwrap_or(1);
                let ok = code == 0;
                let tail = String::from_utf8_lossy(if ok { &out.stdout } else { &out.stderr });
                let msg: String = util::strip_ansi(tail.trim()).lines().last().unwrap_or("").to_string();
                crate::notify::notify(
                    &notify,
                    &title,
                    if msg.is_empty() { "finished" } else { &msg },
                    if ok { "success" } else { "error" },
                );
                Response { ok, code, message: msg }
            }
            Err(e) => Response::err(format!("cannot run child: {e}")),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(token: Option<&str>) -> ServerSettings {
        ServerSettings { active: true, host: "127.0.0.1".into(), port: 0, token: token.map(str::to_string) }
    }

    fn start(token: Option<&str>) -> (u16, thread::JoinHandle<()>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let s = settings(token);
        let h: Arc<Handler> =
            Arc::new(|r: &Request| Response { ok: true, code: 7, message: r.args.join(" ") });
        let t = thread::spawn(move || serve_on(l, &s, h, false).unwrap());
        (port, t)
    }

    fn req(token: &str, cmd: &str, args: &[&str]) -> Request {
        Request {
            token: token.into(),
            cmd: cmd.into(),
            args: args.iter().map(|s| (*s).to_string()).collect(),
            cwd: String::new(),
        }
    }

    #[test]
    fn codec_round_trip() {
        let r = req("t\"x", "run", &["-E", "we b"]);
        assert_eq!(Request::decode(&r.encode()).unwrap(), r);
        let p = Response { ok: false, code: 3, message: "a\nb".into() };
        assert_eq!(Response::decode(&p.encode()).unwrap(), p);
        assert!(Request::decode("{}").is_err());
        assert!(Request::decode("garbage").is_err());
    }

    #[test]
    fn token_comparison() {
        assert!(token_matches("abc", "abc"));
        assert!(!token_matches("abc", "abd"));
        assert!(!token_matches("abc", "ab"));
        assert!(!token_matches("abc", ""));
    }

    #[test]
    fn health_run_and_shutdown() {
        let (port, t) = start(None);
        let to = Some(Duration::from_secs(5));
        assert!(send("127.0.0.1", port, &req("", "health", &[]), to).unwrap().ok);
        let r = send("127.0.0.1", port, &req("", "run", &["-E", "web"]), to).unwrap();
        assert_eq!((r.ok, r.code, r.message.as_str()), (true, 7, "-E web"));
        assert!(!send("127.0.0.1", port, &req("", "bogus", &[]), to).unwrap().ok);
        assert!(send("127.0.0.1", port, &req("", "shutdown", &[]), to).unwrap().ok);
        t.join().unwrap();
        assert!(send("127.0.0.1", port, &req("", "health", &[]), to).is_err());
    }

    #[test]
    fn bad_token_is_rejected() {
        let (port, t) = start(Some("secret"));
        let to = Some(Duration::from_secs(5));
        let r = send("127.0.0.1", port, &req("wrong", "run", &["x"]), to).unwrap();
        assert!(!r.ok);
        assert_eq!(r.message, "unauthorized");
        assert!(send("127.0.0.1", port, &req("secret", "shutdown", &[]), to).unwrap().ok);
        t.join().unwrap();
    }
}
