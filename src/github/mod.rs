//! GitHub: issues in, pull requests, comments and verdicts out.

mod http;
mod linear;
mod register;
mod rules;
mod sign_in;

use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write as _,
    fs::{self, File},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use serde::Deserialize;
use serde_json::{Value, json};
use shipru_core::{Draft, ItemId, LINEAR, Ours};
use tracing::warn;

pub(crate) use self::http::web;
pub use self::{
    linear::{API as LINEAR_API, Linear},
    register::Registration,
    sign_in::{App, SignIn},
};

/// How long the operator's program may take to pass on a verdict. It may have to wait for GitHub's own checks.
const TOLD: Duration = Duration::from_secs(600);
/// How many characters of a verdict it gets. Linux takes no variable above 128 KiB.
const TEXT: usize = 30_000;
/// How much of what it said is kept.
const SAID: usize = 2_000;
/// GitHub's address for programs.
pub const API: &str = "https://api.github.com";
use self::{
    http::{Http, trouble},
    sign_in::Purpose,
};
use crate::{
    engine::{Blocked, Hub, Issue, Offer, Pull, PullState, Told, Trouble},
    git::{self, Remote, Repo},
    workshop::{Source, tail},
};

/// The name of our verdict on a commit. GitHub's rules can require it.
pub const VERDICT: &str = "Shipru review";

/// Who merges what is in a merge queue.
const QUEUE_BOT: &str = "github-merge-queue";

/// The kind of an account in Linear, next to GitHub's `User` and `Bot`.
const LINEAR_USER: &str = "Linear";

/// How long an answer about someone's access is believed.
const BELIEVED: Duration = Duration::from_secs(600);

/// How much of a failed check's log the next writer sees.
const LOG: usize = 6_000;

/// How much of what people want otherwise the next writer sees.
const ASKED: usize = 20_000;

const ISSUE: &str = "
fragment issue on Issue {
  number title body state
  issueDependenciesSummary { blockedBy }
  labels(first: 100) { nodes { name } }
  userContentEdits(first: 50) { nodes { editedAt editor { login __typename } } }
  timelineItems(last: 100, itemTypes: [LABELED_EVENT, RENAMED_TITLE_EVENT]) { nodes {
    __typename
    ... on LabeledEvent { id createdAt label { name } actor { login __typename } }
    ... on RenamedTitleEvent { createdAt actor { login __typename } }
  } }
}";

const READY: &str = "
query($owner: String!, $name: String!, $label: String!, $after: String) {
  repository(owner: $owner, name: $name) {
    issues(labels: [$label], states: OPEN, first: 100, after: $after) {
      nodes { ...issue }
      pageInfo { hasNextPage endCursor }
    }
  }
}";

const OFFERS: &str = "
query($owner: String!, $name: String!, $label: String!) {
  repository(owner: $owner, name: $name) {
    defaultBranchRef { name }
    offers: pullRequests(labels: [$label], states: OPEN, first: 50, orderBy: { field: UPDATED_AT, direction: DESC }) { nodes {
      number title body headRefName headRefOid baseRefName
      labels(first: 100) { nodes { name } }
      userContentEdits(first: 50) { nodes { editedAt editor { login __typename } } }
      timelineItems(last: 100, itemTypes: [LABELED_EVENT, RENAMED_TITLE_EVENT]) { nodes {
        __typename
        ... on LabeledEvent { id createdAt label { name } actor { login __typename } }
        ... on RenamedTitleEvent { createdAt actor { login __typename } }
      } }
      commits(last: 100) { nodes { commit { message } } }
      closingIssuesReferences(first: 5) { nodes {
        title body
        userContentEdits(first: 50) { nodes { editedAt editor { login __typename } } }
        timelineItems(last: 50, itemTypes: [RENAMED_TITLE_EVENT]) { nodes {
          __typename
          ... on RenamedTitleEvent { createdAt actor { login __typename } }
        } }
      } }
    } }
  }
}";

const ITEM: &str = "
query($owner: String!, $name: String!, $trackerOwner: String!, $tracker: String!, $number: Int!, $here: Boolean!, $branch: String!, $ref: String!) {
  viewer { login }
  tracker: repository(owner: $trackerOwner, name: $tracker) @include(if: $here) { issue(number: $number) { ...issue } }
  repository(owner: $owner, name: $name) {
    squashMergeAllowed mergeCommitAllowed
    defaultBranchRef { name }
    ref(qualifiedName: $ref) { target { oid } }
    pullRequests(headRefName: $branch, last: 20) { nodes {
      id number state headRefOid closedAt isCrossRepository
      mergeCommit { oid } mergedBy { login } autoMergeRequest { enabledAt } mergeQueueEntry { id }
    } }
  }
}";

const CHECKS: &str = "
query($pull: ID!) {
  viewer { login }
  node(id: $pull) { ... on PullRequest {
    mergeable mergeStateStatus baseRefOid
    latestOpinionatedReviews(first: 50, writersOnly: true) { nodes {
      state body commit { oid } author { login } comments(first: 50) { nodes { path line body } }
    } }
    timelineItems(last: 1, itemTypes: [
      PULL_REQUEST_COMMIT, AUTO_MERGE_ENABLED_EVENT, AUTO_MERGE_DISABLED_EVENT,
      ADDED_TO_MERGE_QUEUE_EVENT, REMOVED_FROM_MERGE_QUEUE_EVENT
    ]) { nodes {
      __typename
      ... on AutoMergeDisabledEvent { actor { login } }
      ... on RemovedFromMergeQueueEvent { actor { login } reason }
    } }
    commits(last: 1) { nodes { commit { oid statusCheckRollup { contexts(first: 100) { nodes {
      ... on CheckRun { name conclusion databaseId required: isRequired(pullRequestId: $pull) }
      ... on StatusContext { name: context conclusion: state required: isRequired(pullRequestId: $pull) }
    } } } } } }
  } }
}";

