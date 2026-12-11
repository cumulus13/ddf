//! Configuration: `ddf.ini` parsing, typed settings and environment overrides.
//!
//! Lookup order for the INI file (first existing wins):
//!
//! 1. the path passed explicitly (`--config`),
//! 2. `$DDF_CONFIG`,
//! 3. `./ddf.ini`,
//! 4. `<config dir>/ddf/ddf.ini` (`~/.config/ddf/ddf.ini`, `%APPDATA%\ddf\ddf.ini`),
//! 5. `ddf.ini` next to the executable (the location the Python version used).
//!
//! Secrets such as the Redis password may (and should) come from the environment
//! (`REDIS_PASSWORD`) instead of the file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::error::{DdfError, IoContext, Result};
use crate::util;

// ---------------------------------------------------------------------------
// INI parser
// ---------------------------------------------------------------------------

/// A parsed INI document: `section -> key -> value`. Keys are lower-cased.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Ini {
    sections: BTreeMap<String, BTreeMap<String, String>>,
}

fn unquote(v: &str) -> &str {
    let v = v.trim();
    for q in ['"', '\''] {
        if v.len() >= 2 && v.starts_with(q) && v.ends_with(q) {
            return &v[1..v.len() - 1];
        }
    }
    v
}

/// `file = C:\x` given key `file` → `Some("C:\x")`.
fn strip_repeated_key<'a>(key: &str, value: &'a str) -> Option<&'a str> {
    let v = value.trim_start();
    let head = v.get(..key.len())?;
    if !head.eq_ignore_ascii_case(key) {
        return None;
    }
    let rest = v[key.len()..].trim_start();
    rest.strip_prefix('=').or_else(|| rest.strip_prefix(':'))
}

/// Section-name suffixes that make a section platform specific.
pub const PLATFORM_SUFFIXES: [&str; 4] = ["windows", "linux", "macos", "unix"];

impl Ini {
    /// Merge platform sections: `[sec.unix]` then `[sec.<os>]` override `[sec]`; sections for
    /// other platforms are dropped. `active` is ordered from least to most specific.
    pub fn for_platform(&self, active: &[&str]) -> Self {
        let split = |name: &str| -> Option<(String, String)> {
            let (base, suf) = name.rsplit_once('.')?;
            PLATFORM_SUFFIXES.contains(&suf).then(|| (base.to_string(), suf.to_string()))
        };
        let mut out = Self::default();
        for (name, kv) in &self.sections {
            if split(name).is_none() {
                out.sections.insert(name.clone(), kv.clone());
            }
        }
        for plat in active {
            for (name, kv) in &self.sections {
                if let Some((base, suf)) = split(name) {
                    if suf == *plat {
                        let target = out.sections.entry(base).or_default();
                        for (k, v) in kv {
                            if !v.trim().is_empty() {
                                target.insert(k.clone(), v.clone());
                            }
                        }
                    }
                }
            }
        }
        out
    }

    /// Parse INI text. Comments start with `#` or `;`; both `key = value` and `key: value` work.
    pub fn parse(text: &str) -> Result<Self> {
        let mut ini = Self::default();
        let mut section: Option<String> = None;
        for (idx, raw) in text.lines().enumerate() {
            let line = raw.trim().trim_start_matches('\u{feff}');
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if let Some(rest) = line.strip_prefix('[') {
                let name = rest.strip_suffix(']').ok_or_else(|| {
                    DdfError::config(format!("line {}: unterminated section header", idx + 1))
                })?;
                let name = name.trim().to_string();
                ini.sections.entry(name.clone()).or_default();
                section = Some(name);
                continue;
            }
            let Some(pos) = line.find(['=', ':']) else {
                return Err(DdfError::config(format!("line {}: expected `key = value`", idx + 1)));
            };
            let Some(sec) = section.as_ref() else {
                return Err(DdfError::config(format!("line {}: key outside of a [section]", idx + 1)));
            };
            let key = line[..pos].trim().to_ascii_lowercase();
            let mut value = unquote(&line[pos + 1..]).to_string();
            if let Some(rest) = strip_repeated_key(&key, &value) {
                // tolerate the common typo `file = file = C:\x`
                value = unquote(rest).to_string();
            }
            ini.sections.entry(sec.clone()).or_default().insert(key, value);
        }
        Ok(ini)
    }

