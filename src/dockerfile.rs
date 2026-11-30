//! Dockerfile analysis: build contexts, `COPY`/`ADD` sources and `ENTRYPOINT` scripts.
//!
//! This replaces the three divergent `read_entrypoint*` implementations of the Python
//! version with a single, tested resolver.

use std::path::{Path, PathBuf};

use crate::error::{DdfError, Result};
use crate::util;
use crate::yaml::{self, Value};

/// Where a service's image is built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildInfo {
    /// Absolute-ish build context directory.
    pub context: PathBuf,
    /// Dockerfile path (relative paths are relative to the context, per the Compose spec).
    pub dockerfile: PathBuf,
}

/// Resolve the `build:` section of a service. `Ok(None)` means "no build section".
///
/// Both `build: ./dir` and the mapping form are supported; the Dockerfile defaults to
/// `Dockerfile` (the Python tool failed when `dockerfile:` was omitted).
pub fn build_info(service: &Value, base: &Path) -> Result<Option<BuildInfo>> {
    let Some(build) = yaml::get(service, "build") else { return Ok(None) };
    let (ctx, df) = match build {
        Value::String(s) => (s.clone(), "Dockerfile".to_string()),
        Value::Mapping(m) => (
            m.get("context").and_then(yaml::scalar).unwrap_or_else(|| ".".to_string()),
            m.get("dockerfile").and_then(yaml::scalar).unwrap_or_else(|| "Dockerfile".to_string()),
        ),
        _ => return Ok(None),
    };
    let lower = ctx.to_ascii_lowercase();
    if ["http://", "https://", "git@", "git://", "github.com/"].iter().any(|p| lower.starts_with(p)) {
        return Err(DdfError::invalid(format!("Remote build contexts are not supported: {ctx}")));
    }
    let context = util::resolve_path(base, &ctx);
    let dockerfile = util::resolve_path(&context, &df);
    Ok(Some(BuildInfo { context, dockerfile }))
}

/// One logical Dockerfile instruction (continuation lines joined).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instruction {
    /// Upper-cased instruction name (`COPY`, `ENTRYPOINT`, ...).
    pub name: String,
    /// Everything after the name.
    pub args: String,
    /// 1-based line where the instruction starts.
    pub line: usize,
}

fn push_instruction(out: &mut Vec<Instruction>, line: usize, full: &str) {
    let full = full.trim();
    if full.is_empty() {
        return;
    }
    let (name, args) = full.split_once(char::is_whitespace).unwrap_or((full, ""));
    out.push(Instruction { name: name.to_ascii_uppercase(), args: args.trim().to_string(), line });
}

/// Parse Dockerfile text into instructions (handles `\` continuations and comments).
pub fn parse(text: &str) -> Vec<Instruction> {
    let mut out = Vec::new();
    let mut cur: Option<(usize, String)> = None;
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cont = line.ends_with('\\');
        let piece = if cont { line[..line.len() - 1].trim_end() } else { line };
        match cur.as_mut() {
            Some((_, acc)) => {
                acc.push(' ');
                acc.push_str(piece);
            }
            None => cur = Some((i + 1, piece.to_string())),
        }
        if !cont {
            if let Some((ln, full)) = cur.take() {
                push_instruction(&mut out, ln, &full);
            }
        }
    }
    if let Some((ln, full)) = cur {
        push_instruction(&mut out, ln, &full);
    }
    out
}

/// Split exec form (`["a", "b"]`) or shell form (`a b`) into words.
pub fn words(args: &str) -> Vec<String> {
    let t = args.trim();
    if t.starts_with('[') {
        if let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(t) {
            return items.iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
        }
        if let Ok(Value::Sequence(items)) = yaml::parse(t) {
            return items.iter().filter_map(yaml::scalar).collect();
        }
    }
    util::shell_split(t)
}

/// The program of the (last) `ENTRYPOINT`.
pub fn entrypoint(instrs: &[Instruction]) -> Option<String> {
    instrs
        .iter()
        .rev()
        .find(|i| i.name == "ENTRYPOINT")
        .and_then(|i| words(&i.args).into_iter().next())
        .filter(|s| !s.is_empty())
}

/// A parsed `COPY`/`ADD`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopySpec {
    /// Source paths (relative to the build context).
    pub sources: Vec<String>,
    /// Destination inside the image.
    pub dest: String,
    /// `--from=<stage>` copies do not read from the build context.
    pub from_stage: bool,
    /// Line number in the Dockerfile.
    pub line: usize,
}

/// All `COPY`/`ADD` instructions with their flags removed.
pub fn copy_specs(instrs: &[Instruction]) -> Vec<CopySpec> {
    let mut out = Vec::new();
    for i in instrs.iter().filter(|i| i.name == "COPY" || i.name == "ADD") {
        let mut from_stage = false;
        let mut toks: Vec<String> =
            if i.args.trim_start().starts_with('[') { words(&i.args) } else { util::shell_split(&i.args) };
        toks.retain(|t| {
            if t.starts_with("--") {
                if t.starts_with("--from") {
                    from_stage = true;
                }
                false
            } else {
                true
            }
        });
        if toks.len() < 2 {
            continue;
        }
        let dest = toks.pop().unwrap_or_default();
        out.push(CopySpec { sources: toks, dest, from_stage, line: i.line });
    }
    out
}

