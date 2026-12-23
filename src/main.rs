use std::{
    error::Error,
    fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, atomic::AtomicBool},
};

use clap::{Parser, Subcommand};
use praxis::{
    config::{Config, Level},
    engine::{Engine, Hub},
    ledger::{Ledger, Reader},
};
use signal_hook::consts::{SIGINT, SIGTERM};
use tracing::{Subscriber, error, info, info_span};
use tracing_subscriber::fmt::MakeWriter;
use uuid::Uuid;

/// Runs any coding agent on your GitHub issues.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// The settings file
    #[arg(long, global = true, default_value = "praxis.toml")]
    config: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List the labelled issues, and what is wrong with those that can't be worked on
    Scan,
    /// Work on labelled issues until stopped
    Run,
    /// Prove that no item was lost, and count the items in each stage
    Verify,
}

/// Its errors are in our own words, because `main` logs them.
fn run(cli: &Cli) -> Result<(), Box<dyn Error>> {
    let text = fs::read_to_string(&cli.config)
        .map_err(|error| format!("the settings {} can't be read: {error}", cli.config.display()))?;
    let config = Config::read(&text)?;
    let ledger = config.folder.join("ledger.db");
    match cli.command {
        Command::Scan => scan(&config)?,
        Command::Run => work(&config, &ledger)?,
        Command::Verify => {
            let balance = Reader::open(&ledger)?.verify()?;
            for (stage, items) in &balance {
                println!("{:<10} {items}", stage.name());
            }
            println!("{:<10} {}", "total", balance.values().sum::<u64>());
            info!(items = balance.values().sum::<u64>(), "ledger balances");
        }
    }
    Ok(())
}

fn scan(config: &Config) -> Result<(), Box<dyn Error>> {
    let github = &config.github(variable)?;
    for (id, _) in github.ready().map_err(|trouble| trouble.detail)? {
        let issue = github.issue(&id).map_err(|trouble| trouble.detail)?;
        let state = issue.problem.map_or("ready", praxis_core::Issue::words);
        println!("{id}  {}  ({state})", issue.title);
    }
    Ok(())
}

fn work(config: &Config, ledger: &Path) -> Result<(), Box<dyn Error>> {
    if config.level == Level::Observe {
        return Err("level = \"observe\" changes nothing. Use `praxis scan`, or set another level".into());
    }
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGTERM] {
        // The first one lets every step end cleanly. The second ends Praxis at once, which is safe too.
        signal_hook::flag::register_conditional_shutdown(signal, 1, Arc::clone(&stop))?;
        signal_hook::flag::register(signal, Arc::clone(&stop))?;
    }
    let github = &config.github(variable)?;
    let shop = config.shop(github, Arc::clone(&stop), variable)?;
    fs::create_dir_all(&config.folder)?;
    let engine = Engine::new(Ledger::open(ledger)?, github, shop, config.settings()?);
    info!("working");
    engine.run(&stop)?;
    info!("stopped");
    Ok(())
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// One JSON line per event, each with the run it belongs to.
fn json_log(writer: impl for<'a> MakeWriter<'a> + Send + Sync + 'static) -> impl Subscriber + Send + Sync {
    tracing_subscriber::fmt()
        .json()
        .flatten_event(true)
        .with_current_span(false)
        .with_writer(writer)
        .finish()
}

fn start(cli: &Cli) -> ExitCode {
    let _run = info_span!("run", id = %Uuid::new_v4()).entered();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            error!(%error, "failed");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // Answers go to standard output, so the log goes to standard error.
    tracing::subscriber::with_default(json_log(io::stderr), || start(&cli))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn a_log_line_that_cannot_be_traced_to_its_run() {
        let (reader, writer) = io::pipe().unwrap();
        let cli = Cli::parse_from(["praxis", "verify", "--config", "/nowhere/praxis.toml"]);
        let _ = tracing::subscriber::with_default(json_log(Arc::new(writer)), || start(&cli));

        let lines = io::read_to_string(reader).unwrap();
        assert!(
            lines.contains(r#""error":"the settings /nowhere/praxis.toml can't be read"#),
            "{lines}"
        );
        assert!(lines.contains(r#""spans":[{"id":""#), "{lines}");
    }
}
