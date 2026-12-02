//! Multi-file compose projects.
//!
//! Real compose setups are rarely one file. This module understands:
//!
//! * `include:` - short (`- other.yml`), list (`- [a.yml, b.yml]`) and long
//!   (`path`, `project_directory`, `env_file`) syntax, nested and relative to the *including*
//!   file, with cycle protection; missing/remote includes become warnings, not failures;
//! * `extends:` (same file or another file) for the *effective* service definition;
//! * `${VAR}` interpolation (`:-`, `-`, `:+`, `+`, `:?`, `?`, `$$`) with the process
//!   environment and the project's `.env` file.
//!
//! [`Project::merged`] is a [`ComposeFile`] holding the services and top-level
//! `volumes/networks/configs/secrets` of *all* files, and [`Project::origins`] records which
//! file (and base directory for build contexts) every service came from, so mutations can be
//! written back to the right file.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::cache::Cache;
use crate::compose::ComposeFile;
use crate::error::Result;
use crate::util;
use crate::yaml::{self, Mapping, Value};

/// Maximum include nesting.
const MAX_DEPTH: usize = 16;
/// Top-level sections merged across included files.
const SECTIONS: [&str; 4] = ["volumes", "networks", "configs", "secrets"];
/// Sequences that are concatenated (not replaced) by `extends`.
const CONCAT_KEYS: [&str; 12] = [
    "ports",
    "expose",
    "external_links",
    "dns",
    "dns_search",
    "tmpfs",
    "env_file",
    "cap_add",
    "cap_drop",
    "security_opt",
    "devices",
    "volumes",
];

/// Where a service is defined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    /// File that defines the service.
    pub file: PathBuf,
    /// Base directory for relative paths (the file's directory or `project_directory`).
    pub dir: PathBuf,
}

/// A root compose file plus everything it includes.
#[derive(Debug, Clone)]
pub struct Project {
    /// Root file path.
    pub root: PathBuf,
    /// Merged read-only view of all files.
    pub merged: ComposeFile,
    /// Service name → origin.
    pub origins: BTreeMap<String, Origin>,
    /// All files that were loaded (root first).
    pub files: Vec<PathBuf>,
    /// Problems that did not stop loading (missing includes, duplicate services, ...).
    pub warnings: Vec<String>,
}

type Loader<'a> = &'a dyn Fn(&Path) -> Result<ComposeFile>;

struct Acc {
    services: Mapping,
    origins: BTreeMap<String, Origin>,
    sections: BTreeMap<&'static str, Mapping>,
    files: Vec<PathBuf>,
    warnings: Vec<String>,
    visited: HashSet<PathBuf>,
    hashes: String,
}

struct IncludeSpec {
    paths: Vec<String>,
    project_dir: Option<String>,
}