const VISIBLE: &str = "
query($owner: String!, $name: String!) { repository(owner: $owner, name: $name) { visibility } }";

/// How the checks went without the change: on the code that it was tried with, and on the newest.
const BASE: &str = "
query($owner: String!, $name: String!, $base: GitObjectID!) {
  repository(owner: $owner, name: $name) {
    then: object(oid: $base) { ...checks }
    now: defaultBranchRef { target { ...checks } }
  }
}
fragment checks on Commit { statusCheckRollup { contexts(first: 100) { nodes {
  ... on CheckRun { name conclusion }
  ... on StatusContext { name: context conclusion: state }
} } } }";

const MERGE: &str = "
mutation($pull: ID!, $head: GitObjectID!, $method: PullRequestMergeMethod) {
  enablePullRequestAutoMerge(input: { pullRequestId: $pull, expectedHeadOid: $head, mergeMethod: $method }) {
    clientMutationId
  }
}";

const DO_NOT_MERGE: &str = "
mutation($pull: ID!) { disablePullRequestAutoMerge(input: { pullRequestId: $pull }) { clientMutationId } }";

const LEAVE_QUEUE: &str = "
mutation($pull: ID!) { dequeuePullRequest(input: { id: $pull }) { clientMutationId } }";

pub struct Labels {
    /// On an issue to work on.
    pub ready: String,
    /// For a pull request that only a person may merge.
    pub held: Option<String>,
    /// These go from an issue to its pull request.
    pub copied: Vec<String>,
    /// On somebody else's pull request, for a review.
    pub review: Option<String>,
    /// What tells whose models wrote such a pull request, and their family.
    pub written_by: BTreeMap<String, String>,
}

pub struct Github {
    http: Http,
    sign_in: SignIn,
    repos: Vec<String>,
    /// A repository whose issues may ask for a change in any of `repos`.
    tracker: Option<String>,
    labels: Labels,
    linear: Option<Linear>,
    /// Accounts whose label counts although GitHub gives them no access of their own, such as bots.
    trusted: Vec<String>,
    /// The same for people in Linear, by the address of their account.
    people: Vec<String>,
    /// Where our copies of the code are.
    folder: PathBuf,
    verdict_command: Vec<String>,
    access: Mutex<HashMap<(String, String), (bool, Instant)>>,
}

impl Github {
    /// `api` is `https://api.github.com`, except in a test.
    pub fn new(
        api: &str,
        sign_in: SignIn,
        repos: &[String],
        tracker: Option<&str>,
        labels: Labels,
        trusted: Vec<String>,
        folder: PathBuf,
    ) -> Self {
        Self {
            http: Http::new("GitHub", api),
            sign_in,
            repos: repos.iter().map(|repo| repo.to_lowercase()).collect(),
            tracker: tracker.map(str::to_lowercase),
            labels,
            linear: None,
            trusted,
            people: vec![],
            folder,
            verdict_command: vec![],
            access: Mutex::default(),
        }
    }

    /// Takes issues from there too. The label of these people counts, by the address of their account.
    pub fn listen_to(&mut self, linear: Linear, people: Vec<String>) {
        self.linear = Some(linear);
        self.people = people;
    }

    /// A program of the operator's gets every verdict too.
    pub fn tell_verdicts_to(&mut self, command: Vec<String>) {
        self.verdict_command = command;
    }

    /// Linear, if the issue is there.
    fn linear(&self, id: &ItemId) -> Result<Option<&Linear>, Trouble> {
        if !id.tracker().starts_with(LINEAR) {
            return Ok(None);
        }
        let missing = || {
            trouble(
                Ours::Refused,
                format!("{id} is in Linear, which the settings don't have"),
            )
        };
        self.linear.as_ref().ok_or_else(missing).map(Some)
    }

    /// What `shipru doctor` says about Linear, if the settings have it.
    pub fn linear_problems(&self) -> Option<Result<Vec<String>, Trouble>> {
        self.linear.as_ref().map(Linear::unknown_teams)
    }

    fn token(&self, repo: &str, purpose: Purpose) -> Result<String, Trouble> {
        self.sign_in.token(&self.http, repo, purpose)
    }

    /// Everything about an item, in one question.
    fn look(&self, id: &ItemId) -> Result<Repository, Trouble> {
        let (owner, name) = id.repo().split_once('/').unwrap_or_default();
        let (tracker_owner, tracker) = id.tracker().split_once('/').unwrap_or_default();
        let branch = git::branch(&id.key());
        let linear = self.linear(id)?;
        let variables = json!({
            "owner": owner, "name": name, "trackerOwner": tracker_owner, "tracker": tracker,
            "number": id.number(), "here": linear.is_none(), "ref": format!("refs/heads/{branch}"), "branch": branch,
        });
        let mut at = self.ask(id.repo(), &format!("{ITEM}{ISSUE}"), &variables)?;
        if let Some(linear) = linear {
            at.issue = linear.issue(id)?;
        }
        Ok(at)
    }

