//! The compose document model: loading (with caching), saving (with backups) and the
//! structural operations behind `-n`, `-rn`, `-rm`, `-dd` and `-sd`.

use std::fs;
use std::path::{Path, PathBuf};

use crate::backup::BackupManager;
use crate::cache::Cache;
use crate::error::{DdfError, IoContext, Result};
use crate::util;
use crate::yaml::{self, Mapping, Value};
use crate::yamltext::Doc;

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
    /// Original text; every mutation edits this (never re-serialises `doc`).
    text: String,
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
            let text = String::from_utf8_lossy(&bytes).into_owned();
            return Ok(Self { path: path.to_path_buf(), doc: yaml::from_json(&json), text, hash });
        }
        crate::debug!("cache miss for {}", path.display());
        let doc = Self::parse_bytes(path, &bytes)?;
        cache.set_json(&key, &yaml::to_json(&doc));
        let text = String::from_utf8_lossy(&bytes).into_owned();
        Ok(Self { path: path.to_path_buf(), doc, text, hash })
    }

    /// Load straight from disk (mutating commands - never trust a cache before writing).
    pub fn load_fresh(path: &Path) -> Result<Self> {
        let bytes = Self::read_checked(path)?;
        let hash = util::sha256_hex(&bytes);
        let doc = Self::parse_bytes(path, &bytes)?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        Ok(Self { path: path.to_path_buf(), doc, text, hash })
    }

    /// Build from an already assembled document (used for merged multi-file projects).
    pub(crate) fn from_parts(path: &Path, doc: Value, hash: String) -> Self {
        Self { path: path.to_path_buf(), doc, text: String::new(), hash }
    }

    /// Update references to service `old` after it was renamed in another file.
    /// Returns the number of updated references (text edit; anchors and comments survive).
    pub fn rename_references(&mut self, old: &str, new: &str) -> usize {
        self.edit(None, |d| Ok(d.rename_refs_all(old, new))).unwrap_or(0)
    }

    /// Apply a text edit, then verify it before adopting it. On any error the file model is
    /// left exactly as it was. `touched` lists the services the operation may change
    /// (`None`: any service); everything else must stay identical.
    fn edit<T>(&mut self, touched: Option<&[&str]>, f: impl FnOnce(&mut Doc) -> Result<T>) -> Result<T> {
        if self.text.is_empty() {
            return Err(DdfError::invalid(
                "This view is read-only (merged project); edit the file that defines the service.",
            ));
        }
        let before = Doc::parse(&self.text);
        let mut d = before.clone();
        let out = f(&mut d)?;
        let text = d.text();
        let doc = Self::parse_bytes(&self.path, text.as_bytes()).map_err(|e| {
            DdfError::Yaml(format!("The edit would produce invalid YAML, nothing was written: {e}"))
        })?;
        Self::verify(&self.doc, &doc, &before, &d, touched)?;
        self.text = text;
        self.doc = doc;
        Ok(out)
    }

    /// Integrity guard: an edit may only change what the operation is meant to change.
    fn verify(old: &Value, new: &Value, before: &Doc, after: &Doc, touched: Option<&[&str]>) -> Result<()> {
        let fail = |what: String| {
            DdfError::invalid(format!(
                "Safety check failed ({what}). Nothing was written - the file is unchanged. \
                 Please report this YAML so it can be supported."
            ))
        };
        // 1. text outside `services:` (anchors/x-* fields, comments, volumes, networks, ...)
        if before.outside_services() != after.outside_services() {
            return Err(fail("content outside 'services' would change".into()));
        }
        // 2. parsed top-level keys other than services
        if let (Some(o), Some(n)) = (old.as_mapping(), new.as_mapping()) {
            for (k, v) in o.iter() {
                if k.as_str() != Some("services") && n.get(k.as_str().unwrap_or("")) != Some(v) {
                    return Err(fail(format!("top-level key {k:?} would change")));
                }
            }
            if n.len() > o.len() + 1 {
                return Err(fail("unexpected new top-level keys".into()));
            }
        }
        // 3. every service not named by the operation: same parsed value and same raw text
        let allowed = |name: &str| touched.map_or(true, |t| t.contains(&name));
        let old_svcs = old.get("services").and_then(Value::as_mapping);
        let new_svcs = new.get("services").and_then(Value::as_mapping);
        if let Some(o) = old_svcs {
            for (k, v) in o.iter() {
                let Some(name) = k.as_str() else { continue };
                if allowed(name) {
                    continue;
                }
                if new_svcs.and_then(|n| n.get(name)) != Some(v) {
                    return Err(fail(format!("service '{name}' would change")));
                }
            }
        }
        if let Some(n) = new_svcs {
            for (k, _) in n.iter() {
                let Some(name) = k.as_str() else { continue };
                if !allowed(name) && old_svcs.and_then(|o| o.get(name)).is_none() {
                    return Err(fail(format!("unexpected new service '{name}'")));
                }
            }
        }
        let old_raw = before.raw_blocks();
        let new_raw: std::collections::HashMap<_, _> = after.raw_blocks().into_iter().collect();
        for (name, raw) in &old_raw {
            if !allowed(name) && new_raw.get(name) != Some(raw) {
                return Err(fail(format!("text of service '{name}' would change")));
            }
        }
        Ok(())
    }

    /// Validate edited service text without applying it (used while the editor is open).
    pub fn check_block(&self, name: &str, new_text: &str) -> Result<()> {
        let mut c = self.clone();
        c.edit(Some(&[name]), |d| d.replace_block(name, new_text))
    }

    /// Raw text of one service block (anchors, aliases and comments intact).
    pub fn block_text(&self, name: &str) -> Option<String> {
        Doc::parse(&self.text).block_text(name)
    }

    /// Parse compose text that does not live on disk (tests, snippets).
    pub fn from_text(path: &Path, text: &str) -> Result<Self> {
        let bytes = text.as_bytes();
        Ok(Self {
            path: path.to_path_buf(),
            doc: Self::parse_bytes(path, bytes)?,
            text: text.to_string(),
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

    /// The file text as it will be written.
    pub fn text(&self) -> &str {
        &self.text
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
        if backup.is_none() {
            return Err(DdfError::invalid(
                "Backup could not be created, so nothing was written. Fix the backup directory \
                 (see `ddf config show`) and try again.",
            ));
        }
        util::atomic_write(&self.path, self.text.as_bytes())?;
        cache.invalidate_prefix("doc:");
        crate::info!("saved {} ({operation})", self.path.display());
        Ok(backup)
    }

    // ---------------------------------------------------------------- mutations

    /// Add an empty (or given YAML text) service. Fails if the name is taken.
    pub fn add_service(&mut self, name: &str, body: Option<&str>) -> Result<()> {
        validate_service_name(name)?;
        if self.service(name).is_some() {
            return Err(DdfError::invalid(format!("Service '{name}' already exists.")));
        }
        self.edit(Some(&[name]), |d| d.add_block(name, body))
    }

    /// Replace the definition of an existing service with edited YAML text (position kept).
    pub fn replace_service(&mut self, name: &str, text: &str) -> Result<()> {
        if self.service(name).is_none() {
            return Err(DdfError::not_found(format!("Service '{name}' not found.")));
        }
        self.edit(Some(&[name]), |d| d.replace_block(name, text))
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
        let mut touched: Vec<String> = self.dependents(old);
        touched.push(old.to_string());
        touched.push(new.to_string());
        let touched: Vec<&str> = touched.iter().map(String::as_str).collect();
        self.edit(Some(&touched), |d| {
            d.rename_key(old, new)?;
            Ok(d.rename_refs_all(old, new))
        })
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
        self.edit(Some(&[name]), |d| d.remove_block(name))?;
        Ok(dependents)
    }

    /// Copy `source` to a new service `new` placed right after it (text copy: aliases stay aliases).
    pub fn duplicate_service(&mut self, source: &str, new: &str) -> Result<()> {
        validate_service_name(new)?;
        if self.service(source).is_none() {
            return Err(DdfError::not_found(format!("Service '{source}' not found.")));
        }
        if self.service(new).is_some() {
            return Err(DdfError::invalid(format!("Service '{new}' already exists.")));
        }
        self.edit(Some(&[new]), |d| d.duplicate_block(source, new))
    }

    /// Set `services.<name>.build.dockerfile`, creating the service/build section when needed.
    /// `build: ./dir` shorthand is expanded to the mapping form without losing the context.
    pub fn set_dockerfile(&mut self, name: &str, dockerfile: &str) -> Result<()> {
        validate_service_name(name)?;
        let exists = self.service(name).is_some();
        self.edit(Some(&[name]), |d| {
            if exists {
                d.set_dockerfile(name, dockerfile)
            } else {
                let body = format!("build:\n  dockerfile: {}", crate::yamltext::scalar(dockerfile));
                d.add_block(name, Some(&body))
            }
        })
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

    const ANCHORED: &str = "x-logging-gelf: &logging-gelf\n  driver: gelf\n  options:\n    gelf-address: udp://222.222.222.5:12201\n    tag: '{{.Name}}'\n\nservices:\n  web:\n    image: nginx\n    logging: *logging-gelf\n    depends_on:\n      - api\n  api:\n    build: ./api\n    logging: *logging-gelf\n  worker:\n    image: w\n    logging: *logging-gelf\n";

    fn anchored() -> ComposeFile {
        ComposeFile::from_text(Path::new("compose.yml"), ANCHORED).unwrap()
    }

    fn assert_anchors(t: &str) {
        assert!(t.contains("x-logging-gelf: &logging-gelf\n  driver: gelf\n"), "{t}");
        assert!(t.contains("tag: '{{.Name}}'"), "{t}");
        assert!(t.contains("logging: *logging-gelf"), "{t}");
    }

    #[test]
    fn rename_updates_references_and_keeps_position() {
        let mut c = load();
        let n = c.rename_service("api", "backend").unwrap();
        assert_eq!(n, 4, "depends_on list + links + depends_on map + network_mode");
        assert_eq!(c.service_names(), ["web", "backend", "worker"]);
        let text = c.text();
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
    fn duplicate_is_placed_after_source() {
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
    fn every_mutation_preserves_anchors_and_aliases() {
        let mut c = anchored();
        c.rename_service("worker", "job").unwrap();
        assert_anchors(c.text());
        c.duplicate_service("web", "web2").unwrap();
        assert_anchors(c.text());
        assert_eq!(c.text().matches("logging: *logging-gelf").count(), 4);
        c.set_dockerfile("api", "Dockerfile.dev").unwrap();
        assert_anchors(c.text());
        c.replace_service("job", "image: j\nlogging: *logging-gelf\n").unwrap();
        assert_anchors(c.text());
        c.add_service("new", Some("image: n\nlogging: *logging-gelf")).unwrap();
        assert_anchors(c.text());
        c.remove_service("web2").unwrap();
        assert_anchors(c.text());
        // untouched service is byte-identical
        assert!(c.text().contains("  api:\n    build:\n      context: ./api\n      dockerfile: Dockerfile.dev\n    logging: *logging-gelf\n"));
        // the parsed view still resolves the alias for reading
        let log = yaml::get(c.service("new").unwrap(), "logging").unwrap();
        assert_eq!(yaml::get(log, "driver").and_then(Value::as_str), Some("gelf"));
    }

    #[test]
    fn unrelated_edit_leaves_file_byte_identical_elsewhere() {
        let mut c = anchored();
        c.remove_service("worker").unwrap();
        assert_eq!(c.text(), ANCHORED.replace("  worker:\n    image: w\n    logging: *logging-gelf\n", ""));
    }

    #[test]
    fn invalid_edit_is_rejected_and_state_unchanged() {
        let mut c = anchored();
        let before = c.text().to_string();
        assert!(c.replace_service("web", "image: [unclosed\n").is_err());
        assert!(c.replace_service("web", "image: a\n bad: indent: x\n").is_err());
        assert_eq!(c.text(), before);
        assert!(c.check_block("web", "image: ok").is_ok());
        assert!(c.check_block("web", "image: [x").is_err());
        assert_eq!(c.text(), before);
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
        assert_eq!(a.text(), b.text(), "cache must preserve the original text");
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

    const SHAPES: [&str; 8] = [
        // 4-space indent, anchors, merge, comments
        "# c\nx-a: &a\n    k: v\nservices:\n    t:\n        image: x\n        env: *a\n    o:\n        <<: *a\n        image: y # c\n",
        // block scalars containing key-looking lines and `services:` text
        "services:\n  o:\n    image: x\n    command: |\n      services:\n        t:\n      echo hi\n    labels:\n      a: >-\n        t:\n          folded\n  t:\n    image: i\n",
        // quoted keys, flow collections, multi-line flow
        "services:\n  \"o\":\n    environment: {A: 1, B: [x, y]}\n    ports: [\n      \"1:1\",\n      \"2:2\"\n    ]\n  t:\n    image: 'it''s'\n",
        // service anchors and merges between services
        "services:\n  base: &base\n    image: b\n    restart: always\n  t:\n    <<: *base\n    build: ./x\n  o:\n    <<: [*base]\n",
        // CRLF, trailing spaces, blank lines, odd comments
        "services:\r\n\r\n  # lead\r\n  t:   \r\n    image: i\r\n      # odd comment\r\n\r\n  o:\r\n    image: j\r\n\r\nvolumes:\r\n  v: {}\r\n",
        // unicode, tab before comment, numeric/bool-looking names
        "services:\n  o:\n    image: \"héllo 🚀\" # tab\n  t:\n    image: i\n  \"123\":\n    image: n\n  'yes':\n    image: b\n",
        // anchors inside nested values, sequences of maps
        "services:\n  o:\n    healthcheck: &hc\n      test: [CMD, true]\n    deploy:\n      resources:\n        limits: {cpus: '1'}\n  t:\n    healthcheck: *hc\n    volumes:\n      - type: bind\n        source: ./a\n        target: /a\n",
        // document start marker, top-level after services, string containing `: `
        "---\nversion: '3'\nservices:\n  o:\n    image: x\n    command: [\"sh\", \"-c\", \"echo a: b\"]\n  t:\n    image: i\nnetworks:\n  n: {}\n",
    ];

    type Op = fn(&mut Doc, &str) -> Result<()>;

    /// Apply every operation at text level and require all other text to be byte-identical.
    /// With `DDF_DUMP_DIR` set the results are written out for manual inspection.
    /// can cross-check them.
    fn ops_leave_rest_identical(idx: usize, src: &str, target: &str) {
        let others = |t: &str| -> String {
            let d = Doc::parse(t);
            let mut v: Vec<String> = d
                .raw_blocks()
                .into_iter()
                .filter(|(n, _)| n != target && n != "copy1")
                .map(|(_, r)| r)
                .collect();
            v.push(d.outside_services());
            v.join("\n--\n")
        };
        let base = others(src);
        let ops: [(&str, Op); 4] = [
            ("setdf", |d, t| d.set_dockerfile(t, "Df.dev")),
            ("dup", |d, t| d.duplicate_block(t, "copy1")),
            ("replace", |d, t| d.replace_block(t, "image: z")),
            ("remove", |d, t| d.remove_block(t)),
        ];
        for (name, op) in ops {
            let mut d = Doc::parse(src);
            op(&mut d, target).unwrap_or_else(|e| panic!("{name} failed on shape {idx}: {e}"));
            assert_eq!(others(&d.text()), base, "{name} on shape {idx}\n{}", d.text());
            if let Ok(dir) = std::env::var("DDF_DUMP_DIR") {
                fs::write(format!("{dir}/{idx}.orig.yml"), src).unwrap();
                fs::write(format!("{dir}/{idx}.{name}.yml"), d.text()).unwrap();
            }
        }
    }

    #[test]
    fn unusual_yaml_shapes_never_disturb_other_services() {
        for (i, src) in SHAPES.iter().enumerate() {
            ops_leave_rest_identical(i, src, "t");
        }
    }

    #[test]
    fn thousands_of_services_only_the_target_changes() {
        let mut src = String::from("x-l: &l\n  driver: gelf\nservices:\n");
        for i in 0..3000 {
            src.push_str(&format!(
                "  s{i}:\n    image: i{i}\n    logging: *l\n    depends_on: [s{}]\n",
                (i + 1) % 3000
            ));
        }
        let mut c = ComposeFile::from_text(Path::new("c.yml"), &src).unwrap();
        c.rename_service("s1500", "renamed").unwrap();
        let want =
            src.replace("  s1500:\n", "  renamed:\n").replace("depends_on: [s1500]", "depends_on: [renamed]");
        assert_eq!(c.text(), want, "only the key and its references may differ");
        c.set_dockerfile("s7", "D").unwrap();
        assert_eq!(c.text().matches("logging: *l").count(), 3000);
        assert_eq!(c.text().matches("x-l: &l").count(), 1);
    }

    #[test]
    fn guard_blocks_an_edit_that_would_alter_other_services() {
        let src = "x: &a\n  k: v\nservices:\n  t:\n    image: i\n  o:\n    image: j\n";
        let before = Doc::parse(src);
        let old = yaml::parse(src).unwrap();
        // simulate a buggy edit that rewrites service `o`
        let mut bad = before.clone();
        bad.replace_block("o", "image: HACKED").unwrap();
        let new = yaml::parse(&bad.text()).unwrap();
        let e = ComposeFile::verify(&old, &new, &before, &bad, Some(&["t"])).unwrap_err().to_string();
        assert!(e.contains("Safety check failed"), "{e}");
        // an edit that expands the anchor outside services
        let mut bad = Doc::parse(&src.replace("x: &a", "x:"));
        bad.add_block("n", None).unwrap();
        let new = yaml::parse(&bad.text()).unwrap();
        assert!(ComposeFile::verify(&old, &new, &before, &bad, Some(&["n"])).is_err());
    }
}
