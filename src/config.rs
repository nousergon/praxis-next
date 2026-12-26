//! The settings file, and what the known agents need. A word it doesn't know
//! is an error, so a spelling mistake never passes for a setting.

use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::PathBuf,
    process::Command,
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::Duration,
};

use serde::Deserialize;
use shipru_core::ItemId;
use thiserror::Error;

use crate::{
    alert::Alerts,
    alone,
    compare::Choice,
    engine::{Agent, ReviewBy, Settings},
    github::{self, App, Github, Labels, Linear, SignIn},
    installed,
    pi::{self, Price},
    sandbox::Host,
    workshop::{Install, Limits, Program, Project, Shop, SignInFile},
};

/// Files that decide what may merge, so no agent's change to them merges by itself.
const ALWAYS_HELD: [&str; 5] = [
    ".github",
    "CODEOWNERS",
    "docs/CODEOWNERS",
    "shipru.toml",
    "**/shipru.toml",
];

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
    /// For every repository that doesn't set its own.
    #[serde(default = "observe")]
    level: Level,
    #[serde(default = "ready")]
    ready_label: String,
    /// Goes on a pull request that only a person may merge, so that it shows up in a list.
    held_label: Option<String>,
    /// These go from an issue to its pull request.
    #[serde(default)]
    pull_labels: Vec<String>,
    /// On a pull request of anybody else, it asks for one review of it, as a comment.
    review_label: Option<String>,
    /// A program and its arguments that gets the verdict on each pull request, as when it has to come from an account of its
    /// own. For a pull request of somebody else it takes the place of the comment. It is the operator's own.
    #[serde(default)]
    verdict_command: Vec<String>,
    /// Whose models wrote such a pull request: a text in its branch's name, its own text or a commit message, and the
    /// family. Without a match, a person wrote it.
    #[serde(default)]
    written_by: BTreeMap<String, String>,
    /// Labels that put an issue ahead of others, the most urgent first.
    #[serde(default)]
    priority_labels: Vec<String>,
    /// Where Shipru keeps its ledger and its copies of the code.
    /// Has to be said, because a new version that looked in another place would start with an empty record.
    pub folder: PathBuf,
    /// The variable with a web address to tell when a person is needed. It can be a Slack webhook.
    alerts_env: Option<String>,
    /// Tells a person if fewer issues than this were finished in 24 hours while others waited all that time.
    finished_a_day: Option<u32>,
    #[serde(default)]
    github: GithubSettings,
    linear: Option<LinearSettings>,
    repo: Vec<Repository>,
    router: Option<Router>,
    agents: BTreeMap<String, AgentSettings>,
    roles: Roles,
    #[serde(default)]
    limits: LimitSettings,
    #[serde(default)]
    sandbox: SandboxSettings,
}

/// How to sign in: with an app, or with one token for everything.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct GithubSettings {
    app_id: Option<String>,
    /// The app's private key file.
    key_file: Option<PathBuf>,
    /// The variable that holds a token, if there is no app. Without it, `GITHUB_TOKEN` or the sign-in of GitHub's `gh`.
    token_env: Option<String>,
    /// A repository whose issues may ask for a change in any other, with a line like `Repo: owner/name`.
    tracker: Option<String>,
    /// Accounts whose label counts although they have no access of their own, such as `name[bot]`.
    trusted: Vec<String>,
}

