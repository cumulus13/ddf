//! The compose document model: loading (with caching), saving (with backups) and the
//! structural operations behind `-n`, `-rn`, `-rm`, `-dd` and `-sd`.

use std::fs;
use std::path::{Path, PathBuf};

use crate::backup::BackupManager;
use crate::cache::Cache;
use crate::error::{DdfError, IoContext, Result};
use crate::util;
use crate::yaml::{self, Mapping, Value};

const CACHE_VERSION: &str = "v1";

/// Validate a service name (alphanumerics, `-`, `_`, `.`; at most 255 chars).
pub fn validate_service_name(name: &str) -> Result<&str> {
    if name.is_empty() {
        return Err(DdfError::invalid("Service name cannot be empty"));
    }
    if name.chars().count() > 255 {
        return Err(DdfError::invalid("Service name too long (max 255 characters)"));
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')) {
        return Err(DdfError::invalid(format!(
            "Invalid service name: {name}. Only alphanumeric, dash, underscore, and dot allowed."
        )));
    }
    Ok(name)
}

/// A parsed compose file.
#[derive(Debug, Clone)]
pub struct ComposeFile {
    path: PathBuf,
    doc: Value,
    hash: String,
}

impl ComposeFile {
    fn read_checked(path: &Path) -> Result<Vec<u8>> {
        if !path.is_file() {
            let shown = if path.is_absolute() {
                path.to_path_buf()
            } else {
                std::env::current_dir()
                    .map_or_else(|_| path.to_path_buf(), |c| util::normalize_path(&c.join(path)))
            };
            return Err(DdfError::not_found(format!(
                "The file {} does not exist. (Check `ddf config show` for the configured path.)",
                shown.display()
            )));
        }
        let bytes = fs::read(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                DdfError::invalid(format!("The file {} is not readable.", path.display()))
            } else {
                DdfError::io(format!("reading {}", path.display()), e)
            }
        })?;
        if bytes.is_empty() {
            return Err(DdfError::invalid(format!("The file {} is empty.", path.display())));
        }
        Ok(bytes)
    }

    fn parse_bytes(path: &Path, bytes: &[u8]) -> Result<Value> {
        let text = std::str::from_utf8(bytes).map_err(|e| {
            DdfError::invalid(format!("The file {} has invalid encoding: {e}", path.display()))
        })?;
        let doc = yaml::parse(text).map_err(|e| {
            DdfError::Yaml(format!("The file {} is not a valid YAML file: {e}", path.display()))
        })?;
        match doc {
            Value::Mapping(ref m) if !m.is_empty() => Ok(doc),
            _ => Err(DdfError::invalid(format!(
                "The file {} is empty or not a valid YAML mapping.",
                path.display()
            ))),
        }
    }

    /// Load through the parse cache (read-only commands).
    pub fn load(path: &Path, cache: &Cache) -> Result<Self> {
        let bytes = Self::read_checked(path)?;
        let hash = util::sha256_hex(&bytes);
        let key = format!("doc:{CACHE_VERSION}:{hash}");
        if let Some(json) = cache.get_json(&key) {
            crate::debug!("cache hit for {} ({})", path.display(), cache.backend_name());
            return Ok(Self { path: path.to_path_buf(), doc: yaml::from_json(&json), hash });
        }
        crate::debug!("cache miss for {}", path.display());
        let doc = Self::parse_bytes(path, &bytes)?;
        cache.set_json(&key, &yaml::to_json(&doc));
        Ok(Self { path: path.to_path_buf(), doc, hash })
    }

    /// Load straight from disk (mutating commands - never trust a cache before writing).
    pub fn load_fresh(path: &Path) -> Result<Self> {
        let bytes = Self::read_checked(path)?;
        let hash = util::sha256_hex(&bytes);
        let doc = Self::parse_bytes(path, &bytes)?;
        Ok(Self { path: path.to_path_buf(), doc, hash })
    }

    /// Build from an already assembled document (used for merged multi-file projects).
    pub(crate) fn from_parts(path: &Path, doc: Value, hash: String) -> Self {
        Self { path: path.to_path_buf(), doc, hash }
    }

    /// Update references to service `old` after it was renamed in another file.
    /// Returns the number of updated references.
    pub fn rename_references(&mut self, old: &str, new: &str) -> usize {
        let mut n = 0;
        if matches!(self.doc.get("services"), Some(Value::Mapping(_))) {
            for (_, svc) in self.services_mut().iter_mut() {
                n += rename_refs(svc, old, new);
            }
        }
        n
    }

    /// Parse compose text that does not live on disk (tests, snippets).
    pub fn from_text(path: &Path, text: &str) -> Result<Self> {
        let bytes = text.as_bytes();
        Ok(Self {
            path: path.to_path_buf(),
            doc: Self::parse_bytes(path, bytes)?,
            hash: util::sha256_hex(bytes),
        })
    }

    /// Path of the file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// SHA-256 of the content that was loaded.
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// The whole document.
    pub fn doc(&self) -> &Value {
        &self.doc
    }

    /// Top-level `services` mapping.
    pub fn services(&self) -> Option<&Mapping> {
        self.doc.get("services").and_then(Value::as_mapping)
    }

    /// One service.
    pub fn service(&self, name: &str) -> Option<&Value> {
        self.services()?.get(name)
    }

    /// Service names in file order.
    pub fn service_names(&self) -> Vec<String> {
        self.services()
            .map(|m| m.keys().filter_map(|k| k.as_str().map(str::to_string)).collect())
            .unwrap_or_default()
    }

    /// Top-level `volumes` section.
    pub fn volumes(&self) -> Option<&Mapping> {
        match self.doc.get("volumes") {
            Some(Value::Mapping(m)) => Some(m),
            _ => None,
        }
    }

    fn services_mut(&mut self) -> &mut Mapping {
        if !matches!(self.doc.get("services"), Some(Value::Mapping(_))) {
            if let Some(root) = self.doc.as_mapping_mut() {
                root.insert(yaml::s("services"), Value::Mapping(Mapping::new()));
            }
        }
        match self.doc.get_mut("services") {
            Some(Value::Mapping(m)) => m,
            _ => unreachable!("services mapping was just created"),
        }
    }

    /// YAML text of the document.
    pub fn to_yaml(&self) -> Result<String> {
        yaml::dump(&self.doc)
    }

    /// Write the document back: backup first, atomic replace, cache invalidation.
    /// Returns the backup path (if one could be made).
    pub fn save(
        &self,
        backups: &BackupManager,
        operation: &str,
        context: Option<&str>,
        cache: &Cache,
    ) -> Result<Option<PathBuf>> {
        let backup = backups.create(&self.path, operation, context);
        let text = self.to_yaml()?;
        util::atomic_write(&self.path, text.as_bytes())?;
        cache.invalidate_prefix("doc:");
        crate::info!("saved {} ({operation})", self.path.display());
        Ok(backup)
    }

    // ---------------------------------------------------------------- mutations

    /// Add an empty (or given) service. Fails if the name is taken.
    pub fn add_service(&mut self, name: &str, config: Option<Value>) -> Result<()> {
        validate_service_name(name)?;
        if self.service(name).is_some() {
            return Err(DdfError::invalid(format!("Service '{name}' already exists.")));
        }
        let cfg = config.unwrap_or_else(|| Value::Mapping(Mapping::new()));
        self.services_mut().insert(yaml::s(name), cfg);
        Ok(())
    }

    /// Replace the definition of an existing service (position preserved).
    pub fn replace_service(&mut self, name: &str, config: Value) -> Result<()> {
        if self.service(name).is_none() {
            return Err(DdfError::not_found(format!("Service '{name}' not found.")));
        }
        self.services_mut().insert(yaml::s(name), config);
        Ok(())
    }

    /// Rename a service in place (order preserved) and update references to it.
    /// Returns the number of updated references.
    pub fn rename_service(&mut self, old: &str, new: &str) -> Result<usize> {
        validate_service_name(new)?;
        if self.service(old).is_none() {
            return Err(DdfError::not_found(format!("Service '{old}' not found.")));
        }
        if self.service(new).is_some() {
            return Err(DdfError::invalid(format!("Service '{new}' already exists. Cannot rename.")));
        }
        let renamed = yaml::rename_key(self.services_mut(), old, new);
        *self.services_mut() = renamed;
        let mut updated = 0;
        for (_, svc) in self.services_mut().iter_mut() {
            updated += rename_refs(svc, old, new);
        }
        Ok(updated)
    }

    /// Services that reference `name` (`depends_on`, `links`, `volumes_from`, ...).
    pub fn dependents(&self, name: &str) -> Vec<String> {
        let Some(services) = self.services() else { return Vec::new() };
        services
            .iter()
            .filter_map(|(k, v)| {
                let k = k.as_str()?;
                if k == name {
                    return None;
                }
                let mut probe = v.clone();
                (rename_refs(&mut probe, name, "\u{0}") > 0).then(|| k.to_string())
            })
            .collect()
    }

    /// Remove a service; returns the services that still reference it.
    pub fn remove_service(&mut self, name: &str) -> Result<Vec<String>> {
        if self.service(name).is_none() {
            return Err(DdfError::not_found(format!("Service '{name}' not found.")));
        }
        let dependents = self.dependents(name);
        let kept = yaml::without_key(self.services_mut(), name);
        *self.services_mut() = kept;
        Ok(dependents)
    }

    /// Copy `source` to a new service `new` placed right after it.
    pub fn duplicate_service(&mut self, source: &str, new: &str) -> Result<()> {
        validate_service_name(new)?;
        let Some(cfg) = self.service(source).cloned() else {
            return Err(DdfError::not_found(format!("Service '{source}' not found.")));
        };
        if self.service(new).is_some() {
            return Err(DdfError::invalid(format!("Service '{new}' already exists.")));
        }
        let updated = yaml::insert_after(self.services_mut(), source, new, cfg);
        *self.services_mut() = updated;
        Ok(())
    }

    /// Set `services.<name>.build.dockerfile`, creating the service/build section when needed.
    /// `build: ./dir` shorthand is expanded to the mapping form without losing the context.
    pub fn set_dockerfile(&mut self, name: &str, dockerfile: &str) -> Result<()> {
        validate_service_name(name)?;
        let services = self.services_mut();
        if !matches!(services.get(name), Some(Value::Mapping(_))) {
            services.insert(yaml::s(name), Value::Mapping(Mapping::new()));
        }
        let Some(Value::Mapping(svc)) = services.get_mut(name) else {
            return Err(DdfError::invalid("service is not a mapping"));
        };
        let build = match svc.get("build").cloned() {
            Some(Value::Mapping(m)) => m,
            Some(Value::String(ctx)) => {
                let mut m = Mapping::new();
                m.insert(yaml::s("context"), Value::String(ctx));
                m
            }
            _ => Mapping::new(),
        };
        let mut build = build;
        build.insert(yaml::s("dockerfile"), yaml::s(dockerfile));
        svc.insert(yaml::s("build"), Value::Mapping(build));
        Ok(())
    }
}