    /// Raw value of `key` in `section`.
    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        self.sections.get(section)?.get(&key.to_ascii_lowercase()).map(String::as_str)
    }

    /// Non-empty value.
    pub fn get_nonempty(&self, section: &str, key: &str) -> Option<&str> {
        self.get(section, key).filter(|v| !v.trim().is_empty())
    }

    /// Comma separated list (`a, b ,c` -> `["a","b","c"]`).
    pub fn get_list(&self, section: &str, key: &str) -> Vec<String> {
        self.get(section, key)
            .map(|v| v.split(',').map(|s| unquote(s).to_string()).filter(|s| !s.is_empty()).collect())
            .unwrap_or_default()
    }

    /// Boolean value (`1/true/yes/on`).
    pub fn get_bool(&self, section: &str, key: &str) -> Option<bool> {
        self.get_nonempty(section, key).map(util::is_truthy)
    }

    /// Number of sections.
    pub fn section_count(&self) -> usize {
        self.sections.len()
    }
}

// ---------------------------------------------------------------------------
// Typed settings
// ---------------------------------------------------------------------------

/// Which parse-cache backend to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheBackend {
    /// No caching.
    None,
    /// JSON files in the cache directory (replaces the Python pickle backend).
    File,
    /// Redis (requires the `redis-cache` cargo feature).
    Redis,
}

impl CacheBackend {
    /// Parse a configured backend name. Legacy names are mapped; the second tuple
    /// element is a human readable note when a legacy alias was translated.
    pub fn parse(name: &str) -> (Self, Option<String>) {
        match name.trim().to_ascii_lowercase().as_str() {
            "none" | "off" | "disabled" | "false" => (Self::None, None),
            "file" | "json" => (Self::File, None),
            "pickle" => (Self::File, Some("backend `pickle` is now `file`".into())),
            "memcached" | "memcached_pickle" => (
                Self::File,
                Some("memcached is not supported by the Rust version; using the `file` backend".into()),
            ),
            "redis" | "redis_pickle" => (Self::Redis, None),
            other => (Self::File, Some(format!("unknown cache backend `{other}`; using `file`"))),
        }
    }
}

/// `[cache]` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheSettings {
    /// Selected backend.
    pub backend: CacheBackend,
    /// Warning produced while parsing the backend name.
    pub backend_note: Option<String>,
    /// Master switch.
    pub enabled: bool,
    /// Time to live in seconds (`None` = never expires).
    pub ttl: Option<u64>,
    /// Redis host.
    pub redis_host: String,
    /// Redis port.
    pub redis_port: u16,
    /// Redis password (prefer `REDIS_PASSWORD`).
    pub redis_password: Option<String>,
    /// Redis database number.
    pub redis_db: u32,
    /// Directory for the file backend.
    pub dir: PathBuf,
}

impl Default for CacheSettings {
    fn default() -> Self {
        Self {
            backend: CacheBackend::File,
            backend_note: None,
            enabled: true,
            ttl: Some(3600),
            redis_host: "localhost".into(),
            redis_port: 6379,
            redis_password: None,
            redis_db: 0,
            dir: util::cache_dir(),
        }
    }
}

/// `[server]` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerSettings {
    /// Forward editing commands to the background server automatically.
    pub active: bool,
    /// Bind / connect host.
    pub host: String,
    /// Bind / connect port.
    pub port: u16,
    /// Optional shared secret required in every request.
    pub token: Option<String>,
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self { active: false, host: "127.0.0.1".into(), port: 9876, token: None }
    }
}

/// `[docker]` settings, exported as environment variables for child processes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DockerSettings {
    /// `DOCKER_HOST`.
    pub host: Option<String>,
    /// Port appended to a bare host (default 2375, or `tls_port` when TLS is on).
    pub port: Option<String>,
    /// TLS port (default 2376).
    pub tls_port: Option<String>,
    /// `DOCKER_TLS_VERIFY`.
    pub tls_verify: Option<String>,
    /// `DOCKER_CERT_PATH`.
    pub cert_path: Option<String>,
    /// `DOCKER_API_VERSION`.
    pub api_version: Option<String>,
}

