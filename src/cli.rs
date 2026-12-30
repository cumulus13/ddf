//! Command line definition (clap derive). Converted into [`ddf::options::Options`].

use std::path::PathBuf;

use clap::builder::styling::{AnsiColor, Styles};
use clap::builder::PossibleValuesParser;
use clap::{ArgAction, Parser, ValueEnum};
use clap_complete::Shell;
use ddf::options::Options;
use ddf::ui::highlight::THEME_NAMES;
use ddf::ui::ColorChoice;

const STYLES: Styles = Styles::styled()
    .header(AnsiColor::Yellow.on_default().bold())
    .usage(AnsiColor::Yellow.on_default().bold())
    .literal(AnsiColor::Cyan.on_default().bold())
    .placeholder(AnsiColor::Green.on_default());

/// `--color` values.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ColorArg {
    /// Color when stdout is a terminal.
    Auto,
    /// Always color.
    Always,
    /// Never color.
    Never,
}

/// DDF - Enhanced Docker Compose tools.
///
/// Legacy multi-letter flags of the Python version (-vol, -hn, -sd, -dd, -cs, -rn, -cd,
/// -en, -ed, -ef, -rf, -rm, -dt, -nl, -hc) are still accepted.
#[derive(Debug, Parser)]
#[command(
    name = "ddf",
    version,
    about = "🐳 DDF - Enhanced Docker Compose tools",
    styles = STYLES,
    disable_version_flag = true,
    after_help = "Examples:\n  ddf                      scan for duplicate host ports\n  ddf web -d               show the 'web' service\n  ddf web -E               edit the 'web' service\n  ddf -f 8080              who uses port 8080?\n  ddf -P -F 'db*'          list ports of matching services\n  ddf --backups            list backups of the compose file\n  ddf search -i ubuntu     find images (project, Dockerfile FROM, local, Docker Hub); see `ddf search --help`"
)]
#[allow(clippy::struct_excessive_bools)]
pub struct Cli {
    /// Service name or pattern (glob or substring); a number searches for that port.
    pub service: Option<String>,

    /// Compose file (default: discovered).
    #[arg(short = 'c', long = "file", env = "DDF_COMPOSE_FILE")]
    pub file: Option<PathBuf>,
    /// Path to ddf.ini.
    #[arg(long)]
    pub config: Option<PathBuf>,
    /// List ports of the selected service(s).
    #[arg(short = 'l', long)]
    pub list: bool,
    /// Show service details.
    #[arg(short = 'd', long)]
    pub detail: bool,
    /// Find services using PORT (e.g. 8080 or 53/udp).
    #[arg(short = 'f', long, value_name = "PORT")]
    pub find: Option<String>,
    /// Check whether host PORT is used.
    #[arg(short = 'p', long, value_name = "PORT")]
    pub port: Option<String>,
    /// List devices.
    #[arg(short = 'D', long)]
    pub device: bool,
    /// List service volumes.
    #[arg(long)]
    pub volumes: bool,
    /// List top-level volumes (-V).
    #[arg(short = 'V', long = "VOLUMES")]
    pub volumes_section: bool,
    /// List ports of all services.
    #[arg(short = 'P', long)]
    pub list_port: bool,
    /// List service names.
    #[arg(short = 'L', long)]
    pub list_service_name: bool,
    /// Show the Dockerfile.
    #[arg(short = 'r', long)]
    pub dockerfile: bool,
    /// Edit the Dockerfile.
    #[arg(short = 'e', long)]
    pub edit_dockerfile: bool,
    /// Point the service's build at another Dockerfile.
    #[arg(long, value_name = "PATH")]
    pub set_dockerfile: Option<String>,
    /// Edit the service definition.
    #[arg(short = 'E', long)]
    pub edit_service: bool,
    /// Duplicate the service as NEW.
    #[arg(long, value_name = "NEW")]
    pub duplicate_service: Option<String>,
    /// Copy the service definition to the clipboard.
    #[arg(long)]
    pub copy_service: bool,
    /// Rename the service (references are updated).
    #[arg(long, value_name = "NEW")]
    pub rename_service: Option<String>,
    /// Copy the Dockerfile to the clipboard.
    #[arg(long)]
    pub copy_dockerfile: bool,
    /// Copy this service's Dockerfile into another service's build directory.
    #[arg(long, value_name = "TARGET")]
    pub copy_dockerfile_to: Option<String>,
    /// Show the entrypoint script.
    #[arg(long)]
    pub entrypoint: bool,
    /// Edit the entrypoint script.
    #[arg(long)]
    pub edit_entrypoint: bool,
    /// Remove the service.
    #[arg(long)]
    pub remove_service: bool,
    /// Show container logs, classified and colored (level, stack traces, HTTP status).
    #[arg(short = 'g', long)]
    pub logs: bool,
    /// Lines per container for -g (a number or `all`; default 100, 50 with -w).
    #[arg(short = 't', long, value_name = "N")]
    pub tail: Option<String>,
    /// Follow new log lines (-g).
    #[arg(short = 'w', long)]
    pub follow: bool,
    /// Only logs newer than this (-g), e.g. 10m, 2h or a timestamp.
    #[arg(long, value_name = "WHEN")]
    pub since: Option<String>,
    /// Hide entries below this level: trace, debug, info, warn, error, fatal (-g).
    #[arg(long, value_name = "LEVEL")]
    pub level: Option<String>,
    /// Keep only log lines matching this regex or text (-g).
    #[arg(long, value_name = "PATTERN")]
    pub grep: Option<String>,
    /// Classify a log file (or `-` for stdin) instead of asking Docker.
    #[arg(long, value_name = "FILE")]
    pub logs_file: Option<String>,
    /// Open an interactive shell in the service's container (fish, zsh, bash, sh).
    #[arg(short = 'x', long)]
    pub exec: bool,
    /// Extra shells for -x, tried first (repeat or comma-separate).
    #[arg(short = 's', long, value_delimiter = ',', action = ArgAction::Append, value_name = "SHELL")]
    pub shell: Vec<String>,
    /// User to run the shell as inside the container (-x).
    #[arg(short = 'u', long)]
    pub user: Option<String>,
    /// Compose command, e.g. `docker compose` or `docker-compose` (default: detected).
    #[arg(short = 'b', long, value_name = "CMD")]
    pub composer_bin: Option<String>,
    /// Show running/stopped status next to service names (-L).
    #[arg(long)]
    pub status: bool,
    /// Include services without ports in listings.
    #[arg(short = 'a', long)]
    pub all: bool,
    /// Hide line numbers in syntax output.
    #[arg(long = "no-line-numbers", action = ArgAction::SetTrue)]
    pub no_line_numbers: bool,
    /// Show hostnames and container names.
    #[arg(long)]
    pub hostname: bool,
    /// Create a new service.
    #[arg(short = 'n', long)]
    pub new: bool,
    /// Filter services (regex, glob or substring; repeat or comma-separate).
    #[arg(short = 'F', long, value_delimiter = ',', action = ArgAction::Append)]
    pub filter: Vec<String>,
    /// Edit a file COPY'd into the image.
    #[arg(long, value_name = "FILE")]
    pub edit_file: Option<String>,
    /// Show a file COPY'd into the image.
    #[arg(long, value_name = "FILE")]
    pub read_file: Option<String>,
    /// Syntax highlighting theme.
    #[arg(long, default_value = "fruity", value_parser = PossibleValuesParser::new(THEME_NAMES))]
    pub theme: String,
    /// Run the background server.
    #[arg(long)]
    pub server_mode: bool,
    /// Compatibility flag (ignored).
    #[arg(long, hide = true)]
    pub direct: bool,
    /// Check whether the server is running.
    #[arg(long)]
    pub health_check: bool,
    /// Stop the background server.
    #[arg(long)]
    pub stop_server: bool,
    /// Verbose debug output.
    #[arg(long, env = "DDF_DEBUG")]
    pub debug: bool,
    /// Open terminal editors in a separate window.
    #[arg(long)]
    pub detach: bool,
    /// Machine readable output where supported.
    #[arg(long)]
    pub json: bool,
    /// When to use colors.
    #[arg(long, value_enum, default_value = "auto")]
    pub color: ColorArg,
    /// List backups of the compose file.
    #[arg(long)]
    pub backups: bool,
    /// Restore the compose file from a backup.
    #[arg(long)]
    pub restore: bool,
    /// Create a default ddf.ini (`ddf config init`).
    #[arg(long)]
    pub config_init: bool,
    /// Show where ddf looks for ddf.ini (`ddf config path`).
    #[arg(long)]
    pub config_path: bool,
    /// Show the effective configuration (`ddf config show`).
    #[arg(long)]
    pub config_show: bool,
    /// Overwrite an existing file (`config init`).
    #[arg(long)]
    pub force: bool,
    /// Clear the parse cache.
    #[arg(long)]
    pub cache_flush: bool,
    /// Print a shell completion script and exit.
    #[arg(long, value_enum, value_name = "SHELL")]
    pub completions: Option<Shell>,
    /// Print version.
    #[arg(long = "version", short = 'v')]
    pub show_version: bool,
}

