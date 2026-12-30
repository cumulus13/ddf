//! `ddf search` command line: hand-written parser (std only) and entry point.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::config::{self, Config};
use crate::project::Project;
use crate::search::{self, Category, CliDocker, DockerApi, ProjectCtx, SearchOptions, Spec, Term};
use crate::ui::{self, ColorChoice};
use crate::{eol, say};

/// Help text.
pub const HELP: &str = "\
🔎 ddf search - find images, env vars, volumes, ports ... in your project, local Docker and Docker Hub

USAGE:
    ddf search [OPTIONS] [TEXT]...

WHAT TO SEARCH (repeatable, results are combined):
    -i, --image [TERM]     Images. TERM: ubuntu, alpine, ubuntu:22.04, 'node*'. Matches service `image:`,
                           Dockerfile FROM (ARG-resolved, runtime/builder), local images (incl. derived
                           ones) and Docker Hub. Without TERM: every base image in use + EOL status
    -e, --env TERM         Environment variables (environment + env_file); secrets are masked
    -v, --volume TERM      Volumes and mounts
    -n, --network TERM     Networks and network_mode
    -p, --port TERM        Ports: 8080, 53/udp (host or container side) or any text
    -l, --label TERM       Labels
    -m, --command TERM     command / entrypoint / healthcheck
    -d, --dockerfile TERM  Dockerfile instructions (with line numbers)
    -s, --service TERM     Service names, container_name, hostname
    -t, --text TERM        Anything in the effective service config (bare words work too)

SOURCES (default: all that apply):
        --project          Only compose files and Dockerfiles
        --local            Only local Docker images
        --hub              Only Docker Hub
        --offline          Never run docker / use the network

MATCHING:
        --exact            Whole-token match
        --regex            TERM is a regular expression
        --case             Case-sensitive
        --official         Docker Hub: official images only
        --limit N          Docker Hub: max results (default 25)
        --instr LIST       Dockerfile instructions to search, e.g. RUN,COPY
        --reveal           Show and search secret values (default: masked)

GENERAL:
    -c, --file FILE        Compose file or directory
        --config FILE      ddf.ini to use
        --json             Machine-readable output
        --color WHEN       auto | always | never
    -h, --help             This help

EXIT CODE: 0 = results, 1 = no results, 2+ = error

EXAMPLES:
    ddf search -i ubuntu              # who is based on ubuntu (project, local, Hub)
    ddf search -i alpine --project    # only what this project uses
    ddf search -i                     # all base images in use, with EOL warnings
    ddf search -e DB_HOST -p 5432     # several searches at once
    ddf search -d apt-get --instr RUN # Dockerfile RUN lines that use apt-get
    ddf search redis                  # free text
";

/// Result of parsing.
#[derive(Debug, PartialEq, Eq)]
pub enum Parsed {
    /// Show help.
    Help,
    /// Run a search.
    Run(Box<Cmd>),
}

/// Everything parsed from the command line.
#[derive(Debug, PartialEq, Eq, Default)]
pub struct Cmd {
    /// Search options.
    pub opts: SearchOptions,
    /// `-c`.
    pub file: Option<PathBuf>,
    /// `--config`.
    pub config: Option<PathBuf>,
    /// `--json`.
    pub json: bool,
    /// `--color`.
    pub color: Option<String>,
}

fn category_of(flag: &str) -> Option<Category> {
    Some(match flag {
        "-i" | "--image" => Category::Image,
        "-e" | "--env" => Category::Env,
        "-v" | "--volume" => Category::Volume,
        "-n" | "--network" => Category::Network,
        "-p" | "--port" => Category::Port,
        "-l" | "--label" => Category::Label,
        "-m" | "--command" => Category::Command,
        "-d" | "--dockerfile" => Category::Dockerfile,
        "-s" | "--service" => Category::Service,
        "-t" | "--text" => Category::Text,
        _ => return None,
    })
}

