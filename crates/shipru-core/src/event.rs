use serde::{Deserialize, Serialize};

use crate::{Fault, Issue};

/// Something that happened to an item. The ledger is a list of these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    /// A labelled issue was accepted. `label` is the act of labelling, so doing it again is seen.
    Admitted { label: String, labels: Vec<String> },
    /// The label was put on again, whatever happened before.
    Relabelled { label: String, labels: Vec<String> },
    /// Somebody asks for a review of a pull request that Shipru didn't open. It comes again if its commit changes first.
    Offered {
        label: String,
        labels: Vec<String>,
        head: String,
        /// Whose models wrote it, as far as its own words tell. Empty if a person did.
        families: Vec<String>,
    },
    /// A writer took the item, or took over from one that could not finish.
    Started { writer: String },
    /// The writer's change was committed. With no files in it, the writer says that this commit needs no change.
    Committed {
        head: String,
        files: u32,
        added: u32,
        removed: u32,
    },
    /// The project's check passed on this commit.
    CheckPassed { head: String },
    /// A reviewer passed this commit.
    Approved { head: String, by: String },
    /// The user's settings ask for no review of this commit.
    ReviewSkipped { head: String, why: Unreviewed },
    /// The newest code was merged into a reviewed change, because GitHub takes only changes that have it.
    /// It is a new commit, so it is checked and reviewed again.
    CaughtUp { head: String },
    /// GitHub merged the pull request.
    Merged { head: String, commit: String, by: MergedBy },
    /// The code at this commit already did what the issue asks, and that was reviewed. Nothing was merged.
    AlreadyDone { head: String },
    /// The pull request that somebody offered has its answer.
    Answered { head: String },
    /// The operator's own program has the verdict on this commit, for this pull request.
    Told { head: String, pull: u64 },
    /// Two weeks after it landed: how many of the lines it added were still there, unchanged.
    Aged { kept: u32, added: u32 },
    /// A step failed.
    Failed {
        fault: Fault,
        /// What went wrong, in words the next writer or the issue's author can act on.
        detail: String,
        /// The agent whose session failed, if it was one.
        agent: Option<String>,
    },
    /// Shipru gave up on the item until a person acts.
    Stopped { why: StopReason },
    /// The issue was closed or lost its label.
    Withdrawn { why: Cancelled },
    /// Shipru is about to change something on GitHub.
    Intended { action: Action },
    /// What became of that: done, or found not to have happened.
    Settled { action: Action, done: bool },
    /// What one agent session used, whether or not it succeeded.
    Worked(Work),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Push,
    OpenPullRequest,
    Comment,
    WriteVerdict,
    Merge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergedBy {
    Shipru,
    Person,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unreviewed {
    /// Review is turned off.
    Off,
    /// The issue has a label that needs no review.
    Label,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// The drafts used every attempt.
    OutOfAttempts,
    /// No configured agent may take it.
    NoAgent,
    /// Every reviewer was asked and none gave a verdict.
    NoVerdict,
    /// Someone else pushed to its pull request, or closed it.
    TakenOver,
    /// The code moved on before every review ended.
    Outpaced,
    /// The issue itself has to change.
    Issue(Issue),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cancelled {
    Closed,
    Unlabelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Writer,
    Reviewer,
}

/// Who did the work, exactly enough to compare models later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agent {
    /// The name in the user's config.
    pub name: String,
    /// The agent program and its version.
    pub program: String,
    pub model: String,
    /// Whoever trained the base model.
    pub family: String,
}

/// One agent session. `None` means the agent did not say, which is never zero.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Work {
    pub role: Role,
    pub agent: Agent,
    /// A hash of the instructions it was given.
    pub instructions: String,
    pub took: Seconds,
    pub tokens: Option<Tokens>,
    /// In millionths of a US dollar.
    pub cost: Option<u64>,
    /// Defects a reviewer named. `None` for a writer.
    pub findings: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seconds(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    /// The part of `input` that was read from a cache.
    pub cached: u64,
}
