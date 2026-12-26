//! Issues from Linear, told in GitHub's words. Everything else about an item stays on GitHub.

use std::collections::BTreeMap;

use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use shipru_core::{ItemId, LINEAR, Ours};

use super::{
    Actor, Dependencies, Edit, Happened, IssueNode, LINEAR_USER, Name, Nodes, PageInfo,
    http::{Http, trouble},
};
use crate::engine::Trouble;

/// Linear's address for programs.
pub const API: &str = "https://api.linear.app";

/// Linear counts every field of every entry that is asked for, and refuses a question over 10,000 points.
const ISSUES: &str = "
query($filter: IssueFilter!, $after: String) {
  issues(filter: $filter, first: 15, after: $after) {
    nodes {
      id number title description createdAt
      state { type }
      creator { email }
      labels(first: 50) { nodes { name } }
      inverseRelations(first: 50) { nodes { type issue { state { type } } } }
      history(first: 50) { ...entries }
    }
    pageInfo { hasNextPage endCursor }
  }
}";

const HISTORY: &str = "
query($id: String!, $after: String) { issue(id: $id) { history(first: 250, after: $after) { ...entries } } }";

const ENTRIES: &str = "
fragment entries on IssueHistoryConnection {
  nodes {
    id createdAt updatedAt fromTitle updatedDescription
    actor { email } descriptionUpdatedBy { email } addedLabels { name }
  }
  pageInfo { hasNextPage endCursor }
}";

const TEAMS: &str = "
query($filter: TeamFilter!) { teams(filter: $filter, first: 250) { nodes { key } } }";

const COMMENTS: &str = "
query($filter: CommentFilter!) { comments(filter: $filter, first: 1) { nodes { id } } }";

const COMMENT: &str = "
mutation($comment: CommentCreateInput!) { commentCreate(input: $comment) { success } }";

/// The states of an issue that nobody works on any more.
const OVER: [&str; 3] = ["completed", "canceled", "duplicate"];

pub struct Linear {
    http: Http,
    key: String,
    /// Each team that Shipru takes issues from, as the tracker of an item, and the repository they are about.
    teams: BTreeMap<String, String>,
}

impl Linear {
    /// `api` is `https://api.linear.app`, except in a test. `teams` has the key of each team, such as `ENG`, and a repository.
    pub fn new(api: &str, key: String, teams: &BTreeMap<String, String>) -> Self {
        let teams = teams
            .iter()
            .map(|(team, repo)| (format!("{LINEAR}{team}").to_lowercase(), repo.to_lowercase()));
        Self {
            http: Http::new("Linear", api),
            key,
            teams: teams.collect(),
        }
    }

    pub(super) fn trackers(&self) -> impl Iterator<Item = &String> {
        self.teams.keys()
    }

    /// The repository that the issues of this tracker are about, if it is one of Linear's.
    pub(super) fn repo(&self, tracker: &str) -> Option<&str> {
        self.teams.get(tracker).map(String::as_str)
    }

    /// The open issues of a team with the ready label.
    pub(super) fn ready(&self, tracker: &str, label: &str) -> Result<Vec<IssueNode>, Trouble> {
        self.issues(&json!({
            "team": { "key": { "eq": team(tracker) } },
            "labels": { "some": { "name": { "eqIgnoreCase": label } } },
            "state": { "type": { "nin": OVER } },
        }))
    }

    pub(super) fn issue(&self, id: &ItemId) -> Result<Option<IssueNode>, Trouble> {
        let filter = json!({ "team": { "key": { "eq": team(id.tracker()) } }, "number": { "eq": id.number() } });
        Ok(self.issues(&filter)?.pop())
    }

    fn issues(&self, filter: &Value) -> Result<Vec<IssueNode>, Trouble> {
        let mut issues = vec![];
        let mut after = None;
        loop {
            let variables = json!({ "filter": filter, "after": after });
            let page: Page = understood(self.ask(&format!("{ISSUES}{ENTRIES}"), &variables)?["issues"].take())?;
            for mut node in page.nodes {
                self.read_on(&mut node)?;
                issues.push(node.into());
            }
            after = page.page_info.end_cursor;
            if !page.page_info.has_next_page {
                return Ok(issues);
            }
        }
    }

    /// Reads the rest of a long history. Who put the label on may be far back.
    fn read_on(&self, node: &mut Node) -> Result<(), Trouble> {
        while node.history.page_info.has_next_page {
            let variables = json!({ "id": node.id, "after": node.history.page_info.end_cursor });
            let answer = self.ask(&format!("{HISTORY}{ENTRIES}"), &variables)?["issue"]["history"].take();
            let History { nodes, page_info } = understood(answer)?;
            node.history.nodes.extend(nodes);
            node.history.page_info = page_info;
        }
        Ok(())
    }