/// Issues in Linear. The code and the pull requests stay on GitHub.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LinearSettings {
    /// The variable that holds a key of Linear's.
    key_env: String,
    /// Whose label counts, by the address of their account. Linear doesn't know who may change a repository.
    people: Vec<String>,
    /// The key of each team, such as `ENG`, and the repository its issues are about. A line like `Repo: owner/name` in an
    /// issue may name another.
    teams: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Repository {
    name: String,
    level: Option<Level>,
    /// One command. Its exit code is the answer. `$BASE` is the newest commit without the change. `$TESTS` may
    /// name test files, so that it runs only those: in `shipru compare`, and to see whether tests that failed also fail
    /// without the change. Both need a `JUnit` report in `$REPORT`.
    check: String,
    /// Variables for the check, the install command and the agents. `{installed}` is a folder that only the install
    /// command writes to and the others read.
    #[serde(default)]
    env: BTreeMap<String, String>,
    /// Folders, files and patterns that only a person may merge a change to, besides `ALWAYS_HELD`.
    #[serde(default)]
    hold: Vec<String>,
    /// A program and its arguments. It starts in a bare Git repository that it can only read, where the change is
    /// `$BASE...$HEAD`, and holds it for a person by failing. What it prints says why. `$REPO` is the
    /// repository's name. It is no shell line, where a failure can go unseen.
    #[serde(default)]
    hold_command: Vec<String>,
    /// Lets a draft change GitHub's workflow files. Nothing of it is pushed before a review, and a person merges it.
    #[serde(default)]
    workflows: bool,
    /// Where its tests are: folders, files and patterns. Only `shipru compare` needs it.
    #[serde(default)]
    tests: Vec<String>,
    /// What says how they run, if it isn't among them. A model may change it, but isn't graded with its own.
    #[serde(default)]
    test_settings: Vec<String>,
    install: Option<InstallSettings>,
    /// Lets the check reach every server on this machine, and start its own where it can have no network of its own.
    #[serde(default)]
    local_servers: bool,
}

/// How a project gets what it depends on. Nothing else that runs for it has a network.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallSettings {
    /// It runs on the default branch, never on a draft.
    command: String,
    /// Files that say what to install, such as a lock file. Only a person may merge a change to them.
    lists: Vec<String>,
    /// Where it may download from, such as `pypi.org`.
    hosts: Vec<String>,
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
    /// When to stop it, by what it says it used in 24 hours.
    daily_usd: Option<f64>,
    daily_tokens: Option<u64>,
    /// Issues with any of these labels are written by another agent.
    #[serde(default)]
    not_for: Vec<String>,
    /// A program and its arguments. While it fails, this agent begins nothing. For a plan with a limit of its own, it can
    /// look at how much of that is used.
    #[serde(default)]
    ready_command: Vec<String>,
    /// For a model whose price the agent can't know, so its cost is counted.
    price: Option<Price>,
    /// Replaces the program's usual command, such as `["npx", "pi-acp"]`.
    command: Option<Vec<String>>,
    /// Variables it needs, by name. Their values come from Shipru's own environment.
    #[serde(default)]
    env: Vec<String>,
    /// More hosts it may reach, such as `example.com:443`.
    #[serde(default)]
    hosts: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Roles {
    write: Vec<String>,
    /// Lets the results of `shipru compare` decide who writes: the cheapest that solves at least half goes first.
    #[serde(default)]
    best_first: bool,
    /// Labels that tell kinds of issues apart, such as easy from hard. Each kind then has its own best.
    #[serde(default)]
    kinds: Vec<String>,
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
    one_check: bool,
    attempts: u32,
    write_minutes: u64,
    review_minutes: u64,
    check_minutes: u64,
}

