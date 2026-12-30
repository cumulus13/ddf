//! `ddf search`: find images, env vars, volumes, ports, ... across a compose project, local Docker
//! images and Docker Hub.
//!
//! Everything here is pure or goes through the [`DockerApi`] trait, so it is fully testable
//! without Docker or a network.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::dockerfile::{self, Instruction};
use crate::dockerx;
use crate::eol::{self, Date};
use crate::matcher;
use crate::ports;
use crate::project::{self, Project};
use crate::ui;
use crate::yaml::{self, Value};

// ---------------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------------

/// What kind of thing was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Category {
    /// Container images.
    Image,
    /// Environment variables.
    Env,
    /// Volumes and mounts.
    Volume,
    /// Networks.
    Network,
    /// Published ports.
    Port,
    /// Labels.
    Label,
    /// command / entrypoint / healthcheck.
    Command,
    /// Dockerfile instructions.
    Dockerfile,
    /// Service names.
    Service,
    /// Free text over the whole project.
    Text,
}

impl Category {
    /// Stable machine name (used in `--json`).
    pub fn key(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Env => "env",
            Self::Volume => "volume",
            Self::Network => "network",
            Self::Port => "port",
            Self::Label => "label",
            Self::Command => "command",
            Self::Dockerfile => "dockerfile",
            Self::Service => "service",
            Self::Text => "text",
        }
    }
}

/// Where a hit came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Source {
    /// A compose file.
    Project,
    /// A Dockerfile of the project.
    Dockerfile,
    /// Images present in the local Docker daemon.
    Local,
    /// Docker Hub (via `docker search`).
    Hub,
}

impl Source {
    /// Stable machine name.
    pub fn key(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Dockerfile => "dockerfile",
            Self::Local => "local",
            Self::Hub => "hub",
        }
    }
}

/// One search result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// Kind of thing.
    pub category: Category,
    /// Origin.
    pub source: Source,
    /// Service it belongs to, if any.
    pub service: Option<String>,
    /// The matching text (already masked when secret).
    pub text: String,
    /// `file` or `file:line`.
    pub location: Option<String>,
    /// Short flags (`runtime`, `🪦 EOL ...`, `✅ official`).
    pub badges: Vec<String>,
    /// Extra explanation.
    pub note: Option<String>,
}

impl Hit {
    fn new(category: Category, source: Source, text: impl Into<String>) -> Self {
        Self {
            category,
            source,
            service: None,
            text: text.into(),
            location: None,
            badges: Vec::new(),
            note: None,
        }
    }
    fn svc(mut self, s: &str) -> Self {
        self.service = Some(s.to_string());
        self
    }
    fn at(mut self, loc: impl Into<String>) -> Self {
        self.location = Some(loc.into());
        self
    }
    fn badge(mut self, b: impl Into<String>) -> Self {
        self.badges.push(b.into());
        self
    }
    fn note(mut self, n: impl Into<String>) -> Self {
        self.note = Some(n.into());
        self
    }
}

/// Everything a run produced.
#[derive(Debug, Default)]
pub struct Report {
    /// Results.
    pub hits: Vec<Hit>,
    /// Warnings and informational lines (unreadable Dockerfiles, Docker unavailable, ...).
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

/// One requested search (`-i ubuntu`, `-e DB_HOST`, ...). `term == None` only makes sense for images.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    /// What to look for.
    pub category: Category,
    /// Search term.
    pub term: Option<String>,
}

/// Which sources to consult (all `false` = default set).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sources {
    /// Compose files and Dockerfiles.
    pub project: bool,
    /// Local Docker images.
    pub local: bool,
    /// Docker Hub.
    pub hub: bool,
}

/// Parsed `ddf search` options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchOptions {
    /// Requested searches.
    pub specs: Vec<Spec>,
    /// Source restriction.
    pub sources: Sources,
    /// Never touch Docker or the network.
    pub offline: bool,
    /// Whole-token equality.
    pub exact: bool,
    /// Terms are regular expressions.
    pub regex: bool,
    /// Case-sensitive matching.
    pub case: bool,
    /// Max Docker Hub results.
    pub limit: usize,
    /// Only official Hub images.
    pub official: bool,
    /// Show and search secret values.
    pub reveal: bool,
    /// Dockerfile instruction filter (upper-case names).
    pub instr: Vec<String>,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            specs: Vec::new(),
            sources: Sources::default(),
            offline: false,
            exact: false,
            regex: false,
            case: false,
            limit: 25,
            official: false,
            reveal: false,
            instr: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Term matching
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Mode {
    Substr,
    Exact,
    Glob,
    Regex(regex::Regex),
}

/// A compiled search term.
#[derive(Debug, Clone)]
pub struct Term {
    raw: String,
    needle: String,
    mode: Mode,
    case: bool,
}

impl Term {
    /// Compile a term. Wildcards `*`/`?` switch substring matching to glob matching.
    pub fn new(raw: &str, exact: bool, regex: bool, case: bool) -> Result<Self, String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err("empty search term".into());
        }
        let needle = if case { raw.to_string() } else { raw.to_ascii_lowercase() };
        let mode = if regex {
            let pat = if case { raw.to_string() } else { format!("(?i){raw}") };
            Mode::Regex(regex::Regex::new(&pat).map_err(|e| format!("invalid regex `{raw}`: {e}"))?)
        } else if exact {
            Mode::Exact
        } else if raw.contains('*') || raw.contains('?') {
            Mode::Glob
        } else {
            Mode::Substr
        };
        Ok(Self { raw: raw.to_string(), needle, mode, case })
    }

    /// The term as typed.
    pub fn raw(&self) -> &str {
        &self.raw
    }

    fn fold(&self, s: &str) -> String {
        if self.case {
            s.to_string()
        } else {
            s.to_ascii_lowercase()
        }
    }

    /// Does `hay` match?
    pub fn is_match(&self, hay: &str) -> bool {
        match &self.mode {
            Mode::Regex(re) => re.is_match(hay),
            Mode::Substr => self.fold(hay).contains(&self.needle),
            Mode::Glob => matcher::glob_match(&format!("*{}*", self.needle), &self.fold(hay)),
            Mode::Exact => {
                let h = self.fold(hay);
                h == self.needle
                    || h.split(|c: char| c.is_whitespace() || "=:/,;\"'".contains(c))
                        .any(|t| t == self.needle)
            }
        }
    }

    /// Byte ranges to highlight (plain substrings only).
    pub fn spans(&self, hay: &str) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        if !matches!(self.mode, Mode::Substr | Mode::Exact) {
            return out;
        }
        let h = self.fold(hay);
        let mut from = 0;
        while let Some(i) = h[from..].find(&self.needle) {
            out.push((from + i, from + i + self.needle.len()));
            from += i + self.needle.len();
        }
        out
    }

    /// Match a tag fragment as a *word*: `alpine` ~ `alpine`, `alpine3.19`, but not `alpinesque`.
    fn word_match(&self, piece: &str) -> bool {
        match &self.mode {
            Mode::Substr | Mode::Exact => {
                let p = self.fold(piece);
                p == self.needle
                    || (matches!(self.mode, Mode::Substr)
                        && p.strip_prefix(&self.needle)
                            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit())))
            }
            _ => self.is_match(piece),
        }
    }
}

// ---------------------------------------------------------------------------
// Image references
// ---------------------------------------------------------------------------

/// A parsed image reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRef {
    /// Registry host (`ghcr.io`), if any.
    pub registry: Option<String>,
    /// Repository path (`library/ubuntu`, `nginx`).
    pub repo: String,
    /// Tag.
    pub tag: Option<String>,
    /// Digest (`sha256:...`).
    pub digest: Option<String>,
}

impl ImageRef {
    /// `registry/repo` or `repo`.
    pub fn full_name(&self) -> String {
        match &self.registry {
            Some(r) => format!("{r}/{}", self.repo),
            None => self.repo.clone(),
        }
    }
}

/// Parse `[registry[:port]/]repo[:tag][@digest]`.
pub fn parse_image(s: &str) -> ImageRef {
    let s = s.trim();
    let (rest, digest) = match s.split_once('@') {
        Some((a, d)) => (a, Some(d.to_string())),
        None => (s, None),
    };
    let last_slash = rest.rfind('/').map_or(0, |i| i + 1);
    let (name, tag) = match rest[last_slash..].rfind(':') {
        Some(i) => (&rest[..last_slash + i], Some(rest[last_slash + i + 1..].to_string())),
        None => (rest, None),
    };
    let (registry, repo) = match name.split_once('/') {
        Some((first, tail)) if first.contains('.') || first.contains(':') || first == "localhost" => {
            (Some(first.to_string()), tail.to_string())
        }
        _ => (None, name.to_string()),
    };
    ImageRef { registry, repo, tag: tag.filter(|t| !t.is_empty()), digest }
}

/// Why an image matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The repository name matched.
    Name,
    /// Only a tag word matched (`python:3.12-alpine` for `alpine`).
    Tag,
}

/// Compiled image query (`ubuntu`, `ubuntu:22.04`, `alp*`).
#[derive(Debug, Clone)]
pub struct ImageQuery {
    name: Term,
    tag: Option<String>,
}