/// Replace references to service `old` with `new` inside one service definition.
fn rename_refs(svc: &mut Value, old: &str, new: &str) -> usize {
    let Some(map) = svc.as_mapping_mut() else { return 0 };
    let mut n = 0;

    if let Some(dep) = map.get_mut("depends_on") {
        match dep {
            Value::Sequence(items) => {
                for it in items.iter_mut() {
                    if it.as_str() == Some(old) {
                        *it = yaml::s(new);
                        n += 1;
                    }
                }
            }
            Value::Mapping(m) if m.contains_key(old) => {
                let renamed = yaml::rename_key(m, old, new);
                *m = renamed;
                n += 1;
            }
            _ => {}
        }
    }

    for field in ["links", "volumes_from"] {
        if let Some(Value::Sequence(items)) = map.get_mut(field) {
            for it in items.iter_mut() {
                let Some(text) = it.as_str() else { continue };
                let (head, tail) = match text.split_once(':') {
                    Some((h, t)) => (h, Some(t)),
                    None => (text, None),
                };
                if head == old {
                    let replaced = tail.map_or_else(|| new.to_string(), |t| format!("{new}:{t}"));
                    *it = Value::String(replaced);
                    n += 1;
                }
            }
        }
    }

    if let Some(Value::String(mode)) = map.get_mut("network_mode") {
        if *mode == format!("service:{old}") {
            *mode = format!("service:{new}");
            n += 1;
        }
    }

    if let Some(ext) = map.get_mut("extends") {
        match ext {
            Value::Mapping(m) if !m.contains_key("file") => {
                if let Some(Value::String(s)) = m.get_mut("service") {
                    if s == old {
                        *s = new.to_string();
                        n += 1;
                    }
                }
            }
            Value::String(s) if s == old => {
                *s = new.to_string();
                n += 1;
            }
            _ => {}
        }
    }
    n
}