impl Default for LimitSettings {
    fn default() -> Self {
        Self {
            parallel: 2,
            one_check: false,
            attempts: 3,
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

impl AgentSettings {
    fn runs<'a>(&'a self, name: &'a str) -> &'a str {
        let other = if self.model.is_some() { "pi" } else { name };
        self.runs.as_deref().unwrap_or(other)
    }

    fn model(&self, name: &str) -> String {
        let model = self.model.clone();
        model.unwrap_or_else(|| format!("{}'s default", self.runs(name)))
    }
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
        if config.review_label.is_some() && config.roles.review_by == ReviewBy::Off {
            return Err(wrong("review_label needs a review, and review_by is \"off\""));
        }
        for repo in &config.repo {
            if format!("{}#1", repo.name).parse::<ItemId>().is_err() {
                return Err(wrong(format!("the repository {:?} is not owner/name", repo.name)));
            }
            if repo.workflows && config.roles.review_by == ReviewBy::Off {
                return Err(wrong("workflows = true needs a review, and review_by is \"off\""));
            }
            let same = |other: &&Repository| other.name.eq_ignore_ascii_case(&repo.name);
            if config.repo.iter().filter(same).count() > 1 {
                return Err(wrong(format!(
                    "the repository {} has more than one [[repo]]",
                    repo.name
                )));
            }
        }
        for (team, repo) in config.linear.iter().flat_map(|linear| &linear.teams) {
            if !config.repos().any(|known| known.eq_ignore_ascii_case(repo)) {
                return Err(wrong(format!("linear.teams.{team}: {repo} has no [[repo]]")));
            }
        }
        Ok(config)
    }

    /// `variable` reads Shipru's own environment.
    pub fn github(&self, variable: impl Fn(&str) -> Option<String>) -> Result<Github, Error> {
        let settings = &self.github;
        let sign_in = match (&settings.app_id, &settings.key_file) {
            (Some(id), Some(file)) => {
                let key = fs::read_to_string(file)
                    .map_err(|error| wrong(format!("the key file {} can't be read: {error}", file.display())))?;
                SignIn::App(App::new(id.clone(), &key).map_err(|error| wrong(error.detail))?)
            }
            (None, None) => {
                let name = settings.token_env.as_deref();
                let token = variable(name.unwrap_or("GITHUB_TOKEN")).filter(|token| !token.is_empty());
                let token = token.or_else(|| name.is_none().then(github_cli).flatten());
                let missing = || match name {
                    Some(name) => wrong(format!("GitHub needs the variable {name}, or an app")),
                    None => wrong("GitHub needs a sign-in: run `gh auth login`, set GITHUB_TOKEN, or use an app"),
                };
                SignIn::Token(token.ok_or_else(missing)?)
            }
            _ => return Err(wrong("github.app_id and github.key_file go together")),
        };
        // Only an app's verdict can be told from one that somebody else wrote.
        if self.lands().next().is_some() && matches!(sign_in, SignIn::Token(_)) {
            return Err(wrong("level = \"land\" needs a GitHub app"));
        }
        let mut github = Github::new(
            github::API,
            sign_in,
            &self.repo.iter().map(|repo| repo.name.clone()).collect::<Vec<_>>(),
            settings.tracker.as_deref(),
            Labels {
                ready: self.ready_label.clone(),
                held: self.held_label.clone(),
                copied: self.pull_labels.clone(),
                review: self.review_label.clone(),
                written_by: self.written_by.clone(),
            },
            settings.trusted.clone(),
            self.folder.clone(),
        );
        github.tell_verdicts_to(self.verdict_command.clone());
        if let Some(linear) = &self.linear {
            let key = variable(&linear.key_env).filter(|key| !key.is_empty());
            let key = key.ok_or_else(|| wrong(format!("Linear needs the variable {}", linear.key_env)))?;
            let source = Linear::new(github::LINEAR_API, key, &linear.teams);
            github.listen_to(source, linear.people.clone());
        }
        Ok(github)
    }

    pub fn alerts(&self, variable: impl Fn(&str) -> Option<String>) -> Result<Alerts, Error> {
        let address = |name: &String| variable(name).ok_or_else(|| wrong(format!("alerts need the variable {name}")));
        Ok(Alerts::new(self.alerts_env.as_ref().map(address).transpose()?))
    }

    /// While this file is there, no new issue is begun.
    pub fn pause_file(&self) -> PathBuf {
        self.folder.join("paused")
    }

    pub fn repos(&self) -> impl Iterator<Item = &str> {
        self.repo.iter().map(|repo| repo.name.as_str())
    }

    fn at(&self, allowed: impl Fn(Level) -> bool) -> impl Iterator<Item = &str> {
        let at = move |repo: &&Repository| allowed(repo.level.unwrap_or(self.level));
        self.repo.iter().filter(at).map(|repo| repo.name.as_str())
    }

    /// The repositories where Shipru changes something.
    pub fn works_on(&self) -> impl Iterator<Item = &str> {
        self.at(|level| level != Level::Observe)
    }

    /// The repositories where Shipru asks GitHub to merge.
    pub fn lands(&self) -> impl Iterator<Item = &str> {
        self.at(|level| level == Level::Land)
    }

    /// Whether a change is normally reviewed.
    pub fn reviews(&self) -> bool {
        self.roles.review_by != ReviewBy::Off
    }

    /// An issue number in the first repository.
    pub fn first(&self, number: u64) -> Result<ItemId, Error> {
        let repo = self
            .repo
            .first()
            .ok_or_else(|| wrong("the settings name no repository"))?;
        let id = format!("{}#{number}", repo.name).parse();
        id.map_err(|_| wrong(format!("{:?} is not owner/name", repo.name)))
    }

    /// Where the results of `shipru compare` are.
    pub fn comparisons(&self) -> PathBuf {
        self.folder.join("compare")
    }

    /// Each agent and its model, as the record of its work names it.
    pub fn models(&self) -> BTreeMap<String, String> {
        let model = |(name, agent): (&String, &AgentSettings)| (name.clone(), agent.model(name));
        self.agents.iter().map(model).collect()
    }

    /// These agents, or all that write if none is named.
    pub fn writers(&self, names: &[String]) -> Result<Vec<Agent>, Error> {
        self.with_limits(if names.is_empty() { &self.roles.write } else { names })
    }

    fn with_limits(&self, names: &[String]) -> Result<Vec<Agent>, Error> {
        let agent = |name: &String| {
            let settings = self.agent(name)?;
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a negative limit is zero"
            )]
            let daily_cost = settings.daily_usd.map(|usd| (usd * 1e6) as u64);
            Ok(Agent {
                name: name.clone(),
                family: settings.family.clone(),
                daily_cost,
                daily_tokens: settings.daily_tokens,
                not_for: settings.not_for.clone(),
            })
        };
        names.iter().map(agent).collect()
    }