impl ImageQuery {
    /// Build from `term`; `name:tag` splits off a tag prefix (not for regex terms).
    pub fn new(term: &str, o: &SearchOptions) -> Result<Self, String> {
        let (name, tag) = match term.rsplit_once(':') {
            Some((n, t)) if !o.regex && !n.is_empty() && !t.is_empty() && !t.contains('/') => (n, Some(t)),
            _ => (term, None),
        };
        Ok(Self { name: Term::new(name, o.exact, o.regex, o.case)?, tag: tag.map(str::to_ascii_lowercase) })
    }

    /// The name term (for highlighting).
    pub fn term(&self) -> &Term {
        &self.name
    }

    /// Does `img` match, and why?
    pub fn matches(&self, img: &ImageRef) -> Option<Why> {
        let tag_ok = |t: &Option<String>| match &self.tag {
            None => true,
            Some(q) => t.as_deref().is_some_and(|t| t.to_ascii_lowercase().starts_with(q.as_str())),
        };
        if self.name.is_match(&img.full_name()) && tag_ok(&img.tag) {
            return Some(Why::Name);
        }
        if self.tag.is_none() {
            if let Some(t) = &img.tag {
                if t.split(['-', '_', '+']).any(|p| self.name.word_match(p)) {
                    return Some(Why::Tag);
                }
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Dockerfile FROM analysis
// ---------------------------------------------------------------------------

/// Role of a `FROM` in a multi-stage build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Ends up in the final image.
    Runtime,
    /// Only used to build artifacts.
    Builder,
}

/// An external base image used by a Dockerfile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseRef {
    /// Image after `ARG` substitution.
    pub image: String,
    /// Text as written.
    pub raw: String,
    /// `AS name`.
    pub stage: Option<String>,
    /// Dockerfile line.
    pub line: usize,
    /// Runtime or builder.
    pub role: Role,
    /// Some `$VAR` could not be resolved.
    pub unresolved: bool,
}

/// Expand `$VAR`, `${VAR}`, `${VAR:-d}`, `${VAR-d}`, `${VAR:+a}`, `${VAR+a}`. Returns `(text, unresolved)`.
pub fn subst(s: &str, vars: &HashMap<String, String>) -> (String, bool) {
    let mut out = String::new();
    let mut unresolved = false;
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '$' || i + 1 >= chars.len() {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        if chars[i + 1] == '{' {
            let Some(end) = chars[i + 2..].iter().position(|&c| c == '}') else {
                out.push(chars[i]);
                i += 1;
                continue;
            };
            let inner: String = chars[i + 2..i + 2 + end].iter().collect();
            i += end + 3;
            let (name, op, arg) = split_param(&inner);
            let val = vars.get(name);
            match (op, val) {
                ("", Some(v)) => out.push_str(v),
                ("", None) => unresolved = true,
                (":-", Some(v)) if !v.is_empty() => out.push_str(v),
                (":-" | "-", None) | (":-", Some(_)) => {
                    out.push_str(&subst_inner(arg, vars, &mut unresolved))
                }
                ("-", Some(v)) => out.push_str(v),
                (":+", Some(v)) if !v.is_empty() => out.push_str(&subst_inner(arg, vars, &mut unresolved)),
                ("+", Some(_)) => out.push_str(&subst_inner(arg, vars, &mut unresolved)),
                _ => {}
            }
        } else if chars[i + 1].is_ascii_alphabetic() || chars[i + 1] == '_' {
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            let name: String = chars[i + 1..j].iter().collect();
            match vars.get(&name) {
                Some(v) => out.push_str(v),
                None => unresolved = true,
            }
            i = j;
        } else {
            out.push('$');
            i += 1;
        }
    }
    (out, unresolved)
}

fn subst_inner(arg: &str, vars: &HashMap<String, String>, unresolved: &mut bool) -> String {
    let (t, u) = subst(arg, vars);
    *unresolved |= u;
    t
}

fn split_param(inner: &str) -> (&str, &str, &str) {
    for op in [":-", ":+", "-", "+"] {
        if let Some(i) = inner.find(op) {
            return (&inner[..i], op, &inner[i + op.len()..]);
        }
    }
    (inner, "", "")
}

struct Stage {
    name: Option<String>,
    /// `Ok(base index)` for an external image, `Err(stage index)` when it builds on another stage.
    from: Result<usize, usize>,
}

/// External base images of a Dockerfile. `build_args` override global `ARG` defaults;
/// `target` selects the final stage (`build.target`).
pub fn bases(
    instrs: &[Instruction],
    build_args: &HashMap<String, String>,
    target: Option<&str>,
) -> Vec<BaseRef> {
    let mut globals: HashMap<String, String> = HashMap::new();
    let mut stages: Vec<Stage> = Vec::new();
    let mut found: Vec<BaseRef> = Vec::new();
    let mut seen_from = false;
    for ins in instrs {
        match ins.name.as_str() {
            "ARG" if !seen_from => {
                for w in dockerfile::words(&ins.args) {
                    let (k, v) = w.split_once('=').map_or((w.as_str(), None), |(k, v)| (k, Some(v)));
                    let val = build_args.get(k).cloned().or_else(|| v.map(str::to_string));
                    if let Some(val) = val {
                        globals.insert(k.to_string(), val);
                    }
                }
            }
            "FROM" => {
                seen_from = true;
                let toks: Vec<String> =
                    dockerfile::words(&ins.args).into_iter().filter(|t| !t.starts_with("--")).collect();
                let Some(raw) = toks.first() else { continue };
                let name = (toks.len() >= 3 && toks[1].eq_ignore_ascii_case("as")).then(|| toks[2].clone());
                let (image, unresolved) = subst(raw, &globals);
                let internal = stages
                    .iter()
                    .position(|s| s.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(&image)));
                let from = match internal {
                    Some(i) => Err(i),
                    None if image.eq_ignore_ascii_case("scratch") => Err(usize::MAX),
                    None => {
                        found.push(BaseRef {
                            image,
                            raw: raw.clone(),
                            stage: name.clone(),
                            line: ins.line,
                            role: Role::Builder,
                            unresolved,
                        });
                        Ok(found.len() - 1)
                    }
                };
                stages.push(Stage { name, from });
            }
            _ => {}
        }
    }
    let mut cur = target
        .and_then(|t| {
            stages.iter().position(|s| s.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(t)))
        })
        .or_else(|| stages.len().checked_sub(1));
    let mut guard = 0;
    while let Some(i) = cur {
        guard += 1;
        if guard > stages.len() + 1 {
            break;
        }
        match stages[i].from {
            Ok(b) => {
                found[b].role = Role::Runtime;
                break;
            }
            Err(usize::MAX) => break,
            Err(p) => cur = Some(p),
        }
    }
    found
}

// ---------------------------------------------------------------------------
// Docker access
// ---------------------------------------------------------------------------

/// An image in the local Docker daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalImage {
    /// Image id (`sha256:...`).
    pub id: String,
    /// `repo:tag` names.
    pub tags: Vec<String>,
    /// Layer digests, bottom first.
    pub layers: Vec<String>,
    /// `org.opencontainers.image.base.name` label.
    pub base_label: Option<String>,
    /// Size in bytes.
    pub size: u64,
}

/// A Docker Hub result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubImage {
    /// `name` or `user/name`.
    pub name: String,
    /// Stars.
    pub stars: u64,
    /// Official image.
    pub official: bool,
    /// Description.
    pub description: String,
}

/// Docker operations used by search (faked in tests).
pub trait DockerApi {
    /// All local images.
    fn local_images(&self) -> Result<Vec<LocalImage>, String>;
    /// `docker search`.
    fn hub_search(&self, term: &str, limit: usize, official: bool) -> Result<Vec<HubImage>, String>;
}

/// [`DockerApi`] backed by the `docker` CLI.
pub struct CliDocker {
    /// Environment for Docker (`[docker]` config).
    pub env: Vec<(String, String)>,
    /// Docker executable (`docker`).
    pub bin: String,
}

impl CliDocker {
    /// `docker` from `PATH` with the given environment.
    pub fn new(env: Vec<(String, String)>) -> Self {
        Self { env, bin: "docker".into() }
    }
}

const INSPECT_FMT: &str = "{{.Id}}\t{{join .RepoTags \",\"}}\t{{json .RootFS.Layers}}\t{{index .Config.Labels \"org.opencontainers.image.base.name\"}}\t{{.Size}}";

impl CliDocker {
    fn run(&self, args: &[String], secs: u64) -> Result<String, String> {
        let mut c = std::process::Command::new(&self.bin);
        c.args(args);
        for (k, v) in &self.env {
            c.env(k, v);
        }
        let out = dockerx::run_capture(c, Duration::from_secs(secs))
            .map_err(|e| format!("cannot run docker: {e}"))?;
        if out.timed_out {
            return Err(format!("docker timed out after {secs}s"));
        }
        if out.code != Some(0) {
            let msg = out.stderr.trim().lines().last().unwrap_or("docker failed").to_string();
            return Err(msg);
        }
        Ok(out.stdout)
    }
}

