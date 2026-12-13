//! Parsed command line options and the execution plan derived from them.
//!
//! The Python tool dispatched with ~25 independent `if` statements (duplicated in two
//! `usage()` methods). Here the options are turned into an ordered list of [`Action`]s
//! by one pure function, [`Options::plan`], which is unit-tested and executed by
//! [`crate::commands`].

use std::path::PathBuf;

use crate::error::{DdfError, Result};
use crate::ui::ColorChoice;

/// Everything the command line can express (field names follow the long option names).
#[derive(Debug, Clone)]
pub struct Options {
    /// Positional service name / pattern.
    pub service: Option<String>,
    /// `-c/--file`.
    pub file: Option<PathBuf>,
    /// `--config`.
    pub config: Option<PathBuf>,
    /// `-l/--list`.
    pub list: bool,
    /// `-d/--detail`.
    pub detail: bool,
    /// `-f/--find PORT`.
    pub find: Option<String>,
    /// `-p/--port PORT`.
    pub port: Option<String>,
    /// `-D/--device`.
    pub device: bool,
    /// `-vol/--volumes`.
    pub volumes: bool,
    /// `-V/--VOLUMES`.
    pub volumes_section: bool,
    /// `-P/--list-port`.
    pub list_port: bool,
    /// `-L/--list-service-name`.
    pub list_service_name: bool,
    /// `-r/--dockerfile`.
    pub dockerfile: bool,
    /// `-e/--edit-dockerfile`.
    pub edit_dockerfile: bool,
    /// `-sd/--set-dockerfile`.
    pub set_dockerfile: Option<String>,
    /// `-E/--edit-service`.
    pub edit_service: bool,
    /// `-dd/--duplicate-service`.
    pub duplicate_service: Option<String>,
    /// `-cs/--copy-service`.
    pub copy_service: bool,
    /// `-rn/--rename-service`.
    pub rename_service: Option<String>,
    /// `-cd/--copy-dockerfile`.
    pub copy_dockerfile: bool,
    /// `-g/--logs`: smart, colored container logs.
    pub logs: bool,
    /// `-t/--tail`: lines per container (`all` allowed).
    pub tail: Option<String>,
    /// `-w/--follow`.
    pub follow: bool,
    /// `--since`.
    pub since: Option<String>,
    /// `--level`: minimum severity.
    pub level: Option<String>,
    /// `--grep`: keep matching lines.
    pub grep: Option<String>,
    /// `--logs-file`: read a log file (or `-` for stdin) instead of Docker.
    pub logs_file: Option<String>,
    /// `-x/--exec`: open a shell in the service's container.
    pub exec: bool,
    /// `-s/--shell`: extra shells for `-x` (tried first).
    pub shell: Vec<String>,
    /// `-u/--user`: user for `-x`.
    pub user: Option<String>,
    /// `-b/--composer-bin`: compose command (`docker compose`, `docker-compose`).
    pub composer_bin: Option<String>,
    /// `--status`: show running/stopped next to service names (`-L`).
    pub status: bool,
    /// `-cdt/--copy-dockerfile-to`.
    pub copy_dockerfile_to: Option<String>,
    /// `-en/--entrypoint`.
    pub entrypoint: bool,
    /// `-ed/--edit-entrypoint`.
    pub edit_entrypoint: bool,
    /// `-rm/--remove-service`.
    pub remove_service: bool,
    /// `-a/--all`.
    pub all: bool,
    /// Line numbers in syntax output (`-nl` turns them off).
    pub line_numbers: bool,
    /// `-hn/--hostname`.
    pub hostname: bool,
    /// `-n/--new`.
    pub new: bool,
    /// `-F/--filter`.
    pub filter: Vec<String>,
    /// `-ef/--edit-file`.
    pub edit_file: Option<String>,
    /// `-rf/--read-file`.
    pub read_file: Option<String>,
    /// `--theme`.
    pub theme: String,
    /// `--server-mode`.
    pub server_mode: bool,
    /// `--direct` (kept for compatibility; the headless server always starts directly).
    pub direct: bool,
    /// `-hc/--health-check`.
    pub health_check: bool,
    /// `--stop-server`.
    pub stop_server: bool,
    /// `--debug`.
    pub debug: bool,
    /// `-dt/--detach`.
    pub detach: bool,
    /// `--json`.
    pub json: bool,
    /// `--color`.
    pub color: ColorChoice,
    /// `--backups`.
    pub backups: bool,
    /// `--restore`.
    pub restore: bool,
    /// `--cache-flush`.
    pub cache_flush: bool,
    /// `config init`.
    pub config_init: bool,
    /// `config path`.
    pub config_path: bool,
    /// `config show`.
    pub config_show: bool,
    /// `--force` (overwrite in `config init`).
    pub force: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            service: None,
            file: None,
            config: None,
            list: false,
            detail: false,
            find: None,
            port: None,
            device: false,
            volumes: false,
            volumes_section: false,
            list_port: false,
            list_service_name: false,
            dockerfile: false,
            edit_dockerfile: false,
            set_dockerfile: None,
            edit_service: false,
            duplicate_service: None,
            copy_service: false,
            rename_service: None,
            copy_dockerfile: false,
            copy_dockerfile_to: None,
            logs: false,
            tail: None,
            follow: false,
            since: None,
            level: None,
            grep: None,
            logs_file: None,
            exec: false,
            shell: Vec::new(),
            user: None,
            composer_bin: None,
            status: false,
            entrypoint: false,
            edit_entrypoint: false,
            remove_service: false,
            all: false,
            line_numbers: true,
            hostname: false,
            new: false,
            filter: Vec::new(),
            edit_file: None,
            read_file: None,
            theme: "fruity".to_string(),
            server_mode: false,
            direct: false,
            health_check: false,
            stop_server: false,
            debug: false,
            detach: false,
            json: false,
            color: ColorChoice::Auto,
            backups: false,
            restore: false,
            cache_flush: false,
            config_init: false,
            config_path: false,
            config_show: false,
            force: false,
        }
    }
}

