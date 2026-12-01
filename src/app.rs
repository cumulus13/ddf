//! Application entry: wires configuration, logging, server mode and commands together.

use std::path::PathBuf;

use crate::commands::App;
use crate::config::Config;
use crate::error::{DdfError, Result};
use crate::logging::{self, LogConfig};
use crate::options::Options;
use crate::server::{self, Request, NO_FORWARD_ENV};
use crate::{say, ui, util};

/// Run DDF with parsed `opts`. `raw_args` are the original arguments (without the
/// program name), forwarded verbatim to the server for editing commands.
/// Returns the process exit code.
pub fn run(opts: Options, raw_args: &[String]) -> Result<i32> {
    ui::init(opts.color);
    logging::init(LogConfig::from_env(opts.debug));
    if opts.debug {
        say!("🐞 [bold yellow]Debug mode enabled[/]");
    }
    crate::debug!("options: {opts:?}");

    if opts.is_config_command() {
        return crate::confcmd::run(&opts);
    }

    let cfg = Config::load(opts.config.as_deref())?;
    if let Some(src) = &cfg.source {
        crate::debug!("config loaded from {}", src.display());
    }

    if opts.stop_server {
        return stop_server(&cfg);
    }
    if opts.health_check {
        return health(&cfg);
    }
    if opts.server_mode {
        return serve(&cfg);
    }

    if opts.is_forwardable() && !util::env_truthy(NO_FORWARD_ENV) {
        if let Some(code) = try_forward(&cfg, raw_args)? {
            return Ok(code);
        }
    }

    // housekeeping: stale editor temp files
    let _ = crate::editor::cleanup_temp_files(std::time::Duration::from_secs(24 * 3600));
    App::new(opts, cfg)?.run()
}

fn stop_server(cfg: &Config) -> Result<i32> {
    if !server::is_running(&cfg.server) {
        say!("ℹ️ [yellow]Server is not running.[/]");
        return Ok(0);
    }
    let r = server::stop(&cfg.server)?;
    say!("🛑 [bold green]{}[/]", ui::esc(&r.message));
    Ok(0)
}

fn health(cfg: &Config) -> Result<i32> {
    if server::is_running(&cfg.server) {
        say!(
            "💚 [bold green]Server is healthy[/] [dim]({}:{})[/]",
            ui::esc(&cfg.server.host),
            cfg.server.port
        );
        Ok(0)
    } else {
        say!(
            "💔 [bold red]Server is not running[/] [dim]({}:{})[/]",
            ui::esc(&cfg.server.host),
            cfg.server.port
        );
        Ok(1)
    }
}

fn serve(cfg: &Config) -> Result<i32> {
    if server::is_running(&cfg.server) {
        say!("ℹ️ [yellow]Server already running on {}:{}[/]", ui::esc(&cfg.server.host), cfg.server.port);
        return Ok(0);
    }
    if cfg.server.token.is_none() {
        say!("⚠️ [yellow]No server token configured (DDF_SERVER_TOKEN); any local process can send commands.[/]");
    }
    say!("🚀 [bold green]Server listening on[/] [cyan]{}:{}[/]", ui::esc(&cfg.server.host), cfg.server.port);
    server::serve(&cfg.server, server::process_handler(cfg.notify.clone()))?;
    say!("🛑 [yellow]Server stopped.[/]");
    Ok(0)
}

/// Forward to the background server. `Ok(None)` means "run locally instead".
fn try_forward(cfg: &Config, raw_args: &[String]) -> Result<Option<i32>> {
    let running = server::is_running(&cfg.server);
    if !running {
        if !cfg.server.active {
            return Ok(None);
        }
        say!("🚀 [cyan]Starting background server...[/]");
        if let Err(e) = server::start_background(&cfg.server, &[]) {
            crate::warn!("auto-start failed: {e}");
            say!("⚠️ [yellow]{} - running locally.[/]", ui::esc(&e.to_string()));
            return Ok(None);
        }
    }
    let cwd: PathBuf = std::env::current_dir().unwrap_or_default();
    let req = Request {
        token: cfg.server.token.clone().unwrap_or_default(),
        cmd: "run".into(),
        args: raw_args.to_vec(),
        cwd: cwd.display().to_string(),
    };
    say!("📨 [cyan]Forwarding to server...[/]");
    let resp = server::send(&cfg.server.host, cfg.server.port, &req, None)
        .map_err(|e| DdfError::server(e.to_string()))?;
    if resp.ok {
        say!("✅ [bold green]Done[/] {}", ui::esc(&resp.message));
    } else {
        say!("❌ [bold red]{}[/]", ui::esc(&resp.message));
    }
    Ok(Some(resp.code))
}