fn basename(p: &str) -> &str {
    p.rsplit(['/', '\\']).next().unwrap_or(p)
}

fn is_plain_source(s: &str) -> bool {
    !s.contains(['*', '?', '[']) && !s.contains("://")
}

fn clean_src(s: &str) -> String {
    s.strip_prefix("./").unwrap_or(s).to_string()
}

/// Find the `COPY` source that provides `filename` (exact path, then base name, then substring).
pub fn find_copy_source(instrs: &[Instruction], filename: &str) -> Option<String> {
    let specs = copy_specs(instrs);
    let sources: Vec<String> = specs
        .iter()
        .filter(|s| !s.from_stage)
        .flat_map(|s| s.sources.iter())
        .filter(|s| is_plain_source(s))
        .map(|s| clean_src(s))
        .collect();
    let want = clean_src(filename);
    sources
        .iter()
        .find(|s| **s == want)
        .or_else(|| sources.iter().find(|s| basename(s) == basename(&want)))
        .or_else(|| sources.iter().find(|s| s.contains(filename)))
        .cloned()
}

fn resolve_src(context: &Path, src: &str) -> PathBuf {
    let p = Path::new(src);
    if p.is_absolute() {
        if p.is_file() {
            return util::normalize_path(p);
        }
        return util::normalize_path(&context.join(src.trim_start_matches(['/', '\\'])));
    }
    util::resolve_path(context, src)
}

/// Locate the file referenced by `COPY ... filename ...` inside the build context.
pub fn resolve_copy_file(
    instrs: &[Instruction],
    context: &Path,
    filename: &str,
    service: &str,
) -> Result<PathBuf> {
    let src = find_copy_source(instrs, filename).ok_or_else(|| {
        DdfError::not_found(format!(
            "No COPY line containing '{filename}' found in Dockerfile for '{service}'."
        ))
    })?;
    let path = resolve_src(context, &src);
    if path.is_file() {
        Ok(path)
    } else {
        Err(DdfError::not_found(format!("File to edit not found: {}", path.display())))
    }
}

