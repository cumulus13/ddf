//! `ddf` binary.

mod cli;

use clap::{CommandFactory, Parser};
use ddf::error::DdfError;
use ddf::options::{normalize_args, Options};

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    if argv.get(1).map(String::as_str) == Some("search") {
        std::process::exit(ddf::searchcmd::main(&argv[2..]));
    }
    let args = normalize_args(std::env::args());
    let raw: Vec<String> = args.iter().skip(1).cloned().collect();
    let parsed = cli::Cli::parse_from(&args);

    if parsed.show_version {
        println!("ddf {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if let Some(shell) = parsed.completions {
        let mut cmd = cli::Cli::command();
        clap_complete::generate(shell, &mut cmd, "ddf", &mut std::io::stdout());
        return;
    }

    let opts: Options = parsed.into();
    let code = match ddf::app::run(opts, &raw) {
        Ok(code) => code,
        Err(DdfError::Cancelled) => {
            ddf::say!("\n🛑 [yellow]Operation cancelled.[/]");
            130
        }
        Err(e) => {
            ddf::esay!("❌ [bold red]Error:[/] {}", ddf::ui::esc(&e.to_string()));
            e.exit_code()
        }
    };
    std::process::exit(code);
}
