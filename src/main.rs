use std::{error::Error, io, path::PathBuf, process::ExitCode};

use clap::{Parser, Subcommand};
use praxis::ledger::Reader;
use tracing::{Subscriber, error, info, info_span};
use tracing_subscriber::fmt::MakeWriter;
use uuid::Uuid;

/// Runs any coding agent on your GitHub issues.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// The ledger file
    #[arg(long, global = true, default_value = "praxis.db")]
    ledger: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Prove that no item was lost, and count the items in each stage
    Verify,
}

/// Its errors are in our own words, because `main` logs them.
fn run(cli: &Cli) -> Result<(), Box<dyn Error>> {
    match cli.command {
        Command::Verify => {
            let balance = Reader::open(&cli.ledger)?.verify()?;
            for (stage, items) in &balance {
                println!("{:<10} {items}", stage.name());
            }
            println!("{:<10} {}", "total", balance.values().sum::<u64>());
            info!(items = balance.values().sum::<u64>(), "ledger balances");
        }
    }
    Ok(())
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
        let cli = Cli::parse_from(["praxis", "verify", "--ledger", "/nowhere/praxis.db"]);
        let _ = tracing::subscriber::with_default(json_log(Arc::new(writer)), || start(&cli));

        let lines = io::read_to_string(reader).unwrap();
        assert!(
            lines.contains(r#""error":"there is no ledger at /nowhere/praxis.db""#),
            "{lines}"
        );
        assert!(lines.contains(r#""spans":[{"id":""#), "{lines}");
    }
}
