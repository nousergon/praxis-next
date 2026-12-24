//! A page on this machine that shows what Shipru does. It only reads, and every number on it comes from the same place
//! as `shipru metrics --json` and `shipru compare --json`.

use std::{
    error::Error,
    net::{TcpListener, TcpStream},
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};
use tracing::warn;

use crate::{
    compare::{Book, Comparison},
    config::Config,
    ledger::Reader,
    metrics::Metrics,
    web,
};

pub struct Dashboard {
    pub config: Config,
    pub ledger: PathBuf,
    /// A Shipru that hasn't looked at its issues for so long is stuck.
    pub stuck: Duration,
}

impl Dashboard {
    /// Answers browsers until the program ends.
    pub fn serve(&self, listener: &TcpListener) {
        std::thread::scope(|scope| {
            for stream in listener.incoming().filter_map(Result::ok) {
                // A browser may open a connection that it never uses.
                scope.spawn(move || self.answer(&stream));
            }
        });
    }

    fn answer(&self, stream: &TcpStream) {
        let Some(asked) = web::asked(stream) else { return };
        // Any site can give its own name this machine's address, and would then read the page as its own.
        if !["localhost", "127.0.0.1", "[::1]"].contains(&asked.host.as_str()) {
            return web::answer(stream, "403 Forbidden", "text/plain", "Open it as localhost.");
        }
        let found = match asked.path.as_str() {
            "/" => return web::answer(stream, "200 OK", "text/html", include_str!("dashboard.html")),
            "/dashboard.js" => {
                return web::answer(stream, "200 OK", "text/javascript", include_str!("dashboard.js"));
            }
            path => match (path.strip_prefix("/data/"), path.strip_prefix("/log/")) {
                (Some(days), _) => self.data(days.parse().ok()),
                (_, Some(item)) => self.log(item),
                _ => return web::answer(stream, "404 Not Found", "text/plain", "There is no such page."),
            },
        };
        match found {
            Ok(value) => web::answer(stream, "200 OK", "application/json", &value.to_string()),
            Err(error) => {
                warn!(%error, "the dashboard can't show this");
                web::answer(stream, "500 Internal Server Error", "text/plain", &error.to_string());
            }
        }
    }

    /// Everything on the page, for the issues taken in the last so many days.
    fn data(&self, days: Option<u64>) -> Result<Value, Box<dyn Error>> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let since = days.map_or(0, |days| now.saturating_sub(days.saturating_mul(86_400)));
        let state = match Reader::seen(&self.ledger)? {
            None => "not running",
            Some(ago) if ago > self.stuck => "stuck",
            Some(_) if self.config.pause_file().exists() => "paused",
            Some(_) => "running",
        };
        let entries = Reader::open(&self.ledger)?.entries()?;
        let models = self.config.models();
        let book = Book::open(&self.config.comparisons())?;
        let mut comparison = serde_json::to_value(Comparison::of(&book.records, &models))?;
        // The page shows the result, and there can be many records behind it.
        comparison["records"] = Value::Null;
        Ok(json!({
            "state": state,
            "metrics": Metrics::of(&entries, since * 1000, now * 1000),
            "comparison": comparison,
        }))
    }

    /// Everything that happened to `owner/name/12`.
    fn log(&self, item: &str) -> Result<Value, Box<dyn Error>> {
        let place = item.match_indices('/').nth(1).ok_or("this is no issue")?.0;
        let id = format!("{}#{}", &item[..place], &item[place + 1..]).parse()?;
        let entries = Reader::open(&self.ledger)?.log(&id)?;
        let entry = |(at, stage, event): (String, String, String)| -> Result<Value, serde_json::Error> {
            Ok(json!({"at": at, "stage": stage, "event": serde_json::from_str::<Value>(&event)?}))
        };
        Ok(entries.into_iter().map(entry).collect::<Result<_, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use shipru_core::Event;

    use super::*;
    use crate::ledger::Ledger;

    #[test]
    fn a_dashboard_that_shows_nothing_or_that_another_site_can_read() {
        let dir = tempfile::tempdir().unwrap();
        let settings = format!(
            "folder = {:?}\n[[repo]]\nname = \"o/r\"\ncheck = \"true\"\n[agents.a]\nfamily = \"x\"\n\
             [roles]\nwrite = [\"a\"]\nreview = [\"a\"]",
            dir.path()
        );
        let ledger = dir.path().join("ledger.db");
        let taken = Event::Admitted {
            label: "1".into(),
            labels: vec!["<b>".into()],
        };
        let mut running = Ledger::open(&ledger).unwrap();
        running.record(&"o/r#1".parse().unwrap(), &taken).unwrap();
        running.alive().unwrap();
        let config = Config::read(&settings).unwrap();
        let stuck = Duration::from_secs(60);
        let dashboard = Dashboard { config, ledger, stuck };
        let ask = |path: &str, host: &str| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut browser = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            write!(browser, "GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
            dashboard.answer(&listener.accept().unwrap().0);
            let mut text = String::new();
            browser.read_to_string(&mut text).unwrap();
            text
        };
        let data = ask("/data/7", "localhost:4747");
        assert!(data.contains(r#""state":"running""#), "{data}");
        assert!(data.contains(r#""taken":1"#), "{data}");
        assert!(ask("/log/o/r/1", "127.0.0.1").contains("admitted"));
        assert!(ask("/", "localhost").contains("/dashboard.js"));
        assert!(ask("/data/7", "evil.example:4747").starts_with("HTTP/1.1 403"));
    }
}
