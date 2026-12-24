use std::time::Duration;

use serde_json::{Value, json};
use shipru_core::Ours;
use ureq::{Agent, Body, RequestBuilder, http::Response};

use crate::engine::Trouble;

/// Speaks to the web, trusting whom this machine trusts.
pub(crate) fn web(limit: Duration) -> Agent {
    let roots = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier);
    let config = Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(limit))
        .user_agent("shipru")
        .tls_config(roots.build());
    config.build().into()
}

/// Asks GitHub, and sorts what goes wrong by what helps against it.
pub(super) struct Http {
    api: String,
    agent: Agent,
}

impl Http {
    pub(super) fn new(api: &str) -> Self {
        Self {
            api: api.trim_end_matches('/').to_owned(),
            agent: web(Duration::from_secs(60)),
        }
    }

    pub(super) fn get(&self, token: &str, path: &str) -> Result<Value, Trouble> {
        let request = self.agent.get(format!("{}{path}", self.api));
        read(path, signed(request, token).call())
    }

    pub(super) fn text(&self, token: &str, path: &str) -> Result<String, Trouble> {
        let request = self.agent.get(format!("{}{path}", self.api));
        let answer = signed(request, token).call();
        answered(path, answer)?.body_mut().read_to_string().map_err(unreachable)
    }

    pub(super) fn post(&self, token: &str, path: &str, body: &Value) -> Result<Value, Trouble> {
        let request = self.agent.post(format!("{}{path}", self.api));
        read(path, signed(request, token).send_json(body))
    }

    pub(super) fn put(&self, token: &str, path: &str, body: &Value) -> Result<Value, Trouble> {
        let request = self.agent.put(format!("{}{path}", self.api));
        read(path, signed(request, token).send_json(body))
    }

    pub(super) fn patch(&self, token: &str, path: &str, body: &Value) -> Result<Value, Trouble> {
        let request = self.agent.patch(format!("{}{path}", self.api));
        read(path, signed(request, token).send_json(body))
    }

    pub(super) fn graphql(&self, token: &str, query: &str, variables: &Value) -> Result<Value, Trouble> {
        let mut answer = self.post(token, "/graphql", &json!({ "query": query, "variables": variables }))?;
        // It answers part of a question and lists what it couldn't. A missing issue is one of those.
        let errors = answer["errors"].as_array().map(Vec::as_slice).unwrap_or_default();
        let real = errors.iter().find(|error| {
            let deep = error["path"].as_array().is_some_and(|path| path.len() > 1);
            error["type"] != "NOT_FOUND" || !deep
        });
        if let Some(error) = real {
            let what = match error["type"].as_str() {
                Some("RATE_LIMITED") => Ours::Unreachable,
                _ => Ours::Refused,
            };
            return Err(trouble(what, format!("GitHub said: {}", error["message"])));
        }
        Ok(answer["data"].take())
    }
}

/// Without a token it asks as anybody.
fn signed<B>(request: RequestBuilder<B>, token: &str) -> RequestBuilder<B> {
    if token.is_empty() {
        request
    } else {
        request.header("Authorization", format!("Bearer {token}"))
    }
}

fn read(path: &str, answer: Result<Response<Body>, ureq::Error>) -> Result<Value, Trouble> {
    answered(path, answer)?.body_mut().read_json().map_err(unreachable)
}

fn answered(path: &str, answer: Result<Response<Body>, ureq::Error>) -> Result<Response<Body>, Trouble> {
    let mut answer = answer.map_err(unreachable)?;
    let status = answer.status().as_u16();
    if (200..300).contains(&status) {
        return Ok(answer);
    }
    let headers = answer.headers();
    let spent =
        headers.contains_key("retry-after") || headers.get("x-ratelimit-remaining").is_some_and(|left| left == "0");
    let what = match status {
        401 => Ours::Credential,
        403 | 429 if spent => Ours::Unreachable,
        403 => Ours::Credential,
        500.. => Ours::Unreachable,
        _ => Ours::Refused,
    };
    let said: Value = answer.body_mut().read_json().unwrap_or_default();
    let path = path.split('?').next().unwrap_or_default();
    Err(trouble(
        what,
        format!("GitHub answered {status} for {path}: {}", said["message"]),
    ))
}

#[expect(clippy::needless_pass_by_value, reason = "it is given to map_err")]
fn unreachable(error: ureq::Error) -> Trouble {
    trouble(Ours::Unreachable, format!("GitHub did not answer: {error}"))
}

pub(super) fn trouble(what: Ours, detail: String) -> Trouble {
    Trouble { what, detail }
}