fn strings(v: &Value) -> Vec<String> {
    match v {
        Value::String(s) => vec![s.clone()],
        Value::Sequence(items) => items.iter().filter_map(|i| i.as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    }
}

fn include_specs(doc: &Value) -> Vec<IncludeSpec> {
    let items: Vec<&Value> = match doc.get("include") {
        Some(Value::Sequence(s)) => s.iter().collect(),
        Some(v @ (Value::String(_) | Value::Mapping(_))) => vec![v],
        _ => Vec::new(),
    };
    items
        .into_iter()
        .map(|item| match item {
            Value::Mapping(m) => IncludeSpec {
                paths: m.get("path").map(strings).unwrap_or_default(),
                project_dir: m.get("project_directory").and_then(yaml::scalar),
            },
            other => IncludeSpec { paths: strings(other), project_dir: None },
        })
        .collect()
}

fn is_remote(p: &str) -> bool {
    let l = p.to_ascii_lowercase();
    l.contains("://") || l.starts_with("git@") || l.starts_with("github.com/")
}

impl Project {
    /// Load through the parse cache (read-only commands).
    pub fn load(path: &Path, cache: &Cache) -> Result<Self> {
        Self::load_with(path, &|p| ComposeFile::load(p, cache))
    }

    /// Load straight from disk (before mutations).
    pub fn load_fresh(path: &Path) -> Result<Self> {
        Self::load_with(path, &ComposeFile::load_fresh)
    }

    fn load_with(path: &Path, loader: Loader<'_>) -> Result<Self> {
        let root_cf = loader(path)?;
        let vars = load_vars(path.parent().unwrap_or_else(|| Path::new(".")));
        let mut acc = Acc {
            services: Mapping::new(),
            origins: BTreeMap::new(),
            sections: BTreeMap::new(),
            files: Vec::new(),
            warnings: Vec::new(),
            visited: HashSet::new(),
            hashes: String::new(),
        };
        collect(&root_cf, None, 0, loader, &vars, &mut acc);

        let mut doc = root_cf.doc().clone();
        if let Some(root) = doc.as_mapping_mut() {
            root.insert(yaml::s("services"), Value::Mapping(acc.services.clone()));
            for (name, map) in &acc.sections {
                if !map.is_empty() {
                    root.insert(yaml::s(name), Value::Mapping(map.clone()));
                }
            }
        }
        let hash = util::sha256_hex(acc.hashes.as_bytes());
        let merged = ComposeFile::from_parts(path, doc, hash);
        Ok(Self {
            root: path.to_path_buf(),
            merged,
            origins: acc.origins,
            files: acc.files,
            warnings: acc.warnings,
        })
    }

    /// Origin of a service.
    pub fn origin(&self, name: &str) -> Option<&Origin> {
        self.origins.get(name)
    }

    /// Was this service defined in an included file?
    pub fn is_included(&self, name: &str) -> bool {
        self.origins.get(name).is_some_and(|o| o.file != self.root)
    }

    /// Variables for interpolation: process environment over the root's `.env`.
    pub fn vars(&self) -> HashMap<String, String> {
        load_vars(self.root.parent().unwrap_or_else(|| Path::new(".")))
    }

    /// Services with `extends:` resolved and `${VAR}` interpolated - what Compose would run.
    pub fn effective_services(&self) -> Mapping {
        let vars = self.vars();
        let get = |k: &str| vars.get(k).cloned();
        let Some(all) = self.merged.services() else { return Mapping::new() };
        let mut out = Mapping::new();
        for (k, v) in all {
            let Some(name) = k.as_str() else { continue };
            let dir = self.origins.get(name).map_or_else(|| PathBuf::from("."), |o| o.dir.clone());
            let mut stack = vec![name.to_string()];
            let mut resolved = resolve_extends(all, &dir, v, &mut stack, 0);
            interpolate_value(&mut resolved, &get);
            out.insert(k.clone(), resolved);
        }
        out
    }
}

fn collect(
    cf: &ComposeFile,
    dir_override: Option<PathBuf>,
    depth: usize,
    loader: Loader<'_>,
    vars: &HashMap<String, String>,
    acc: &mut Acc,
) {
    let file = cf.path().to_path_buf();
    let key = std::fs::canonicalize(&file).unwrap_or_else(|_| util::normalize_path(&file));
    if !acc.visited.insert(key) {
        crate::debug!("include cycle/duplicate skipped: {}", file.display());
        return;
    }
    acc.files.push(file.clone());
    acc.hashes.push_str(cf.hash());
    let file_dir = file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let dir = dir_override.unwrap_or_else(|| file_dir.clone());

    if let Some(services) = cf.services() {
        for (k, v) in services {
            let Some(name) = k.as_str() else { continue };
            if let Some(prev) = acc.origins.get(name) {
                acc.warnings.push(format!(
                    "Service '{name}' is defined in both {} and {}; using the first.",
                    prev.file.display(),
                    file.display()
                ));
                continue;
            }
            acc.services.insert(k.clone(), v.clone());
            acc.origins.insert(name.to_string(), Origin { file: file.clone(), dir: dir.clone() });
        }
    }
    for sec in SECTIONS {
        if let Some(Value::Mapping(m)) = cf.doc().get(sec) {
            let target = acc.sections.entry(sec).or_default();
            for (k, v) in m {
                if !target.contains_key(k.as_str().unwrap_or_default()) {
                    target.insert(k.clone(), v.clone());
                }
            }
        }
    }

    if depth >= MAX_DEPTH {
        acc.warnings.push(format!("Include depth limit ({MAX_DEPTH}) reached at {}", file.display()));
        return;
    }
    let get = |k: &str| vars.get(k).cloned();
    for spec in include_specs(cf.doc()) {
        let project_dir =
            spec.project_dir.as_deref().map(|d| util::resolve_path(&file_dir, &interpolate(d, &get)));
        for raw in spec.paths {
            let p = interpolate(&raw, &get);
            if is_remote(&p) {
                acc.warnings.push(format!("Remote include '{p}' (from {}) is not followed.", file.display()));
                continue;
            }
            let path = util::resolve_path(&file_dir, &p);
            if path.is_dir() {
                let found =
                    crate::config::COMPOSE_FILE_NAMES.iter().map(|n| path.join(n)).find(|c| c.is_file());
                match found {
                    Some(f) => load_child(&f, project_dir.clone(), depth, loader, vars, acc, &file),
                    None => acc.warnings.push(format!(
                        "Included directory {} has no compose file (from {}).",
                        path.display(),
                        file.display()
                    )),
                }
                continue;
            }
            if !path.is_file() {
                acc.warnings.push(format!(
                    "Included file {} not found (from {}).",
                    path.display(),
                    file.display()
                ));
                continue;
            }
            load_child(&path, project_dir.clone(), depth, loader, vars, acc, &file);
        }
    }
}

fn load_child(
    path: &Path,
    project_dir: Option<PathBuf>,
    depth: usize,
    loader: Loader<'_>,
    vars: &HashMap<String, String>,
    acc: &mut Acc,
    parent: &Path,
) {
    match loader(path) {
        Ok(child) => collect(&child, project_dir, depth + 1, loader, vars, acc),
        Err(e) => {
            acc.warnings.push(format!("Cannot load {} (from {}): {e}", path.display(), parent.display()));
        }
    }
}

// ------------------------------------------------------------------ extends

fn resolve_extends(
    services: &Mapping,
    dir: &Path,
    svc: &Value,
    stack: &mut Vec<String>,
    depth: usize,
) -> Value {
    let Some(ext) = yaml::get(svc, "extends") else { return svc.clone() };
    let (target, file) = match ext {
        Value::String(s) => (s.clone(), None),
        Value::Mapping(m) => match m.get("service").and_then(yaml::scalar) {
            Some(s) => (s, m.get("file").and_then(yaml::scalar)),
            None => return strip_extends(svc),
        },
        _ => return strip_extends(svc),
    };
    let marker = format!("{}::{target}", file.as_deref().unwrap_or(""));
    if depth > 16 || stack.contains(&marker) {
        crate::debug!("extends cycle at {marker}");
        return strip_extends(svc);
    }
    stack.push(marker);
    let base = match file {
        None => services.get(target.as_str()).map(|b| resolve_extends(services, dir, b, stack, depth + 1)),
        Some(f) => {
            let path = util::resolve_path(dir, &f);
            ComposeFile::load_fresh(&path).ok().and_then(|cf| {
                let sdir = path.parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf);
                let all = cf.services()?.clone();
                let b = all.get(target.as_str())?.clone();
                Some(resolve_extends(&all, &sdir, &b, stack, depth + 1))
            })
        }
    };
    stack.pop();
    match base {
        Some(b) => merge_value(b, strip_extends(svc), None),
        None => strip_extends(svc),
    }
}