impl DockerSettings {
    /// Environment variables to pass to child processes.
    pub fn env(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        if let Some(host) = &self.host {
            let mut host = host.clone();
            if !host.contains(':') {
                let port = if self.tls_verify.is_some() {
                    self.tls_port.as_deref().unwrap_or("2376")
                } else {
                    self.port.as_deref().unwrap_or("2375")
                };
                host = format!("{host}:{port}");
            }
            out.push(("DOCKER_HOST".to_string(), host));
        }
        if let Some(v) = &self.tls_verify {
            out.push(("DOCKER_TLS_VERIFY".to_string(), v.clone()));
        }
        if let Some(v) = &self.cert_path {
            out.push(("DOCKER_CERT_PATH".to_string(), v.clone()));
        }
        if let Some(v) = &self.api_version {
            out.push(("DOCKER_API_VERSION".to_string(), v.clone()));
        }
        out
    }
}

/// `[backup]` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSettings {
    /// Backup directory.
    pub directory: PathBuf,
    /// Keep at most this many backups per file (`0` = unlimited).
    pub keep: usize,
}

impl Default for BackupSettings {
    fn default() -> Self {
        Self { directory: util::data_dir().join("backups"), keep: 0 }
    }
}

/// `[notify]` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifySettings {
    /// Native desktop notifications (`notify-send`, `osascript`, PowerShell).
    pub desktop: bool,
    /// Growl / GNTP notifications.
    pub growl: bool,
    /// GNTP host.
    pub growl_host: String,
    /// GNTP port.
    pub growl_port: u16,
}

impl Default for NotifySettings {
    fn default() -> Self {
        Self { desktop: true, growl: true, growl_host: "127.0.0.1".into(), growl_port: 23053 }
    }
}

/// Complete, typed configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    /// INI file the settings came from (if any).
    pub source: Option<PathBuf>,
    /// `[docker-compose] file`.
    pub compose_file: Option<PathBuf>,
    /// `[docker-compose] root_path`.
    pub root_path: Option<PathBuf>,
    /// `[docker-compose] bin` (e.g. `docker compose`); detected when empty.
    pub compose_bin: Option<String>,
    /// `[shell] names`: shells tried by `-x` before the defaults.
    pub shells: Vec<String>,
    /// `[shell] user`: default `-u` for `-x`.
    pub shell_user: Option<String>,
    /// `[editor] names`.
    pub editors: Vec<String>,
    /// `[docker]`.
    pub docker: DockerSettings,
    /// `[server]`.
    pub server: ServerSettings,
    /// `[cache]`.
    pub cache: CacheSettings,
    /// `[backup]`.
    pub backup: BackupSettings,
    /// `[notify]`.
    pub notify: NotifySettings,
}

fn parse_num<T: std::str::FromStr>(ini: &Ini, section: &str, key: &str) -> Option<T> {
    ini.get_nonempty(section, key).and_then(|v| v.trim().parse().ok())
}

impl Config {
    /// Build settings from a parsed INI (no environment overrides).
    pub fn from_ini(ini: &Ini) -> Self {
        let active: &[&str] = if cfg!(windows) {
            &["windows"]
        } else if cfg!(target_os = "macos") {
            &["unix", "macos"]
        } else {
            &["unix", "linux"]
        };
        Self::from_ini_for(ini, active)
    }