/// Legacy multi-letter single-dash flags of the Python tool and their long equivalents.
/// (`clap` supports only single-character short options.)
pub const LEGACY_FLAGS: &[(&str, &str)] = &[
    ("-vol", "--volumes"),
    ("-hn", "--hostname"),
    ("-hc", "--health-check"),
    ("-sd", "--set-dockerfile"),
    ("-dd", "--duplicate-service"),
    ("-cs", "--copy-service"),
    ("-rn", "--rename-service"),
    ("-cd", "--copy-dockerfile"),
    ("-cdt", "--copy-dockerfile-to"),
    ("-en", "--entrypoint"),
    ("-ed", "--edit-entrypoint"),
    ("-ef", "--edit-file"),
    ("-rf", "--read-file"),
    ("-rm", "--remove-service"),
    ("-dt", "--detach"),
    ("-nl", "--no-line-numbers"),
];

/// Rewrite legacy flags (`-vol`, `-sd=x`, ...) to long options. Everything after `--`
/// is left alone. The first element is the program name and is kept as is.
pub fn normalize_args<I: IntoIterator<Item = String>>(args: I) -> Vec<String> {
    let mut out = Vec::new();
    let mut literal = false;
    let mut pending_config = false;
    for (i, a) in args.into_iter().enumerate() {
        if i == 0 || literal {
            out.push(a);
            continue;
        }
        if i == 1 && a == "config" {
            // `ddf config init|path|show` → `--config-init|--config-path|--config-show`
            pending_config = true;
            continue;
        }
        if pending_config && i == 2 {
            pending_config = false;
            if matches!(a.as_str(), "init" | "path" | "show") {
                out.push(format!("--config-{a}"));
                continue;
            }
            out.push("config".to_string()); // it was a service name after all
        }
        if a == "--" {
            literal = true;
            out.push(a);
            continue;
        }
        let (flag, value) = match a.split_once('=') {
            Some((f, v)) if f.starts_with('-') && !f.starts_with("--") => {
                (f.to_string(), Some(v.to_string()))
            }
            _ => (a.clone(), None),
        };
        if let Some((_, long)) = LEGACY_FLAGS.iter().find(|(l, _)| *l == flag) {
            out.push(match value {
                Some(v) => format!("{long}={v}"),
                None => (*long).to_string(),
            });
        } else {
            out.push(a);
        }
    }
    if pending_config {
        out.push("config".to_string()); // `ddf config` alone: a service named "config"
    }
    out
}