fn strip_extends(svc: &Value) -> Value {
    match svc {
        Value::Mapping(m) => Value::Mapping(yaml::without_key(m, "extends")),
        other => other.clone(),
    }
}

fn merge_value(base: Value, child: Value, key: Option<&str>) -> Value {
    match (base, child) {
        (Value::Mapping(b), Value::Mapping(c)) => {
            let mut out = b;
            for (k, v) in &c {
                let name = k.as_str();
                let merged = match name.and_then(|n| out.get(n)).cloned() {
                    Some(old) => merge_value(old, v.clone(), name),
                    None => v.clone(),
                };
                out.insert(k.clone(), merged);
            }
            Value::Mapping(out)
        }
        (Value::Sequence(mut b), Value::Sequence(c)) if key.is_some_and(|k| CONCAT_KEYS.contains(&k)) => {
            for item in c {
                if !b.contains(&item) {
                    b.push(item);
                }
            }
            Value::Sequence(b)
        }
        (_, c) => c,
    }
}

// ------------------------------------------------------------ interpolation

fn interpolate_value(v: &mut Value, get: &dyn Fn(&str) -> Option<String>) {
    match v {
        Value::String(s) => {
            if s.contains('$') {
                *s = interpolate(s, get);
            }
        }
        Value::Sequence(items) => items.iter_mut().for_each(|i| interpolate_value(i, get)),
        Value::Mapping(m) => {
            for (_, val) in m.iter_mut() {
                interpolate_value(val, get);
            }
        }
        _ => {}
    }
}