/// Parse arguments after `search`.
pub fn parse(args: &[String]) -> Result<Parsed, String> {
    let mut cmd = Cmd::default();
    let mut words: Vec<String> = Vec::new();
    let mut i = 0;
    let mut only_words = false;
    while i < args.len() {
        let a = &args[i];
        i += 1;
        if only_words || !a.starts_with('-') || a == "-" {
            words.push(a.clone());
            continue;
        }
        if a == "--" {
            only_words = true;
            continue;
        }
        // `--key=value` and `-kVALUE`
        let (flag, inline): (String, Option<String>) = if let Some(rest) = a.strip_prefix("--") {
            match rest.split_once('=') {
                Some((k, v)) => (format!("--{k}"), Some(v.to_string())),
                None => (a.clone(), None),
            }
        } else if a.len() > 2 {
            (a[..2].to_string(), Some(a[2..].to_string()))
        } else {
            (a.clone(), None)
        };
        let mut value = |name: &str| -> Result<String, String> {
            if let Some(v) = inline.clone() {
                return Ok(v);
            }
            let v = args.get(i).filter(|v| !v.starts_with('-') || v.as_str() == "-").cloned();
            match v {
                Some(v) => {
                    i += 1;
                    Ok(v)
                }
                None => Err(format!("{name} needs a value")),
            }
        };
        if let Some(cat) = category_of(&flag) {
            if cat == Category::Image {
                // the term is optional
                let term = match inline.clone() {
                    Some(v) => Some(v),
                    None => match args.get(i) {
                        Some(v) if !v.starts_with('-') => {
                            i += 1;
                            Some(v.clone())
                        }
                        _ => None,
                    },
                };
                cmd.opts.specs.push(Spec { category: cat, term });
            } else {
                let v = value(&flag)?;
                cmd.opts.specs.push(Spec { category: cat, term: Some(v) });
            }
            continue;
        }
        match flag.as_str() {
            "-h" | "--help" => return Ok(Parsed::Help),
            "--project" => cmd.opts.sources.project = true,
            "--local" => cmd.opts.sources.local = true,
            "--hub" => cmd.opts.sources.hub = true,
            "--offline" => cmd.opts.offline = true,
            "--exact" => cmd.opts.exact = true,
            "--regex" => cmd.opts.regex = true,
            "--case" => cmd.opts.case = true,
            "--official" => cmd.opts.official = true,
            "--reveal" => cmd.opts.reveal = true,
            "--json" => cmd.json = true,
            "--limit" => {
                let v = value("--limit")?;
                cmd.opts.limit = v
                    .parse::<usize>()
                    .ok()
                    .filter(|n| (1..=100).contains(n))
                    .ok_or_else(|| format!("--limit expects a number between 1 and 100, got `{v}`"))?;
            }
            "--instr" => {
                let v = value("--instr")?;
                cmd.opts.instr =
                    v.split(',').map(|s| s.trim().to_ascii_uppercase()).filter(|s| !s.is_empty()).collect();
            }
            "-c" | "--file" => cmd.file = Some(PathBuf::from(value("--file")?)),
            "--config" => cmd.config = Some(PathBuf::from(value("--config")?)),
            "--color" => {
                let v = value("--color")?;
                if !["auto", "always", "never"].contains(&v.as_str()) {
                    return Err(format!("--color expects auto, always or never, got `{v}`"));
                }
                cmd.color = Some(v);
            }
            other => return Err(format!("unknown option `{other}` (see `ddf search --help`)")),
        }
    }
    if !words.is_empty() {
        cmd.opts.specs.push(Spec { category: Category::Text, term: Some(words.join(" ")) });
    }
    if cmd.opts.specs.is_empty() {
        return Err("nothing to search for; try `ddf search -i ubuntu` or `ddf search --help`".into());
    }
    Ok(Parsed::Run(Box::new(cmd)))
}

/// Entry point for `ddf search ...` (args without the `search` word). Returns the exit code.
pub fn main(args: &[String]) -> i32 {
    let cmd = match parse(args) {
        Ok(Parsed::Help) => {
            print!("{HELP}");
            return 0;
        }
        Ok(Parsed::Run(c)) => *c,
        Err(e) => {
            eprintln!("❌ Error: {e}");
            return 2;
        }
    };
    ui::init(match cmd.color.as_deref() {
        Some("always") => ColorChoice::Always,
        Some("never") => ColorChoice::Never,
        _ => ColorChoice::Auto,
    });
    match run(&cmd) {
        Ok(code) => code,
        Err(e) => {
            crate::esay!("❌ [bold red]Error:[/] {}", ui::esc(&e));
            2
        }
    }
}

fn run(cmd: &Cmd) -> Result<i32, String> {
    let cfg = Config::load(cmd.config.as_deref()).map_err(|e| e.to_string())?;
    let docker = CliDocker::new(cfg.docker.env());
    // the project is optional unless the user pointed at a file explicitly
    let path = match config::resolve_compose_file(cmd.file.as_deref(), &cfg) {
        Ok(p) => Some(p),
        Err(e) if cmd.file.is_some() => return Err(e.to_string()),
        Err(_) => None,
    };
    let cache = crate::cache::Cache::from_settings(&cfg.cache);
    let project = match &path {
        Some(p) => Some(Project::load(p, &cache).map_err(|e| e.to_string())?),
        None => None,
    };
    let pc = project
        .as_ref()
        .zip(path.as_ref())
        .map(|(project, p)| ProjectCtx { project, root_base: cfg.base_dir(p) });
    execute_and_print(cmd, pc.as_ref(), &docker, eol::today())
}

