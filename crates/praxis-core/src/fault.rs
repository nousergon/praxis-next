use serde::{Deserialize, Serialize};

/// Whose fault a failure is, which decides what happens next. There is no
/// "unknown": code that can't say whose fault it is doesn't compile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "whose", content = "what", rename_all = "snake_case")]
pub enum Fault {
    /// Wait and try the same stage again. The item loses nothing.
    Ours(Ours),
    /// Back to the start with the findings. Counts as an attempt.
    Draft(Draft),
    /// Stop, and say what to change in the issue.
    Issue(Issue),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ours {
    /// The network, a model or GitHub did not answer.
    Unreachable,
    /// A sign-in or token was missing or refused.
    Credential,
    /// The agent ended without finishing, or took too long.
    AgentStopped,
    /// The sandbox could not start.
    Sandbox,
    /// Our own copy of the code could not be read or changed.
    Git,
    /// The project's check fails before anyone changed anything.
    BrokenBase,
    /// A review said "fail" without naming a file, a line and a defect.
    NoVerdict,
    /// Praxis itself was stopped in the middle of a step.
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Draft {
    /// The agent finished and changed nothing.
    Empty,
    /// It changed files the issue does not allow.
    OutsideScope,
    /// The project's own check failed.
    CheckFailed,
    /// The reviewer found a defect.
    ReviewFindings,
    /// It no longer merges cleanly.
    Conflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Issue {
    /// It does not say how to tell that it is done.
    NoAcceptance,
    /// It asks for changes in another repository.
    OtherRepository,
    /// It names a file to change that does not exist.
    MissingFile,
    /// Its text changed after someone with write access labelled it.
    ChangedAfterLabel,
    /// Someone without write access labelled it.
    LabelledByStranger,
}
