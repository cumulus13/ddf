//! Parse cache for compose files.
//!
//! Parsing a compose file is cheap, but the original tool advertised an "intelligent
//! caching" layer (Redis / Memcached / pickle). The Rust version keeps the idea with
//! two honest backends:
//!
//! * **file** (default) - JSON snapshots in the cache directory (replaces *pickle*),
//! * **redis** - shared cache, behind the `redis-cache` cargo feature.
//!
//! Entries are keyed by the SHA-256 of the compose file *content*, so a changed file
//! can never serve stale data; TTL and explicit invalidation are layered on top.
//! Memcached is no longer supported (configured values fall back to `file`).
//! Mutating commands always parse the file fresh and never read from the cache.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::config::{CacheBackend, CacheSettings};
use crate::util;

/// Storage backend abstraction (bytes in, bytes out).
pub trait Backend: Send + Sync {
    /// Short name used in diagnostics.
    fn name(&self) -> &'static str;
    /// Fetch raw bytes.
    fn get(&self, key: &str) -> Option<Vec<u8>>;
    /// Store raw bytes; `ttl` is advisory (the cache layer also embeds an expiry).
    fn set(&self, key: &str, value: &[u8], ttl: Option<u64>) -> bool;
    /// Delete one key.
    fn delete(&self, key: &str) -> bool;
    /// Delete every key starting with `prefix`; returns how many were removed.
    fn invalidate_prefix(&self, prefix: &str) -> usize;
    /// Delete everything owned by DDF; returns how many entries were removed.
    fn flush(&self) -> usize;
}

fn sanitize(key: &str) -> String {
    key.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' })
        .collect()
}

/// JSON files on disk.
pub struct FileBackend {
    dir: PathBuf,
}

impl FileBackend {
    /// Use `dir` (created lazily) for entries.
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{}.json", sanitize(key)))
    }
}

impl Backend for FileBackend {
    fn name(&self) -> &'static str {
        "file"
    }

    fn get(&self, key: &str) -> Option<Vec<u8>> {
        fs::read(self.path(key)).ok()
    }

    fn set(&self, key: &str, value: &[u8], _ttl: Option<u64>) -> bool {
        if fs::create_dir_all(&self.dir).is_err() {
            return false;
        }
        util::atomic_write(&self.path(key), value).is_ok()
    }

    fn delete(&self, key: &str) -> bool {
        fs::remove_file(self.path(key)).is_ok()
    }

    fn invalidate_prefix(&self, prefix: &str) -> usize {
        let prefix = sanitize(prefix);
        self.remove_matching(|name| name.starts_with(&prefix))
    }

    fn flush(&self) -> usize {
        self.remove_matching(|_| true)
    }
}

impl FileBackend {
    fn remove_matching(&self, pred: impl Fn(&str) -> bool) -> usize {
        let Ok(rd) = fs::read_dir(&self.dir) else { return 0 };
        let mut n = 0;
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".json") && pred(&name) && fs::remove_file(entry.path()).is_ok() {
                n += 1;
            }
        }
        n
    }
}

/// Percent-encode a URL userinfo component.
pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Build the `redis://` URL for the given settings.
pub fn redis_url(s: &CacheSettings) -> String {
    let auth = s.redis_password.as_ref().map(|p| format!(":{}@", url_encode(p))).unwrap_or_default();
    format!("redis://{auth}{}:{}/{}", s.redis_host, s.redis_port, s.redis_db)
}

#[cfg(feature = "redis-cache")]
mod redis_backend {
    use super::Backend;
    use std::time::Duration;

    const NS: &str = "ddf:";

    pub struct RedisBackend {
        client: redis::Client,
    }

    impl RedisBackend {
        pub fn connect(url: &str) -> Result<Self, String> {
            let client = redis::Client::open(url).map_err(|e| e.to_string())?;
            let mut con =
                client.get_connection_with_timeout(Duration::from_secs(1)).map_err(|e| e.to_string())?;
            redis::cmd("PING").query::<String>(&mut con).map_err(|e| e.to_string())?;
            Ok(Self { client })
        }

        fn con(&self) -> Option<redis::Connection> {
            let con = self.client.get_connection_with_timeout(Duration::from_secs(1)).ok()?;
            let _ = con.set_read_timeout(Some(Duration::from_secs(2)));
            Some(con)
        }
    }