impl DockerApi for CliDocker {
    fn local_images(&self) -> Result<Vec<LocalImage>, String> {
        let ids = self.run(&["image".into(), "ls".into(), "-q".into(), "--no-trunc".into()], 20)?;
        let mut ids: Vec<String> =
            ids.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect();
        ids.sort();
        ids.dedup();
        let mut all = Vec::new();
        for chunk in ids.chunks(100) {
            let mut args: Vec<String> =
                vec!["image".into(), "inspect".into(), "--format".into(), INSPECT_FMT.into()];
            args.extend(chunk.iter().cloned());
            all.extend(parse_inspect(&self.run(&args, 30)?));
        }
        Ok(all)
    }

    fn hub_search(&self, term: &str, limit: usize, official: bool) -> Result<Vec<HubImage>, String> {
        let mut args: Vec<String> =
            vec!["search".into(), "--no-trunc".into(), "--limit".into(), limit.to_string()];
        if official {
            args.push("--filter".into());
            args.push("is-official=true".into());
        }
        args.push("--format".into());
        args.push("{{.Name}}\t{{.StarCount}}\t{{.IsOfficial}}\t{{.Description}}".into());
        args.push(term.to_string());
        Ok(parse_hub(&self.run(&args, 20)?))
    }
}

/// Parse the output of `docker image inspect --format INSPECT_FMT`.
pub fn parse_inspect(out: &str) -> Vec<LocalImage> {
    out.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            if f.len() < 5 || f[0].is_empty() {
                return None;
            }
            let layers = match serde_json::from_str::<serde_json::Value>(f[2]) {
                Ok(serde_json::Value::Array(a)) => {
                    a.iter().filter_map(|v| v.as_str().map(String::from)).collect()
                }
                _ => Vec::new(),
            };
            let label = f[3].trim();
            Some(LocalImage {
                id: f[0].to_string(),
                tags: f[1]
                    .split(',')
                    .filter(|t| !t.is_empty() && *t != "<none>:<none>")
                    .map(String::from)
                    .collect(),
                layers,
                base_label: (!label.is_empty() && label != "<no value>").then(|| label.to_string()),
                size: f[4].trim().parse().unwrap_or(0),
            })
        })
        .collect()
}

/// Parse the output of `docker search --format`.
pub fn parse_hub(out: &str) -> Vec<HubImage> {
    out.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.splitn(4, '\t').collect();
            if f.len() < 3 || f[0].trim().is_empty() {
                return None;
            }
            Some(HubImage {
                name: f[0].trim().to_string(),
                stars: f[1].trim().parse().unwrap_or(0),
                official: matches!(f[2].trim(), "true" | "[OK]"),
                description: f.get(3).map(|d| d.trim().to_string()).unwrap_or_default(),
            })
        })
        .collect()
}

/// Human size (`1.2 GB`).
pub fn human_size(n: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    #[allow(clippy::cast_precision_loss)]
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1000.0 && i < U.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

fn short_id(id: &str) -> String {
    id.trim_start_matches("sha256:").chars().take(12).collect()
}

// ---------------------------------------------------------------------------
// Secrets
// ---------------------------------------------------------------------------

const SECRET_WORDS: [&str; 9] =
    ["PASSWORD", "PASSWD", "SECRET", "TOKEN", "API_KEY", "APIKEY", "PRIVATE", "CREDENTIAL", "ACCESS_KEY"];

/// Does an env/label key look like it holds a secret?
pub fn is_secret_key(key: &str) -> bool {
    let k = key.to_ascii_uppercase();
    SECRET_WORDS.iter().any(|w| k.contains(w))
}

const MASK: &str = "••••";

// ---------------------------------------------------------------------------
// Project context
// ---------------------------------------------------------------------------

/// A loaded project plus what is needed to resolve Dockerfiles.
pub struct ProjectCtx<'a> {
    /// The project.
    pub project: &'a Project,
    /// Base directory for services defined in the root file (same rule as other commands).
    pub root_base: PathBuf,
}

impl ProjectCtx<'_> {
    fn base_for(&self, service: &str) -> PathBuf {
        match self.project.origin(service) {
            Some(o) if o.file != self.project.root => crate::pathx::simplify_verbatim(&o.dir),
            _ => self.root_base.clone(),
        }
    }
    fn file_of(&self, service: &str) -> String {
        self.project
            .origin(service)
            .map_or_else(|| self.project.root.clone(), |o| o.file.clone())
            .display()
            .to_string()
    }
    fn dir_of(&self, service: &str) -> PathBuf {
        self.project.origin(service).map_or_else(
            || self.project.root.parent().unwrap_or_else(|| Path::new(".")).to_path_buf(),
            |o| o.dir.clone(),
        )
    }
}

fn svc_map(services: &yaml::Mapping) -> Vec<(&str, &Value)> {
    services.iter().filter_map(|(k, v)| Some((k.as_str()?, v))).collect()
}

fn text_of(v: &Value) -> String {
    yaml::scalar(v).unwrap_or_default()
}