impl From<Cli> for Options {
    fn from(c: Cli) -> Self {
        Options {
            service: c.service,
            file: c.file,
            config: c.config,
            list: c.list,
            detail: c.detail,
            find: c.find,
            port: c.port,
            device: c.device,
            volumes: c.volumes,
            volumes_section: c.volumes_section,
            list_port: c.list_port,
            list_service_name: c.list_service_name,
            dockerfile: c.dockerfile,
            edit_dockerfile: c.edit_dockerfile,
            set_dockerfile: c.set_dockerfile,
            edit_service: c.edit_service,
            duplicate_service: c.duplicate_service,
            copy_service: c.copy_service,
            rename_service: c.rename_service,
            copy_dockerfile: c.copy_dockerfile,
            copy_dockerfile_to: c.copy_dockerfile_to,
            entrypoint: c.entrypoint,
            edit_entrypoint: c.edit_entrypoint,
            remove_service: c.remove_service,
            logs: c.logs,
            tail: c.tail,
            follow: c.follow,
            since: c.since,
            level: c.level,
            grep: c.grep,
            logs_file: c.logs_file,
            exec: c.exec,
            shell: c.shell,
            user: c.user,
            composer_bin: c.composer_bin,
            status: c.status,
            all: c.all,
            line_numbers: !c.no_line_numbers,
            hostname: c.hostname,
            new: c.new,
            filter: c.filter,
            edit_file: c.edit_file,
            read_file: c.read_file,
            theme: c.theme,
            server_mode: c.server_mode,
            direct: c.direct,
            health_check: c.health_check,
            stop_server: c.stop_server,
            debug: c.debug,
            detach: c.detach,
            json: c.json,
            color: match c.color {
                ColorArg::Auto => ColorChoice::Auto,
                ColorArg::Always => ColorChoice::Always,
                ColorArg::Never => ColorChoice::Never,
            },
            backups: c.backups,
            restore: c.restore,
            cache_flush: c.cache_flush,
            config_init: c.config_init,
            config_path: c.config_path,
            config_show: c.config_show,
            force: c.force,
        }
    }
}