    fn ask(&self, repo: &str, query: &str, variables: &Value) -> Result<Repository, Trouble> {
        let mut data = self.http.graphql(&self.token(repo, Purpose::Read)?, query, variables)?;
        // The issue may come from another repository than the rest.
        if let Some(issue) = data.pointer_mut("/tracker/issue").map(Value::take) {
            data["repository"]["issue"] = issue;
        }
        data["repository"]["viewer"] = data["viewer"].take();
        serde_json::from_value(data["repository"].take())
            .map_err(|error| trouble(Ours::Unreachable, format!("GitHub's answer makes no sense: {error}")))
    }

    /// An issue asks for a change in its own repository, and one in Linear in its team's. In Linear and in the shared
    /// tracker, a line like `Repo: owner/name` may name another.
    fn id(&self, tracker: &str, issue: &IssueNode) -> Option<ItemId> {
        let named = issue.body.lines().find_map(|line| line.trim().strip_prefix("Repo:"));
        let usual = self.linear.as_ref().and_then(|linear| linear.repo(tracker));
        let shared = self.tracker.as_deref() == Some(tracker) || usual.is_some();
        let repo = match named.filter(|_| shared) {
            Some(name) => name.trim().trim_matches('`').to_lowercase(),
            None => usual.unwrap_or(tracker).to_owned(),
        };
        let id = format!("{tracker}#{}:{repo}", issue.number);
        self.repos.contains(&repo).then(|| id.parse().ok()).flatten()
    }

    /// The pull request for this round of work. One that ended before the label was put on belongs to the last round.
    fn current<'a>(&self, at: &'a Repository) -> Option<&'a PullNode> {
        let label = at.issue.as_ref().and_then(|issue| issue.label(&self.labels.ready));
        let since = label.map(|label| label.created_at.as_str()).unwrap_or_default();
        let pulls = at.pull_requests.as_ref()?;
        pulls.nodes.iter().rev().find(|pull| {
            // Anyone can use our branch's name in their own fork.
            !pull.is_cross_repository && (pull.state == "OPEN" || pull.closed_at.as_deref() >= Some(since))
        })
    }

    fn open(&self, id: &ItemId) -> Result<(Repository, PullNode), Trouble> {
        let at = self.look(id)?;
        let pull = self.current(&at).cloned();
        let pull = pull.ok_or_else(|| trouble(Ours::Refused, format!("{id} has no pull request")))?;
        Ok((at, pull))
    }

    fn label(&self, id: &ItemId, labels: &[String]) -> Result<(), Trouble> {
        let (_, pull) = self.open(id)?;
        let path = format!("/repos/{}/issues/{}/labels", id.repo(), pull.number);
        let token = self.token(id.repo(), Purpose::Talk)?;
        self.http.post(&token, &path, &json!({ "labels": labels })).map(drop)
    }

    fn problem(&self, repo: &str, issue: &IssueNode) -> Result<Option<shipru_core::Issue>, Trouble> {
        let Some(label) = issue.label(&self.labels.ready) else {
            return Ok(None);
        };
        let stranger = self.stranger(repo, label, &issue.user_content_edits, &issue.timeline_items)?;
        Ok(stranger.or_else(|| shipru_core::Issue::missing_from(&issue.body)))
    }

    /// Whether somebody who may not change the repository labelled it, or changed its words since.
    fn stranger(
        &self,
        repo: &str,
        label: &Happened,
        edits: &Nodes<Edit>,
        happened: &Nodes<Happened>,
    ) -> Result<Option<shipru_core::Issue>, Trouble> {
        if !self.may_change(repo, label.actor.as_ref())? {
            return Ok(Some(shipru_core::Issue::LabelledByStranger));
        }
        let edits = edits.nodes.iter().map(|edit| (&edit.edited_at, &edit.editor));
        let renames = happened.nodes.iter().filter(|event| event.is("RenamedTitleEvent"));
        for (at, by) in edits.chain(renames.map(|event| (&event.created_at, &event.actor))) {
            if *at > label.created_at && !self.may_change(repo, by.as_ref())? {
                return Ok(Some(shipru_core::Issue::ChangedAfterLabel));
            }
        }
        Ok(None)
    }

    /// Whether this account may change the repository anyway.
    fn may_change(&self, repo: &str, who: Option<&Actor>) -> Result<bool, Trouble> {
        let Some(who) = who else { return Ok(false) };
        if who.kind == LINEAR_USER {
            return Ok(self.people.iter().any(|email| email.eq_ignore_ascii_case(&who.login)));
        }
        let bot = who.kind == "Bot";
        let login = if bot {
            format!("{}[bot]", who.login)
        } else {
            who.login.clone()
        };
        if self.trusted.iter().any(|name| name.eq_ignore_ascii_case(&login)) {
            return Ok(true);
        }
        if bot {
            return Ok(false);
        }
        let entry = (repo.to_owned(), login);
        let known = |access: &HashMap<_, (bool, Instant)>| {
            let (may, asked) = access.get(&entry)?;
            (asked.elapsed() < BELIEVED).then_some(*may)
        };
        if let Some(may) = known(&self.access.lock().unwrap_or_else(PoisonError::into_inner)) {
            return Ok(may);
        }
        let token = self.token(repo, Purpose::Read)?;
        let answer = self
            .http
            .get(&token, &format!("/repos/{repo}/collaborators/{}/permission", entry.1))?;
        let may = matches!(answer["permission"].as_str(), Some("admin" | "write"));
        let mut access = self.access.lock().unwrap_or_else(PoisonError::into_inner);
        access.insert(entry, (may, Instant::now()));
        Ok(may)
    }

    fn describe(&self, node: IssueNode, problem: Option<shipru_core::Issue>) -> Issue {
        Issue {
            label: node
                .label(&self.labels.ready)
                .map(|event| format!("{} {}", event.created_at, event.id)),
            title: node.title,
            body: node.body,
            labels: node.labels.nodes.into_iter().map(|label| label.name).collect(),
            open: node.state == "OPEN",
            blocked: node.dependencies.blocked_by > 0,
            problem,
            offered: false,
        }
    }
}