    /// Like [`Config::from_ini`] for an explicit platform list (tests, `config show`).
    pub fn from_ini_for(ini: &Ini, active: &[&str]) -> Self {
        let merged = ini.for_platform(active);
        let ini = &merged;
        let mut c = Self {
            compose_file: ini.get_nonempty("docker-compose", "file").map(util::expand_tilde),
            root_path: ini.get_nonempty("docker-compose", "root_path").map(util::expand_tilde),
            compose_bin: ini.get_nonempty("docker-compose", "bin").map(str::to_string),
            shells: ini.get_list("shell", "names"),
            shell_user: ini.get_nonempty("shell", "user").map(str::to_string),
            editors: ini.get_list("editor", "names"),
            ..Self::default()
        };

        let s = |k: &str| ini.get_nonempty("docker", k).map(str::to_string);
        c.docker = DockerSettings {
            host: s("host"),
            port: s("port"),
            tls_port: s("tls_port"),
            tls_verify: s("tls_verify"),
            cert_path: s("cert_path"),
            api_version: s("api_version"),
        };

        if let Some(v) = ini.get_bool("server", "active") {
            c.server.active = v;
        }
        if let Some(v) = ini.get_nonempty("server", "host") {
            c.server.host = v.to_string();
        }
        if let Some(v) = parse_num(ini, "server", "port") {
            c.server.port = v;
        }
        c.server.token = ini.get_nonempty("server", "token").map(str::to_string);

        if let Some(name) = ini.get_nonempty("cache", "backend") {
            let (backend, note) = CacheBackend::parse(name);
            c.cache.backend = backend;
            c.cache.backend_note = note;
        }
        if let Some(v) = ini.get_bool("cache", "enabled") {
            c.cache.enabled = v;
        }
        if let Some(v) = ini.get_nonempty("cache", "ttl") {
            c.cache.ttl = v.trim().parse::<u64>().ok().filter(|t| *t > 0);
        }
        if let Some(v) = ini.get_nonempty("cache", "redis_host") {
            c.cache.redis_host = v.to_string();
        }
        if let Some(v) = parse_num(ini, "cache", "redis_port") {
            c.cache.redis_port = v;
        }
        c.cache.redis_password = ini.get_nonempty("cache", "redis_password").map(str::to_string);
        if let Some(v) = parse_num(ini, "cache", "redis_db") {
            c.cache.redis_db = v;
        }
        if let Some(v) = ini.get_nonempty("cache", "directory") {
            c.cache.dir = util::expand_tilde(v);
        }

        if let Some(v) = ini.get_nonempty("backup", "directory") {
            c.backup.directory = util::expand_tilde(v);
        }
        if let Some(v) = parse_num(ini, "backup", "keep") {
            c.backup.keep = v;
        }

        if let Some(v) = ini.get_bool("notify", "desktop") {
            c.notify.desktop = v;
        }
        if let Some(v) = ini.get_bool("notify", "growl") {
            c.notify.growl = v;
        }
        if let Some(v) = ini.get_nonempty("notify", "growl_host") {
            c.notify.growl_host = v.to_string();
        }
        if let Some(v) = parse_num(ini, "notify", "growl_port") {
            c.notify.growl_port = v;
        }
        c
    }

    /// Apply environment overrides (secrets and per-invocation settings win over the file).
    pub fn apply_env(&mut self, get: &dyn Fn(&str) -> Option<String>) {
        let non_empty = |k: &str| get(k).filter(|v| !v.trim().is_empty());
        if let Some(v) = non_empty("DDF_COMPOSE_FILE") {
            self.compose_file = Some(util::expand_tilde(&v));
        }
        if let Some(v) = non_empty("DDF_ROOT_PATH") {
            self.root_path = Some(util::expand_tilde(&v));
        }
        if let Some(v) = non_empty("REDIS_HOST") {
            self.cache.redis_host = v;
        }
        if let Some(v) = non_empty("REDIS_PORT").and_then(|v| v.parse().ok()) {
            self.cache.redis_port = v;
        }
        if let Some(v) = non_empty("REDIS_PASSWORD") {
            self.cache.redis_password = Some(v);
        }
        if let Some(v) = non_empty("REDIS_DB").and_then(|v| v.parse().ok()) {
            self.cache.redis_db = v;
        }
        if let Some(v) = non_empty("DDF_SERVER_TOKEN") {
            self.server.token = Some(v);
        }
        if let Some(v) = non_empty("DDF_BACKUP_DIR") {
            self.backup.directory = util::expand_tilde(&v);
        }
        if let Some(v) = non_empty("DDF_CACHE") {
            if !util::is_truthy(&v) {
                self.cache.enabled = false;
            }
        }
    }