/// Compose-style interpolation. Unset variables without a default become empty.
pub fn interpolate(s: &str, get: &dyn Fn(&str) -> Option<String>) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let is_name = |ch: char| ch.is_ascii_alphanumeric() || ch == '_';
    while i < c.len() {
        if c[i] != '$' {
            out.push(c[i]);
            i += 1;
            continue;
        }
        match c.get(i + 1) {
            Some('$') => {
                out.push('$');
                i += 2;
            }
            Some('{') => {
                let mut depth = 1;
                let mut j = i + 2;
                while j < c.len() && depth > 0 {
                    match c[j] {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {}
                    }
                    j += 1;
                }
                if depth != 0 {
                    out.push_str(&c[i..].iter().collect::<String>());
                    break;
                }
                let expr: String = c[i + 2..j - 1].iter().collect();
                out.push_str(&eval_braced(&expr, get));
                i = j;
            }
            Some(ch) if ch.is_ascii_alphabetic() || *ch == '_' => {
                let name: String = c[i + 1..].iter().take_while(|x| is_name(**x)).collect();
                i += 1 + name.chars().count();
                out.push_str(&get(&name).unwrap_or_default());
            }
            _ => {
                out.push('$');
                i += 1;
            }
        }
    }
    out
}

fn eval_braced(expr: &str, get: &dyn Fn(&str) -> Option<String>) -> String {
    let name_end = expr.find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_')).unwrap_or(expr.len());
    let (name, rest) = expr.split_at(name_end);
    let val = get(name);
    let set = val.is_some();
    let nonempty = val.as_deref().is_some_and(|v| !v.is_empty());
    let arg = |skip: usize| interpolate(&rest[skip..], get);
    match rest {
        "" => val.unwrap_or_default(),
        r if r.starts_with(":-") => {
            if nonempty {
                val.unwrap_or_default()
            } else {
                arg(2)
            }
        }
        r if r.starts_with('-') => {
            if set {
                val.unwrap_or_default()
            } else {
                arg(1)
            }
        }
        r if r.starts_with(":+") => {
            if nonempty {
                arg(2)
            } else {
                String::new()
            }
        }
        r if r.starts_with('+') => {
            if set {
                arg(1)
            } else {
                String::new()
            }
        }
        r if r.starts_with(":?") || r.starts_with('?') => val.unwrap_or_default(),
        _ => val.unwrap_or_default(),
    }
}

/// Parse `.env` text (`KEY=value`, `export KEY=value`, quotes, `#` comments).
pub fn parse_env_file(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map_or(line, str::trim_start);
        let Some((k, v)) = line.split_once('=') else { continue };
        let k = k.trim();
        if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-') {
            continue;
        }
        let v = v.trim();
        let value = if let Some(inner) = v.strip_prefix('"').and_then(|x| x.rfind('"').map(|e| &x[..e])) {
            inner.replace("\\n", "\n").replace("\\\"", "\"")
        } else if let Some(inner) = v.strip_prefix('\'').and_then(|x| x.rfind('\'').map(|e| &x[..e])) {
            inner.to_string()
        } else {
            v.split(" #").next().unwrap_or("").trim().to_string()
        };
        out.push((k.to_string(), value));
    }
    out
}

