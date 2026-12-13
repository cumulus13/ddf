//! Command implementations.
//!
//! [`App`] owns the resolved configuration, cache, backup manager and editor, and
//! executes the [`Action`]s planned by [`Options::plan`]. Each feature exists exactly
//! once here (the Python tool implemented several of them two or three times).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::backup::BackupManager;
use crate::cache::Cache;
use crate::compose::{self, ComposeFile};
use crate::config::{self, Config};
use crate::dockerfile;
use crate::dockerx::{self, ComposeCmd};
use crate::editor::{EditOptions, Editor};
use crate::error::{DdfError, Result};
use crate::logs::{self, Level, LogFilter, Printer};
use crate::matcher;
use crate::options::{Action, Options};
use crate::ports::{self, Protocol};
use crate::project::Project;
use crate::select;
use crate::ui::{esc, highlight, prompt};
use crate::yaml::{self, Value};
use crate::{say, util};

/// Process exit code returned when duplicate host ports are found.
pub const EXIT_CONFLICTS: i32 = 2;

/// Runtime context for commands.
pub struct App {
    /// Parsed options.
    pub opts: Options,
    /// Effective configuration.
    pub cfg: Config,
    /// Compose file being operated on.
    pub compose_path: PathBuf,
    /// Parse cache.
    pub cache: Cache,
    /// Backup manager.
    pub backups: BackupManager,
    editor: Editor,
    project: RefCell<Option<Rc<Project>>>,
}

impl App {
    /// Build the context: resolve the compose file, cache, backups and editor.
    pub fn new(opts: Options, cfg: Config) -> Result<Self> {
        let compose_path = config::resolve_compose_file(opts.file.as_deref(), &cfg)?;
        let cache = Cache::from_settings(&cfg.cache);
        let backups = BackupManager::new(&cfg.backup);
        let editor = Editor::new(cfg.editor_candidates());
        Ok(Self { opts, cfg, compose_path, cache, backups, editor, project: RefCell::new(None) })
    }

    fn edit_opts(&self) -> EditOptions {
        EditOptions { detached: self.opts.detach, ..EditOptions::default() }
    }

    fn base(&self) -> PathBuf {
        self.cfg.base_dir(&self.compose_path)
    }

    /// The whole project (root file + includes), loaded once per run and after every write.
    fn project(&self) -> Result<Rc<Project>> {
        if let Some(p) = self.project.borrow().as_ref() {
            return Ok(Rc::clone(p));
        }
        let p = Rc::new(Project::load(&self.compose_path, &self.cache)?);
        self.report(&p);
        *self.project.borrow_mut() = Some(Rc::clone(&p));
        Ok(p)
    }

    fn report(&self, p: &Project) {
        for w in &p.warnings {
            crate::esay!("⚠️ [yellow]{}[/]", esc(w));
        }
    }

    fn invalidate(&self) {
        *self.project.borrow_mut() = None;
        self.cache.invalidate_prefix("doc:");
    }

    fn read(&self) -> Result<ComposeFile> {
        Ok(self.project()?.merged.clone())
    }

    /// Fresh (uncached) project plus the selected service and the file that defines it.
    fn pick_origin(&self, what: &str) -> Result<(Project, String, PathBuf)> {
        let p = Project::load_fresh(&self.compose_path)?;
        self.report(&p);
        let name = self.pick(&p.merged, what)?;
        let file = p.origin(&name).map_or_else(|| self.compose_path.clone(), |o| o.file.clone());
        Ok((p, name, file))
    }

    fn rel(&self, p: &Path) -> String {
        let root = self.compose_path.parent().unwrap_or_else(|| Path::new("."));
        p.strip_prefix(root).unwrap_or(p).display().to_string()
    }

    fn fresh(&self) -> Result<ComposeFile> {
        ComposeFile::load_fresh(&self.compose_path)
    }