    impl Backend for RedisBackend {
        fn name(&self) -> &'static str {
            "redis"
        }

        fn get(&self, key: &str) -> Option<Vec<u8>> {
            let mut con = self.con()?;
            let mut cmd = redis::cmd("GET");
            cmd.arg(format!("{NS}{key}"));
            cmd.query::<Option<Vec<u8>>>(&mut con).ok().flatten()
        }

        fn set(&self, key: &str, value: &[u8], ttl: Option<u64>) -> bool {
            let Some(mut con) = self.con() else { return false };
            // let mut cmd = match ttl {
            //     Some(t) => {
            //         let mut c = redis::cmd("SETEX");
            //         c.arg(format!("{NS}{key}")).arg(t).arg(value);
            //         c
            //     }
            //     None => {
            //         let mut c = redis::cmd("SET");
            //         c.arg(format!("{NS}{key}")).arg(value);
            //         c
            //     }
            // };
            let mut cmd = if let Some(t) = ttl {
                let mut c = redis::cmd("SETEX");
                c.arg(format!("{NS}{key}")).arg(t).arg(value);
                c
            } else {
                let mut c = redis::cmd("SET");
                c.arg(format!("{NS}{key}")).arg(value);
                c
            };

            cmd.query::<()>(&mut con).is_ok()
        }

        fn delete(&self, key: &str) -> bool {
            let Some(mut con) = self.con() else { return false };
            let mut cmd = redis::cmd("DEL");
            cmd.arg(format!("{NS}{key}"));
            cmd.query::<u64>(&mut con).map(|n| n > 0).unwrap_or(false)
        }

        fn invalidate_prefix(&self, prefix: &str) -> usize {
            let Some(mut con) = self.con() else { return 0 };
            let mut keys_cmd = redis::cmd("KEYS");
            keys_cmd.arg(format!("{NS}{prefix}*"));
            let keys: Vec<String> = keys_cmd.query(&mut con).unwrap_or_default();
            let mut n = 0;
            for k in keys {
                let mut del = redis::cmd("DEL");
                del.arg(k);
                if del.query::<u64>(&mut con).map(|c| c > 0).unwrap_or(false) {
                    n += 1;
                }
            }
            n
        }

        fn flush(&self) -> usize {
            self.invalidate_prefix("")
        }
    }
}

/// Cache facade used by the rest of the program.
pub struct Cache {
    backend: Option<Box<dyn Backend>>,
    ttl: Option<u64>,
}

impl Cache {
    /// A cache that stores nothing.
    pub fn disabled() -> Self {
        Self { backend: None, ttl: None }
    }

    /// File cache in `dir`.
    pub fn file(dir: PathBuf, ttl: Option<u64>) -> Self {
        Self { backend: Some(Box::new(FileBackend::new(dir))), ttl }
    }

    /// Build from configuration, falling back to the file backend when Redis is unavailable.
    pub fn from_settings(s: &CacheSettings) -> Self {
        if !s.enabled || s.backend == CacheBackend::None {
            return Self::disabled();
        }
        if let Some(note) = &s.backend_note {
            crate::warn!("cache: {note}");
        }
        if s.backend == CacheBackend::Redis {
            #[cfg(feature = "redis-cache")]
            match redis_backend::RedisBackend::connect(&redis_url(s)) {
                Ok(b) => {
                    crate::info!("redis cache connected: {}:{}", s.redis_host, s.redis_port);
                    return Self { backend: Some(Box::new(b)), ttl: s.ttl };
                }
                Err(e) => crate::warn!("redis unavailable ({e}); falling back to the file cache"),
            }
            #[cfg(not(feature = "redis-cache"))]
            crate::warn!("built without the `redis-cache` feature; using the file cache");
        }
        Self::file(s.dir.clone(), s.ttl)
    }

    /// Is a backend active?
    pub fn is_enabled(&self) -> bool {
        self.backend.is_some()
    }