    /// Candidate INI locations in priority order.
    pub fn search_paths() -> Vec<PathBuf> {
        let mut v = Vec::new();
        if let Some(p) = std::env::var_os("DDF_CONFIG").filter(|p| !p.is_empty()) {
            v.push(PathBuf::from(p));
        }
        v.push(PathBuf::from("ddf.ini"));
        v.push(util::config_dir().join("ddf.ini"));
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                v.push(dir.join("ddf.ini"));
            }
        }
        v
    }

    /// Load configuration from disk and the environment.
    ///
    /// `explicit` (from `--config`) must exist; implicit locations are optional.
    pub fn load(explicit: Option<&Path>) -> Result<Self> {
        let path = match explicit {
            Some(p) => {
                if !p.is_file() {
                    return Err(DdfError::config(format!("config file not found: {}", p.display())));
                }
                Some(p.to_path_buf())
            }
            None => Self::search_paths().into_iter().find(|p| p.is_file()),
        };
        let mut cfg = if let Some(p) = &path {
            let text = util::read_text(p)?;
            let ini = Ini::parse(&text).map_err(|e| DdfError::config(format!("{}: {e}", p.display())))?;
            let mut c = Self::from_ini(&ini);
            let abs = std::fs::canonicalize(p)
                .map(|a| crate::pathx::simplify_verbatim(&a))
                .unwrap_or_else(|_| p.clone());
            if let Some(dir) = abs.parent() {
                c.anchor(dir);
            }
            c.source = Some(abs);
            crate::debug!("loaded configuration from {}", p.display());
            c
        } else {
            Self::default()
        };
        cfg.apply_env(&|k| std::env::var(k).ok());
        Ok(cfg)
    }

    /// Make relative paths from the configuration file relative to that file's directory.
    pub fn anchor(&mut self, dir: &Path) {
        let fix = |p: &mut PathBuf| {
            if !p.as_os_str().is_empty() && !p.is_absolute() && !p.to_string_lossy().starts_with(['/', '\\'])
            {
                *p = util::normalize_path(&dir.join(&*p));
            }
        };
        if let Some(p) = self.compose_file.as_mut() {
            fix(p);
        }
        if let Some(p) = self.root_path.as_mut() {
            fix(p);
        }
        fix(&mut self.backup.directory);
        fix(&mut self.cache.dir);
    }

    /// Directory used to resolve Dockerfiles and build contexts: `root_path` when it
    /// is an existing directory, otherwise the directory of the compose file.
    pub fn base_dir(&self, compose_file: &Path) -> PathBuf {
        if let Some(root) = self.root_path.as_ref().filter(|p| p.is_dir()) {
            return root.clone();
        }
        let abs = std::fs::canonicalize(compose_file)
            .map(|a| crate::pathx::simplify_verbatim(&a))
            .unwrap_or_else(|_| compose_file.to_path_buf());
        abs.parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    }

    /// Editors to try in order: configured names, `$VISUAL`, `$EDITOR`, then defaults.
    pub fn editor_candidates(&self) -> Vec<String> {
        let mut v = self.editors.clone();
        for var in ["VISUAL", "EDITOR"] {
            if let Ok(e) = std::env::var(var) {
                if !e.trim().is_empty() && !v.contains(&e) {
                    v.push(e);
                }
            }
        }
        let defaults: &[&str] = if cfg!(windows) {
            &["nano", "nvim", "vim", "code", "notepad++", "notepad"]
        } else {
            &["nano", "nvim", "vim", "vi"]
        };
        for d in defaults {
            if !v.iter().any(|e| e == d) {
                v.push((*d).to_string());
            }
        }
        v
    }
}

/// File names recognised as compose files, in Docker Compose's own priority order.
pub const COMPOSE_FILE_NAMES: [&str; 4] =
    ["compose.yaml", "compose.yml", "docker-compose.yaml", "docker-compose.yml"];