/// Run and print; separated from the real entry point so tests can inject fakes.
pub fn execute_and_print(
    cmd: &Cmd,
    pc: Option<&ProjectCtx<'_>>,
    docker: &dyn DockerApi,
    today: eol::Date,
) -> Result<i32, String> {
    let rep = search::execute(&cmd.opts, pc, docker, today)?;
    if cmd.json {
        println!("{}", search::to_json(&rep));
    } else {
        let mut terms: HashMap<Category, Term> = HashMap::new();
        for s in &cmd.opts.specs {
            if let Some(t) = &s.term {
                let raw = if s.category == Category::Image {
                    t.rsplit_once(':').map_or(t.as_str(), |(n, _)| n)
                } else {
                    t.as_str()
                };
                if let Ok(term) = Term::new(raw, cmd.opts.exact, cmd.opts.regex, cmd.opts.case) {
                    terms.entry(s.category).or_insert(term);
                }
            }
        }
        for l in search::render(&rep, &terms) {
            say!("{l}");
        }
    }
    Ok(i32::from(rep.hits.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(a: &[&str]) -> Result<Parsed, String> {
        parse(&a.iter().map(|s| (*s).to_string()).collect::<Vec<_>>())
    }
    fn run_of(a: &[&str]) -> Cmd {
        match p(a).unwrap() {
            Parsed::Run(c) => *c,
            Parsed::Help => panic!("help"),
        }
    }

    #[test]
    fn image_term_forms() {
        let c = run_of(&["-i", "ubuntu"]);
        assert_eq!(c.opts.specs, vec![Spec { category: Category::Image, term: Some("ubuntu".into()) }]);
        assert_eq!(run_of(&["--image=alpine"]).opts.specs[0].term.as_deref(), Some("alpine"));
        assert_eq!(run_of(&["-ialpine"]).opts.specs[0].term.as_deref(), Some("alpine"));
        assert_eq!(run_of(&["-i"]).opts.specs[0].term, None);
        let c = run_of(&["-i", "--project"]);
        assert_eq!(c.opts.specs[0].term, None);
        assert!(c.opts.sources.project);
    }

    #[test]
    fn several_specs_and_text() {
        let c = run_of(&["-e", "DB_HOST", "-p", "5432", "redis", "cache"]);
        assert_eq!(c.opts.specs.len(), 3);
        assert_eq!(c.opts.specs[1], Spec { category: Category::Port, term: Some("5432".into()) });
        assert_eq!(c.opts.specs[2], Spec { category: Category::Text, term: Some("redis cache".into()) });
        let c = run_of(&["--", "-weird"]);
        assert_eq!(c.opts.specs[0].term.as_deref(), Some("-weird"));
    }

    #[test]
    fn flags() {
        let c = run_of(&[
            "-i",
            "x",
            "--offline",
            "--exact",
            "--regex",
            "--case",
            "--official",
            "--reveal",
            "--json",
            "--limit",
            "7",
            "--instr",
            "run, copy",
            "-c",
            "a.yml",
            "--config=c.ini",
            "--color",
            "never",
            "--hub",
            "--local",
        ]);
        assert!(
            c.opts.offline && c.opts.exact && c.opts.regex && c.opts.case && c.opts.official && c.opts.reveal
        );
        assert!(c.json && c.opts.sources.hub && c.opts.sources.local && !c.opts.sources.project);
        assert_eq!(c.opts.limit, 7);
        assert_eq!(c.opts.instr, vec!["RUN", "COPY"]);
        assert_eq!(c.file, Some(PathBuf::from("a.yml")));
        assert_eq!(c.config, Some(PathBuf::from("c.ini")));
        assert_eq!(c.color.as_deref(), Some("never"));
    }

    #[test]
    fn errors_and_help() {
        assert_eq!(p(&["-h"]).unwrap(), Parsed::Help);
        assert!(p(&[]).unwrap_err().contains("nothing to search"));
        assert!(p(&["-e"]).unwrap_err().contains("needs a value"));
        assert!(p(&["-e", "-i"]).unwrap_err().contains("needs a value"));
        assert!(p(&["--bogus", "x"]).unwrap_err().contains("unknown option"));
        assert!(p(&["-i", "x", "--limit", "0"]).is_err());
        assert!(p(&["-i", "x", "--limit", "abc"]).is_err());
        assert!(p(&["-i", "x", "--color", "pink"]).is_err());
    }
}