impl Github {
    /// The open issues with the ready label.
    fn labelled(&self, repo: &str) -> Result<Vec<IssueNode>, Trouble> {
        let (owner, name) = repo.split_once('/').unwrap_or_default();
        let mut found = vec![];
        let mut after = None;
        loop {
            let variables = json!({ "owner": owner, "name": name, "label": self.labels.ready, "after": after });
            let Some(issues) = self.ask(repo, &format!("{READY}{ISSUE}"), &variables)?.issues else {
                return Ok(found);
            };
            found.extend(issues.nodes);
            after = issues.page_info.end_cursor;
            if !issues.page_info.has_next_page {
                return Ok(found);
            }
        }
    }

    fn offers_in(&self, repo: &str) -> Result<Vec<(ItemId, Offer)>, Trouble> {
        let Some(label) = &self.labels.review else {
            return Ok(vec![]);
        };
        let (owner, name) = repo.split_once('/').unwrap_or_default();
        let at = self.ask(repo, OFFERS, &json!({ "owner": owner, "name": name, "label": label }))?;
        let default = at.default_branch_ref.map(|branch| branch.name);
        let mut offers = vec![];
        for node in at.offers.map(|offers| offers.nodes).unwrap_or_default() {
            // Our own had their review.
            if node.head_ref_name.starts_with(&git::branch("")) {
                continue;
            }
            // Our copy of the code only knows how a change differs from the default branch.
            if Some(&node.base_ref_name) != default.as_ref() {
                warn!(
                    repo,
                    pull = node.number,
                    "is not for the default branch, so it gets no review"
                );
                continue;
            }
            let Some(event) = labelled(label, &node.labels, &node.timeline_items) else {
                continue;
            };
            let Ok(id) = format!("{repo}#{}", node.number).parse() else {
                continue;
            };
            let problem = self.stranger(repo, event, &node.user_content_edits, &node.timeline_items)?;
            let mut words = format!("{}\n{}", node.head_ref_name, node.body);
            for commit in &node.commits.nodes {
                let _ = write!(words, "\n{}", commit.commit.message);
            }
            let words = words.to_lowercase();
            let wrote = self
                .labels
                .written_by
                .iter()
                .filter(|(text, _)| words.contains(&text.to_lowercase()));
            let mut families: Vec<String> = wrote.map(|(_, family)| family.clone()).collect();
            families.sort();
            families.dedup();
            let mut body = node.body;
            for issue in &node.closes.nodes {
                // Whoever asked for the review didn't see these words.
                let unseen = self.stranger(repo, event, &issue.user_content_edits, &issue.timeline_items)?;
                if unseen.is_some() {
                    continue;
                }
                let _ = write!(body, "\n\n## The issue it closes: {}\n\n{}", issue.title, issue.body);
            }
            let issue = Issue {
                label: Some(format!("{} {}", event.created_at, event.id)),
                title: node.title,
                body,
                labels: node.labels.nodes.into_iter().map(|label| label.name).collect(),
                open: true,
                blocked: false,
                problem,
                offered: true,
            };
            offers.push((
                id,
                Offer {
                    issue,
                    head: node.head_ref_oid,
                    families,
                },
            ));
        }
        Ok(offers)
    }
}

impl Hub for &Github {
    fn places(&self) -> Vec<String> {
        let elsewhere = self.tracker.iter().filter(|tracker| !self.repos.contains(tracker));
        let teams = self.linear.iter().flat_map(Linear::trackers);
        self.repos.iter().chain(elsewhere).chain(teams).cloned().collect()
    }

    fn offers(&self, place: &str) -> Result<Vec<(ItemId, Offer)>, Trouble> {
        if self.repos.iter().any(|repo| repo == place) {
            self.offers_in(place)
        } else {
            Ok(vec![])
        }
    }

    fn offer(&self, id: &ItemId) -> Result<Option<Offer>, Trouble> {
        let mut offers = self.offers_in(id.repo())?.into_iter();
        Ok(offers.find(|(other, _)| other == id).map(|(_, offer)| offer))
    }

    fn ready(&self, place: &str) -> Result<Vec<(ItemId, Issue)>, Trouble> {
        let issues = match &self.linear {
            Some(linear) if place.starts_with(LINEAR) => linear.ready(place, &self.labels.ready)?,
            _ => self.labelled(place)?,
        };
        let mut ready = vec![];
        for issue in issues {
            match self.id(place, &issue) {
                Some(id) => ready.push((id, self.describe(issue, None))),
                None => warn!(place, issue = issue.number, "names no repository in the settings"),
            }
        }
        Ok(ready)
    }

    fn issue(&self, id: &ItemId) -> Result<Issue, Trouble> {
        let issue = self.look(id)?.issue;
        // One that was deleted or moved, or that names another repository by now, is as good as closed.
        let Some(issue) = issue.filter(|issue| self.id(id.tracker(), issue).as_ref() == Some(id)) else {
            return Ok(Issue::default());
        };
        let problem = self.problem(id.tracker(), &issue)?;
        Ok(self.describe(issue, problem))
    }