/// Walk up from `start` looking for a compose file.
pub fn discover_compose_file(start: &Path) -> Option<PathBuf> {
    let mut dir = Some(start);
    while let Some(d) = dir {
        for name in COMPOSE_FILE_NAMES {
            let cand = d.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
        dir = d.parent();
    }
    None
}

/// Accept a file or a directory (then the compose file inside it is used).
fn file_or_dir(p: &Path) -> Result<PathBuf> {
    let p = util::expand_tilde(&p.to_string_lossy());
    if p.is_dir() {
        for name in COMPOSE_FILE_NAMES {
            let cand = p.join(name);
            if cand.is_file() {
                return Ok(cand);
            }
        }
        return Err(DdfError::not_found(format!("No compose file found in directory {}.", p.display())));
    }
    Ok(p)
}

/// Decide which compose file to operate on: CLI flag, configuration, then discovery.
pub fn resolve_compose_file(cli: Option<&Path>, cfg: &Config) -> Result<PathBuf> {
    if let Some(p) = cli {
        return file_or_dir(p);
    }
    if let Some(p) = &cfg.compose_file {
        return file_or_dir(p);
    }
    let cwd = std::env::current_dir().ctx(|| "determining current directory".to_string())?;
    discover_compose_file(&cwd).ok_or_else(|| {
        DdfError::not_found(
            "No compose file found. Use -c/--file, set [docker-compose] file in ddf.ini \
             (see `ddf config init`), or export DDF_COMPOSE_FILE.",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    const SAMPLE: &str = r#"
; comment
[docker-compose]
file = /srv/compose/docker-compose.yml
root_path =

[editor]
names = "scite", nvim ,  nano

[docker]
host = tcp://10.0.0.5
tls_verify =

[server]
active = 1
port = 9999

[cache]
backend = memcached
ttl = 300
redis_host = cache.local
redis_port = 6380
enabled = false

[backup]
keep = 5
"#;

    #[test]
    fn ini_parses_sections_lists_and_quotes() {
        let ini = Ini::parse(SAMPLE).unwrap();
        assert_eq!(ini.get("docker-compose", "file"), Some("/srv/compose/docker-compose.yml"));
        assert_eq!(ini.get_nonempty("docker-compose", "root_path"), None);
        assert_eq!(ini.get_list("editor", "names"), vec!["scite", "nvim", "nano"]);
        assert_eq!(ini.get_bool("server", "active"), Some(true));
        assert_eq!(ini.get("SERVER", "port"), None, "section names are case-sensitive");
        assert_eq!(ini.get("server", "PORT"), Some("9999"), "keys are case-insensitive");
    }

    #[test]
    fn ini_errors_are_reported_with_line_numbers() {
        let e = Ini::parse("[a]\nnot a pair").unwrap_err().to_string();
        assert!(e.contains("line 2"), "{e}");
        assert!(Ini::parse("k = v").is_err());
        assert!(Ini::parse("[broken").is_err());
    }

    #[test]
    fn typed_config_from_ini() {
        let cfg = Config::from_ini(&Ini::parse(SAMPLE).unwrap());
        assert_eq!(cfg.compose_file, Some(PathBuf::from("/srv/compose/docker-compose.yml")));
        assert_eq!(cfg.root_path, None);
        assert_eq!(cfg.editors, vec!["scite", "nvim", "nano"]);
        assert!(cfg.server.active);
        assert_eq!(cfg.server.port, 9999);
        assert_eq!(cfg.cache.backend, CacheBackend::File);
        assert!(cfg.cache.backend_note.as_deref().unwrap().contains("memcached"));
        assert!(!cfg.cache.enabled);
        assert_eq!(cfg.cache.ttl, Some(300));
        assert_eq!(cfg.cache.redis_port, 6380);
        assert_eq!(cfg.backup.keep, 5);
        assert_eq!(cfg.docker.env(), vec![("DOCKER_HOST".to_string(), "tcp://10.0.0.5".to_string())]);
    }

    #[test]
    fn env_overrides_win() {
        let mut cfg = Config::from_ini(&Ini::parse(SAMPLE).unwrap());
        let env: BTreeMap<&str, &str> = [
            ("REDIS_PASSWORD", "s3cret"),
            ("REDIS_HOST", "10.1.1.1"),
            ("REDIS_PORT", "7000"),
            ("DDF_COMPOSE_FILE", "/tmp/x.yml"),
            ("DDF_SERVER_TOKEN", "tok"),
        ]
        .into_iter()
        .collect();
        cfg.apply_env(&|k| env.get(k).map(|v| (*v).to_string()));
        assert_eq!(cfg.cache.redis_password.as_deref(), Some("s3cret"));
        assert_eq!(cfg.cache.redis_host, "10.1.1.1");
        assert_eq!(cfg.cache.redis_port, 7000);
        assert_eq!(cfg.compose_file, Some(PathBuf::from("/tmp/x.yml")));
        assert_eq!(cfg.server.token.as_deref(), Some("tok"));
    }

    #[test]
    fn docker_env_appends_default_ports() {
        let d = DockerSettings { host: Some("10.0.0.1".into()), ..DockerSettings::default() };
        assert_eq!(d.env()[0].1, "10.0.0.1:2375");
        let d = DockerSettings {
            host: Some("10.0.0.1".into()),
            tls_verify: Some("1".into()),
            ..DockerSettings::default()
        };
        assert_eq!(d.env()[0].1, "10.0.0.1:2376");
    }

    #[test]
    fn legacy_cache_backends_are_mapped() {
        assert_eq!(CacheBackend::parse("redis_pickle").0, CacheBackend::Redis);
        assert_eq!(CacheBackend::parse("pickle").0, CacheBackend::File);
        assert_eq!(CacheBackend::parse("none").0, CacheBackend::None);
        assert!(CacheBackend::parse("bogus").1.is_some());
    }

    #[test]
    fn discovery_walks_up_and_respects_priority() {
        let dir = TempDir::new();
        dir.write("a/b/c/.keep", "");
        dir.write("a/docker-compose.yml", "services: {}");
        dir.write("a/compose.yaml", "services: {}");
        let found = discover_compose_file(&dir.path().join("a/b/c")).unwrap();
        assert_eq!(found, dir.path().join("a/compose.yaml"));
        assert!(discover_compose_file(&dir.path().join("a/b/c").join("none")).is_some());
    }

    #[test]
    fn base_dir_prefers_existing_root_path() {
        let dir = TempDir::new();
        let compose = dir.write("proj/docker-compose.yml", "services: {}");
        let mut cfg = Config::default();
        let base = cfg.base_dir(&compose);
        assert_eq!(base, std::fs::canonicalize(dir.path().join("proj")).unwrap());
        cfg.root_path = Some(dir.path().to_path_buf());
        assert_eq!(cfg.base_dir(&compose), dir.path());
        cfg.root_path = Some(dir.path().join("missing"));
        assert_eq!(cfg.base_dir(&compose), base);
    }

    #[test]
    fn explicit_config_must_exist() {
        let e = Config::load(Some(Path::new("/definitely/not/here.ini"))).unwrap_err();
        assert!(e.to_string().contains("not found"));
    }

    #[test]
    fn repeated_key_typo_is_tolerated() {
        let ini = Ini::parse("[docker-compose]\nfile = file = C:\\PROJECTS\\docker-compose.yml\nroot_path = \"root_path: c:\\P\"\n").unwrap();
        assert_eq!(ini.get("docker-compose", "file"), Some("C:\\PROJECTS\\docker-compose.yml"));
        assert_eq!(ini.get("docker-compose", "root_path"), Some("c:\\P"));
        let ini = Ini::parse("[a]\nfile = filename.yml\n").unwrap();
        assert_eq!(ini.get("a", "file"), Some("filename.yml"));
    }

    #[test]
    fn platform_sections_override_base() {
        let ini = Ini::parse("[docker-compose]\nfile = base.yml\nroot_path = /r\n[docker-compose.windows]\nfile = C:\\w.yml\n[docker-compose.linux]\nfile = /l.yml\n[docker-compose.unix]\nfile = /u.yml\nroot_path =\n").unwrap();
        let w = Config::from_ini_for(&ini, &["windows"]);
        assert_eq!(w.compose_file, Some(PathBuf::from("C:\\w.yml")));
        let l = Config::from_ini_for(&ini, &["unix", "linux"]);
        assert_eq!(l.compose_file, Some(PathBuf::from("/l.yml")));
        assert_eq!(l.root_path, Some(PathBuf::from("/r"))); // empty override is ignored
        let m = Config::from_ini_for(&ini, &["unix", "macos"]);
        assert_eq!(m.compose_file, Some(PathBuf::from("/u.yml")));
        assert_eq!(Config::from_ini_for(&ini, &[]).compose_file, Some(PathBuf::from("base.yml")));
    }

    #[test]
    fn relative_config_paths_are_anchored_to_the_ini_directory() {
        let mut c = Config {
            compose_file: Some(PathBuf::from("../x/c.yml")),
            root_path: Some(PathBuf::from("/abs")),
            ..Config::default()
        };
        c.anchor(Path::new("/etc/ddf"));
        assert_eq!(c.compose_file, Some(PathBuf::from("/etc/x/c.yml")));
        assert_eq!(c.root_path, Some(PathBuf::from("/abs")));
    }

    #[test]
    fn compose_file_may_be_a_directory() {
        let dir = TempDir::new();
        dir.write("proj/docker-compose.yml", "services: {}\n");
        dir.write("empty/readme.txt", "x");
        let ok = resolve_compose_file(Some(&dir.path().join("proj")), &Config::default()).unwrap();
        assert!(ok.ends_with("docker-compose.yml"));
        let err = resolve_compose_file(Some(&dir.path().join("empty")), &Config::default()).unwrap_err();
        assert!(err.to_string().starts_with("No compose file found in directory"));
        // quotes and ~ in the CLI value are cleaned up too
        let quoted = format!("\"{}\"", dir.path().join("proj").join("docker-compose.yml").display());
        let q = resolve_compose_file(Some(Path::new(&quoted)), &Config::default()).unwrap();
        assert!(q.is_file());
    }
}
