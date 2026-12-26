//! Tokens for GitHub. An app gets a new short-lived one for each kind of
//! work, so the one that pushes a draft can't also write its verdict.

use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde_json::{Value, json};
use shipru_core::Ours;

use super::http::{Http, trouble};
use crate::engine::Trouble;

/// A token lasts an hour. It is replaced well before that.
const KEPT: Duration = Duration::from_secs(45 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Purpose {
    Read,
    Push,
    /// Only for a repository whose settings allow it, so an app needs it only then.
    PushWorkflows,
    Talk,
    Verdict,
    Merge,
}

impl Purpose {
    /// What every app must be allowed for its work.
    pub(super) fn all() -> Value {
        let mut all = json!({});
        for purpose in [Self::Read, Self::Push, Self::Talk, Self::Verdict, Self::Merge] {
            for (what, how) in purpose.permissions().as_object().into_iter().flatten() {
                if all[what] != "write" {
                    all[what] = how.clone();
                }
            }
        }
        all
    }

    fn permissions(self) -> Value {
        match self {
            Self::Read => {
                json!({ "contents": "read", "issues": "read", "pull_requests": "read", "checks": "read", "statuses": "read", "actions": "read" })
            }
            Self::Push => json!({ "contents": "write" }),
            Self::PushWorkflows => json!({ "contents": "write", "workflows": "write" }),
            Self::Talk => json!({ "issues": "write", "pull_requests": "write", "contents": "read" }),
            Self::Verdict => json!({ "checks": "write" }),
            Self::Merge => json!({ "contents": "write", "pull_requests": "write" }),
        }
    }
}

pub enum SignIn {
    /// A person's own token, the same for everything.
    Token(String),
    App(App),
}

pub struct App {
    id: String,
    key: EncodingKey,
    tokens: Mutex<HashMap<(String, Purpose), (String, Instant)>>,
}

impl App {
    /// `key` is the text of the private key file that GitHub gave.
    pub fn new(id: String, key: &str) -> Result<Self, Trouble> {
        let key = EncodingKey::from_rsa_pem(key.as_bytes()).map_err(|error| {
            trouble(
                Ours::Credential,
                format!("the app's private key can't be used: {error}"),
            )
        })?;
        Ok(Self {
            id,
            key,
            tokens: Mutex::default(),
        })
    }

    /// Whether an entry on GitHub names us as its author.
    pub(super) fn is(&self, app: &Value) -> bool {
        app["client_id"] == self.id || app["id"].as_u64().is_some_and(|id| id.to_string() == self.id)
    }

    /// The number that GitHub's rules know us by.
    pub(super) fn number(&self, http: &Http) -> Result<u64, Trouble> {
        let app = http.get(&self.identity()?, "/app")?;
        let missing = || trouble(Ours::Credential, "GitHub did not say which app this is".into());
        app["id"].as_u64().ok_or_else(missing)
    }

    fn token(&self, http: &Http, repo: &str, purpose: Purpose) -> Result<String, Trouble> {
        let mut tokens = self.tokens.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = (repo.to_owned(), purpose);
        if let Some((token, made)) = tokens.get(&entry)
            && made.elapsed() < KEPT
        {
            return Ok(token.clone());
        }
        let app = self.identity()?;
        let place = http.get(&app, &format!("/repos/{repo}/installation"))?;
        let name = repo.split('/').next_back().unwrap_or_default();
        let wanted = match purpose {
            // One question may be about an issue here and its change there.
            Purpose::Read => json!({ "permissions": purpose.permissions() }),
            _ => json!({ "repositories": [name], "permissions": purpose.permissions() }),
        };
        let made = http.post(
            &app,
            &format!("/app/installations/{}/access_tokens", place["id"]),
            &wanted,
        )?;
        let Some(token) = made["token"].as_str() else {
            return Err(trouble(Ours::Credential, "GitHub gave no token".into()));
        };
        tokens.insert(entry, (token.to_owned(), Instant::now()));
        Ok(token.to_owned())
    }

    /// Proves to GitHub, for a few minutes, that we are the app.
    fn identity(&self) -> Result<String, Trouble> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        // A minute back, in case the clocks differ.
        let claims = json!({ "iat": now - 60, "exp": now + 300, "iss": self.id });
        jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &self.key)
            .map_err(|error| trouble(Ours::Credential, format!("the app's key can't sign: {error}")))
    }
}

impl SignIn {
    pub(super) fn token(&self, http: &Http, repo: &str, purpose: Purpose) -> Result<String, Trouble> {
        match self {
            Self::Token(token) => Ok(token.clone()),
            Self::App(app) => app.token(http, repo, purpose),
        }
    }
}