/// `KEY=value` pairs from a map or list (`K=V` / bare `K`).
fn pairs(v: &Value) -> Vec<(String, Option<String>)> {
    match v {
        Value::Mapping(m) => m
            .iter()
            .filter_map(|(k, v)| {
                Some((k.as_str().map(String::from).or_else(|| yaml::scalar(k))?, yaml::scalar(v)))
            })
            .collect(),
        Value::Sequence(s) => s
            .iter()
            .filter_map(yaml::scalar)
            .map(|e| match e.split_once('=') {
                Some((k, v)) => (k.to_string(), Some(v.to_string())),
                None => (e, None),
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn build_args(svc: &Value) -> HashMap<String, String> {
    yaml::get(svc, "build")
        .and_then(|b| yaml::get(b, "args"))
        .map(|a| pairs(a).into_iter().filter_map(|(k, v)| Some((k, v?))).collect())
        .unwrap_or_default()
}

fn build_target(svc: &Value) -> Option<String> {
    yaml::get(svc, "build").and_then(|b| yaml::get(b, "target")).and_then(yaml::scalar)
}

fn read_dockerfile(path: &Path) -> Result<String, String> {
    std::fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn eol_badge(image: &str, today: Date) -> Option<String> {
    let r = parse_image(image);
    eol::status(&r.repo, r.tag.as_deref()?, today).map(eol::Status::badge)
}

// ---------------------------------------------------------------------------
// Searches over the project
// ---------------------------------------------------------------------------

/// Images used by the project (service `image:` and Dockerfile `FROM`), matching `q` (all when `None`).
pub fn project_images(
    pc: &ProjectCtx<'_>,
    q: Option<&ImageQuery>,
    today: Date,
    notes: &mut Vec<String>,
) -> Vec<Hit> {
    let services = pc.project.effective_services();
    let mut out = Vec::new();
    for (name, svc) in svc_map(&services) {
        let file = pc.file_of(name);
        if let Some(img) = yaml::get(svc, "image").and_then(yaml::scalar).filter(|s| !s.is_empty()) {
            let why = q.map_or(Some(Why::Name), |q| q.matches(&parse_image(&img)));
            if let Some(why) = why {
                let mut h =
                    Hit::new(Category::Image, Source::Project, img.clone()).svc(name).at(file.clone());
                if why == Why::Tag {
                    h = h.note("matched in tag");
                }
                if let Some(b) = eol_badge(&img, today) {
                    h = h.badge(b);
                }
                out.push(h);
            }
        }
        let info = match dockerfile::build_info(svc, &pc.base_for(name)) {
            Ok(Some(i)) => i,
            Ok(None) => continue,
            Err(e) => {
                notes.push(format!("{name}: {e}"));
                continue;
            }
        };
        let text = match read_dockerfile(&info.dockerfile) {
            Ok(t) => t,
            Err(e) => {
                notes.push(format!("{name}: cannot read Dockerfile ({e})"));
                continue;
            }
        };
        let instrs = dockerfile::parse(&text);
        let target = build_target(svc);
        for b in bases(&instrs, &build_args(svc), target.as_deref()) {
            let why = q.map_or(Some(Why::Name), |q| q.matches(&parse_image(&b.image)));
            let Some(why) = why else { continue };
            let mut h = Hit::new(Category::Image, Source::Dockerfile, b.image.clone())
                .svc(name)
                .at(format!("{}:{}", info.dockerfile.display(), b.line))
                .badge(match b.role {
                    Role::Runtime => "runtime",
                    Role::Builder => "builder",
                });
            if why == Why::Tag {
                h = h.note("matched in tag");
            }
            if b.unresolved {
                h = h.badge("⚠️ unresolved ARG");
            }
            if let Some(e) = eol_badge(&b.image, today) {
                h = h.badge(e);
            }
            out.push(h);
        }
    }
    out
}

/// `ddf search -i` without a term: every distinct image in use, with the services using it.
pub fn aggregate_images(hits: Vec<Hit>) -> Vec<Hit> {
    let mut map: BTreeMap<(Source, String), (Vec<String>, Hit)> = BTreeMap::new();
    for h in hits {
        let e = map.entry((h.source, h.text.clone())).or_insert_with(|| {
            let mut first = h.clone();
            first.service = None;
            first.location = None;
            first.note = None;
            first.badges.retain(|b| b.contains("EOL"));
            (Vec::new(), first)
        });
        if let Some(s) = &h.service {
            if !e.0.contains(s) {
                e.0.push(s.clone());
            }
        }
    }
    map.into_values()
        .map(|(svcs, mut h)| {
            let shown: Vec<&str> = svcs.iter().take(5).map(String::as_str).collect();
            let more = svcs.len().saturating_sub(5);
            h.note = Some(format!(
                "{} service{}: {}{}",
                svcs.len(),
                if svcs.len() == 1 { "" } else { "s" },
                shown.join(", "),
                if more > 0 { format!(" +{more}") } else { String::new() }
            ));
            h
        })
        .collect()
}

fn env_hits(pc: &ProjectCtx<'_>, t: &Term, reveal: bool, notes: &mut Vec<String>) -> Vec<Hit> {
    let services = pc.project.effective_services();
    let mut out = Vec::new();
    let mut push = |name: &str, key: &str, val: Option<&str>, loc: String, via: &str| {
        let secret = is_secret_key(key);
        let shown = match (val, secret && !reveal) {
            (Some(_), true) => format!("{key}={MASK}"),
            (Some(v), false) => format!("{key}={v}"),
            (None, _) => key.to_string(),
        };
        let hay = if secret && !reveal { key.to_string() } else { shown.clone() };
        if t.is_match(&hay) {
            let mut h = Hit::new(Category::Env, Source::Project, shown).svc(name).at(loc);
            if !via.is_empty() {
                h = h.note(via.to_string());
            }
            if secret && !reveal {
                h = h.badge("🔒 masked");
            }
            out.push(h);
        }
    };
    for (name, svc) in svc_map(&services) {
        let file = pc.file_of(name);
        if let Some(env) = yaml::get(svc, "environment") {
            for (k, v) in pairs(env) {
                push(name, &k, v.as_deref(), file.clone(), "");
            }
        }
        let files: Vec<String> = match yaml::get(svc, "env_file") {
            Some(Value::String(s)) => vec![s.clone()],
            Some(Value::Sequence(s)) => s
                .iter()
                .filter_map(|e| match e {
                    Value::String(p) => Some(p.clone()),
                    Value::Mapping(m) => m.get("path").and_then(yaml::scalar),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        for f in files {
            let path = crate::util::resolve_path(&pc.dir_of(name), &f);
            match std::fs::read(&path) {
                Ok(b) => {
                    for (k, v) in project::parse_env_file(&String::from_utf8_lossy(&b)) {
                        push(name, &k, Some(&v), path.display().to_string(), "env_file");
                    }
                }
                Err(e) => notes.push(format!("{name}: cannot read env_file {} ({e})", path.display())),
            }
        }
    }
    out
}

fn volume_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Mapping(m) => {
            let src = m.get("source").and_then(yaml::scalar).unwrap_or_default();
            let dst = m.get("target").and_then(yaml::scalar).unwrap_or_default();
            let ty = m.get("type").and_then(yaml::scalar);
            let mut s = if src.is_empty() { dst } else { format!("{src}:{dst}") };
            if let Some(ty) = ty {
                s.push_str(&format!(" ({ty})"));
            }
            Some(s)
        }
        _ => None,
    }
}

fn top_level_names(pc: &ProjectCtx<'_>, key: &str) -> Vec<String> {
    yaml::get(pc.project.merged.doc(), key)
        .and_then(Value::as_mapping)
        .map(|m| m.iter().filter_map(|(k, _)| k.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

fn volume_hits(pc: &ProjectCtx<'_>, t: &Term) -> Vec<Hit> {
    let services = pc.project.effective_services();
    let mut out = Vec::new();
    for (name, svc) in svc_map(&services) {
        if let Some(list) = yaml::get(svc, "volumes").and_then(Value::as_sequence) {
            for v in list {
                if let Some(s) = volume_text(v).filter(|s| t.is_match(s)) {
                    out.push(Hit::new(Category::Volume, Source::Project, s).svc(name).at(pc.file_of(name)));
                }
            }
        }
    }
    for n in top_level_names(pc, "volumes") {
        if t.is_match(&n) {
            out.push(
                Hit::new(Category::Volume, Source::Project, n).at(pc.file_of_root()).note("named volume"),
            );
        }
    }
    out
}

impl ProjectCtx<'_> {
    fn file_of_root(&self) -> String {
        self.project.root.display().to_string()
    }
}

fn network_hits(pc: &ProjectCtx<'_>, t: &Term) -> Vec<Hit> {
    let services = pc.project.effective_services();
    let mut out = Vec::new();
    for (name, svc) in svc_map(&services) {
        let mut names: Vec<(String, &str)> = Vec::new();
        if let Some(n) = yaml::get(svc, "networks") {
            names.extend(pairs(n).into_iter().map(|(k, _)| (k, "")));
        }
        if let Some(m) = yaml::get(svc, "network_mode").and_then(yaml::scalar) {
            names.push((m, "network_mode"));
        }
        for (n, note) in names {
            if t.is_match(&n) {
                let mut h = Hit::new(Category::Network, Source::Project, n).svc(name).at(pc.file_of(name));
                if !note.is_empty() {
                    h = h.note(note);
                }
                out.push(h);
            }
        }
    }
    for n in top_level_names(pc, "networks") {
        if t.is_match(&n) {
            out.push(
                Hit::new(Category::Network, Source::Project, n).at(pc.file_of_root()).note("defined network"),
            );
        }
    }
    out
}

fn port_hits(pc: &ProjectCtx<'_>, t: &Term) -> Vec<Hit> {
    let services = pc.project.effective_services();
    let query = ports::parse_query(t.raw()).ok();
    let mut out = Vec::new();
    for sp in ports::service_ports(&services) {
        for e in &sp.entries {
            let ok = match (&query, &e.mapping) {
                (Some((p, proto)), Some(m)) => m.involves(*p, *proto),
                _ => t.is_match(&e.raw),
            };
            if ok {
                let mut h = Hit::new(Category::Port, Source::Project, e.raw.clone())
                    .svc(&sp.service)
                    .at(pc.file_of(&sp.service));
                if let Some(m) = &e.mapping {
                    if let Some(ip) = &m.host_ip {
                        if ip != "127.0.0.1" && ip != "::1" && ip != "localhost" {
                            h = h.badge(format!("bind {ip}"));
                        }
                    } else if m.host.is_some() {
                        h = h.badge("all interfaces");
                    }
                }
                out.push(h);
            }
        }
    }
    out
}

fn label_hits(pc: &ProjectCtx<'_>, t: &Term) -> Vec<Hit> {
    let services = pc.project.effective_services();
    let mut out = Vec::new();
    for (name, svc) in svc_map(&services) {
        let mut all = Vec::new();
        if let Some(l) = yaml::get(svc, "labels") {
            all.extend(pairs(l));
        }
        if let Some(l) = yaml::get(svc, "deploy").and_then(|d| yaml::get(d, "labels")) {
            all.extend(pairs(l));
        }
        for (k, v) in all {
            let s = v.map_or_else(|| k.clone(), |v| format!("{k}={v}"));
            if t.is_match(&s) {
                out.push(Hit::new(Category::Label, Source::Project, s).svc(name).at(pc.file_of(name)));
            }
        }
    }
    out
}

fn words_of(v: &Value) -> String {
    match v {
        Value::Sequence(s) => s.iter().filter_map(yaml::scalar).collect::<Vec<_>>().join(" "),
        other => text_of(other),
    }
}

fn command_hits(pc: &ProjectCtx<'_>, t: &Term) -> Vec<Hit> {
    let services = pc.project.effective_services();
    let mut out = Vec::new();
    for (name, svc) in svc_map(&services) {
        let mut items: Vec<(&str, String)> = Vec::new();
        for key in ["command", "entrypoint"] {
            if let Some(v) = yaml::get(svc, key) {
                items.push((key, words_of(v)));
            }
        }
        if let Some(v) = yaml::get(svc, "healthcheck").and_then(|h| yaml::get(h, "test")) {
            items.push(("healthcheck", words_of(v)));
        }
        for (k, s) in items {
            if t.is_match(&s) {
                out.push(
                    Hit::new(Category::Command, Source::Project, s).svc(name).at(pc.file_of(name)).badge(k),
                );
            }
        }
    }
    out
}

fn service_hits(pc: &ProjectCtx<'_>, t: &Term) -> Vec<Hit> {
    let services = pc.project.effective_services();
    let mut out = Vec::new();
    for (name, svc) in svc_map(&services) {
        let mut names = vec![(name.to_string(), "")];
        for key in ["container_name", "hostname"] {
            if let Some(v) = yaml::get(svc, key).and_then(yaml::scalar) {
                names.push((v, key));
            }
        }
        for (n, key) in names {
            if t.is_match(&n) {
                let mut h = Hit::new(Category::Service, Source::Project, n).svc(name).at(pc.file_of(name));
                if let Some(img) = yaml::get(svc, "image").and_then(yaml::scalar) {
                    h = h.note(format!("image: {img}"));
                }
                if !key.is_empty() {
                    h = h.badge(key);
                }
                out.push(h);
            }
        }
    }
    out
}

fn dockerfile_hits(pc: &ProjectCtx<'_>, t: &Term, instr: &[String], notes: &mut Vec<String>) -> Vec<Hit> {
    let services = pc.project.effective_services();
    let mut out = Vec::new();
    let mut done: Vec<PathBuf> = Vec::new();
    for (name, svc) in svc_map(&services) {
        let Ok(Some(info)) = dockerfile::build_info(svc, &pc.base_for(name)) else { continue };
        if done.contains(&info.dockerfile) {
            continue;
        }
        done.push(info.dockerfile.clone());
        let text = match read_dockerfile(&info.dockerfile) {
            Ok(t) => t,
            Err(e) => {
                notes.push(format!("{name}: cannot read Dockerfile ({e})"));
                continue;
            }
        };
        for ins in dockerfile::parse(&text) {
            if !instr.is_empty() && !instr.iter().any(|i| i == &ins.name) {
                continue;
            }
            let full = format!("{} {}", ins.name, ins.args);
            if t.is_match(&full) {
                let shown: String = if full.chars().count() > 200 {
                    full.chars().take(200).collect::<String>() + "…"
                } else {
                    full
                };
                out.push(Hit::new(Category::Dockerfile, Source::Dockerfile, shown).svc(name).at(format!(
                    "{}:{}",
                    info.dockerfile.display(),
                    ins.line
                )));
            }
        }
    }
    out
}

fn flatten(v: &Value, path: &str, secret: bool, reveal: bool, out: &mut Vec<(String, String)>) {
    match v {
        Value::Mapping(m) => {
            for (k, val) in m {
                let key = k.as_str().map(String::from).or_else(|| yaml::scalar(k)).unwrap_or_default();
                flatten(val, &format!("{path}.{key}"), secret || is_secret_key(&key), reveal, out);
            }
        }
        Value::Sequence(s) => {
            for (i, val) in s.iter().enumerate() {
                if let Some(e) = yaml::scalar(val) {
                    let hide =
                        !reveal && (secret || e.split_once('=').is_some_and(|(k, _)| is_secret_key(k)));
                    let shown = match (hide, e.split_once('=')) {
                        (true, Some((k, _))) => format!("{k}={MASK}"),
                        (true, None) => MASK.to_string(),
                        _ => e,
                    };
                    out.push((format!("{path}[{i}]"), shown));
                } else {
                    flatten(val, &format!("{path}[{i}]"), secret, reveal, out);
                }
            }
        }
        other => {
            if let Some(s) = yaml::scalar(other) {
                out.push((path.to_string(), if secret && !reveal { MASK.to_string() } else { s }));
            }
        }
    }
}

fn text_hits(pc: &ProjectCtx<'_>, t: &Term, reveal: bool) -> Vec<Hit> {
    let services = pc.project.effective_services();
    let mut out = Vec::new();
    for (name, svc) in svc_map(&services) {
        if t.is_match(name) {
            out.push(
                Hit::new(Category::Text, Source::Project, format!("service {name}"))
                    .svc(name)
                    .at(pc.file_of(name)),
            );
        }
        let mut flat = Vec::new();
        flatten(svc, "", false, reveal, &mut flat);
        for (p, v) in flat {
            let line = format!("{}={v}", p.trim_start_matches('.'));
            if v != MASK && t.is_match(&line) {
                out.push(Hit::new(Category::Text, Source::Project, line).svc(name).at(pc.file_of(name)));
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Local images and Docker Hub
// ---------------------------------------------------------------------------

/// Local images matching `q`, including images *derived* from a matching base (shared layer prefix
/// or the `org.opencontainers.image.base.name` label).
pub fn local_hits(images: &[LocalImage], q: &ImageQuery) -> Vec<Hit> {
    let name_of =
        |i: &LocalImage| i.tags.first().cloned().unwrap_or_else(|| format!("<none> {}", short_id(&i.id)));
    let direct: Vec<(usize, Why)> = images
        .iter()
        .enumerate()
        .filter_map(|(n, i)| i.tags.iter().find_map(|t| q.matches(&parse_image(t))).map(|w| (n, w)))
        .collect();
    let mut out = Vec::new();
    for &(n, why) in &direct {
        let i = &images[n];
        let mut h = Hit::new(Category::Image, Source::Local, name_of(i)).badge(human_size(i.size));
        if i.tags.len() > 1 {
            h = h.note(format!("also: {}", i.tags[1..].join(", ")));
        }
        if why == Why::Tag {
            h = h.note("matched in tag");
        }
        out.push(h.badge(short_id(&i.id)));
    }
    for (n, i) in images.iter().enumerate() {
        if direct.iter().any(|(d, _)| *d == n) {
            continue;
        }
        let parent = direct.iter().map(|(d, _)| &images[*d]).find(|b| {
            !b.layers.is_empty() && b.layers.len() < i.layers.len() && i.layers.starts_with(&b.layers)
        });
        let label = i.base_label.as_deref().filter(|l| q.matches(&parse_image(l)).is_some());
        let how = match (parent, label) {
            (Some(p), _) => Some(format!("derived from {}", name_of(p))),
            (None, Some(l)) => Some(format!("base label: {l}")),
            _ => None,
        };
        if let Some(how) = how {
            out.push(
                Hit::new(Category::Image, Source::Local, name_of(i))
                    .badge(human_size(i.size))
                    .badge(short_id(&i.id))
                    .note(how),
            );
        }
    }
    out
}

fn hub_hits(list: Vec<HubImage>) -> Vec<Hit> {
    list.into_iter()
        .map(|h| {
            let mut x = Hit::new(Category::Image, Source::Hub, h.name);
            if h.official {
                x = x.badge("✅ official");
            }
            x = x.badge(format!("⭐ {}", h.stars));
            if !h.description.is_empty() {
                x = x.note(h.description);
            }
            x
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Orchestration
// ---------------------------------------------------------------------------

/// Run every requested search.
pub fn execute(
    opts: &SearchOptions,
    pc: Option<&ProjectCtx<'_>>,
    docker: &dyn DockerApi,
    today: Date,
) -> Result<Report, String> {
    let s = opts.sources;
    let any = s.project || s.local || s.hub;
    let (want_project, want_local, want_hub) = (!any || s.project, !any || s.local, !any || s.hub);
    let mut rep = Report::default();
    let mut local_cache: Option<Result<Vec<LocalImage>, String>> = None;
    let mut warned_no_project = false;

    for spec in &opts.specs {
        let term = spec.term.as_deref();
        if spec.category == Category::Image {
            let q = term.map(|t| ImageQuery::new(t, opts)).transpose()?;
            if want_project {
                match pc {
                    Some(pc) => {
                        let hits = project_images(pc, q.as_ref(), today, &mut rep.notes);
                        rep.hits.extend(if q.is_none() { aggregate_images(hits) } else { hits });
                    }
                    None if !warned_no_project => {
                        warned_no_project = true;
                        rep.notes.push("no compose file found: project search skipped".into());
                    }
                    None => {}
                }
            }
            let Some(q) = q else { continue };
            if want_local && !opts.offline {
                let r = local_cache.get_or_insert_with(|| docker.local_images());
                match r {
                    Ok(list) => rep.hits.extend(local_hits(list, &q)),
                    Err(e) => rep.notes.push(format!("local Docker images unavailable: {e}")),
                }
            }
            if want_hub && !opts.offline && (!any || s.hub || !s.project) {
                let name = term.map_or("", |t| t.rsplit_once(':').map_or(t, |(n, _)| n));
                match docker.hub_search(name, opts.limit, opts.official) {
                    Ok(list) => rep.hits.extend(hub_hits(list)),
                    Err(e) => rep.notes.push(format!("Docker Hub search failed: {e}")),
                }
            }
            continue;
        }
        let Some(raw) = term else { return Err(format!("`{}` search needs a term", spec.category.key())) };
        let t = Term::new(raw, opts.exact, opts.regex, opts.case)?;
        let Some(pc) = pc else {
            if !warned_no_project {
                warned_no_project = true;
                rep.notes.push("no compose file found: project search skipped".into());
            }
            continue;
        };
        let hits = match spec.category {
            Category::Env => env_hits(pc, &t, opts.reveal, &mut rep.notes),
            Category::Volume => volume_hits(pc, &t),
            Category::Network => network_hits(pc, &t),
            Category::Port => port_hits(pc, &t),
            Category::Label => label_hits(pc, &t),
            Category::Command => command_hits(pc, &t),
            Category::Dockerfile => dockerfile_hits(pc, &t, &opts.instr, &mut rep.notes),
            Category::Service => service_hits(pc, &t),
            Category::Text => text_hits(pc, &t, opts.reveal),
            Category::Image => unreachable!(),
        };
        rep.hits.extend(hits);
    }
    rep.notes.dedup();
    Ok(rep)
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

fn heading(c: Category, s: Source) -> (&'static str, &'static str) {
    match (c, s) {
        (Category::Image, Source::Project) => ("📦", "Compose images"),
        (Category::Image, Source::Dockerfile) => ("🐳", "Dockerfile base images"),
        (Category::Image, Source::Local) => ("💾", "Local Docker images"),
        (Category::Image, Source::Hub) => ("🌐", "Docker Hub"),
        (Category::Env, _) => ("🌱", "Environment"),
        (Category::Volume, _) => ("📂", "Volumes"),
        (Category::Network, _) => ("🔌", "Networks"),
        (Category::Port, _) => ("🚪", "Ports"),
        (Category::Label, _) => ("🏷️", "Labels"),
        (Category::Command, _) => ("⌨️", "Commands"),
        (Category::Dockerfile, _) => ("📜", "Dockerfile instructions"),
        (Category::Service, _) => ("🎯", "Services"),
        (Category::Text, _) => ("🔍", "Text matches"),
    }
}

fn highlight(text: &str, spans: &[(usize, usize)]) -> String {
    if spans.is_empty() {
        return ui::esc(text);
    }
    let mut out = String::new();
    let mut at = 0;
    for &(a, b) in spans {
        if a < at || b > text.len() || !text.is_char_boundary(a) || !text.is_char_boundary(b) {
            continue;
        }
        out.push_str(&ui::esc(&text[at..a]));
        out.push_str(&format!("[bold #000000 on #FFD54F]{}[/]", ui::esc(&text[a..b])));
        at = b;
    }
    out.push_str(&ui::esc(&text[at..]));
    out
}

/// Render the report as markup lines. `terms` maps each category to the term used for highlighting.
pub fn render(rep: &Report, terms: &HashMap<Category, Term>) -> Vec<String> {
    let mut groups: BTreeMap<(Category, Source), Vec<&Hit>> = BTreeMap::new();
    for h in &rep.hits {
        groups.entry((h.category, h.source)).or_default().push(h);
    }
    let mut lines = Vec::new();
    for ((c, s), hits) in &groups {
        let (icon, title) = heading(*c, *s);
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push(format!("{icon} [bold #FFAA00]{title}[/] [dim]({})[/]", hits.len()));
        let rows: Vec<Vec<String>> = hits
            .iter()
            .map(|h| {
                let spans = terms.get(c).map(|t| t.spans(&h.text)).unwrap_or_default();
                let mut text = highlight(&h.text, &spans);
                if !h.badges.is_empty() {
                    let b: Vec<String> = h.badges.iter().map(|b| ui::esc(b)).collect();
                    text.push_str(&format!("  [dim][{}][/]", b.join("] [")));
                }
                let svc = h
                    .service
                    .as_deref()
                    .map_or_else(String::new, |s| format!("[bold cyan]{}[/]", ui::esc(s)));
                let mut tail = String::new();
                if let Some(n) = &h.note {
                    tail.push_str(&format!("[italic]{}[/]", ui::esc(n)));
                }
                if let Some(l) = &h.location {
                    if !tail.is_empty() {
                        tail.push_str("  ");
                    }
                    tail.push_str(&format!("[dim]{}[/]", ui::esc(l)));
                }
                vec![format!("  {svc}"), text, tail]
            })
            .collect();
        for l in ui::table(&rows) {
            lines.push(l.trim_end().to_string());
        }
    }
    for n in &rep.notes {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push(format!("⚠️ [yellow]{}[/]", ui::esc(n)));
    }
    lines.push(String::new());
    lines.push(if rep.hits.is_empty() {
        "🤷 [yellow]No results.[/]".to_string()
    } else {
        format!(
            "📊 [bold green]{}[/] result{} in {} group{}",
            rep.hits.len(),
            plural(rep.hits.len()),
            groups.len(),
            plural(groups.len())
        )
    });
    lines
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// Hits as a JSON array.
pub fn to_json(rep: &Report) -> String {
    let arr: Vec<serde_json::Value> = rep
        .hits
        .iter()
        .map(|h| {
            let mut m = serde_json::Map::new();
            m.insert("category".into(), serde_json::Value::String(h.category.key().into()));
            m.insert("source".into(), serde_json::Value::String(h.source.key().into()));
            m.insert(
                "service".into(),
                h.service.clone().map_or(serde_json::Value::Null, serde_json::Value::String),
            );
            m.insert("text".into(), serde_json::Value::String(h.text.clone()));
            m.insert(
                "location".into(),
                h.location.clone().map_or(serde_json::Value::Null, serde_json::Value::String),
            );
            m.insert(
                "badges".into(),
                serde_json::Value::Array(h.badges.iter().cloned().map(serde_json::Value::String).collect()),
            );
            m.insert(
                "note".into(),
                h.note.clone().map_or(serde_json::Value::Null, serde_json::Value::String),
            );
            serde_json::Value::Object(m)
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::Value::Array(arr)).unwrap_or_else(|_| "[]".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::Cache;
    use crate::testutil::TempDir;

    const TODAY: Date = (2026, 12, 30);

    fn opts() -> SearchOptions {
        SearchOptions::default()
    }
    fn iq(t: &str) -> ImageQuery {
        ImageQuery::new(t, &opts()).unwrap()
    }
    fn s(v: &[(&str, &str)]) -> HashMap<String, String> {
        v.iter().map(|(a, b)| ((*a).to_string(), (*b).to_string())).collect()
    }

    struct Fake {
        local: Result<Vec<LocalImage>, String>,
        hub: Result<Vec<HubImage>, String>,
    }
    impl DockerApi for Fake {
        fn local_images(&self) -> Result<Vec<LocalImage>, String> {
            self.local.clone()
        }
        fn hub_search(&self, term: &str, limit: usize, official: bool) -> Result<Vec<HubImage>, String> {
            assert!(limit > 0);
            let _ = official;
            self.hub.clone().map(|v| v.into_iter().filter(|h| h.name.contains(term)).collect())
        }
    }
    fn nodocker() -> Fake {
        Fake { local: Err("daemon down".into()), hub: Err("offline".into()) }
    }

    fn load(dir: &TempDir) -> Project {
        Project::load(&dir.path().join("docker-compose.yml"), &Cache::disabled()).unwrap()
    }

    fn proj() -> TempDir {
        let d = TempDir::new();
        d.write(
            "docker-compose.yml",
            "services:\n  web:\n    build:\n      context: ./web\n      args:\n        BASE: ubuntu:22.04\n    environment:\n      DB_HOST: db\n      DB_PASSWORD: hunter2\n    ports:\n      - \"8080:80\"\n    volumes:\n      - ./data:/var/data\n    networks: [front]\n    labels:\n      traefik.enable: \"true\"\n    command: [\"nginx\", \"-g\", \"daemon off;\"]\n  db:\n    image: postgres:12\n    env_file: db.env\n    ports:\n      - \"127.0.0.1:5432:5432\"\n    container_name: main-db\n  cache:\n    image: python:3.12-alpine\n  old:\n    image: ubuntu:18.04\nnetworks:\n  front: {}\nvolumes:\n  pgdata: {}\n",
        );
        d.write("db.env", "POSTGRES_USER=app\nPOSTGRES_PASSWORD=s3cret\n");
        d.write(
            "web/Dockerfile",
            "ARG BASE=debian:12\nARG GO=1.22\nFROM golang:${GO} AS build\nRUN go build\nFROM --platform=linux/amd64 ${BASE} AS run\nRUN apt-get update && apt-get install -y curl\nCOPY --from=build /out /app\n",
        );
        d
    }

    #[test]
    fn parses_image_refs() {
        let r = parse_image("ghcr.io/acme/app:1.2@sha256:abc");
        assert_eq!(
            (r.registry.as_deref(), r.repo.as_str(), r.tag.as_deref()),
            (Some("ghcr.io"), "acme/app", Some("1.2"))
        );
        assert_eq!(r.digest.as_deref(), Some("sha256:abc"));
        let r = parse_image("localhost:5000/x");
        assert_eq!((r.registry.as_deref(), r.repo.as_str(), r.tag), (Some("localhost:5000"), "x", None));
        let r = parse_image("library/ubuntu");
        assert_eq!((r.registry, r.repo.as_str()), (None, "library/ubuntu"));
        assert_eq!(parse_image("nginx").tag, None);
        assert_eq!(parse_image("ubuntu:22.04").full_name(), "ubuntu");
    }

    #[test]
    fn image_query_name_and_tag() {
        let ub = iq("ubuntu");
        assert_eq!(ub.matches(&parse_image("ubuntu:22.04")), Some(Why::Name));
        assert_eq!(ub.matches(&parse_image("myorg/ubuntu-base:1")), Some(Why::Name));
        assert_eq!(ub.matches(&parse_image("ubuntu")), Some(Why::Name));
        assert_eq!(ub.matches(&parse_image("debian:12")), None);
        let al = iq("alpine");
        assert_eq!(al.matches(&parse_image("python:3.12-alpine")), Some(Why::Tag));
        assert_eq!(al.matches(&parse_image("node:20-alpine3.19")), Some(Why::Tag));
        assert_eq!(al.matches(&parse_image("alpine:3.19")), Some(Why::Name));
        assert_eq!(al.matches(&parse_image("x:alpinesque")), None);
        let t = iq("ubuntu:22");
        assert_eq!(t.matches(&parse_image("ubuntu:22.04")), Some(Why::Name));
        assert_eq!(t.matches(&parse_image("ubuntu:20.04")), None);
        assert_eq!(iq("nod*").matches(&parse_image("node:20")), Some(Why::Name));
        let ex = ImageQuery::new("node", &SearchOptions { exact: true, ..opts() }).unwrap();
        assert_eq!(ex.matches(&parse_image("nodejs:1")), None);
        let rx = ImageQuery::new("^ubuntu$", &SearchOptions { regex: true, case: true, ..opts() }).unwrap();
        assert_eq!(rx.matches(&parse_image("ubuntu:22.04")), Some(Why::Name));
        assert_eq!(rx.matches(&parse_image("myubuntu")), None);
    }

    #[test]
    fn term_modes_and_spans() {
        let t = Term::new("Host", false, false, false).unwrap();
        assert!(t.is_match("DB_HOST=x"));
        assert_eq!(t.spans("DB_HOST=host"), vec![(3, 7), (8, 12)]);
        assert!(!Term::new("Host", false, false, true).unwrap().is_match("db_host"));
        assert!(Term::new("db?host", false, false, false).unwrap().is_match("xdb_hostx"));
        assert!(Term::new("ho", true, false, false).is_ok());
        let e = Term::new("db", true, false, false).unwrap();
        assert!(e.is_match("DB=1") && !e.is_match("dbx"));
        let r = Term::new("^db_.*t$", false, true, true).unwrap();
        assert!(r.is_match("db_host") && !r.is_match("DB_HOST") && r.spans("db_host").is_empty());
        assert!(Term::new("[", false, true, true).is_err());
        assert!(Term::new("  ", false, false, false).is_err());
    }

    #[test]
    fn substitution() {
        let v = s(&[("A", "1"), ("E", "")]);
        assert_eq!(subst("x${A}y$A", &v), ("x1y1".into(), false));
        assert_eq!(subst("${B:-d}", &v), ("d".into(), false));
        assert_eq!(subst("${E:-d}", &v), ("d".into(), false));
        assert_eq!(subst("${E-d}", &v), ("".into(), false));
        assert_eq!(subst("${A:+yes}", &v), ("yes".into(), false));
        assert_eq!(subst("${B:+yes}", &v), ("".into(), false));
        assert_eq!(subst("${B}", &v), ("".into(), true));
        assert_eq!(subst("$B", &v), ("".into(), true));
        assert_eq!(subst("a$", &v), ("a$".into(), false));
        assert_eq!(subst("${A", &v), ("${A".into(), false));
    }

    fn b(text: &str, args: &[(&str, &str)], target: Option<&str>) -> Vec<BaseRef> {
        bases(&dockerfile::parse(text), &s(args), target)
    }

    #[test]
    fn multistage_roles_and_args() {
        let t = "ARG BASE=debian:12\nARG GO=1.22\nFROM golang:${GO} AS build\nRUN x\nFROM --platform=linux/amd64 ${BASE} AS run\nCOPY --from=build /a /b\n";
        let r = b(t, &[], None);
        assert_eq!(r.len(), 2);
        assert_eq!(
            (r[0].image.as_str(), r[0].role, r[0].stage.as_deref()),
            ("golang:1.22", Role::Builder, Some("build"))
        );
        assert_eq!((r[1].image.as_str(), r[1].role, r[1].line), ("debian:12", Role::Runtime, 5));
        let r = b(t, &[("BASE", "ubuntu:22.04")], None);
        assert_eq!(r[1].image, "ubuntu:22.04", "compose build.args override ARG defaults");
        // target selects the final stage
        let r = b(t, &[], Some("build"));
        assert_eq!((r[0].role, r[1].role), (Role::Runtime, Role::Builder));
    }

    #[test]
    fn internal_stage_refs_scratch_and_unresolved() {
        let t = "FROM node:20 AS base\nFROM base AS dev\nFROM base AS prod\nFROM scratch\nCOPY --from=prod /x /x\n";
        let r = b(t, &[], None);
        assert_eq!(r.len(), 1, "stages and scratch are not external images");
        assert_eq!(r[0].role, Role::Builder, "final stage is scratch");
        let r = b("FROM ${MISSING}\n", &[], None);
        assert!(r[0].unresolved);
        assert_eq!(r[0].role, Role::Runtime);
        assert!(b("# nothing\n", &[], None).is_empty());
        let r = b("FROM a AS x\nFROM x AS y\nFROM y\n", &[], None);
        assert_eq!(
            (r.len(), r[0].role),
            (1, Role::Runtime),
            "chain of internal stages reaches the real base"
        );
    }

    #[test]
    fn project_image_search_ubuntu_and_alpine() {
        let d = proj();
        let p = load(&d);
        let pc = ProjectCtx { project: &p, root_base: d.path().to_path_buf() };
        let mut notes = Vec::new();
        let hits = project_images(&pc, Some(&iq("ubuntu")), TODAY, &mut notes);
        let texts: Vec<(&str, Source)> = hits.iter().map(|h| (h.text.as_str(), h.source)).collect();
        assert!(texts.contains(&("ubuntu:18.04", Source::Project)), "{texts:?}");
        assert!(texts.contains(&("ubuntu:22.04", Source::Dockerfile)), "ARG override resolved: {texts:?}");
        let old = hits.iter().find(|h| h.text == "ubuntu:18.04").unwrap();
        assert!(old.badges.iter().any(|b| b.contains("EOL 2023-05-31")), "{:?}", old.badges);
        let df = hits.iter().find(|h| h.source == Source::Dockerfile).unwrap();
        assert!(df.badges.contains(&"runtime".to_string()));
        assert!(df.location.as_deref().unwrap().ends_with("Dockerfile:5"));
        assert_eq!(df.service.as_deref(), Some("web"));
        let al = project_images(&pc, Some(&iq("alpine")), TODAY, &mut notes);
        assert_eq!(al.len(), 1);
        assert_eq!(al[0].text, "python:3.12-alpine");
        assert_eq!(al[0].note.as_deref(), Some("matched in tag"));
        assert!(notes.is_empty(), "{notes:?}");
    }

    #[test]
    fn images_without_term_are_aggregated() {
        let d = proj();
        let p = load(&d);
        let pc = ProjectCtx { project: &p, root_base: d.path().to_path_buf() };
        let mut notes = Vec::new();
        let all = aggregate_images(project_images(&pc, None, TODAY, &mut notes));
        let pg = all.iter().find(|h| h.text == "postgres:12").unwrap();
        assert!(pg.badges.iter().any(|b| b.contains("EOL")), "postgres 12 is EOL: {:?}", pg.badges);
        assert_eq!(pg.note.as_deref(), Some("1 service: db"));
        assert!(all.iter().any(|h| h.text == "golang:1.22" && h.source == Source::Dockerfile));
        assert!(all.iter().all(|h| h.location.is_none()));
    }

    #[test]
    fn missing_dockerfile_becomes_a_note() {
        let d = TempDir::new();
        d.write("docker-compose.yml", "services:\n  a:\n    build: ./nope\n");
        let p = load(&d);
        let pc = ProjectCtx { project: &p, root_base: d.path().to_path_buf() };
        let mut notes = Vec::new();
        assert!(project_images(&pc, None, TODAY, &mut notes).is_empty());
        assert!(notes[0].contains("cannot read Dockerfile"), "{notes:?}");
    }

    fn run_spec(d: &TempDir, specs: &[(Category, &str)], o: SearchOptions) -> Report {
        let p = load(d);
        let pc = ProjectCtx { project: &p, root_base: d.path().to_path_buf() };
        let o = SearchOptions {
            specs: specs.iter().map(|(c, t)| Spec { category: *c, term: Some((*t).to_string()) }).collect(),
            offline: true,
            ..o
        };
        execute(&o, Some(&pc), &nodocker(), TODAY).unwrap()
    }

    #[test]
    fn env_search_masks_secrets() {
        let d = proj();
        let r = run_spec(&d, &[(Category::Env, "PASSWORD")], opts());
        let texts: Vec<&str> = r.hits.iter().map(|h| h.text.as_str()).collect();
        assert!(
            texts.contains(&"DB_PASSWORD=••••") && texts.contains(&"POSTGRES_PASSWORD=••••"),
            "{texts:?}"
        );
        assert!(r.hits.iter().all(|h| !h.text.contains("hunter2") && !h.text.contains("s3cret")));
        assert!(r.hits.iter().all(|h| h.badges.contains(&"🔒 masked".to_string())));
        // searching for the secret value finds nothing unless revealed
        assert!(run_spec(&d, &[(Category::Env, "hunter2")], opts()).hits.is_empty());
        let rv = run_spec(&d, &[(Category::Env, "hunter2")], SearchOptions { reveal: true, ..opts() });
        assert_eq!(rv.hits[0].text, "DB_PASSWORD=hunter2");
        let r = run_spec(&d, &[(Category::Env, "POSTGRES_USER")], opts());
        assert_eq!(r.hits[0].note.as_deref(), Some("env_file"));
        assert_eq!(r.hits[0].service.as_deref(), Some("db"));
    }

    #[test]
    fn other_project_searches() {
        let d = proj();
        let one = |c, t: &str| run_spec(&d, &[(c, t)], opts()).hits;
        assert_eq!(one(Category::Volume, "data")[0].text, "./data:/var/data");
        assert!(one(Category::Volume, "pgdata")[0].note.as_deref() == Some("named volume"));
        assert_eq!(one(Category::Network, "front").len(), 2);
        let p = one(Category::Port, "5432");
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].service.as_deref(), Some("db"));
        assert!(
            one(Category::Port, "80").iter().any(|h| h.service.as_deref() == Some("web")),
            "container side"
        );
        assert!(one(Category::Port, "9999").is_empty());
        assert_eq!(one(Category::Label, "traefik")[0].text, "traefik.enable=true");
        assert_eq!(one(Category::Command, "daemon")[0].text, "nginx -g daemon off;");
        let sv = one(Category::Service, "main-db");
        assert_eq!(
            (sv[0].service.as_deref(), sv[0].badges.clone()),
            (Some("db"), vec!["container_name".to_string()])
        );
        assert!(one(Category::Text, "hunter2").is_empty());
        assert!(one(Category::Text, "environment.DB_HOST").iter().any(|h| h.text.contains("DB_HOST=db")));
    }

    #[test]
    fn dockerfile_search_with_instruction_filter() {
        let d = proj();
        let r = run_spec(&d, &[(Category::Dockerfile, "apt-get")], opts());
        assert_eq!(r.hits.len(), 1);
        assert!(r.hits[0].text.starts_with("RUN apt-get update"));
        assert!(r.hits[0].location.as_deref().unwrap().ends_with("Dockerfile:6"));
        let r = run_spec(
            &d,
            &[(Category::Dockerfile, "build")],
            SearchOptions { instr: vec!["COPY".into()], ..opts() },
        );
        assert_eq!(r.hits.len(), 1, "only COPY lines");
        assert!(r.hits[0].text.starts_with("COPY"));
    }

    #[test]
    fn local_images_direct_and_derived() {
        let base = LocalImage {
            id: "sha256:aaa".into(),
            tags: vec!["ubuntu:22.04".into(), "ubuntu:latest".into()],
            layers: vec!["l1".into()],
            base_label: None,
            size: 77_000_000,
        };
        let derived = LocalImage {
            id: "sha256:bbb111222333444".into(),
            tags: vec!["myapp:1".into()],
            layers: vec!["l1".into(), "l2".into()],
            base_label: None,
            size: 300_000_000,
        };
        let labelled = LocalImage {
            id: "sha256:ccc".into(),
            tags: vec![],
            layers: vec!["z".into()],
            base_label: Some("docker.io/library/ubuntu:22.04".into()),
            size: 5,
        };
        let other = LocalImage {
            id: "sha256:ddd".into(),
            tags: vec!["redis:7".into()],
            layers: vec!["r".into()],
            base_label: None,
            size: 1,
        };
        let hits = local_hits(&[other, derived, base, labelled], &iq("ubuntu"));
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].text, "ubuntu:22.04");
        assert!(hits[0].note.as_deref().unwrap().contains("ubuntu:latest"));
        assert!(hits[0].badges.contains(&"77.0 MB".to_string()));
        let d = hits.iter().find(|h| h.text == "myapp:1").unwrap();
        assert_eq!(d.note.as_deref(), Some("derived from ubuntu:22.04"));
        let l = hits.iter().find(|h| h.text.starts_with("<none>")).unwrap();
        assert!(l.note.as_deref().unwrap().starts_with("base label"));
    }

    #[test]
    fn parses_docker_output() {
        let out = "sha256:abc\tubuntu:22.04,ubuntu:latest\t[\"l1\",\"l2\"]\t\t77000000\nsha256:def\t<none>:<none>\t[\"x\"]\tdocker.io/library/alpine:3.19\t5\nbad line\n";
        let v = parse_inspect(out);
        assert_eq!(v.len(), 2);
        assert_eq!(
            (v[0].tags.len(), v[0].layers.len(), v[0].size, v[0].base_label.clone()),
            (2, 2, 77_000_000, None)
        );
        assert!(v[1].tags.is_empty());
        assert_eq!(v[1].base_label.as_deref(), Some("docker.io/library/alpine:3.19"));
        let h =
            parse_hub("ubuntu\t17000\ttrue\tUbuntu is a Debian-based Linux\nfoo/ubuntu-x\t3\tfalse\t\nx\n");
        assert_eq!(h.len(), 2);
        assert!(h[0].official && h[0].stars == 17000 && !h[1].official);
        assert!(parse_hub("a\t1\t[OK]\tdesc")[0].official);
        assert_eq!(human_size(1_500_000), "1.5 MB");
        assert_eq!(human_size(12), "12 B");
    }

    #[test]
    fn execute_combines_sources_and_degrades_gracefully() {
        let d = proj();
        let p = load(&d);
        let pc = ProjectCtx { project: &p, root_base: d.path().to_path_buf() };
        let o = SearchOptions {
            specs: vec![Spec { category: Category::Image, term: Some("ubuntu".into()) }],
            ..opts()
        };
        let fake = Fake {
            local: Ok(vec![LocalImage {
                id: "sha256:1".into(),
                tags: vec!["ubuntu:24.04".into()],
                layers: vec![],
                base_label: None,
                size: 1,
            }]),
            hub: Ok(vec![
                HubImage {
                    name: "ubuntu".into(),
                    stars: 17000,
                    official: true,
                    description: "Ubuntu".into(),
                },
                HubImage { name: "x/other".into(), stars: 1, official: false, description: String::new() },
            ]),
        };
        let r = execute(&o, Some(&pc), &fake, TODAY).unwrap();
        let sources: Vec<Source> = r.hits.iter().map(|h| h.source).collect();
        for want in [Source::Project, Source::Dockerfile, Source::Local, Source::Hub] {
            assert!(sources.contains(&want), "{want:?} in {sources:?}");
        }
        assert!(r.notes.is_empty());
        // docker down: project hits survive, notes explain
        let r = execute(&o, Some(&pc), &nodocker(), TODAY).unwrap();
        assert!(!r.hits.is_empty() && r.notes.len() == 2, "{:?}", r.notes);
        // --offline never calls docker
        let r =
            execute(&SearchOptions { offline: true, ..o.clone() }, Some(&pc), &nodocker(), TODAY).unwrap();
        assert!(r.notes.is_empty());
        // --hub only
        let r = execute(
            &SearchOptions { sources: Sources { hub: true, ..Sources::default() }, ..o.clone() },
            Some(&pc),
            &fake,
            TODAY,
        )
        .unwrap();
        assert!(r.hits.iter().all(|h| h.source == Source::Hub));
        // --project only does not hit docker
        let r = execute(
            &SearchOptions { sources: Sources { project: true, ..Sources::default() }, ..o },
            Some(&pc),
            &nodocker(),
            TODAY,
        )
        .unwrap();
        assert!(r.notes.is_empty() && !r.hits.is_empty());
    }

    #[test]
    fn works_without_a_project() {
        let o = SearchOptions {
            specs: vec![
                Spec { category: Category::Env, term: Some("X".into()) },
                Spec { category: Category::Image, term: Some("alpine".into()) },
            ],
            ..opts()
        };
        let fake = Fake {
            local: Ok(vec![]),
            hub: Ok(vec![HubImage {
                name: "alpine".into(),
                stars: 1,
                official: true,
                description: String::new(),
            }]),
        };
        let r = execute(&o, None, &fake, TODAY).unwrap();
        assert_eq!(r.hits.len(), 1);
        assert_eq!(r.notes.iter().filter(|n| n.contains("no compose file")).count(), 1);
        let bad = SearchOptions { specs: vec![Spec { category: Category::Env, term: None }], ..opts() };
        assert!(execute(&bad, None, &fake, TODAY).is_err());
    }

    #[test]
    fn rendering_and_json() {
        let d = proj();
        let r = run_spec(&d, &[(Category::Image, "ubuntu")], opts());
        let mut terms = HashMap::new();
        terms.insert(Category::Image, Term::new("ubuntu", false, false, false).unwrap());
        let text = render(&r, &terms).iter().map(|l| ui::plain(l)).collect::<Vec<_>>().join("\n");
        assert!(text.contains("📦 Compose images (1)"), "{text}");
        assert!(text.contains("🐳 Dockerfile base images (1)"), "{text}");
        assert!(
            text.contains("ubuntu:18.04") && text.contains("🪦 EOL 2023-05-31") && text.contains("[runtime]"),
            "{text}"
        );
        assert!(text.contains("📊 2 results in 2 groups"), "{text}");
        let none = render(&Report::default(), &terms).join("\n");
        assert!(ui::plain(&none).contains("No results"));
        let j = to_json(&r);
        assert!(j.contains("\"category\": \"image\"") && j.contains("\"source\": \"dockerfile\""), "{j}");
        assert_eq!(to_json(&Report::default()).trim(), "[]");
        assert_eq!(highlight("a[b]c", &[(0, 1)]), "[bold #000000 on #FFD54F]a[/]\\[b]c");
    }
}