/// Locate the entrypoint script of `service` inside the build context.
///
/// Strategy: find the `COPY`/`ADD` that places the script (matching destination or base
/// name), falling back to `<context>/<basename>` and `<context>/<entrypoint>`.
pub fn resolve_entrypoint(instrs: &[Instruction], context: &Path, service: &str) -> Result<PathBuf> {
    let ep = entrypoint(instrs).ok_or_else(|| {
        DdfError::not_found(format!("No ENTRYPOINT found in Dockerfile for service '{service}'."))
    })?;
    let ep_base = basename(&ep).to_string();

    let mut candidates: Vec<PathBuf> = Vec::new();
    'outer: for spec in copy_specs(instrs).iter().filter(|s| !s.from_stage) {
        for src in &spec.sources {
            if !is_plain_source(src) {
                continue;
            }
            let dest_matches = spec.dest == ep
                || basename(&spec.dest) == ep_base
                || (spec.dest.ends_with('/') && basename(src) == ep_base);
            if dest_matches {
                candidates.push(resolve_src(context, src));
                break 'outer;
            }
        }
    }
    candidates.push(util::normalize_path(&context.join(&ep_base)));
    candidates.push(util::normalize_path(&context.join(ep.trim_start_matches(['/', '\\']))));

    if let Some(found) = candidates.iter().find(|p| p.is_file()) {
        return Ok(found.clone());
    }
    Err(DdfError::not_found(format!("Entrypoint script not found: {}", candidates[0].display())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    const DOCKERFILE: &str = r#"
# base image
FROM alpine:3.20 AS base
RUN apk add --no-cache \
    curl \
    bash
# comment inside nothing
COPY --chown=1000:1000 ./entrypoint.sh /usr/local/bin/entrypoint.sh
COPY conf/app.conf /etc/app/app.conf
COPY --from=build /out/bin /usr/bin/
ADD ["scripts/start.sh", "/opt/"]
ENTRYPOINT ["/usr/local/bin/entrypoint.sh", "--serve"]
CMD ["run"]
"#;

    #[test]
    fn parses_continuations_and_case() {
        let ins = parse(DOCKERFILE);
        let run = ins.iter().find(|i| i.name == "RUN").unwrap();
        assert_eq!(run.args, "apk add --no-cache  curl  bash".replace("  ", " "));
        assert_eq!(ins.iter().filter(|i| i.name == "COPY").count(), 3);
        assert_eq!(parse("from x\nentrypoint a b")[1].name, "ENTRYPOINT");
    }

    #[test]
    fn entrypoint_forms() {
        assert_eq!(entrypoint(&parse(DOCKERFILE)).as_deref(), Some("/usr/local/bin/entrypoint.sh"));
        assert_eq!(entrypoint(&parse("ENTRYPOINT /start.sh arg")).as_deref(), Some("/start.sh"));
        assert_eq!(entrypoint(&parse("ENTRYPOINT ['/s.sh']")).as_deref(), Some("/s.sh"));
        assert_eq!(entrypoint(&parse("ENTRYPOINT a\nENTRYPOINT b")).as_deref(), Some("b"));
        assert_eq!(entrypoint(&parse("FROM x")), None);
    }

    #[test]
    fn copy_specs_strip_flags_and_mark_stage_copies() {
        let specs = copy_specs(&parse(DOCKERFILE));
        assert_eq!(specs.len(), 4);
        assert_eq!(specs[0].sources, vec!["./entrypoint.sh"]);
        assert_eq!(specs[0].dest, "/usr/local/bin/entrypoint.sh");
        assert!(specs[2].from_stage);
        assert_eq!(specs[3].sources, vec!["scripts/start.sh"]);
    }

    #[test]
    fn copy_source_lookup_tiers() {
        let ins = parse(DOCKERFILE);
        assert_eq!(find_copy_source(&ins, "entrypoint.sh").as_deref(), Some("entrypoint.sh"));
        assert_eq!(find_copy_source(&ins, "app.conf").as_deref(), Some("conf/app.conf"));
        assert_eq!(find_copy_source(&ins, "start").as_deref(), Some("scripts/start.sh"));
        assert_eq!(find_copy_source(&ins, "bin"), None, "stage copies are ignored");
        assert_eq!(find_copy_source(&ins, "nothing"), None);
    }

    #[test]
    fn resolves_entrypoint_via_copy() {
        let dir = TempDir::new();
        dir.write("entrypoint.sh", "#!/bin/sh\n");
        let ins = parse(DOCKERFILE);
        let p = resolve_entrypoint(&ins, dir.path(), "web").unwrap();
        assert_eq!(p, dir.path().join("entrypoint.sh"));
    }

    #[test]
    fn resolves_entrypoint_fallbacks_and_errors() {
        let dir = TempDir::new();
        let ins = parse("ENTRYPOINT [\"/run.sh\"]");
        let e = resolve_entrypoint(&ins, dir.path(), "web").unwrap_err().to_string();
        assert!(e.contains("Entrypoint script not found"), "{e}");
        dir.write("run.sh", "x");
        assert_eq!(resolve_entrypoint(&ins, dir.path(), "web").unwrap(), dir.path().join("run.sh"));
        let e = resolve_entrypoint(&parse("FROM x"), dir.path(), "web").unwrap_err().to_string();
        assert!(e.contains("No ENTRYPOINT found in Dockerfile for service 'web'"));
    }

    #[test]
    fn copy_file_resolution() {
        let dir = TempDir::new();
        dir.write("conf/app.conf", "a=1");
        let ins = parse(DOCKERFILE);
        assert_eq!(
            resolve_copy_file(&ins, dir.path(), "app.conf", "web").unwrap(),
            dir.path().join("conf/app.conf")
        );
        assert!(resolve_copy_file(&ins, dir.path(), "zzz", "web").is_err());
        let missing = resolve_copy_file(&ins, dir.path(), "start.sh", "web").unwrap_err().to_string();
        assert!(missing.contains("File to edit not found"));
    }

    #[test]
    fn build_info_variants() {
        let base = Path::new("/proj");
        let v = yaml::parse("build:\n  context: ./containers/ubuntu\n  dockerfile: Dockerfile-x\n").unwrap();
        let b = build_info(&v, base).unwrap().unwrap();
        assert_eq!(b.context, PathBuf::from("/proj/containers/ubuntu"));
        assert_eq!(b.dockerfile, PathBuf::from("/proj/containers/ubuntu/Dockerfile-x"));
        let v = yaml::parse("build: ./app\n").unwrap();
        let b = build_info(&v, base).unwrap().unwrap();
        assert_eq!(b.dockerfile, PathBuf::from("/proj/app/Dockerfile"));
        let v = yaml::parse("build:\n  context: .\n").unwrap();
        assert_eq!(build_info(&v, base).unwrap().unwrap().dockerfile, PathBuf::from("/proj/Dockerfile"));
        assert!(build_info(&yaml::parse("image: x").unwrap(), base).unwrap().is_none());
        assert!(build_info(&yaml::parse("build: https://github.com/a/b.git").unwrap(), base).is_err());
        let v = yaml::parse("build:\n  context: /abs\n  dockerfile: /other/Df\n").unwrap();
        assert_eq!(build_info(&v, base).unwrap().unwrap().dockerfile, PathBuf::from("/other/Df"));
    }
}
