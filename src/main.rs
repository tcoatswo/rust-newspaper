//! Thin CLI over the `rust_newspaper` library: parse arguments, resolve the
//! layered configuration, run the pipeline, print a one-line summary per
//! artifact to stderr. Exit code 0 means the edition was produced (individual
//! desk failures are folded into the paper, not the exit code); non-zero means
//! configuration or I/O failed.

use std::path::PathBuf;
use std::process::ExitCode;

use rust_newspaper::{config, run, Config};

const USAGE: &str = "\
rust-newspaper — compose The Daily Rust Journal

USAGE:
  rust-newspaper [OPTIONS]

OPTIONS:
  -c, --config <PATH>        Config file (default: $NEWS_CONFIG, else ./config.toml if present)
      --print-example-config Print the annotated config template to stdout and exit
  -h, --help                 Show this help
  -V, --version              Show version

CONFIGURATION:
  Layered as: built-in defaults < config.toml < environment variables.
  Copy config.example.toml to config.toml, or export PERPLEXITY_API_KEY and go.
  See README.md and AGENTS.md for the full reference.";

fn main() -> ExitCode {
    let mut config_path: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-c" | "--config" => match args.next() {
                Some(p) => config_path = Some(PathBuf::from(p)),
                None => {
                    eprintln!("error: {arg} requires a path argument");
                    return ExitCode::from(2);
                }
            },
            "--print-example-config" => {
                print!("{}", config::EXAMPLE_CONFIG);
                return ExitCode::SUCCESS;
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "-V" | "--version" => {
                println!("rust-newspaper {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("error: unknown argument '{other}'\n\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }

    let config = match Config::load(config_path.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e:#}");
            return ExitCode::FAILURE;
        }
    };

    match run_async(config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run_async(config: Config) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        eprintln!(
            "Compiling The Daily Rust Journal — {} desks, {} tape symbols, model '{}' …",
            config.desks.len(),
            config.tape.len(),
            config.model
        );
        let summary = run(&config).await?;
        eprintln!(
            "Edition set: {}/{} desks filed a trade, {} quotes on the tape.",
            summary.desks_published, summary.desks_total, summary.tape_quotes
        );
        for path in &summary.outputs_written {
            eprintln!("Wrote {path}");
        }
        Ok(())
    })
}