/// One unit of work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `-D`
    Devices,
    /// `-vol`
    Volumes,
    /// `-V`
    VolumesSection,
    /// `-hn`
    Hostnames,
    /// `-p PORT`
    CheckPort(String),
    /// `-f PORT` (or a numeric service argument)
    FindPort(String),
    /// `-P` / `-l`
    ListPorts,
    /// `-d`
    Detail,
    /// `-sd PATH`
    SetDockerfile(String),
    /// `-r`
    ReadDockerfile,
    /// `-en`
    ReadEntrypoint,
    /// `-ed`
    EditEntrypoint,
    /// `-e`
    EditDockerfile,
    /// `-ef FILE`
    EditFile(String),
    /// `-rf FILE`
    ReadFile(String),
    /// `-L`
    ListServices,
    /// `-x`
    Exec,
    /// `-g`
    Logs,
    /// `-E`
    EditService,
    /// `-n`
    NewService,
    /// `-cs`
    CopyService,
    /// `-cd`
    CopyDockerfile,
    /// `-cdt TARGET`
    CopyDockerfileTo(String),
    /// `-rn NEW`
    RenameService(String),
    /// `-dd NEW`
    DuplicateService(String),
    /// `-rm`
    RemoveService,
    /// `--backups`
    Backups,
    /// `--restore`
    Restore,
    /// `--cache-flush`
    CacheFlush,
    /// default: scan for duplicate ports (optionally only involving one service)
    ScanDuplicates,
}

impl Action {
    fn name(&self) -> &'static str {
        match self {
            Self::Detail => "showing details",
            Self::SetDockerfile(_) => "setting the Dockerfile",
            Self::ReadDockerfile => "reading the Dockerfile",
            Self::ReadEntrypoint => "reading the entrypoint",
            Self::EditEntrypoint => "editing the entrypoint",
            Self::EditDockerfile => "editing the Dockerfile",
            Self::EditFile(_) => "editing a file",
            Self::ReadFile(_) => "reading a file",
            Self::EditService => "editing a service",
            Self::NewService => "creating a new service",
            Self::CopyService => "copying a service",
            Self::CopyDockerfile => "copying a Dockerfile",
            Self::CopyDockerfileTo(_) => "cloning a Dockerfile",
            Self::RenameService(_) => "renaming a service",
            Self::DuplicateService(_) => "duplicating a service",
            Self::RemoveService => "removing a service",
            Self::Exec => "opening a shell",
            Self::Logs => "reading logs",
            _ => "this operation",
        }
    }

    fn needs_service(&self) -> bool {
        matches!(
            self,
            Self::Detail
                | Self::SetDockerfile(_)
                | Self::ReadDockerfile
                | Self::ReadEntrypoint
                | Self::EditEntrypoint
                | Self::EditDockerfile
                | Self::EditFile(_)
                | Self::ReadFile(_)
                | Self::EditService
                | Self::NewService
                | Self::CopyService
                | Self::CopyDockerfile
                | Self::CopyDockerfileTo(_)
                | Self::RenameService(_)
                | Self::DuplicateService(_)
                | Self::RemoveService
                | Self::Exec
        )
    }
}

impl Options {
    /// Is this one of the `config init|path|show` commands?
    pub fn is_config_command(&self) -> bool {
        self.config_init || self.config_path || self.config_show
    }

    /// Does the invocation ask the *server* to do something (versus running locally)?
    pub fn is_server_command(&self) -> bool {
        self.server_mode || self.health_check || self.stop_server
    }