    fn pushed(&self, id: &ItemId) -> Result<Option<String>, Trouble> {
        Ok(self.look(id)?.branch.map(|branch| branch.target.oid))
    }

    fn push(&self, id: &ItemId, head: &str, workflows: bool) -> Result<bool, Trouble> {
        // GitHub was asked to merge the last commit. It must not take this one before it has passed too.
        self.call_off(id)?;
        let repo = Repo::open(&self.folder, id.repo())?;
        let purpose = if workflows {
            Purpose::PushWorkflows
        } else {
            Purpose::Push
        };
        let remote = Remote {
            token: Some(self.token(id.repo(), purpose)?),
            ..address(id.repo())
        };
        repo.push(&remote, &id.key(), head)
    }

    fn pull(&self, id: &ItemId) -> Result<Option<Pull>, Trouble> {
        let at = self.look(id)?;
        let Some(pull) = self.current(&at) else {
            return Ok(None);
        };
        let state = match (pull.state.as_str(), &pull.merge_commit) {
            ("OPEN", _) => PullState::Open,
            ("MERGED", Some(commit)) => PullState::Merged {
                commit: commit.oid.clone(),
                automatic: pull.merged_by.as_ref().is_some_and(|by| {
                    let us = at.viewer.as_ref().map(|us| plain(&us.login));
                    plain(&by.login) == QUEUE_BOT || Some(plain(&by.login)) == us
                }),
            },
            _ => PullState::Closed,
        };
        Ok(Some(Pull {
            number: pull.number,
            head: pull.head_ref_oid.clone(),
            state,
        }))
    }

    fn open_pull(&self, id: &ItemId, title: &str, text: &str) -> Result<(), Trouble> {
        let base = self.look(id)?.default_branch_ref.map(|branch| branch.name);
        let pull = json!({ "title": title, "body": text, "head": git::branch(&id.key()), "base": base });
        let token = self.token(id.repo(), Purpose::Talk)?;
        self.http
            .post(&token, &format!("/repos/{}/pulls", id.repo()), &pull)
            .map(drop)
    }

    fn has_verdict(&self, id: &ItemId, head: &str) -> Result<bool, Trouble> {
        let token = self.token(id.repo(), Purpose::Read)?;
        let commit = format!("/repos/{}/commits/{head}", id.repo());
        let (path, list) = match &self.sign_in {
            SignIn::App(_) => ("check-runs?per_page=100&filter=latest", "check_runs"),
            SignIn::Token(_) => ("status?per_page=100", "statuses"),
        };
        let answer = self.http.get(&token, &format!("{commit}/{path}"))?;
        let empty = vec![];
        let passed = |entry: &Value| match &self.sign_in {
            // Another app may use the same name.
            SignIn::App(app) => entry["name"] == VERDICT && entry["conclusion"] == "success" && app.is(&entry["app"]),
            SignIn::Token(_) => entry["context"] == VERDICT && entry["state"] == "success",
        };
        Ok(answer[list].as_array().unwrap_or(&empty).iter().any(passed))
    }

    fn tells(&self) -> bool {
        !self.verdict_command.is_empty()
    }

    fn tell(&self, id: &ItemId, told: &Told) -> Result<(), Trouble> {
        let Some((program, args)) = self.verdict_command.split_first() else {
            return Ok(());
        };
        let failed = |error: &dyn std::fmt::Display| trouble(Ours::Refused, format!("verdict_command: {error}"));
        // A pipe would block a program that says much.
        let place = self
            .folder
            .join(format!("verdict-{}-{}.log", id.repo().replace('/', "-"), told.pull));
        let said = File::create(&place).map_err(|error| failed(&error))?;
        let mut child = Command::new(program)
            .args(args)
            .env("REPO", id.repo())
            .env("PULL", told.pull.to_string())
            .env("HEAD", &told.head)
            .env("VERDICT", if told.passed { "PASS" } else { "FAIL" })
            .env("REVIEWER", &told.reviewer)
            .env("WRITERS", told.writers.join(" "))
            .env("TEXT", shorten(&told.text, TEXT).replace('\0', ""))
            .stdin(Stdio::null())
            .stdout(said.try_clone().map_err(|error| failed(&error))?)
            .stderr(said)
            .spawn()
            .map_err(|error| failed(&error))?;
        let began = Instant::now();
        let status = loop {
            match child.try_wait().map_err(|error| failed(&error))? {
                Some(status) => break Some(status),
                None if began.elapsed() < TOLD => std::thread::sleep(Duration::from_millis(50)),
                None => break child.kill().and_then(|()| child.wait()).ok().and(None),
            }
        };
        let said = fs::read_to_string(&place).unwrap_or_default();
        let _ = fs::remove_file(&place);
        match status {
            Some(status) if status.success() => Ok(()),
            Some(status) => Err(failed(&format!("{status}: {}", tail(&said, SAID)))),
            None => Err(failed(&"it took too long")),
        }
    }