    fn lang_opts(&self, lang: highlight::Lang) -> highlight::Options<'_> {
        highlight::Options { lang, theme: &self.opts.theme, line_numbers: self.opts.line_numbers }
    }

    fn show_code(&self, code: &str, lang: highlight::Lang) {
        highlight::print(code, &self.lang_opts(lang));
    }

    /// Execute every planned action; returns the process exit code.
    pub fn run(&self) -> Result<i32> {
        let actions = self.opts.plan()?;
        let mut code = 0;
        for a in &actions {
            crate::debug!("action: {a:?}");
            let c = self.exec(a)?;
            code = code.max(c);
        }
        Ok(code)
    }

    fn exec(&self, a: &Action) -> Result<i32> {
        match a {
            Action::ScanDuplicates => return self.scan(),
            Action::Devices => self.section("devices", "🔌", "Devices")?,
            Action::Volumes => self.section("volumes", "💾", "Volumes")?,
            Action::VolumesSection => self.top_volumes()?,
            Action::Hostnames => self.hostnames()?,
            Action::CheckPort(p) => self.check_port(p)?,
            Action::FindPort(p) => self.find_port(p)?,
            Action::ListPorts => self.list_ports()?,
            Action::ListServices => self.list_services()?,
            Action::Exec => return self.exec_shell(),
            Action::Logs => return self.logs(),
            Action::Detail => self.detail()?,
            Action::ReadDockerfile => self.read_dockerfile()?,
            Action::ReadEntrypoint => self.read_entrypoint()?,
            Action::ReadFile(f) => self.read_copied(f)?,
            Action::EditDockerfile => self.edit_dockerfile()?,
            Action::EditEntrypoint => self.edit_entrypoint()?,
            Action::EditFile(f) => self.edit_copied(f)?,
            Action::EditService => self.edit_service()?,
            Action::NewService => self.new_service()?,
            Action::CopyService => self.copy_service()?,
            Action::CopyDockerfile => self.copy_dockerfile()?,
            Action::CopyDockerfileTo(t) => self.copy_dockerfile_to(t)?,
            Action::SetDockerfile(p) => self.set_dockerfile(p)?,
            Action::RenameService(n) => self.rename(n)?,
            Action::DuplicateService(n) => self.duplicate(n)?,
            Action::RemoveService => self.remove()?,
            Action::Backups => self.list_backups()?,
            Action::Restore => {
                self.backups.prompt_restore(&self.compose_path)?;
                self.cache.invalidate_prefix("doc:");
            }
            Action::CacheFlush => {
                let n = self.cache.flush();
                say!(
                    "🧹 [green]Cache flushed[/] ([cyan]{}[/], {n} entries removed)",
                    self.cache.backend_name()
                );
            }
        }
        Ok(0)
    }

    // ------------------------------------------------------------ selection

    fn pattern(&self) -> Option<&str> {
        self.opts.service.as_deref()
    }

    /// Services in scope for listing commands: pattern and `-F` filters applied.
    fn scoped(&self, c: &ComposeFile) -> Vec<String> {
        let mut names = c.service_names();
        if let Some(p) = self.pattern() {
            if !p.chars().all(|ch| ch.is_ascii_digit()) {
                names.retain(|n| matcher::matches_service(n, p));
            }
        }
        if !self.opts.filter.is_empty() {
            names = matcher::filter_names(&names, &self.opts.filter);
        }
        names
    }

    fn pick(&self, c: &ComposeFile, what: &str) -> Result<String> {
        let p = self
            .pattern()
            .ok_or_else(|| DdfError::invalid(format!("No service name provided for {what}.")))?;
        select::select_one(c, p, "\n🔢 [bold #FFFF00]Select service number:[/] ")
    }

    // ------------------------------------------------------------ read-only

    fn docker_env(&self) -> Vec<(String, String)> {
        self.cfg.docker.env()
    }

    fn compose_cmd(&self) -> ComposeCmd {
        let spec = self.opts.composer_bin.as_deref().or(self.cfg.compose_bin.as_deref());
        ComposeCmd::resolve(spec, &self.docker_env())
    }

    fn list_services(&self) -> Result<()> {
        let c = self.read()?;
        let names = self.scoped(&c);
        let running = if self.opts.status {
            dockerx::running_services(&self.compose_cmd(), &self.compose_path, &self.docker_env())
        } else {
            None
        };
        let state = |n: &str| match &running {
            Some(set) if set.contains(n) => "running",
            Some(_) => "stopped",
            None => "unknown",
        };
        if self.opts.json {
            if self.opts.status {
                let rows: Vec<serde_json::Value> = names
                    .iter()
                    .map(|n| serde_json::json!({"name": n.clone(), "status": state(n)}))
                    .collect();
                print_json(&serde_json::Value::from(rows));
            } else {
                print_json(&serde_json::Value::from(names));
            }
            return Ok(());
        }
        if names.is_empty() {
            say!("⚠️ [yellow]No services found.[/]");
        }
        if self.opts.status && running.is_none() {
            say!("⚠️ [yellow]Could not query Docker for status (is Docker running? see -b / [docker-compose] bin).[/]");
        }
        let p = self.project()?;
        for (i, n) in names.iter().enumerate() {
            let from = match p.origin(n) {
                Some(o) if p.is_included(n) => format!(" [dim]({})[/]", esc(&self.rel(&o.file))),
                _ => String::new(),
            };
            let icon = if self.opts.status {
                match state(n) {
                    "running" => "🟢 ",
                    "stopped" => "🔴 ",
                    _ => "⚪ ",
                }
            } else {
                ""
            };
            say!("[bold #AAAAFF]{:>3}.[/] {icon}[bold #FFAA00]{}[/]{from}", i + 1, esc(n));
        }
        Ok(())
    }

    /// Services whose logs are wanted (empty: all).
    fn log_services(&self) -> Result<Vec<String>> {
        let c = self.read()?;
        let mut names = match self.pattern() {
            Some(p) if c.service_names().iter().any(|n| n == p) => vec![p.to_string()],
            Some(p) => select::matches_or_err(&c, p)?,
            None => c.service_names(),
        };
        if !self.opts.filter.is_empty() {
            names = matcher::filter_names(&names, &self.opts.filter);
            if names.is_empty() {
                return Err(DdfError::not_found("No service matches the -F filter."));
            }
        }
        if self.pattern().is_none() && self.opts.filter.is_empty() {
            return Ok(Vec::new()); // compose shows everything
        }
        Ok(names)
    }

    /// `-g`: classified, colored logs from Docker, a file or stdin.
    fn logs(&self) -> Result<i32> {
        use std::io::{BufRead, Write};
        let min_level = match self.opts.level.as_deref() {
            None => None,
            Some(l) => Some(Level::parse(l).ok_or_else(|| {
                DdfError::invalid(format!(
                    "Unknown level '{l}'. Use trace, debug, info, warn, error or fatal."
                ))
            })?),
        };
        let mut printer =
            Printer::new(LogFilter { min_level, grep: self.opts.grep.as_deref().map(logs::Grep::new) });
        let json = self.opts.json;
        let follow = self.opts.follow;
        let mut broken = false;
        let mut emit = |printer: &mut Printer, raw: &str, with_prefix: bool| -> bool {
            let Some((entry, markup)) = printer.process(raw, with_prefix) else { return true };
            let text = if json {
                let level = entry.level.map(|l| l.name()).unwrap_or_default().to_string();
                let v = serde_json::json!({
                    "container": entry.container.clone().unwrap_or_default(),
                    "level": level,
                    "kind": entry.kind.name().to_string(),
                    "time": entry.time.clone().unwrap_or_default(),
                    "message": entry.message.clone()
                });
                serde_json::to_string(&v).unwrap_or_default()
            } else {
                crate::ui::render(&markup)
            };
            let mut out = std::io::stdout().lock();
            let ok = writeln!(out, "{text}").is_ok() && (!follow || out.flush().is_ok());
            if !ok {
                broken = true;
            }
            ok
        };

        let code = if let Some(src) = self.opts.logs_file.as_deref() {
            let reader: Box<dyn BufRead> = if src == "-" {
                Box::new(std::io::BufReader::new(std::io::stdin()))
            } else {
                let path = util::expand_tilde(src);
                Box::new(std::io::BufReader::new(
                    std::fs::File::open(&path)
                        .map_err(|e| DdfError::io(format!("opening {}", path.display()), e))?,
                ))
            };
            let mut reader = reader;
            let mut buf = Vec::new();
            let mut with_prefix: Option<bool> = None;
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let line = String::from_utf8_lossy(&buf).into_owned();
                let wp = *with_prefix.get_or_insert_with(|| {
                    !line.trim().is_empty() && logs::split_prefix(logs::clean(&line).as_str()).0.is_some()
                });
                if !emit(&mut printer, &line, wp) {
                    break;
                }
            }
            0
        } else {
            let services = self.log_services()?;
            let tail = match self.opts.tail.as_deref() {
                Some(t) if t.eq_ignore_ascii_case("all") => None,
                Some(t) => {
                    t.parse::<u32>().map_err(|_| DdfError::invalid("--tail needs a number or 'all'."))?;
                    Some(t.to_string())
                }
                None => Some(if follow { "50" } else { "100" }.to_string()),
            };
            let cmd = self.compose_cmd();
            let what = if services.is_empty() { "all services".to_string() } else { services.join(", ") };
            if !json {
                say!(
                    "📜 [bold cyan]Logs of[/] [bold #FFAA00]{}[/] [dim]({})[/]",
                    esc(&what),
                    esc(&cmd.display())
                );
            }
            let args = dockerx::logs_args(tail.as_deref(), follow, self.opts.since.as_deref(), &services);
            dockerx::stream_logs(&cmd, &self.compose_path, &args, &self.docker_env(), |line| match line {
                dockerx::Line::Out(l) => emit(&mut printer, &l, true),
                dockerx::Line::Err(l) => {
                    if l.trim().is_empty() {
                        return true;
                    }
                    // Compose's own diagnostics (not container output)
                    let m = format!("❌ [bold #FF5555]{}[/]", esc(&l));
                    let mut out = std::io::stderr().lock();
                    writeln!(out, "{}", crate::ui::render(&m)).is_ok()
                }
            })?
        };
        let _ = broken;
        if !json && !follow {
            if let Some(s) = printer.summary() {
                say!("");
                say!("{s}");
            }
        }
        Ok(code)
    }

    /// `-x`: open an interactive shell in the container of one service.
    fn exec_shell(&self) -> Result<i32> {
        let c = self.read()?;
        let name = self.pick(&c, "opening a shell")?;
        let shells = dockerx::shell_order(&self.opts.shell, &self.cfg.shells);
        let user = self.opts.user.as_deref().or(self.cfg.shell_user.as_deref());
        let cmd = self.compose_cmd();
        say!(
            "🐳 [bold cyan]Connecting to[/] [bold #FFAA00]{}[/] [dim]({} -f {})[/]",
            esc(&name),
            esc(&cmd.display()),
            esc(&self.rel(&self.compose_path))
        );
        dockerx::exec_shell(&cmd, &self.compose_path, &name, user, &shells, &self.docker_env())
    }

    fn scan(&self) -> Result<i32> {
        let c = self.read()?;
        let eff = self.project()?.effective_services();
        if eff.is_empty() {
            return Err(DdfError::invalid("No 'services' section found."));
        }
        let services = &eff;
        let all = ports::service_ports(services);
        let scope = self.scoped(&c);
        let uses = ports::host_uses(&all);
        let mut conflicts = ports::find_conflicts(&uses);
        if self.pattern().is_some() || !self.opts.filter.is_empty() {
            conflicts.retain(|k| scope.contains(&k.service) || scope.contains(&k.other));
        }
        if self.opts.json {
            let rows: Vec<serde_json::Value> = conflicts
                .iter()
                .map(|k| {
                    serde_json::json!({
                        "service": k.service.clone(), "other": k.other.clone(), "port": k.range.to_string(),
                        "protocol": k.protocol.as_str(), "raw": k.raw.clone(), "other_raw": k.other_raw.clone()
                    })
                })
                .collect();
            print_json(&serde_json::Value::from(rows));
            return Ok(if conflicts.is_empty() { 0 } else { EXIT_CONFLICTS });
        }
        if conflicts.is_empty() {
            say!("✅ [bold green]No duplicate host ports found![/]");
            return Ok(0);
        }
        say!("🚨 [bold red]Found {} duplicate host port(s):[/]", conflicts.len());
        for k in &conflicts {
            say!(
                "  ⚠️ [bold yellow]{}[/]/{}: [bold #FFAA00]{}[/] ([cyan]{}[/]) ⟷ [bold #FFAA00]{}[/] ([cyan]{}[/])",
                k.range, k.protocol.as_str(), esc(&k.service), esc(&k.raw), esc(&k.other), esc(&k.other_raw)
            );
        }
        Ok(EXIT_CONFLICTS)
    }

    fn list_ports(&self) -> Result<()> {
        let c = self.read()?;
        let eff = self.project()?.effective_services();
        if eff.is_empty() {
            return Err(DdfError::invalid("No 'services' section found."));
        }
        let services = &eff;
        let scope = self.scoped(&c);
        let all: Vec<_> =
            ports::service_ports(services).into_iter().filter(|s| scope.contains(&s.service)).collect();
        if self.opts.json {
            let rows: Vec<serde_json::Value> = all
                .iter()
                .map(|s| serde_json::json!({ "service": s.service.clone(), "image": s.image.clone(), "ports": s.entries.iter().map(|e| e.raw.clone()).collect::<Vec<_>>() }))
                .collect();
            print_json(&serde_json::Value::from(rows));
            return Ok(());
        }
        let mut shown = 0;
        for s in all.iter().filter(|s| !s.entries.is_empty() || self.opts.all) {
            shown += 1;
            let img = s.image.as_deref().map(|i| format!(" [dim]({})[/]", esc(i))).unwrap_or_default();
            say!("📦 [bold #FFAA00]{}[/]{img}", esc(&s.service));
            for e in &s.entries {
                say!("   🔗 [bold #00FFFF]{}[/]", esc(&e.raw));
            }
            if s.entries.is_empty() {
                say!("   [dim]no ports[/]");
            }
        }
        if shown == 0 {
            say!("⚠️ [yellow]No services with ports found.[/]");
        }
        Ok(())
    }

    fn find_port(&self, query: &str) -> Result<()> {
        let (port, proto) = ports::parse_query(query)?;
        let eff = self.project()?.effective_services();
        if eff.is_empty() {
            return Err(DdfError::invalid("No 'services' section found."));
        }
        let services = &eff;
        let mut found = 0;
        for s in ports::service_ports(services) {
            for e in &s.entries {
                if e.mapping.as_ref().is_some_and(|m| m.involves(port, proto)) {
                    found += 1;
                    say!("🔎 [bold #FFAA00]{}[/] → [bold #00FFFF]{}[/]", esc(&s.service), esc(&e.raw));
                }
            }
        }
        if found == 0 {
            say!("⚠️ [yellow]Port {} not found in any service.[/]", esc(query));
        }
        Ok(())
    }

    fn check_port(&self, query: &str) -> Result<()> {
        let (port, proto) = ports::parse_query(query)?;
        let eff = self.project()?.effective_services();
        if eff.is_empty() {
            return Err(DdfError::invalid("No 'services' section found."));
        }
        let services = &eff;
        let users: Vec<String> = ports::service_ports(services)
            .into_iter()
            .filter(|s| {
                s.entries.iter().any(|e| {
                    e.mapping
                        .as_ref()
                        .is_some_and(|m| m.publishes(port) && proto.map_or(true, |p| p == m.protocol))
                })
            })
            .map(|s| s.service)
            .collect();
        match users.len() {
            0 => say!("✅ [bold green]Host port {port} is free[/] in this compose file."),
            1 => say!("📌 [bold yellow]Host port {port} is used by[/] [bold #FFAA00]{}[/]", esc(&users[0])),
            _ => say!(
                "🚨 [bold red]Host port {port} is used by {} services:[/] {}",
                users.len(),
                esc(&users.join(", "))
            ),
        }
        Ok(())
    }

    fn section(&self, key: &str, emoji: &str, title: &str) -> Result<()> {
        let c = self.read()?;
        let eff = self.project()?.effective_services();
        let mut any = false;
        for n in self.scoped(&c) {
            let Some(Value::Sequence(items)) = eff.get(n.as_str()).and_then(|s| yaml::get(s, key)) else {
                continue;
            };
            any = true;
            say!("{emoji} [bold #FFAA00]{}[/] [dim]{title}[/]", esc(&n));
            for it in items {
                let text = yaml::scalar(it)
                    .unwrap_or_else(|| yaml::dump(it).unwrap_or_default().trim().replace('\n', " "));
                say!("   [bold #00FFFF]{}[/]", esc(&text));
            }
        }
        if !any {
            say!("⚠️ [yellow]No {} found.[/]", title.to_lowercase());
        }
        Ok(())
    }

    fn top_volumes(&self) -> Result<()> {
        let c = self.read()?;
        match c.volumes() {
            Some(v) if !v.is_empty() => {
                for k in v.keys() {
                    say!("💾 [bold #00FFFF]{}[/]", esc(&yaml::scalar(k).unwrap_or_default()));
                }
            }
            _ => say!("⚠️ [yellow]No top-level volumes defined.[/]"),
        }
        Ok(())
    }

    fn hostnames(&self) -> Result<()> {
        let c = self.read()?;
        let mut rows = vec![vec![
            "[bold underline]Service[/]".to_string(),
            "[bold underline]Hostname[/]".into(),
            "[bold underline]Container[/]".into(),
        ]];
        let eff = self.project()?.effective_services();
        for n in self.scoped(&c) {
            let s = eff.get(n.as_str());
            let h =
                s.and_then(|s| yaml::get(s, "hostname")).and_then(yaml::scalar).unwrap_or_else(|| "-".into());
            let k = s
                .and_then(|s| yaml::get(s, "container_name"))
                .and_then(yaml::scalar)
                .unwrap_or_else(|| "-".into());
            rows.push(vec![
                format!("[bold #FFAA00]{}[/]", esc(&n)),
                format!("[cyan]{}[/]", esc(&h)),
                format!("[green]{}[/]", esc(&k)),
            ]);
        }
        for line in crate::ui::table(&rows) {
            crate::ui::println_markup(&line);
        }
        Ok(())
    }

    fn detail(&self) -> Result<()> {
        let c = self.read()?;
        let name = self.pick(&c, "showing details")?;
        let svc =
            c.service(&name).ok_or_else(|| DdfError::not_found(format!("Service '{name}' not found.")))?;
        let p = self.project()?;
        let from = match p.origin(&name) {
            Some(o) if p.is_included(&name) => format!(" [dim]({})[/]", esc(&self.rel(&o.file))),
            _ => String::new(),
        };
        say!("📦 [bold #FFAA00]{}[/]{from}", esc(&name));
        if self.opts.json {
            print_json(&yaml::to_json(svc));
        } else {
            self.show_code(&yaml::dump(svc)?, highlight::Lang::Yaml);
        }
        Ok(())
    }

    fn list_backups(&self) -> Result<()> {
        let list = self.backups.list(Some(&self.compose_path));
        if list.is_empty() {
            say!("📁 [yellow]No backups available for this file.[/]");
        }
        for b in list {
            say!("💾 [yellow]{}[/] ([cyan]{}[/])", esc(&b.name), util::format_human(b.modified));
        }
        Ok(())
    }

    // ------------------------------------------------------------ dockerfile helpers

    fn build_of(&self, name: &str) -> Result<dockerfile::BuildInfo> {
        let p = self.project()?;
        let svc = p
            .merged
            .service(name)
            .ok_or_else(|| DdfError::not_found(format!("Service '{name}' not found.")))?;
        let base = match p.origin(name) {
            Some(o) if o.file != p.root => crate::pathx::simplify_verbatim(&o.dir),
            _ => self.base(),
        };
        dockerfile::build_info(svc, &base)?
            .ok_or_else(|| DdfError::not_found(format!("Service '{name}' has no 'build' section.")))
    }

    fn dockerfile_of(
        &self,
        name_for: &str,
    ) -> Result<(String, dockerfile::BuildInfo, Vec<dockerfile::Instruction>)> {
        let c = self.read()?;
        let name = self.pick(&c, name_for)?;
        let b = self.build_of(&name)?;
        if !b.dockerfile.is_file() {
            return Err(DdfError::not_found(format!("Dockerfile not found: {}", b.dockerfile.display())));
        }
        let text = compose::read_file_text(&b.dockerfile)?;
        let instrs = dockerfile::parse(&text);
        Ok((name, b, instrs))
    }

    fn read_dockerfile(&self) -> Result<()> {
        let c = self.read()?;
        let name = self.pick(&c, "reading the Dockerfile")?;
        let b = self.build_of(&name)?;
        let text = compose::read_file_text(&b.dockerfile)
            .map_err(|_| DdfError::not_found(format!("Dockerfile not found: {}", b.dockerfile.display())))?;
        say!("🐳 [bold #00FFFF]{}[/]", esc(&b.dockerfile.display().to_string()));
        self.show_code(&text, highlight::Lang::Dockerfile);
        Ok(())
    }

    fn read_entrypoint(&self) -> Result<()> {
        let (name, b, instrs) = self.dockerfile_of("reading the entrypoint")?;
        let path = dockerfile::resolve_entrypoint(&instrs, &b.context, &name)?;
        self.show_file(&path)
    }

    fn read_copied(&self, file: &str) -> Result<()> {
        let (name, b, instrs) = self.dockerfile_of("reading a file")?;
        let path = dockerfile::resolve_copy_file(&instrs, &b.context, file, &name)?;
        self.show_file(&path)
    }

    fn show_file(&self, path: &Path) -> Result<()> {
        let text = compose::read_file_text(path)?;
        let lang = highlight::Lang::from_path(path).unwrap_or(highlight::Lang::Plain);
        say!("📄 [bold #00FFFF]{}[/]", esc(&path.display().to_string()));
        self.show_code(&text, lang);
        Ok(())
    }

    // ------------------------------------------------------------ editing

    fn edit_path(&self, path: &Path) -> Result<()> {
        say!("📝 [bold cyan]Editing:[/] [yellow]{}[/]", esc(&path.display().to_string()));
        let backup = self.backups.create(path, "edit", None);
        let _ = backup;
        if self.editor.edit(path, &self.edit_opts())? {
            say!("✅ [bold green]File saved.[/]");
            self.cache.invalidate_prefix("doc:");
        } else {
            say!("ℹ️ [yellow]No changes made.[/]");
        }
        Ok(())
    }

    fn edit_dockerfile(&self) -> Result<()> {
        let c = self.read()?;
        let name = self.pick(&c, "editing the Dockerfile")?;
        let b = self.build_of(&name)?;
        if !b.dockerfile.is_file() {
            return Err(DdfError::not_found(format!("Dockerfile not found: {}", b.dockerfile.display())));
        }
        self.edit_path(&b.dockerfile)
    }

    fn edit_entrypoint(&self) -> Result<()> {
        let (name, b, instrs) = self.dockerfile_of("editing the entrypoint")?;
        let path = dockerfile::resolve_entrypoint(&instrs, &b.context, &name)?;
        self.edit_path(&path)
    }

    fn edit_copied(&self, file: &str) -> Result<()> {
        let (name, b, instrs) = self.dockerfile_of("editing a file")?;
        let path = dockerfile::resolve_copy_file(&instrs, &b.context, file, &name)?;
        self.edit_path(&path)
    }

    /// Raw text of a service as written in the file that defines it.
    fn raw_block(p: &Project, name: &str) -> Option<String> {
        let file = &p.origin(name)?.file;
        ComposeFile::load_fresh(file).ok()?.block_text(name)
    }

    fn edit_service(&self) -> Result<()> {
        let (_, name, file) = self.pick_origin("editing a service")?;
        let base = ComposeFile::load_fresh(&file)?;
        let initial = base.block_text(&name).ok_or_else(|| {
            DdfError::invalid(format!(
                "Service '{name}' is not a plain block mapping (flow style or alias); edit {} by hand.",
                file.display()
            ))
        })?;
        say!(
            "📝 [bold cyan]Editing service:[/] [bold #FFAA00]{}[/] [dim]({})[/]",
            esc(&name),
            esc(&self.rel(&file))
        );
        let n = name.clone();
        let edited = self.editor.edit_text_validated(&initial, ".yml", &self.edit_opts(), &move |t| {
            base.check_block(&n, t).map(|()| t.to_string())
        })?;
        let Some(text) = edited else {
            say!("ℹ️ [yellow]No changes made.[/]");
            return Ok(());
        };
        if text.trim_end() == initial.trim_end() {
            say!("ℹ️ [yellow]No changes made.[/]");
            return Ok(());
        }
        // re-load right before writing so edits made elsewhere meanwhile are not lost
        let mut c = ComposeFile::load_fresh(&file)?;
        c.replace_service(&name, &text)?;
        c.save(&self.backups, "edit-service", Some(&name), &self.cache)?;
        self.invalidate();
        say!("✅ [bold green]Service '{}' updated.[/]", esc(&name));
        Ok(())
    }

    fn new_service(&self) -> Result<()> {
        let name = self
            .pattern()
            .ok_or_else(|| DdfError::invalid("No service name provided for creating a new service."))?;
        compose::validate_service_name(name)?;
        let existing = Project::load_fresh(&self.compose_path)?;
        if existing.merged.service(name).is_some() {
            return Err(DdfError::invalid(format!("Service '{name}' already exists.")));
        }
        let template = "image: \n# ports:\n#   - \"8080:80\"\n";
        say!("🆕 [bold cyan]Creating service:[/] [bold #FFAA00]{}[/]", esc(name));
        let n = name.to_string();
        let base = self.fresh()?;
        let edited = self.editor.edit_text_validated(template, ".yml", &self.edit_opts(), &move |t| {
            let mut probe = base.clone();
            probe.add_service(&n, Some(t))?;
            Ok(t.to_string())
        })?;
        let Some(text) = edited else {
            say!("ℹ️ [yellow]No changes made; service not created.[/]");
            return Ok(());
        };
        let mut c = self.fresh()?;
        c.add_service(name, Some(&text))?;
        c.save(&self.backups, "new-service", Some(name), &self.cache)?;
        self.invalidate();
        say!("✅ [bold green]Service '{}' created.[/]", esc(name));
        Ok(())
    }

    fn set_dockerfile(&self, path: &str) -> Result<()> {
        let (_, name, file) = self.pick_origin("setting the Dockerfile")?;
        let mut c = ComposeFile::load_fresh(&file)?;
        c.set_dockerfile(&name, path)?;
        c.save(&self.backups, "set-dockerfile", Some(&name), &self.cache)?;
        self.invalidate();
        say!("✅ [bold green]Dockerfile of '{}' set to[/] [yellow]{}[/]", esc(&name), esc(path));
        Ok(())
    }

    // ------------------------------------------------------------ structural changes

    fn rename(&self, new: &str) -> Result<()> {
        compose::validate_service_name(new)?;
        let (p, old, file) = self.pick_origin("renaming a service")?;
        if p.merged.service(new).is_some() {
            return Err(DdfError::invalid(format!("Service '{new}' already exists. Cannot rename.")));
        }
        let mut c = ComposeFile::load_fresh(&file)?;
        let mut refs = c.rename_service(&old, new)?;
        c.save(&self.backups, "rename-service", Some(&format!("{old} -> {new}")), &self.cache)?;
        // references in the other files of the project (depends_on across includes)
        for other in p.files.iter().filter(|f| **f != file) {
            let mut oc = ComposeFile::load_fresh(other)?;
            let n = oc.rename_references(&old, new);
            if n > 0 {
                oc.save(&self.backups, "rename-references", Some(&format!("{old} -> {new}")), &self.cache)?;
                refs += n;
            }
        }
        self.invalidate();
        say!("✅ [bold green]Renamed[/] [bold #FFAA00]{}[/] → [bold #00FFFF]{}[/] ([cyan]{refs}[/] reference(s) updated)", esc(&old), esc(new));
        Ok(())
    }

    fn duplicate(&self, new: &str) -> Result<()> {
        compose::validate_service_name(new)?;
        let (p, src, file) = self.pick_origin("duplicating a service")?;
        if p.merged.service(new).is_some() {
            return Err(DdfError::invalid(format!("Service '{new}' already exists.")));
        }
        let mut c = ComposeFile::load_fresh(&file)?;
        c.duplicate_service(&src, new)?;
        c.save(&self.backups, "duplicate-service", Some(&format!("{src} -> {new}")), &self.cache)?;
        self.invalidate();
        say!("✅ [bold green]Duplicated[/] [bold #FFAA00]{}[/] → [bold #00FFFF]{}[/]", esc(&src), esc(new));
        Ok(())
    }

    fn remove(&self) -> Result<()> {
        let (p, name, file) = self.pick_origin("removing a service")?;
        let deps = p.merged.dependents(&name);
        if !deps.is_empty() {
            say!("⚠️ [bold yellow]Still referenced by:[/] [cyan]{}[/]", esc(&deps.join(", ")));
        }
        if !prompt::confirm(&format!("🗑️ [bold red]Remove service '{}'? (y/N): [/]", esc(&name)), false)?
        {
            return Err(DdfError::Cancelled);
        }
        let mut c = ComposeFile::load_fresh(&file)?;
        c.remove_service(&name)?;
        c.save(&self.backups, "remove-service", Some(&name), &self.cache)?;
        self.invalidate();
        say!("✅ [bold green]Service '{}' removed.[/]", esc(&name));
        Ok(())
    }

    fn copy_service(&self) -> Result<()> {
        let c = self.read()?;
        let name = self.pick(&c, "copying a service")?;
        let svc =
            c.service(&name).ok_or_else(|| DdfError::not_found(format!("Service '{name}' not found.")))?;
        let text = match Self::raw_block(&*self.project()?, &name) {
            Some(t) => t,
            None => format!("{name}:\n{}", indent(&yaml::dump(svc)?)),
        };
        self.copy_text(&text, "service definition")
    }

    fn copy_dockerfile(&self) -> Result<()> {
        let (_, b, _) = self.dockerfile_of("copying a Dockerfile")?;
        let text = compose::read_file_text(&b.dockerfile)?;
        self.copy_text(&text, "Dockerfile")
    }

    fn copy_text(&self, text: &str, what: &str) -> Result<()> {
        match crate::clipboard::copy(text) {
            Ok(method) => say!("📋 [bold green]Copied {what} to clipboard[/] [dim]({method})[/]"),
            Err(e) => return Err(DdfError::invalid(format!("Could not copy to clipboard: {e}"))),
        }
        Ok(())
    }

    /// New: copy a service's Dockerfile to another service's build directory.
    fn copy_dockerfile_to(&self, target: &str) -> Result<()> {
        let c = self.read()?;
        let src = self.pick(&c, "cloning a Dockerfile")?;
        let dst = select::select_one(&c, target, "\n🔢 [bold #FFFF00]Select target service number:[/] ")?;
        let sb = self.build_of(&src)?;
        let db = self.build_of(&dst)?;
        let text = compose::read_file_text(&sb.dockerfile)?;
        if db.dockerfile.exists() {
            self.backups.create(&db.dockerfile, "overwrite-dockerfile", Some(&dst));
            if !prompt::confirm(
                &format!(
                    "⚠️ [yellow]{} exists. Overwrite? (y/N): [/]",
                    esc(&db.dockerfile.display().to_string())
                ),
                false,
            )? {
                return Err(DdfError::Cancelled);
            }
        }
        compose::create_file(&db.dockerfile, &text)?;
        say!(
            "✅ [bold green]Copied Dockerfile[/] [bold #FFAA00]{}[/] → [bold #00FFFF]{}[/]",
            esc(&src),
            esc(&db.dockerfile.display().to_string())
        );
        Ok(())
    }
}

fn print_json(v: &serde_json::Value) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

fn indent(text: &str) -> String {
    let mut out = String::new();
    for l in text.lines() {
        out.push_str("  ");
        out.push_str(l);
        out.push('\n');
    }
    out
}

/// Helper exposed for the CLI layer: does this protocol string parse?
pub fn is_protocol(s: &str) -> bool {
    Protocol::parse(s).is_some()
}