    /// Name of the active backend (`"none"` when disabled).
    pub fn backend_name(&self) -> &'static str {
        self.backend.as_ref().map_or("none", |b| b.name())
    }

    fn now() -> u64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
    }

    /// Fetch a JSON value, honouring the embedded expiry.
    pub fn get_json(&self, key: &str) -> Option<Value> {
        let backend = self.backend.as_ref()?;
        let bytes = backend.get(key)?;
        let envelope: Value = serde_json::from_slice(&bytes).ok()?;
        if let Some(exp) = envelope.get("exp").and_then(Value::as_u64) {
            if Self::now() > exp {
                backend.delete(key);
                crate::debug!("cache expired: {key}");
                return None;
            }
        }
        envelope.get("data").cloned()
    }

    /// Store a JSON value.
    pub fn set_json(&self, key: &str, data: &Value) -> bool {
        let Some(backend) = self.backend.as_ref() else { return false };
        let exp = self.ttl.map(|t| Self::now() + t);
        let envelope = json!({ "exp": exp, "data": data.clone() });
        let Ok(bytes) = serde_json::to_vec(&envelope) else { return false };
        backend.set(key, &bytes, self.ttl)
    }

    /// Delete a key.
    pub fn delete(&self, key: &str) -> bool {
        self.backend.as_ref().is_some_and(|b| b.delete(key))
    }

    /// Delete all keys with `prefix`.
    pub fn invalidate_prefix(&self, prefix: &str) -> usize {
        self.backend.as_ref().map_or(0, |b| b.invalidate_prefix(prefix))
    }

    /// Delete every cache entry.
    pub fn flush(&self) -> usize {
        self.backend.as_ref().map_or(0, |b| b.flush())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn file_cache_roundtrip_and_invalidation() {
        let dir = TempDir::new();
        let c = Cache::file(dir.path().join("c"), Some(60));
        assert!(c.get_json("doc:v1:abc").is_none());
        assert!(c.set_json("doc:v1:abc", &json!({"services": json!({"web": json!({"image": "nginx"})})})));
        assert!(c.set_json("other:key", &json!(1)));
        let got = c.get_json("doc:v1:abc").unwrap();
        assert_eq!(
            got.get("services")
                .and_then(|s| s.get("web"))
                .and_then(|w| w.get("image"))
                .and_then(Value::as_str),
            Some("nginx")
        );
        assert_eq!(c.invalidate_prefix("doc:"), 1);
        assert!(c.get_json("doc:v1:abc").is_none());
        assert!(c.get_json("other:key").is_some());
        assert_eq!(c.flush(), 1);
    }

    #[test]
    fn expired_entries_are_dropped() {
        let dir = TempDir::new();
        let backend = FileBackend::new(dir.path().to_path_buf());
        let stale = json!({"exp": 1, "data": "old"});
        assert!(backend.set("k", &serde_json::to_vec(&stale).unwrap(), None));
        let c = Cache { backend: Some(Box::new(backend)), ttl: None };
        assert!(c.get_json("k").is_none());
        assert!(c.get_json("k").is_none());
    }

    #[test]
    fn disabled_cache_is_inert() {
        let c = Cache::disabled();
        assert!(!c.set_json("a", &json!(1)));
        assert!(c.get_json("a").is_none());
        assert_eq!(c.backend_name(), "none");
        assert_eq!(c.flush(), 0);
    }

    #[test]
    fn keys_are_sanitised_for_file_names() {
        assert_eq!(sanitize("doc:v1:../../etc/passwd"), "doc_v1_.._.._etc_passwd");
    }

    #[test]
    fn redis_url_encodes_password() {
        let s = CacheSettings {
            redis_password: Some("p@ss:w/rd".into()),
            redis_host: "h".into(),
            redis_port: 1,
            redis_db: 2,
            ..CacheSettings::default()
        };
        assert_eq!(redis_url(&s), "redis://:p%40ss%3Aw%2Frd@h:1/2");
        let s = CacheSettings { redis_password: None, ..s };
        assert_eq!(redis_url(&s), "redis://h:1/2");
    }

    #[test]
    fn settings_select_backend() {
        let off = CacheSettings { enabled: false, ..CacheSettings::default() };
        assert!(!Cache::from_settings(&off).is_enabled());
        let none = CacheSettings { backend: CacheBackend::None, ..CacheSettings::default() };
        assert!(!Cache::from_settings(&none).is_enabled());
        let dir = TempDir::new();
        let file = CacheSettings { dir: dir.path().to_path_buf(), ..CacheSettings::default() };
        assert_eq!(Cache::from_settings(&file).backend_name(), "file");
    }
}