    fn write_verdict(&self, id: &ItemId, head: &str, text: &str, labels: &[String]) -> Result<(), Trouble> {
        // Before the verdict, which says that all of this is done.
        let mut copied = labels.to_vec();
        copied.retain(|label| self.labels.copied.contains(label));
        if !copied.is_empty() {
            self.label(id, &copied)?;
        }
        let token = self.token(id.repo(), Purpose::Verdict)?;
        let repo = format!("/repos/{}", id.repo());
        let (path, verdict) = match &self.sign_in {
            SignIn::App(_) => (
                format!("{repo}/check-runs"),
                json!({
                    "name": VERDICT, "head_sha": head, "status": "completed", "conclusion": "success",
                    "output": { "title": VERDICT, "summary": text },
                }),
            ),
            SignIn::Token(_) => (
                format!("{repo}/statuses/{head}"),
                json!({ "context": VERDICT, "state": "success", "description": shorten(text, 140) }),
            ),
        };
        self.http.post(&token, &path, &verdict).map(drop)
    }

    fn merge_requested(&self, id: &ItemId, head: &str) -> Result<bool, Trouble> {
        let (_, pull) = self.open(id)?;
        Ok(pull.head_ref_oid == head && (pull.auto_merge_request.is_some() || pull.merge_queue_entry.is_some()))
    }

    /// GitHub merges once everything it requires has passed. If nothing is
    /// left to wait for it refuses to wait, so then it is asked to merge now.
    fn request_merge(&self, id: &ItemId, wanted: &Pull) -> Result<(), Trouble> {
        let (at, pull) = self.open(id)?;
        if pull.number != wanted.number {
            let detail = format!("pull request {} took the place of {}", pull.number, wanted.number);
            return Err(trouble(Ours::Refused, detail));
        }
        let head = &wanted.head;
        let token = self.token(id.repo(), Purpose::Merge)?;
        let mut wanted = json!({ "pull": pull.id, "head": head });
        // A merge queue has a method of its own, and there is no way past it.
        if self.rules(id.repo())?.1.queue {
            return self.http.graphql(&token, MERGE, &wanted).map(drop);
        }
        let method = match at {
            Repository {
                squash_merge_allowed: Some(true),
                ..
            } => "squash",
            Repository {
                merge_commit_allowed: Some(true),
                ..
            } => "merge",
            _ => "rebase",
        };
        wanted["method"] = method.to_uppercase().into();
        if self.http.graphql(&token, MERGE, &wanted).is_ok() {
            return Ok(());
        }
        let path = format!("/repos/{}/pulls/{}/merge", id.repo(), pull.number);
        self.http
            .put(&token, &path, &json!({ "sha": head, "merge_method": method }))
            .map(drop)
    }

    fn call_off(&self, id: &ItemId) -> Result<(), Trouble> {
        let at = self.look(id)?;
        let Some(pull) = self.current(&at).filter(|pull| pull.state == "OPEN") else {
            return Ok(());
        };
        let asked = [
            (pull.auto_merge_request.is_some(), DO_NOT_MERGE),
            (pull.merge_queue_entry.is_some(), LEAVE_QUEUE),
        ];
        for (_, query) in asked.into_iter().filter(|(asked, _)| *asked) {
            let token = self.token(id.repo(), Purpose::Merge)?;
            self.http.graphql(&token, query, &json!({ "pull": pull.id }))?;
        }
        Ok(())
    }

    fn hand_over(&self, id: &ItemId) -> Result<(), Trouble> {
        let Some(label) = &self.labels.held else { return Ok(()) };
        self.label(id, std::slice::from_ref(label))
    }

    /// Only checks that GitHub's rules require count. Others may fail and it merges all the same.
    fn blocked(&self, id: &ItemId, head: &str) -> Result<Option<Blocked>, Trouble> {
        let (_, pull) = self.open(id)?;
        let token = self.token(id.repo(), Purpose::Read)?;
        let answer = self.http.graphql(&token, CHECKS, &json!({ "pull": pull.id }))?;
        let pull = &answer["node"];
        if let Some(asked) = changes_asked(pull, head) {
            return Ok(Some(Blocked::Draft(Draft::ReviewFindings, asked)));
        }
        if pull["mergeable"] == "CONFLICTING" {
            let detail = "The code changed in the meantime, and the draft no longer merges with it.";
            return Ok(Some(Blocked::Draft(Draft::Conflict, detail.into())));
        }
        // What happened to it last. A newer commit makes the rest old news.
        let last = &pull["timelineItems"]["nodes"][0];
        let by = |login: &str| last["actor"]["login"].as_str().map(plain) == Some(plain(login));
        let us = answer["viewer"]["login"].as_str().unwrap_or_default();
        match last["__typename"].as_str() {
            Some("RemovedFromMergeQueueEvent") if by(QUEUE_BOT) => {
                let reason = last["reason"].as_str().unwrap_or("no reason given");
                let detail = format!(
                    "It passed alone, but GitHub's merge queue took it out again after trying it with the newest code: {reason}."
                );
                return Ok(Some(Blocked::Draft(Draft::CheckFailed, detail)));
            }
            Some("AutoMergeDisabledEvent" | "RemovedFromMergeQueueEvent") if !by(us) => {
                return Ok(Some(Blocked::TakenOver));
            }
            _ => {}
        }
        let commit = &pull["commits"]["nodes"][0]["commit"];
        let mut red = failed(commit);
        red.retain(|check| commit["oid"] == head && check["required"] == true);
        if red.is_empty() {
            return Ok((pull["mergeStateStatus"] == "BEHIND").then_some(Blocked::Behind));
        }
        let (owner, name) = id.repo().split_once('/').unwrap_or_default();
        let asked = json!({ "owner": owner, "name": name, "base": pull["baseRefOid"] });
        let base = self.http.graphql(&token, BASE, &asked)?;
        let without = |base: &Value, check: &Value| failed(base).iter().any(|other| other["name"] == check["name"]);
        let (then, now) = (&base["repository"]["then"], &base["repository"]["now"]["target"]);
        let ours = red.iter().find(|check| !without(then, check) && !without(now, check));
        let Some(check) = ours else {
            // The newest code may have mended it since.
            let Some(check) = red.iter().find(|check| without(now, check)) else {
                return Ok(Some(Blocked::Behind));
            };
            return Err(Trouble {
                what: Ours::BrokenBase,
                detail: format!("The check {} fails on GitHub without the change too.", check["name"]),
            });
        };
        let mut detail = format!("The check {} failed on GitHub.", check["name"]);
        // GitHub's own checks keep a log. Others may not, and their name has to do.
        if let Some(run) = check["databaseId"].as_u64() {
            let path = format!("/repos/{}/actions/jobs/{run}/logs", id.repo());
            if let Ok(log) = self.http.text(&token, &path) {
                let _ = write!(detail, " The end of its log:\n\n{}", tail(&log, LOG));
            }
        }
        Ok(Some(Blocked::Draft(Draft::CheckFailed, detail)))
    }