    /// Commands that open editors or mutate files and are therefore forwarded to the
    /// background server when server mode is active (same set as the Python tool).
    pub fn is_forwardable(&self) -> bool {
        self.edit_dockerfile
            || self.edit_service
            || self.edit_entrypoint
            || self.edit_file.is_some()
            || self.new
            || self.remove_service
            || self.rename_service.is_some()
            || self.duplicate_service.is_some()
            || self.copy_service
            || self.copy_dockerfile
            || self.set_dockerfile.is_some()
    }

    /// Build the ordered action list. Order mirrors the original dispatcher, except that
    /// `-sd` runs first so that `-sd X -e/-r` operate on the *new* Dockerfile (the Python
    /// tool opened the editor twice).
    pub fn plan(&self) -> Result<Vec<Action>> {
        let mut a: Vec<Action> = Vec::new();
        let service_is_port =
            self.service.as_deref().is_some_and(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()));

        if self.device {
            a.push(Action::Devices);
        }
        if self.volumes {
            a.push(Action::Volumes);
        }
        if self.volumes_section {
            a.push(Action::VolumesSection);
        }
        if self.hostname {
            a.push(Action::Hostnames);
        }
        if let Some(p) = &self.port {
            a.push(Action::CheckPort(p.clone()));
        }
        if let Some(p) = &self.find {
            a.push(Action::FindPort(p.clone()));
        } else if service_is_port {
            if let Some(s) = &self.service {
                a.push(Action::FindPort(s.clone()));
            }
        }
        if self.list_port || (self.list && self.service.is_some()) {
            a.push(Action::ListPorts);
        }
        if self.detail {
            a.push(Action::Detail);
        }
        if let Some(p) = &self.set_dockerfile {
            a.push(Action::SetDockerfile(p.clone()));
        }
        if self.dockerfile {
            a.push(Action::ReadDockerfile);
        }
        if self.entrypoint {
            a.push(Action::ReadEntrypoint);
        }
        if self.edit_entrypoint {
            a.push(Action::EditEntrypoint);
        }
        if self.edit_dockerfile {
            a.push(Action::EditDockerfile);
        }
        if let Some(f) = &self.edit_file {
            a.push(Action::EditFile(f.clone()));
        }
        if let Some(f) = &self.read_file {
            a.push(Action::ReadFile(f.clone()));
        }
        if self.list_service_name {
            a.push(Action::ListServices);
        }
        if self.edit_service {
            a.push(Action::EditService);
        }
        if self.new {
            a.push(Action::NewService);
        }
        if self.copy_service {
            a.push(Action::CopyService);
        }
        if self.copy_dockerfile {
            a.push(Action::CopyDockerfile);
        }
        if let Some(t) = &self.copy_dockerfile_to {
            a.push(Action::CopyDockerfileTo(t.clone()));
        }
        if let Some(n) = &self.rename_service {
            a.push(Action::RenameService(n.clone()));
        }
        if let Some(n) = &self.duplicate_service {
            a.push(Action::DuplicateService(n.clone()));
        }
        if self.remove_service {
            a.push(Action::RemoveService);
        }
        if self.exec {
            a.push(Action::Exec);
        }
        if self.logs || self.logs_file.is_some() {
            a.push(Action::Logs);
        }
        if self.backups {
            a.push(Action::Backups);
        }
        if self.restore {
            a.push(Action::Restore);
        }
        if self.cache_flush {
            a.push(Action::CacheFlush);
        }

