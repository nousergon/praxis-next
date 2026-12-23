use std::{error::Error, io, process::ExitCode};

use tracing::{Subscriber, error, info, info_span};
use tracing_subscriber::fmt::MakeWriter;
use uuid::Uuid;

/// The program. It gets what it needs from its caller, so a test can call it.
/// Its errors are in our own words, because `main` logs them.
fn run(args: &[String]) -> Result<(), Box<dyn Error>> {
    info!(args = args.len(), "hello");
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

fn start(args: &[String]) -> ExitCode {
    let _run = info_span!("run", id = %Uuid::new_v4()).entered();
    match run(args) {
        Ok(()) => {
            info!("done");
            ExitCode::SUCCESS
        }
        Err(error) => {
            error!(%error, "failed");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    tracing::subscriber::with_default(json_log(io::stdout), || start(&args))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn a_log_line_that_cannot_be_traced_to_its_run() {
        let (reader, writer) = io::pipe().unwrap();
        let _ = tracing::subscriber::with_default(json_log(Arc::new(writer)), || start(&["one".into()]));

        let lines = io::read_to_string(reader).unwrap();
        let hello = lines.lines().next().unwrap();
        assert!(hello.contains(r#""message":"hello","args":1"#), "{hello}");
        assert!(hello.contains(r#""spans":[{"id":""#), "{hello}");
    }
}