fn load_vars(dir: &Path) -> HashMap<String, String> {
    let mut vars: HashMap<String, String> = HashMap::new();
    if let Ok(text) = std::fs::read_to_string(dir.join(".env")) {
        vars.extend(parse_env_file(&text));
    }
    for (k, v) in std::env::vars() {
        vars.insert(k, v);
    }
    vars
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn load(root: &Path) -> Project {
        Project::load_fresh(root).unwrap()
    }

    fn names(p: &Project) -> Vec<String> {
        p.merged.service_names()
    }

    /// The layout from the bug report: root includes hadi/compose.yml which includes ../logging.yml.
    fn tree() -> TempDir {
        let d = TempDir::new();
        d.write(
            "docker-compose.yml",
            "include:\n  - hadi/compose.yml\nservices:\n  base:\n    image: alpine\n",
        );
        d.write(
            "logging.yml",
            "services:\n  syslog:\n    image: rsyslog\n    ports: ['514:514/udp']\nvolumes:\n  logs: {}\n",
        );
        d.write("hadi/compose.yml", "include:\n  - ../logging.yml\n\nservices:\n  hadi:\n    build:\n");
        d
    }

    #[test]
    fn nested_includes_are_merged_with_origins() {
        let d = tree();
        let p = load(&d.path().join("docker-compose.yml"));
        assert_eq!(names(&p), ["base", "hadi", "syslog"]);
        assert_eq!(p.files.len(), 3);
        assert!(p.warnings.is_empty(), "{:?}", p.warnings);
        assert!(p.is_included("hadi") && !p.is_included("base"));
        assert!(p.origin("hadi").unwrap().file.ends_with("hadi/compose.yml"));
        assert!(p.origin("hadi").unwrap().dir.ends_with("hadi"));
        assert!(p.merged.volumes().unwrap().contains_key("logs"), "top-level volumes merged");
        assert!(p.merged.service("hadi").is_some(), "service with `build:` null is kept");
    }

    #[test]
    fn long_syntax_lists_and_project_directory() {
        let d = TempDir::new();
        d.write(
            "c.yml",
            "include:\n  - path: [a.yml, b.yml]\n    project_directory: sub\n  - [c2.yml]\n  - ./sub2\nservices: {x: {}}\n",
        );
        d.write("a.yml", "services: {a: {}}\n");
        d.write("b.yml", "services: {b: {}}\n");
        d.write("c2.yml", "services: {c2: {}}\n");
        d.write("sub2/compose.yaml", "services: {s2: {}}\n");
        let p = load(&d.path().join("c.yml"));
        assert_eq!(names(&p), ["x", "a", "b", "c2", "s2"]);
        assert!(p.origin("a").unwrap().dir.ends_with("sub"));
        assert!(p.origin("c2").unwrap().dir.ends_with(d.path().file_name().unwrap()));
    }

    #[test]
    fn cycles_missing_remote_and_duplicates_are_warnings() {
        let d = TempDir::new();
        d.write("a.yml", "include: [b.yml, nope.yml, 'https://x/y.yml']\nservices: {s: {image: one}}\n");
        d.write("b.yml", "include: [a.yml]\nservices: {s: {image: two}, t: {}}\n");
        let p = load(&d.path().join("a.yml"));
        assert_eq!(names(&p), ["s", "t"]);
        assert_eq!(p.merged.service("s").unwrap().get("image").unwrap().as_str(), Some("one"));
        assert_eq!(p.warnings.len(), 3, "{:?}", p.warnings);
        assert!(p.warnings.iter().any(|w| w.contains("not found")));
        assert!(p.warnings.iter().any(|w| w.contains("Remote include")));
        assert!(p.warnings.iter().any(|w| w.contains("defined in both")));
    }

    #[test]
    fn broken_included_file_does_not_abort() {
        let d = TempDir::new();
        d.write("a.yml", "include: [bad.yml]\nservices: {s: {}}\n");
        d.write("bad.yml", "services: [unclosed\n");
        let p = load(&d.path().join("a.yml"));
        assert_eq!(names(&p), ["s"]);
        assert!(p.warnings[0].starts_with("Cannot load"));
    }

    #[test]
    fn include_paths_are_interpolated() {
        let d = TempDir::new();
        d.write("a.yml", "include: ['${DDF_TEST_NO_SUCH_VAR:-inc}.yml']\nservices: {s: {}}\n");
        d.write("inc.yml", "services: {i: {}}\n");
        assert_eq!(names(&load(&d.path().join("a.yml"))), ["s", "i"]);
    }

    #[test]
    fn extends_same_file_and_other_file() {
        let d = TempDir::new();
        d.write(
            "c.yml",
            "services:\n  base:\n    image: nginx\n    ports: ['80:80']\n    environment: {A: '1', B: '2'}\n  web:\n    extends: base\n    ports: ['81:80']\n    environment: {B: '3'}\n  ext:\n    extends: {file: common.yml, service: app}\n    ports: ['9000:9000']\n",
        );
        d.write("common.yml", "services:\n  app:\n    image: app\n    ports: ['8000:8000']\n");
        let p = load(&d.path().join("c.yml"));
        let eff = p.effective_services();
        let web = eff.get("web").unwrap();
        assert_eq!(web.get("image").unwrap().as_str(), Some("nginx"));
        assert_eq!(web.get("ports").unwrap().as_sequence().unwrap().len(), 2);
        assert_eq!(web.get("environment").unwrap().get("A").unwrap().as_str(), Some("1"));
        assert_eq!(web.get("environment").unwrap().get("B").unwrap().as_str(), Some("3"));
        assert!(web.get("extends").is_none());
        assert_eq!(eff.get("ext").unwrap().get("ports").unwrap().as_sequence().unwrap().len(), 2);
        // raw view still has `extends`
        assert!(p.merged.service("web").unwrap().get("extends").is_some());
    }

    #[test]
    fn extends_cycles_terminate() {
        let d = TempDir::new();
        d.write("c.yml", "services:\n  a: {extends: b, image: x}\n  b: {extends: a}\n");
        let eff = load(&d.path().join("c.yml")).effective_services();
        assert_eq!(eff.len(), 2);
    }

    #[test]
    fn env_file_and_interpolation_feed_port_analysis() {
        let d = TempDir::new();
        d.write(".env", "WEB_PORT=8081\n# c\nexport QUOTED=\"a b\"\nSINGLE='$x'\nINLINE=5 # note\n");
        d.write(
            "c.yml",
            "services:\n  w:\n    ports: ['${WEB_PORT}:80', '${DDF_TEST_UNSET:-9090}:81', '$$5:1']\n",
        );
        let eff = load(&d.path().join("c.yml")).effective_services();
        let ports: Vec<_> = eff
            .get("w")
            .unwrap()
            .get("ports")
            .unwrap()
            .as_sequence()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        assert_eq!(ports, ["8081:80", "9090:81", "$5:1"]);
        let kv: HashMap<_, _> =
            parse_env_file("A=1\nexport B = 2\nQ=\"a b\"\nS='$x'\nI=5 # c\nbad line\n").into_iter().collect();
        assert_eq!(kv["A"], "1");
        assert_eq!(kv["B"], "2");
        assert_eq!(kv["Q"], "a b");
        assert_eq!(kv["S"], "$x");
        assert_eq!(kv["I"], "5");
    }

    #[test]
    fn interpolation_operators() {
        let get = |k: &str| match k {
            "SET" => Some("v".to_string()),
            "EMPTY" => Some(String::new()),
            _ => None,
        };
        let t = |s: &str| interpolate(s, &get);
        assert_eq!(t("${SET}-$SET-${SET:-d}"), "v-v-v");
        assert_eq!(t("${EMPTY:-d}|${EMPTY-d}|${UNSET-d}|${UNSET:-${SET}}"), "d||d|v");
        assert_eq!(t("${SET:+alt}|${EMPTY:+alt}|${EMPTY+alt}|${UNSET+alt}"), "alt||alt|");
        assert_eq!(t("${UNSET:?required}|$$|$|${unterminated"), "|$|$|${unterminated");
    }
}