/// Read `path` for display purposes with a friendly error.
pub fn read_file_text(path: &Path) -> Result<String> {
    util::read_text(path)
}

/// Write a new text file (used when creating Dockerfiles).
pub fn create_file(path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).ctx(|| format!("creating {}", parent.display()))?;
    }
    util::atomic_write(path, content.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    const SAMPLE: &str = "services:\n  web:\n    image: nginx\n    depends_on:\n      - api\n    links:\n      - api:backend\n  api:\n    build: ./api\n    ports:\n      - '8080:80'\n  worker:\n    image: w\n    depends_on:\n      api:\n        condition: service_started\n    network_mode: service:api\nvolumes:\n  data: {}\n";

    fn load() -> ComposeFile {
        ComposeFile::from_text(Path::new("compose.yml"), SAMPLE).unwrap()
    }

    #[test]
    fn names_and_order() {
        assert_eq!(load().service_names(), ["web", "api", "worker"]);
        assert!(load().volumes().is_some());
    }

    #[test]
    fn name_validation() {
        assert!(validate_service_name("web-1_a.b").is_ok());
        for bad in ["", "a b", "a/b", "x;rm", &"a".repeat(256)] {
            assert!(validate_service_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn rename_updates_references_and_keeps_position() {
        let mut c = load();
        let n = c.rename_service("api", "backend").unwrap();
        assert_eq!(n, 4, "depends_on list + links + depends_on map + network_mode");
        assert_eq!(c.service_names(), ["web", "backend", "worker"]);
        let text = c.to_yaml().unwrap();
        assert!(!text.contains("service:api"), "{text}");
        assert!(c.rename_service("nope", "x").is_err());
        assert!(c.rename_service("web", "worker").is_err());
        assert!(c.rename_service("web", "bad name").is_err());
    }

    #[test]
    fn dependents_and_remove() {
        let mut c = load();
        assert_eq!(c.dependents("api"), ["web", "worker"]);
        let dep = c.remove_service("api").unwrap();
        assert_eq!(dep, ["web", "worker"]);
        assert_eq!(c.service_names(), ["web", "worker"]);
        assert!(c.remove_service("api").is_err());
    }

    #[test]
    fn duplicate_is_deep_and_placed_after_source() {
        let mut c = load();
        c.duplicate_service("web", "web2").unwrap();
        assert_eq!(c.service_names(), ["web", "web2", "api", "worker"]);
        assert_eq!(c.service("web"), c.service("web2"));
        assert!(c.duplicate_service("web", "web2").is_err());
        assert!(c.duplicate_service("zzz", "q").is_err());
    }

    #[test]
    fn add_service_and_set_dockerfile() {
        let mut c = load();
        c.add_service("cache", None).unwrap();
        assert!(c.add_service("cache", None).is_err());
        c.set_dockerfile("api", "Dockerfile.prod").unwrap();
        let api = c.service("api").unwrap();
        assert_eq!(
            yaml::get(yaml::get(api, "build").unwrap(), "context").and_then(Value::as_str),
            Some("./api")
        );
        assert_eq!(
            yaml::get(yaml::get(api, "build").unwrap(), "dockerfile").and_then(Value::as_str),
            Some("Dockerfile.prod")
        );
        c.set_dockerfile("brand-new", "Df").unwrap();
        assert!(c.service("brand-new").is_some());
    }

    #[test]
    fn load_validates_like_the_original() {
        let dir = TempDir::new();
        let missing = ComposeFile::load_fresh(&dir.path().join("x.yml")).unwrap_err().to_string();
        assert!(missing.contains("does not exist"));
        let empty = dir.write("empty.yml", "");
        assert!(ComposeFile::load_fresh(&empty).unwrap_err().to_string().contains("is empty"));
        let list = dir.write("list.yml", "- a\n- b\n");
        assert!(ComposeFile::load_fresh(&list).unwrap_err().to_string().contains("not a valid YAML mapping"));
        let bin = dir.dir_file_bytes("bad.yml", &[0xff, 0xfe, 0x00]);
        assert!(ComposeFile::load_fresh(&bin).unwrap_err().to_string().contains("invalid encoding"));
    }

    #[test]
    fn cached_load_matches_fresh_load_and_survives_edits() {
        let dir = TempDir::new();
        let f = dir.write("compose.yml", SAMPLE);
        let cache = Cache::file(dir.path().join("cache"), Some(60));
        let a = ComposeFile::load(&f, &cache).unwrap(); // miss -> store
        let b = ComposeFile::load(&f, &cache).unwrap(); // hit
        assert_eq!(a.service_names(), b.service_names());
        assert_eq!(a.to_yaml().unwrap(), b.to_yaml().unwrap(), "cache must preserve order and content");
        fs::write(&f, "services:\n  only: {}\n").unwrap();
        let c = ComposeFile::load(&f, &cache).unwrap();
        assert_eq!(c.service_names(), ["only"], "content hash must invalidate stale entries");
    }

    #[test]
    fn save_creates_backup_and_replaces_atomically() {
        let dir = TempDir::new();
        let f = dir.write("compose.yml", SAMPLE);
        let bm = BackupManager::with_dir(dir.path().join("bk"), 0);
        let cache = Cache::disabled();
        let mut c = ComposeFile::load_fresh(&f).unwrap();
        c.remove_service("worker").unwrap();
        let bk = c.save(&bm, "remove_service", Some("worker"), &cache).unwrap().unwrap();
        assert_eq!(fs::read_to_string(&bk).unwrap(), SAMPLE);
        let reloaded = ComposeFile::load_fresh(&f).unwrap();
        assert_eq!(reloaded.service_names(), ["web", "api"]);
    }
}
