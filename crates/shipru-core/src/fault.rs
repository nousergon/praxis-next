use serde::{Deserialize, Serialize};

use crate::spec::section;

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
    /// GitHub understood the request and said no.
    Refused,
    /// The agent ended without finishing, or took too long.
    AgentStopped,
    /// The model's provider wants money first, or the plan is used up. It goes on by itself once that changes.
    Unpaid,
    /// The agent has used what it may spend in a day. The operator set that, so nothing is wrong.
    Spent,
    /// The sandbox could not start.
    Sandbox,
    /// Our own copy of the code could not be read or changed.
    Git,
    /// The project's check fails before anyone changed anything.
    BrokenBase,
    /// A review said "fail" without naming a file, a line and a defect.
    NoVerdict,
    /// Shipru itself was stopped in the middle of a step.
    Interrupted,
}

impl Ours {
    pub fn words(self) -> &'static str {
        match self {
            Self::Unreachable => "it does not answer",
            Self::Credential => "the sign-in is missing or was refused",
            Self::Refused => "GitHub refused a request",
            Self::AgentStopped => "the agent ends without finishing",
            Self::Unpaid => "its account is out of money, or its plan is used up",
            Self::Spent => "it has used its money for the day",
            Self::Sandbox => "the sandbox can't start",
            Self::Git => "its copy of the code can't be used",
            Self::BrokenBase => "the check fails without any change",
            Self::NoVerdict => "the review gave no verdict",
            Self::Interrupted => "Shipru was stopped",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Draft {
    /// The agent finished and changed nothing, and didn't say that nothing has to change.
    Empty,
    /// The project's own check failed.
    CheckFailed,
    /// The reviewer found a defect.
    ReviewFindings,
    /// It holds something that must never be pushed.
    Forbidden,
    /// It no longer merges cleanly.
    Conflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Issue {
    /// It does not say how to tell that it is done.
    NoAcceptance,
    /// Its text changed after someone with write access labelled it.
    ChangedAfterLabel,
    /// Someone without write access labelled it.
    LabelledByStranger,
}

impl Issue {
    pub fn words(self) -> &'static str {
        match self {
            Self::NoAcceptance => "the issue has no \"Acceptance\" section that says how to tell it is done",
            Self::ChangedAfterLabel => "its words were changed after it was labelled",
            Self::LabelledByStranger => "whoever labelled it may not change this repository",
        }
    }

    /// What an issue's text has to have before an agent is paid to work on it.
    pub fn missing_from(body: &str) -> Option<Self> {
        let filled = section(body, |title| title.contains("acceptance"))
            .is_some_and(|mut lines| lines.any(|line| !line.is_empty()));
        (!filled).then_some(Self::NoAcceptance)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_issue_that_never_says_when_it_is_done() {
        let missing = Some(Issue::NoAcceptance);
        assert_eq!(Issue::missing_from("Please fix it"), missing);
        assert_eq!(Issue::missing_from("## Acceptance\n\n## Notes\nlater"), missing);
        assert_eq!(
            Issue::missing_from("## Why\nx\n### Acceptance criteria\r\n\r\n- it works"),
            None
        );
    }
}