    pub fn settings(&self) -> Result<Settings, Error> {
        Ok(Settings {
            priority_labels: self.priority_labels.clone(),
            repos: self.works_on().map(str::to_lowercase).collect(),
            writers: self.writers(&[])?,
            reviewers: self.with_limits(&self.roles.review)?,
            choice: self
                .roles
                .best_first
                .then(|| Choice::new(self.comparisons(), self.roles.kinds.clone(), self.models())),
            review_by: self.roles.review_by,
            unreviewed_labels: self.roles.unreviewed_labels.clone(),
            attempts: self.limits.attempts,
            finished_a_day: self.finished_a_day,
            pause_file: self.pause_file(),
            land: self.lands().map(str::to_lowercase).collect(),
            parallel: self.limits.parallel,
        })
    }

    /// `variable` reads Shipru's own environment.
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
        let path = variable("PATH").unwrap_or_default();
        let project = |repo: &Repository| -> Result<_, Error> {
            let install_command = repo.install.iter().map(|install| install.command.as_str());
            let lines = [repo.check.as_str()].into_iter().chain(install_command);
            let words = lines
                .flat_map(str::split_whitespace)
                .chain(repo.hold_command.first().map(String::as_str));
            let programs = words.filter(|word| !word.contains('/'));
            let install = repo.install.as_ref().map(|install| -> Result<_, Error> {
                let hosts = install.hosts.iter().map(|host| address(&format!("https://{host}")));
                Ok(Install {
                    command: install.command.clone(),
                    lists: install.lists.clone(),
                    hosts: hosts.collect::<Result<_, _>>()?,
                })
            });
            let project = Project {
                check: repo.check.clone(),
                hold: ALWAYS_HELD
                    .iter()
                    .map(ToString::to_string)
                    .chain(repo.hold.clone())
                    .collect(),
                hold_command: repo.hold_command.clone(),
                workflows: repo.workflows,
                tests: repo.tests.clone(),
                test_settings: repo.test_settings.clone(),
                install: install.transpose()?,
                local_servers: repo.local_servers,
                tools: programs
                    .filter_map(|word| installed::places(word, &path))
                    .flatten()
                    .collect(),
                env: repo.env.clone().into_iter().collect(),
            };
            Ok((repo.name.to_lowercase(), project))
        };
        let minutes = |minutes: u64| Duration::from_secs(minutes * 60);
        Ok(Shop {
            dir: self.folder.clone(),
            installed: self.folder.join("installed"),
            source,
            programs,
            projects: self.repo.iter().map(project).collect::<Result<_, _>>()?,
            tools: self.sandbox.tools.clone(),
            helper: alone::helper(),
            limits: Limits {
                start: minutes(2),
                write: minutes(self.limits.write_minutes),
                review: minutes(self.limits.review_minutes),
                check: minutes(self.limits.check_minutes),
            },
            stop,
            sound: HashMap::new().into(),
            one_check: self.limits.one_check.then(Mutex::default),
        })
    }

    fn agent(&self, name: &str) -> Result<&AgentSettings, Error> {
        let agent = self.agents.get(name);
        agent.ok_or_else(|| wrong(format!("roles names {name}, but there is no [agents.{name}]")))
    }

    fn program(&self, name: &str, variable: &impl Fn(&str) -> Option<String>) -> Result<Program, Error> {
        let agent = self.agent(name)?;
        let runs = agent.runs(name);
        let mut program = Program {
            command: vec![],
            ready_command: agent.ready_command.clone(),
            model: agent.model(name),
            family: agent.family.clone(),
            write_mode: None,
            review_mode: None,
            places: vec![],
            env: vec![],
            hosts: vec![],
            files: vec![],
            sign_in: None,
            knows_cost: true,
            is_pi: false,
        };
        let mut variables = agent.env.clone();
        // What to install when a program is missing.
        let mut from = None;
        let mut also = None;
        match runs {
            "claude" => {
                program.command = vec!["claude-agent-acp".into()];
                from = Some("@agentclientprotocol/claude-agent-acp");
                program.write_mode = Some("auto".into());
                program.review_mode = Some("plan".into());
                program.hosts = hosts(&["api.anthropic.com:443"])?;
                // On a Mac its own sign-in is in the keychain, which the sandbox closes.
                let given = ["CLAUDE_CODE_OAUTH_TOKEN", "ANTHROPIC_API_KEY"];
                let given = given
                    .into_iter()
                    .find(|name| variable(name).is_some_and(|value| !value.is_empty()));
                variables.push(given.map(str::to_owned).ok_or_else(|| {
                    wrong(format!(
                        "{name} needs a sign-in. Run `claude setup-token`, and put what it prints in the variable CLAUDE_CODE_OAUTH_TOKEN"
                    ))
                })?);
            }
            "codex" => {
                program.command = vec!["codex-acp".into()];
                from = Some("@agentclientprotocol/codex-acp");
                // Its own sandbox can't start inside ours on Linux, and ours holds it to the same limits.
                program.write_mode = Some("agent-full-access".into());
                program.review_mode = Some("agent-full-access".into());
                program.hosts = hosts(&["chatgpt.com:443", "api.openai.com:443", "auth.openai.com:443"])?;
                program.knows_cost = false;
                let home = variable("HOME").unwrap_or_default();
                program.sign_in = Some(SignInFile {
                    from: PathBuf::from(home).join(".codex/auth.json"),
                    to: ".codex/auth.json".into(),
                });
            }
            "pi" => {
                let (Some(router), Some(model)) = (&self.router, &agent.model) else {
                    return Err(wrong(format!("{name} runs in Pi, so it needs a model and a [router]")));
                };
                program.command = vec!["pi-acp".into()];
                from = Some("pi-acp @earendil-works/pi-coding-agent");
                also = Some("pi".to_owned());
                program.hosts = vec![address(&router.url)?];
                program.knows_cost = agent.price.is_some();
                program.files = pi::files(&router.url, router.key_env.as_deref(), model, agent.price)
                    .map(|(path, text)| (path.into(), text))
                    .into();
                program.is_pi = true;
                variables.extend(router.key_env.clone());
            }
            _ if agent.command.is_some() => {}
            _ => {
                return Err(wrong(format!(
                    "{name} runs {runs:?}, which Shipru doesn't know. Give its command too"
                )));
            }
        }
        if agent.daily_usd.is_some() && !program.knows_cost {
            return Err(wrong(format!(
                "{name} has daily_usd but its cost can't be counted. For a model behind a router, give its price"
            )));
        }
        if let Some(command) = &agent.command {
            program.command.clone_from(command);
        }
        let path = variable("PATH").unwrap_or_default();
        for needed in program.command.first().into_iter().chain(&also) {
            let places = installed::places(needed, &path).ok_or_else(|| {
                let how = from.filter(|_| agent.command.is_none());
                let how = how
                    .map(|package| format!(". Run `npm install -g {package}`"))
                    .unwrap_or_default();
                wrong(format!(
                    "{name} needs the program {needed}, which is not installed{how}"
                ))
            })?;
            program.places.extend(places);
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

/// The token that GitHub's own command line has for the GitHub that Shipru works on, if it is installed and signed in.
fn github_cli() -> Option<String> {
    let output = Command::new("gh")
        .args(["auth", "token", "--hostname", "github.com"])
        .output()
        .ok()?;
    let token = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    (output.status.success() && !token.is_empty()).then_some(token)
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

fn other_family() -> ReviewBy {
    ReviewBy::OtherFamily
}
