//! What only Pi needs. It runs any model behind a router, but it takes its
//! model from a file, and its adapter leaves out the tokens it used.

use std::{fs, path::Path};

use praxis_core::Tokens;
use serde::Deserialize;
use serde_json::json;

const LOGS: &str = ".pi/agent/sessions";

/// US dollars for a million tokens.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    #[serde(default)]
    pub cached: f64,
}

/// Pi's own settings files, with the router as its only provider.
pub fn files(url: &str, key_variable: Option<&str>, model: &str, price: Option<Price>) -> [(&'static str, String); 2] {
    let mut entry = json!({ "id": model });
    if let Some(Price { input, output, cached }) = price {
        entry["cost"] = json!({ "input": input, "output": output, "cacheRead": cached, "cacheWrite": input });
    }
    let key = key_variable.map_or("none".into(), |name| format!("${name}"));
    let provider = json!({ "baseUrl": url, "api": "openai-completions", "apiKey": key, "models": [entry] });
    let settings = json!({ "defaultProvider": "router", "defaultModel": model });
    [
        (
            ".pi/agent/models.json",
            json!({ "providers": { "router": provider } }).to_string(),
        ),
        (".pi/agent/settings.json", settings.to_string()),
    ]
}

/// Adds up what every answer used, from the log Pi leaves in its home folder.
pub fn tokens(home: &Path) -> Option<Tokens> {
    let logs = fs::read_dir(home.join(LOGS)).ok()?.flatten();
    let files = logs
        .filter_map(|folder| fs::read_dir(folder.path()).ok())
        .flatten()
        .flatten();
    let texts = files.filter_map(|file| fs::read_to_string(file.path()).ok());
    texts.fold(None, |sum, text| add(sum, &text))
}

fn add(sum: Option<Tokens>, log: &str) -> Option<Tokens> {
    let used = log
        .lines()
        .filter_map(|line| serde_json::from_str::<Line>(line).ok()?.message?.usage);
    used.fold(sum, |sum, usage| {
        let sum = sum.unwrap_or_default();
        Some(Tokens {
            input: sum.input + usage.input + usage.cache_read + usage.cache_write,
            output: sum.output + usage.output,
            cached: sum.cached + usage.cache_read,
        })
    })
}

#[derive(Deserialize)]
struct Line {
    message: Option<Message>,
}

#[derive(Deserialize)]
struct Message {
    usage: Option<Usage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Usage {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_left_out_or_said_to_be_zero() {
        let log = r#"{"type":"session","id":"a"}
{"type":"message","message":{"role":"user","content":[]}}
{"type":"message","message":{"role":"assistant","usage":{"input":100,"output":5,"cacheRead":0,"cacheWrite":20,"totalTokens":125}}}
{"type":"message","message":{"role":"assistant","usage":{"input":10,"output":7,"cacheRead":120,"cacheWrite":0,"totalTokens":137}}}
"#;
        let tokens = Tokens {
            input: 250,
            output: 12,
            cached: 120,
        };
        assert_eq!(add(None, log), Some(tokens));
        assert_eq!(add(None, "{\"type\":\"session\"}\nnot json"), None);
    }
}