    /// The teams in the settings that Linear doesn't show us.
    pub(super) fn unknown_teams(&self) -> Result<Vec<String>, Trouble> {
        let teams: Vec<_> = self.trackers().map(|tracker| team(tracker)).collect();
        let known = self.ask(TEAMS, &json!({ "filter": { "key": { "in": teams } } }))?;
        let known = known["teams"]["nodes"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let unknown = teams
            .into_iter()
            .filter(|team| !known.iter().any(|node| node["key"] == **team));
        Ok(unknown
            .map(|team| format!("there is no team {team}, or the key may not see it"))
            .collect())
    }

    pub(super) fn has_comment(&self, id: &ItemId, mark: &str) -> Result<bool, Trouble> {
        let answer = self.ask(COMMENTS, &json!({ "filter": { "id": { "eq": name(id, mark) } } }))?;
        Ok(answer["comments"]["nodes"]
            .as_array()
            .is_some_and(|found| !found.is_empty()))
    }

    pub(super) fn comment(&self, id: &ItemId, mark: &str, text: &str) -> Result<(), Trouble> {
        let comment = json!({ "id": name(id, mark), "issueId": id.issue(), "body": text });
        self.ask(COMMENT, &json!({ "comment": comment })).map(drop)
    }

    fn ask(&self, query: &str, variables: &Value) -> Result<Value, Trouble> {
        self.http.graphql(&self.key, query, variables)
    }
}

fn understood<T: DeserializeOwned>(answer: Value) -> Result<T, Trouble> {
    serde_json::from_value(answer)
        .map_err(|error| trouble(Ours::Unreachable, format!("Linear's answer makes no sense: {error}")))
}

/// `ENG` for `linear.app/eng`.
fn team(tracker: &str) -> String {
    tracker.trim_start_matches(LINEAR).to_uppercase()
}

/// Linear's editor drops what is hidden in a text, but a comment may bring its own id. The same mark always gives the same.
fn name(id: &ItemId, mark: &str) -> String {
    let hash: [u8; 32] = Sha256::digest(format!("{id} {mark}")).into();
    let (half, _) = hash.split_at(16);
    uuid::Builder::from_random_bytes(half.try_into().unwrap_or_default())
        .into_uuid()
        .to_string()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    nodes: Vec<Node>,
    page_info: PageInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    id: String,
    number: u64,
    title: String,
    description: Option<String>,
    created_at: String,
    state: State,
    creator: Option<User>,
    labels: Nodes<Name>,
    inverse_relations: Nodes<Relation>,
    history: History,
}

#[derive(Deserialize)]
struct State {
    #[serde(rename = "type")]
    kind: String,
}

impl State {
    fn is_over(&self) -> bool {
        OVER.contains(&self.kind.as_str())
    }
}

#[derive(Deserialize)]
struct User {
    email: String,
}

/// Another issue that says something about this one.
#[derive(Deserialize)]
struct Relation {
    #[serde(rename = "type")]
    kind: String,
    issue: Other,
}

#[derive(Deserialize)]
struct Other {
    state: State,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct History {
    nodes: Vec<Entry>,
    page_info: PageInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    id: String,
    created_at: String,
    updated_at: String,
    from_title: Option<String>,
    updated_description: Option<bool>,
    actor: Option<User>,
    description_updated_by: Option<Vec<User>>,
    added_labels: Option<Vec<Name>>,
}

fn actor(user: Option<User>) -> Option<Actor> {
    user.map(|user| Actor {
        login: user.email,
        kind: LINEAR_USER.into(),
    })
}

impl From<Node> for IssueNode {
    fn from(node: Node) -> Self {
        let labelled = |id, created_at, label, by| Happened {
            kind: "LabeledEvent".into(),
            id,
            created_at,
            label: Some(label),
            actor: by,
        };
        let mut happened = vec![];
        // An issue may be made with its labels, and then no entry of its history tells of them.
        for Name { name } in &node.labels.nodes {
            let by = node.creator.as_ref().map(|by| User {
                email: by.email.clone(),
            });
            let label = Name { name: name.clone() };
            happened.push(labelled(node.id.clone(), node.created_at.clone(), label, actor(by)));
        }
        let mut edits = vec![];
        let mut history = node.history.nodes;
        history.sort_by(|one, other| one.created_at.cmp(&other.created_at));
        for entry in history {
            let email = entry.actor.map(|user| user.email);
            let by = || actor(email.clone().map(|email| User { email }));
            if entry.updated_description == Some(true) {
                // One entry holds what several people changed over a while.
                let wrote = entry.description_updated_by.unwrap_or_default();
                let mut wrote: Vec<_> = wrote.into_iter().map(|user| actor(Some(user))).collect();
                if wrote.is_empty() {
                    wrote.push(by());
                }
                edits.extend(wrote.into_iter().map(|editor| Edit {
                    edited_at: entry.updated_at.clone(),
                    editor,
                }));
            }
            if entry.from_title.is_some() {
                happened.push(Happened {
                    kind: "RenamedTitleEvent".into(),
                    id: String::new(),
                    created_at: entry.updated_at.clone(),
                    label: None,
                    actor: by(),
                });
            }
            for label in entry.added_labels.unwrap_or_default() {
                happened.push(labelled(entry.id.clone(), entry.created_at.clone(), label, by()));
            }
        }
        let blocks = |other: &&Relation| other.kind == "blocks" && !other.issue.state.is_over();
        let blocked_by = node.inverse_relations.nodes.iter().filter(blocks).count();
        Self {
            number: node.number,
            title: node.title,
            body: node.description.unwrap_or_default(),
            state: if node.state.is_over() { "CLOSED" } else { "OPEN" }.into(),
            dependencies: Dependencies {
                blocked_by: u32::try_from(blocked_by).unwrap_or(u32::MAX),
            },
            labels: node.labels,
            user_content_edits: Nodes { nodes: edits },
            timeline_items: Nodes { nodes: happened },
        }
    }
}