        if self.service.is_none() {
            if let Some(bad) = a.iter().find(|x| x.needs_service()) {
                return Err(DdfError::invalid(format!("No service name provided for {}.", bad.name())));
            }
        }
        if a.is_empty() {
            a.push(Action::ScanDuplicates);
        }
        Ok(a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn o() -> Options {
        Options::default()
    }

    #[test]
    fn no_flags_means_scan() {
        assert_eq!(o().plan().unwrap(), vec![Action::ScanDuplicates]);
        let with_service = Options { service: Some("web".into()), ..o() };
        assert_eq!(with_service.plan().unwrap(), vec![Action::ScanDuplicates]);
    }

    #[test]
    fn numeric_service_is_a_port_search() {
        let x = Options { service: Some("8080".into()), ..o() };
        assert_eq!(x.plan().unwrap(), vec![Action::FindPort("8080".into())]);
        let y = Options { service: Some("8080".into()), find: Some("80".into()), ..o() };
        assert_eq!(y.plan().unwrap(), vec![Action::FindPort("80".into())]);
    }

    #[test]
    fn set_dockerfile_runs_before_edit_and_read() {
        let x = Options {
            service: Some("web".into()),
            set_dockerfile: Some("Df".into()),
            edit_dockerfile: true,
            dockerfile: true,
            ..o()
        };
        assert_eq!(
            x.plan().unwrap(),
            vec![Action::SetDockerfile("Df".into()), Action::ReadDockerfile, Action::EditDockerfile]
        );
    }

    #[test]
    fn flags_can_be_combined_in_original_order() {
        let x = Options {
            service: Some("web".into()),
            device: true,
            volumes: true,
            hostname: true,
            list: true,
            ..o()
        };
        assert_eq!(
            x.plan().unwrap(),
            vec![Action::Devices, Action::Volumes, Action::Hostnames, Action::ListPorts]
        );
    }

    #[test]
    fn service_required_actions_are_rejected_without_service() {
        for x in [
            Options { edit_service: true, ..o() },
            Options { new: true, ..o() },
            Options { remove_service: true, ..o() },
            Options { rename_service: Some("b".into()), ..o() },
            Options { detail: true, ..o() },
        ] {
            let e = x.plan().unwrap_err().to_string();
            assert!(e.starts_with("No service name provided for"), "{e}");
        }
        // these work without a service
        assert!(Options { list_service_name: true, ..o() }.plan().is_ok());
        assert!(Options { device: true, ..o() }.plan().is_ok());
        assert!(Options { list_port: true, ..o() }.plan().is_ok());
        assert!(Options { backups: true, ..o() }.plan().is_ok());
    }

    #[test]
    fn forwardable_set_matches_original() {
        assert!(Options { edit_service: true, ..o() }.is_forwardable());
        assert!(Options { copy_dockerfile: true, ..o() }.is_forwardable());
        assert!(Options { set_dockerfile: Some("x".into()), ..o() }.is_forwardable());
        assert!(!Options { detail: true, ..o() }.is_forwardable());
        assert!(!Options { list_service_name: true, ..o() }.is_forwardable());
    }

    #[test]
    fn legacy_flags_are_normalised() {
        let v = |a: &[&str]| normalize_args(a.iter().map(|s| (*s).to_string()));
        assert_eq!(v(&["ddf", "-vol", "web"]), ["ddf", "--volumes", "web"]);
        assert_eq!(v(&["ddf", "-sd=Dockerfile.dev", "-E"]), ["ddf", "--set-dockerfile=Dockerfile.dev", "-E"]);
        assert_eq!(v(&["ddf", "-nl", "-dt"]), ["ddf", "--no-line-numbers", "--detach"]);
        assert_eq!(v(&["ddf", "--", "-vol"]), ["ddf", "--", "-vol"]);
        assert_eq!(v(&["ddf", "-p", "8080"]), ["ddf", "-p", "8080"]);
        assert_eq!(v(&["-vol"]), ["-vol"]); // program-name slot untouched
        assert_eq!(v(&["ddf", "config", "init", "--force"]), ["ddf", "--config-init", "--force"]);
        assert_eq!(v(&["ddf", "config", "path"]), ["ddf", "--config-path"]);
        assert_eq!(v(&["ddf", "config", "-d"]), ["ddf", "config", "-d"]);
        assert_eq!(v(&["ddf", "config"]), ["ddf", "config"]);
        assert_eq!(v(&["ddf", "-d", "config", "show"]), ["ddf", "-d", "config", "show"]);
    }

    #[test]
    fn list_flag_alone_does_not_plan_ports() {
        // `-l` without a service has nothing to list (the Python tool ignored it too).
        assert_eq!(Options { list: true, ..o() }.plan().unwrap(), vec![Action::ScanDuplicates]);
    }
}
