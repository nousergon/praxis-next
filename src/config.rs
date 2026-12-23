//! The settings file, and what the known agents need. A word it doesn't know
//! is an error, so a spelling mistake never passes for a setting.

use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

use serde::Deserialize;
use serde_json::json;
use thiserror::Error;

use crate::{
    engine::{Agent, ReviewBy, Settings},
    sandbox::Host,
    workshop::{Limits, Program, Project, Shop, SignIn},
};

#[derive(Debug, Error)]
pub enum Error {
    #[error("the settings can't be read: {0}")]
    Form(#[from] toml::de::Error),
    #[error("{0}")]
    Meaning(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Look, and change nothing.
    Observe,
    /// Open reviewed pull requests. A person merges.
    Propose,
    /// Also ask GitHub to merge.
    Land,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "observe")]
    pub level: Level,
    #[serde(default = "ready")]
    pub ready_label: String,
    /// Where Praxis keeps its ledger and its copies of the code.
    #[serde(default = "folder")]
    pub folder: PathBuf,
    repo: Vec<Repository>,
    router: Option<Router>,
    agents: BTreeMap<String, AgentSettings>,
    roles: Roles,
    #[serde(default)]
    limits: LimitSettings,
    #[serde(default)]
    sandbox: SandboxSettings,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Repository {
    name: String,
    /// One command. Its exit code is the answer.
    check: String,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

/// Anything that speaks the OpenAI-compatible interface.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Router {
    url: String,
    key_env: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentSettings {
    /// Which agent program. Without it, an agent with a model runs in Pi and any other is named after its program.
    runs: Option<String>,
    /// A name the router knows.
    model: Option<String>,
    family: String,
    /// For a model whose price the agent can't know, so its cost is counted.
    price: Option<Price>,
    /// Replaces the program's usual command, such as `["npx", "pi-acp"]`.
    command: Option<Vec<String>>,
    /// Variables it needs, by name. Their values come from Praxis's own environment.
    #[serde(default)]
    env: Vec<String>,
    /// More hosts it may reach, such as `example.com:443`.
    #[serde(default)]
    hosts: Vec<String>,
}

/// US dollars for a million tokens.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct Price {
    input: f64,
    output: f64,
    #[serde(default)]
    cached: f64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Roles {
    write: Vec<String>,
    #[serde(default)]
    review: Vec<String>,
    #[serde(default = "other_family")]
    review_by: ReviewBy,
    #[serde(default)]
    unreviewed_labels: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct LimitSettings {
    parallel: usize,
    attempts: u32,
    write_minutes: u64,
    review_minutes: u64,
    check_minutes: u64,
}

impl Default for LimitSettings {
    fn default() -> Self {
        Self {
            parallel: 2,
            attempts: 2,
            write_minutes: 60,
            review_minutes: 30,
            check_minutes: 30,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SandboxSettings {
    /// Folders with the tools that agents and checks may read and run.
    #[serde(default)]
    tools: Vec<PathBuf>,
}

impl Config {
    pub fn read(text: &str) -> Result<Self, Error> {
        let config: Self = toml::from_str(text)?;
        for name in config.roles.write.iter().chain(&config.roles.review) {
            config.agent(name)?;
        }
        if config.roles.write.is_empty() {
            return Err(wrong("roles.write names no agent"));
        }
        if config.roles.review.is_empty() && config.roles.review_by != ReviewBy::Off {
            return Err(wrong(
                "roles.review names no agent. Name one, or set review_by = \"off\"",
            ));
        }
        for repo in &config.repo {
            if repo.name.split('/').filter(|part| !part.is_empty()).count() != 2 {
                return Err(wrong(format!("the repository {:?} is not owner/name", repo.name)));
            }
        }
        Ok(config)
    }

    pub fn repos(&self) -> impl Iterator<Item = &str> {
        self.repo.iter().map(|repo| repo.name.as_str())
    }

    pub fn settings(&self) -> Result<Settings, Error> {
        let agents = |names: &[String]| {
            let agent = |name: &String| {
                Ok(Agent {
                    name: name.clone(),
                    family: self.agent(name)?.family.clone(),
                })
            };
            names.iter().map(agent).collect::<Result<Vec<_>, Error>>()
        };
        Ok(Settings {
            writers: agents(&self.roles.write)?,
            reviewers: agents(&self.roles.review)?,
            review_by: self.roles.review_by,
            unreviewed_labels: self.roles.unreviewed_labels.clone(),
            attempts: self.limits.attempts,
            land: self.level == Level::Land,
            parallel: self.limits.parallel,
        })
    }

    /// `variable` reads Praxis's own environment.
    pub fn shop<S>(
        &self,
        source: S,
        stop: Arc<AtomicBool>,
        variable: impl Fn(&str) -> Option<String>,
    ) -> Result<Shop<S>, Error> {
        let mut programs = HashMap::new();
        for name in self.agents.keys() {
            programs.insert(name.clone(), self.program(name, &variable)?);
        }
        let project = |repo: &Repository| {
            let project = Project {
                check: repo.check.clone(),
                env: repo.env.clone().into_iter().collect(),
            };
            (repo.name.to_lowercase(), project)
        };
        let minutes = |minutes: u64| Duration::from_secs(minutes * 60);
        Ok(Shop {
            dir: self.folder.clone(),
            source,
            programs,
            projects: self.repo.iter().map(project).collect(),
            tools: self.sandbox.tools.clone(),
            limits: Limits {
                write: minutes(self.limits.write_minutes),
                review: minutes(self.limits.review_minutes),
                check: minutes(self.limits.check_minutes),
            },
            stop,
            sound: HashMap::new().into(),
        })
    }

    fn agent(&self, name: &str) -> Result<&AgentSettings, Error> {
        let agent = self.agents.get(name);
        agent.ok_or_else(|| wrong(format!("roles names {name}, but there is no [agents.{name}]")))
    }

    fn program(&self, name: &str, variable: &impl Fn(&str) -> Option<String>) -> Result<Program, Error> {
        let agent = self.agent(name)?;
        let runs = agent
            .runs
            .as_deref()
            .unwrap_or(if agent.model.is_some() { "pi" } else { name });
        let mut program = Program {
            command: vec![],
            model: agent.model.clone().unwrap_or_else(|| "its own default".into()),
            family: agent.family.clone(),
            write_mode: None,
            review_mode: None,
            env: vec![],
            hosts: vec![],
            files: vec![],
            sign_in: None,
            knows_cost: true,
        };
        let mut variables = agent.env.clone();
        match runs {
            "claude" => {
                program.command = vec!["claude-agent-acp".into()];
                program.write_mode = Some("auto".into());
                program.review_mode = Some("plan".into());
                program.hosts = hosts(&["api.anthropic.com:443"])?;
            }
            "codex" => {
                program.command = vec!["codex-acp".into()];
                program.write_mode = Some("agent".into());
                program.review_mode = Some("read-only".into());
                program.hosts = hosts(&["chatgpt.com:443", "api.openai.com:443", "auth.openai.com:443"])?;
                let home = variable("HOME").unwrap_or_default();
                program.sign_in = Some(SignIn {
                    from: PathBuf::from(home).join(".codex/auth.json"),
                    to: ".codex/auth.json".into(),
                });
            }
            "pi" => {
                let (Some(router), Some(model)) = (&self.router, &agent.model) else {
                    return Err(wrong(format!("{name} runs in Pi, so it needs a model and a [router]")));
                };
                program.command = vec!["pi-acp".into()];
                program.hosts = vec![address(&router.url)?];
                program.knows_cost = agent.price.is_some();
                program.files = pi(router, model, agent.price);
                variables.extend(router.key_env.clone());
            }
            _ if agent.command.is_some() => {}
            _ => {
                return Err(wrong(format!(
                    "{name} runs {runs:?}, which Praxis doesn't know. Give its command too"
                )));
            }
        }
        if let Some(command) = &agent.command {
            program.command.clone_from(command);
        }
        for host in &agent.hosts {
            program.hosts.push(address(&format!("tcp://{host}"))?);
        }
        for wanted in variables {
            let value = variable(&wanted).ok_or_else(|| wrong(format!("{name} needs the variable {wanted}")))?;
            program.env.push((wanted, value));
        }
        Ok(program)
    }
}

/// Pi's own settings files, with the router as its only provider.
fn pi(router: &Router, model: &str, price: Option<Price>) -> Vec<(PathBuf, String)> {
    let mut entry = json!({ "id": model });
    if let Some(price) = price {
        entry["cost"] = json!({ "input": price.input, "output": price.output, "cacheRead": price.cached, "cacheWrite": price.input });
    }
    let key = router.key_env.as_ref().map_or("none".into(), |name| format!("${name}"));
    let models = json!({ "providers": { "router": {
        "baseUrl": router.url, "api": "openai-completions", "apiKey": key, "models": [entry],
    }}});
    let settings = json!({ "defaultProvider": "router", "defaultModel": model });
    vec![
        (".pi/agent/models.json".into(), models.to_string()),
        (".pi/agent/settings.json".into(), settings.to_string()),
    ]
}

fn hosts(names: &[&str]) -> Result<Vec<Host>, Error> {
    names.iter().map(|name| address(&format!("tcp://{name}"))).collect()
}

/// The host and port of an address.
fn address(url: &str) -> Result<Host, Error> {
    let bad = || wrong(format!("{url:?} is not an address"));
    let (scheme, rest) = url.split_once("://").ok_or_else(bad)?;
    let host = rest.split('/').next().unwrap_or_default();
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) => (name, port.parse().map_err(|_| bad())?),
        None if scheme == "https" => (host, 443),
        None if scheme == "http" => (host, 80),
        None => return Err(bad()),
    };
    if name.is_empty() {
        return Err(bad());
    }
    Ok(Host {
        name: name.to_lowercase(),
        port,
    })
}

fn wrong(text: impl Into<String>) -> Error {
    Error::Meaning(text.into())
}

fn observe() -> Level {
    Level::Observe
}

fn ready() -> String {
    "ready".into()
}

fn folder() -> PathBuf {
    "praxis-data".into()
}

fn other_family() -> ReviewBy {
    ReviewBy::OtherFamily
}