    fn leaks(&self, id: &ItemId) -> Result<bool, Trouble> {
        if id.repo() == id.tracker() {
            return Ok(false);
        }
        let (owner, name) = id.repo().split_once('/').unwrap_or_default();
        let token = self.token(id.repo(), Purpose::Read)?;
        let answer = self
            .http
            .graphql(&token, VISIBLE, &json!({ "owner": owner, "name": name }))?;
        Ok(answer["repository"]["visibility"] != "PUBLIC")
    }

    fn has_comment(&self, id: &ItemId, mark: &str) -> Result<bool, Trouble> {
        if let Some(linear) = self.linear(id)? {
            return linear.has_comment(id, mark);
        }
        let token = self.token(id.tracker(), Purpose::Read)?;
        for page in 1.. {
            let path = format!(
                "/repos/{}/issues/{}/comments?per_page=100&page={page}",
                id.tracker(),
                id.number()
            );
            let answer = self.http.get(&token, &path)?;
            let comments = answer.as_array().map(Vec::as_slice).unwrap_or_default();
            if comments.iter().any(|comment| {
                comment["body"]
                    .as_str()
                    .is_some_and(|body| body.contains(&hidden(mark)))
            }) {
                return Ok(true);
            }
            if comments.len() < 100 {
                break;
            }
        }
        Ok(false)
    }

    fn comment(&self, id: &ItemId, mark: &str, text: &str) -> Result<(), Trouble> {
        if let Some(linear) = self.linear(id)? {
            return linear.comment(id, mark, text);
        }
        let token = self.token(id.tracker(), Purpose::Talk)?;
        let path = format!("/repos/{}/issues/{}/comments", id.tracker(), id.number());
        let body = format!("{text}\n\n{}", hidden(mark));
        self.http.post(&token, &path, &json!({ "body": body })).map(drop)
    }
}

impl Source for &Github {
    fn remote(&self, repo: &str) -> Result<Remote, Trouble> {
        Ok(Remote {
            token: Some(self.token(repo, Purpose::Read)?),
            ..address(repo)
        })
    }
}

/// GitHub writes an app's name with and without this ending.
fn plain(login: &str) -> &str {
    login.trim_end_matches("[bot]")
}

fn address(repo: &str) -> Remote {
    Remote {
        url: format!("https://github.com/{repo}.git"),
        token: None,
    }
}

fn hidden(mark: &str) -> String {
    format!("<!-- shipru {mark} -->")
}

fn shorten(text: &str, most: usize) -> String {
    text.chars().take(most).collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    squash_merge_allowed: Option<bool>,
    merge_commit_allowed: Option<bool>,
    default_branch_ref: Option<Name>,
    issue: Option<IssueNode>,
    issues: Option<Page>,
    offers: Option<Nodes<OfferNode>>,
    #[serde(rename = "ref")]
    branch: Option<Branch>,
    pull_requests: Option<Nodes<PullNode>>,
    viewer: Option<Login>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    nodes: Vec<IssueNode>,
    page_info: PageInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
struct Nodes<T> {
    nodes: Vec<T>,
}

#[derive(Deserialize)]
struct Name {
    name: String,
}

#[derive(Clone, Deserialize)]
struct Login {
    login: String,
}

#[derive(Deserialize)]
struct Branch {
    target: Commit,
}

#[derive(Clone, Deserialize)]
struct Commit {
    oid: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PullNode {
    id: String,
    number: u64,
    state: String,
    head_ref_oid: String,
    closed_at: Option<String>,
    is_cross_repository: bool,
    merge_commit: Option<Commit>,
    merged_by: Option<Login>,
    auto_merge_request: Option<Value>,
    merge_queue_entry: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OfferNode {
    number: u64,
    title: String,
    body: String,
    head_ref_name: String,
    head_ref_oid: String,
    base_ref_name: String,
    labels: Nodes<Name>,
    user_content_edits: Nodes<Edit>,
    timeline_items: Nodes<Happened>,
    commits: Nodes<Written>,
    #[serde(rename = "closingIssuesReferences")]
    closes: Nodes<Closes>,
}

#[derive(Deserialize)]
struct Written {
    commit: Message,
}

#[derive(Deserialize)]
struct Message {
    message: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Closes {
    title: String,
    body: String,
    user_content_edits: Nodes<Edit>,
    timeline_items: Nodes<Happened>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IssueNode {
    number: u64,
    title: String,
    body: String,
    state: String,
    #[serde(rename = "issueDependenciesSummary")]
    dependencies: Dependencies,
    labels: Nodes<Name>,
    user_content_edits: Nodes<Edit>,
    timeline_items: Nodes<Happened>,
}

/// How many open issues this one waits for.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Dependencies {
    blocked_by: u32,
}

#[derive(Deserialize)]
struct Actor {
    login: String,
    #[serde(rename = "__typename")]
    kind: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Edit {
    edited_at: String,
    editor: Option<Actor>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Happened {
    #[serde(rename = "__typename")]
    kind: String,
    #[serde(default)]
    id: String,
    created_at: String,
    label: Option<Name>,
    actor: Option<Actor>,
}

impl Happened {
    fn is(&self, kind: &str) -> bool {
        self.kind == kind
    }
}

impl IssueNode {
    fn label(&self, name: &str) -> Option<&Happened> {
        labelled(name, &self.labels, &self.timeline_items)
    }
}

/// The latest act of putting a label on, if it is still on.
fn labelled<'a>(name: &str, labels: &Nodes<Name>, happened: &'a Nodes<Happened>) -> Option<&'a Happened> {
    let on = |label: &Name| label.name.eq_ignore_ascii_case(name);
    labels.nodes.iter().find(|label| on(label))?;
    let mut events = happened.nodes.iter().rev();
    events.find(|event| event.is("LabeledEvent") && event.label.as_ref().is_some_and(on))
}

/// What people who may change the repository want otherwise in this commit.
fn changes_asked(pull: &Value, head: &str) -> Option<String> {
    let mut asked = String::new();
    let reviews = pull["latestOpinionatedReviews"]["nodes"].as_array();
    let current = |review: &&Value| review["state"] == "CHANGES_REQUESTED" && review["commit"]["oid"] == head;
    for review in reviews.into_iter().flatten().filter(current) {
        let who = review["author"]["login"].as_str().unwrap_or("someone");
        let _ = writeln!(
            asked,
            "{who} asked for changes. {}",
            review["body"].as_str().unwrap_or_default()
        );
        for comment in review["comments"]["nodes"].as_array().into_iter().flatten() {
            let place = comment["path"].as_str().unwrap_or_default();
            let line = comment["line"]
                .as_u64()
                .map(|line| format!(":{line}"))
                .unwrap_or_default();
            let _ = writeln!(
                asked,
                "- `{place}{line}`: {}",
                comment["body"].as_str().unwrap_or_default()
            );
        }
    }
    (!asked.is_empty()).then(|| shorten(&asked, ASKED))
}

/// The checks of a commit that failed.
fn failed(commit: &Value) -> Vec<&Value> {
    let checks = commit["statusCheckRollup"]["contexts"]["nodes"].as_array();
    let failed = |check: &&Value| matches!(check["conclusion"].as_str(), Some("FAILURE" | "ERROR" | "TIMED_OUT"));
    checks.into_iter().flatten().filter(failed).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real questions to the real GitHub, which refuses a word it doesn't know. CI asks them, with a token that can only read.
    #[test]
    #[ignore = "needs GITHUB_TOKEN, GITHUB_REPOSITORY and GITHUB_SHA"]
    fn a_question_that_github_does_not_understand() {
        let variable = |name| std::env::var(name).unwrap();
        let (repo, token) = (variable("GITHUB_REPOSITORY"), variable("GITHUB_TOKEN"));
        let sign_in = SignIn::Token(token.clone());
        let api = "https://api.github.com";
        let github = &Github::new(
            api,
            sign_in,
            std::slice::from_ref(&repo),
            None,
            Labels {
                ready: "ready".into(),
                held: None,
                copied: vec![],
                review: Some("review".into()),
                written_by: BTreeMap::new(),
            },
            vec![],
            "unused".into(),
        );
        github.ready(&repo).unwrap();
        github.offers(&repo).unwrap();

        let missing: ItemId = format!("{repo}#999999").parse().unwrap();
        assert!(!github.issue(&missing).unwrap().open);
        assert!(github.pull(&missing).unwrap().is_none());
        assert!(github.pushed(&missing).unwrap().is_none());
        assert!(!github.has_verdict(&missing, &variable("GITHUB_SHA")).unwrap());
        assert!(
            !github
                .has_comment(&format!("{repo}#1").parse().unwrap(), "none")
                .unwrap()
        );

        let elsewhere = format!("rust-lang/rust#1:{repo}").parse().unwrap();
        assert!(!github.leaks(&elsewhere).unwrap(), "the code is public");

        let (owner, name) = repo.split_once('/').unwrap();
        let base = json!({ "owner": owner, "name": name, "base": variable("GITHUB_SHA") });
        let base = github.http.graphql(&token, BASE, &base).unwrap();
        assert!(base["repository"]["now"]["target"].is_object());

        // These need a pull request. GitHub checks the words first, so a made-up one will do.
        let wanted = json!({ "pull": "PR_none", "head": variable("GITHUB_SHA"), "method": "SQUASH" });
        let pull = json!({ "pull": "PR_none" });
        for (query, variables) in [
            (CHECKS, &pull),
            (DO_NOT_MERGE, &pull),
            (LEAVE_QUEUE, &pull),
            (MERGE, &wanted),
        ] {
            let refusal = github
                .http
                .graphql(&token, query, variables)
                .map_or_else(|error| error.detail, |_| String::new());
            assert!(refusal.is_empty() || refusal.contains("PR_none"), "{refusal}");
        }
    }
}
