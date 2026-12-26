use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};

use crate::{Action, Draft, Event, Fault, MergedBy, Ours, Unreviewed};

/// What the tracker of an issue in Linear starts with. The key of its team follows. No GitHub account has a dot in its name.
pub const LINEAR: &str = "linear.app/";

/// One issue, written `owner/name#12`. If it asks for a change in another
/// repository than its own, that one follows: `owner/name#12:owner/other`. `ENG-12` in
/// Linear is `linear.app/eng#12:owner/name`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ItemId {
    tracker: String,
    number: u64,
    repo: String,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("{0:?} is not an issue. Write it as owner/name#12")]
pub struct NotAnItemId(String);

impl ItemId {
    /// The repository that changes.
    pub fn repo(&self) -> &str {
        &self.repo
    }

    /// The repository that holds the issue.
    pub fn tracker(&self) -> &str {
        &self.tracker
    }

    pub fn number(&self) -> u64 {
        self.number
    }

    /// The issue in the words of its tracker, which makes them a link: `owner/name#12`, or `ENG-12` in Linear.
    pub fn issue(&self) -> String {
        match self.tracker.strip_prefix(LINEAR) {
            Some(team) => format!("{}-{}", team.to_uppercase(), self.number),
            None => format!("{}#{}", self.tracker, self.number),
        }
    }

    /// A short name for branches and folders, never the same for two issues that change one repository.
    pub fn key(&self) -> String {
        if self.tracker == self.repo {
            return self.number.to_string();
        }
        format!("{}/{}", self.tracker, self.number)
    }
}

impl FromStr for ItemId {
    type Err = NotAnItemId;

    fn from_str(text: &str) -> Result<Self, NotAnItemId> {
        let bad = || NotAnItemId(text.to_owned());
        let (tracker, rest) = text.split_once('#').ok_or_else(bad)?;
        let (number, repo) = rest.split_once(':').unwrap_or((rest, tracker));
        let canonical =
            number.starts_with(|c: char| matches!(c, '1'..='9')) && number.chars().all(|c| c.is_ascii_digit());
        if !is_repo(tracker) || !is_repo(repo) || !canonical {
            return Err(bad());
        }
        // GitHub ignores case in names, so two spellings must not become two items.
        Ok(Self {
            tracker: tracker.to_ascii_lowercase(),
            number: number.parse().map_err(|_| bad())?,
            repo: repo.to_ascii_lowercase(),
        })
    }
}

/// Whether a text is `owner/name`. The parts become folders, so `..` is no name.
fn is_repo(text: &str) -> bool {
    let plain = |part: &str| {
        part.chars().any(|c| c != '.')
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    text.split_once('/')
        .is_some_and(|(owner, name)| plain(owner) && plain(name))
}

impl fmt::Display for ItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.tracker, self.number)?;
        if self.repo == self.tracker {
            return Ok(());
        }
        write!(f, ":{}", self.repo)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Ready,
    Drafting,
    Checking,
    Reviewing,
    Landing,
    Landed,
    /// The code already did what the issue asks.
    AlreadyDone,
    /// Somebody else's pull request has its review.
    Reviewed,
    Stopped,
    Withdrawn,
}

impl Stage {
    pub const ALL: [Self; 10] = [
        Self::Ready,
        Self::Drafting,
        Self::Checking,
        Self::Reviewing,
        Self::Landing,
        Self::Landed,
        Self::AlreadyDone,
        Self::Reviewed,
        Self::Stopped,
        Self::Withdrawn,
    ];

    /// Shipru still has something to do.
    pub fn unfinished(self) -> bool {
        matches!(
            self,
            Self::Ready | Self::Drafting | Self::Checking | Self::Reviewing | Self::Landing
        )
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Drafting => "drafting",
            Self::Checking => "checking",
            Self::Reviewing => "reviewing",
            Self::Landing => "landing",
            Self::Landed => "landed",
            Self::AlreadyDone => "already_done",
            Self::Reviewed => "reviewed",
            Self::Stopped => "stopped",
            Self::Withdrawn => "withdrawn",
        }
    }
}

/// Where an item is, computed only from its events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub stage: Stage,
    /// The act of labelling that this round of work answers.
    pub label: String,
    /// Set for a pull request that somebody else offered for review: whose models wrote it.
    pub offered: Option<Vec<String>>,
    /// Drafts that failed since the issue was last labelled.
    pub failed_drafts: u32,
    /// It once no longer merged with the newest code. The first time is bad luck and costs no attempt.
    pub conflicted: bool,
    /// The agent that wrote the draft, or is writing it.
    pub writer: Option<String>,
    /// The commit under check, review or landing. A failed draft has none.
    pub head: Option<String>,
    /// The writer says that `head` already does what the issue asks, so there is nothing to merge.
    pub no_change: bool,
    /// Why the last draft failed. The next writer gets it.
    pub findings: Option<String>,
    /// Reviewers that gave no usable verdict on `head`.
    pub no_verdict: Vec<String>,
    /// Who reviewed `head`, or why nobody did. It passed, unless an offered one has `findings`.
    pub review: Option<Review>,
    /// Shipru asked GitHub to merge `head`.
    pub asked: bool,
    /// The pull request for which the operator's own program has the verdict on `head`.
    pub told: Option<u64>,
    /// How often the newest code was merged in after a review.
    pub caught_up: u32,
    /// Something Shipru meant to do on GitHub and hasn't confirmed.
    pub pending: Option<Action>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Review {
    /// This agent.
    By(String),
    Skipped(Unreviewed),
}

/// An event that can't follow what happened before. It is a bug in Shipru, never in the item.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("{event} can't happen to an item that is {}", .stage.map_or("not in the ledger", Stage::name))]
pub struct Illegal {
    pub stage: Option<Stage>,
    pub event: String,
}

impl Item {
    /// What an item becomes. `None` is an issue the ledger has never seen.
    pub fn after(before: Option<&Self>, event: &Event) -> Result<Self, Illegal> {
        let illegal = || Illegal {
            stage: before.map(|item| item.stage),
            event: format!("{event:?}"),
        };
        let new = |stage, label: &String| Self {
            stage,
            label: label.clone(),
            offered: None,
            failed_drafts: 0,
            conflicted: false,
            writer: None,
            head: None,
            no_change: false,
            findings: None,
            no_verdict: vec![],
            review: None,
            asked: false,
            told: None,
            caught_up: 0,
            pending: None,
        };
        if let Event::Offered {
            label, head, families, ..
        } = event
        {
            return match before {
                Some(item) if item.offered.is_none() => Err(illegal()),
                _ => Ok(Self {
                    offered: Some(families.clone()),
                    head: Some(head.clone()),
                    pending: before.and_then(|item| item.pending),
                    ..new(Stage::Reviewing, label)
                }),
            };
        }
        let Some(item) = before else {
            return match event {
                Event::Admitted { label, .. } => Ok(new(Stage::Ready, label)),
                _ => Err(illegal()),
            };
        };
        let to = |stage| Self { stage, ..item.clone() };
        let same_head = |head: &String| item.head.as_ref() == Some(head);

        match (item.stage, event) {
            (Stage::Ready | Stage::Drafting, Event::Started { writer }) => Ok(Self {
                writer: Some(writer.clone()),
                ..to(Stage::Drafting)
            }),
            (Stage::Drafting, Event::Committed { head, files, .. }) => Ok(Self {
                head: Some(head.clone()),
                no_change: *files == 0,
                no_verdict: vec![],
                review: None,
                asked: false,
                told: None,
                ..to(Stage::Checking)
            }),
            (Stage::Checking | Stage::Landing, Event::CaughtUp { head }) => Ok(Self {
                head: Some(head.clone()),
                no_verdict: vec![],
                review: None,
                asked: false,
                told: None,
                caught_up: item.caught_up + 1,
                ..to(Stage::Checking)
            }),
            (Stage::Checking, Event::CheckPassed { head }) if same_head(head) => Ok(to(Stage::Reviewing)),
            (Stage::Reviewing, Event::Approved { head, by }) if same_head(head) => Ok(Self {
                review: Some(Review::By(by.clone())),
                ..to(Stage::Landing)
            }),
            (Stage::Reviewing, Event::ReviewSkipped { head, why }) if same_head(head) => Ok(Self {
                review: Some(Review::Skipped(*why)),
                ..to(Stage::Landing)
            }),
            (Stage::Landing, Event::AlreadyDone { head }) if same_head(head) && item.no_change => Ok(Self {
                pending: None,
                ..to(Stage::AlreadyDone)
            }),
            (
                Stage::Landing,
                Event::Merged {
                    head,
                    by: MergedBy::Shipru,
                    ..
                },
            ) if same_head(head) => Ok(Self {
                pending: None,
                ..to(Stage::Landed)
            }),
            // A person may merge any commit at any time. It has landed all the same.
            (
                _,
                Event::Merged {
                    head,
                    by: MergedBy::Person,
                    ..
                },
            ) => Ok(Self {
                head: Some(head.clone()),
                pending: None,
                ..to(Stage::Landed)
            }),

            // Its author mends it. All that is left to do here is to say what was found.
            (
                Stage::Reviewing,
                Event::Failed {
                    fault: Fault::Draft(_),
                    detail,
                    agent,
                },
            ) if item.offered.is_some() => Ok(Self {
                findings: Some(detail.clone()),
                review: agent.clone().map(Review::By),
                ..to(Stage::Landing)
            }),
            (Stage::Landing, Event::Told { head, pull }) if same_head(head) => Ok(Self {
                told: Some(*pull),
                ..item.clone()
            }),
            (Stage::Landing, Event::Answered { head }) if same_head(head) && item.offered.is_some() => {
                Ok(to(Stage::Reviewed))
            }
            (stage, Event::Failed { fault, detail, agent }) if stage.unfinished() => Ok(match fault {
                Fault::Ours(Ours::NoVerdict) => {
                    let mut no_verdict = item.no_verdict.clone();
                    no_verdict.extend(agent.clone());
                    Self {
                        no_verdict,
                        ..item.clone()
                    }
                }
                Fault::Ours(_) => item.clone(),
                Fault::Draft(_) if stage == Stage::Ready => return Err(illegal()),
                Fault::Draft(what) => Self {
                    failed_drafts: item.failed_drafts + u32::from(*what != Draft::Conflict || item.conflicted),
                    conflicted: item.conflicted || *what == Draft::Conflict,
                    writer: None,
                    head: None,
                    findings: Some(detail.clone()),
                    ..to(Stage::Ready)
                },
                Fault::Issue(_) => to(Stage::Stopped),
            }),
            (stage, Event::Stopped { .. }) if stage.unfinished() => Ok(to(Stage::Stopped)),
            (stage, Event::Withdrawn { .. }) if stage.unfinished() || stage == Stage::Stopped => {
                Ok(to(Stage::Withdrawn))
            }
            (stage, Event::Relabelled { label, .. })
                if !stage.unfinished()
                    && item.offered.is_none()
                    && (*label != item.label || stage == Stage::Withdrawn) =>
            {
                Ok(Self {
                    pending: item.pending,
                    ..new(Stage::Ready, label)
                })
            }

            (_, Event::Intended { action }) if item.pending.is_none() => Ok(Self {
                pending: Some(*action),
                ..item.clone()
            }),
            (_, Event::Settled { action, done }) if item.pending == Some(*action) => Ok(Self {
                pending: None,
                asked: item.asked || (*done && *action == Action::Merge),
                ..item.clone()
            }),
            (Stage::Landed, Event::Aged { .. }) => Ok(item.clone()),
            // Work is recorded even if the item moved on, because it was still paid for.
            (_, Event::Worked(_)) => Ok(item.clone()),

            _ => Err(illegal()),
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::{Cancelled, Issue, StopReason};

    fn after(events: &[Event]) -> Result<Item, Illegal> {
        let mut item = None;
        for event in events {
            item = Some(Item::after(item.as_ref(), event)?);
        }
        Ok(item.unwrap())
    }

    fn admitted() -> Event {
        Event::Admitted {
            label: "1".into(),
            labels: vec!["ready".into()],
        }
    }

    fn committed(head: &str) -> Event {
        Event::Committed {
            head: head.into(),
            files: 1,
            added: 1,
            removed: 0,
        }
    }

    fn started() -> Event {
        Event::Started { writer: "one".into() }
    }

    fn failed(fault: Fault) -> Event {
        Event::Failed {
            fault,
            detail: "line 3 is wrong".into(),
            agent: Some("two".into()),
        }
    }

    fn until_reviewing() -> Vec<Event> {
        vec![
            admitted(),
            started(),
            committed("a"),
            Event::CheckPassed { head: "a".into() },
        ]
    }

    fn with(mut events: Vec<Event>, more: impl IntoIterator<Item = Event>) -> Vec<Event> {
        events.extend(more);
        events
    }

    #[test]
    fn a_commit_nobody_reviewed_lands() {
        let approved_another = with(
            until_reviewing(),
            [Event::Approved {
                head: "b".into(),
                by: "two".into(),
            }],
        );
        assert!(after(&approved_another).is_err());

        let merged_another = with(
            until_reviewing(),
            [
                Event::Approved {
                    head: "a".into(),
                    by: "two".into(),
                },
                Event::Merged {
                    head: "b".into(),
                    commit: "m".into(),
                    by: MergedBy::Shipru,
                },
            ],
        );
        assert!(after(&merged_another).is_err());
    }

    #[test]
    fn a_retry_keeps_the_verdict_of_the_draft_before_it() {
        let retried = with(
            until_reviewing(),
            [
                failed(Fault::Draft(Draft::ReviewFindings)),
                started(),
                committed("b"),
                Event::CheckPassed { head: "a".into() },
            ],
        );
        assert!(after(&retried).is_err());
    }

    #[test]
    fn our_own_fault_is_blamed_on_the_item() {
        let item = after(&with(until_reviewing(), [failed(Fault::Ours(Ours::Credential))])).unwrap();
        assert_eq!(
            (item.stage, item.failed_drafts, item.head.as_deref()),
            (Stage::Reviewing, 0, Some("a"))
        );
    }

    #[test]
    fn the_next_writer_is_not_told_what_was_wrong() {
        let rejected = with(until_reviewing(), [failed(Fault::Draft(Draft::ReviewFindings))]);
        // Our own fault in between must not make it forget.
        let again = with(rejected.clone(), [started(), failed(Fault::Ours(Ours::AgentStopped))]);
        assert_eq!(after(&again).unwrap().findings.as_deref(), Some("line 3 is wrong"));
        let item = after(&rejected).unwrap();
        assert_eq!(item.findings.as_deref(), Some("line 3 is wrong"));
        assert_eq!((item.stage, item.writer, item.head), (Stage::Ready, None, None));
    }

    #[test]
    fn a_reviewer_that_names_no_defect_counts_against_the_draft() {
        let item = after(&with(until_reviewing(), [failed(Fault::Ours(Ours::NoVerdict))])).unwrap();
        assert_eq!(
            (item.stage, item.failed_drafts, item.no_verdict),
            (Stage::Reviewing, 0, vec!["two".to_owned()])
        );
    }

    #[test]
    fn labelling_a_finished_issue_again_does_nothing() {
        for finish in [
            Event::Stopped {
                why: StopReason::OutOfAttempts,
            },
            Event::Withdrawn { why: Cancelled::Closed },
            Event::Merged {
                head: "a".into(),
                commit: "m".into(),
                by: MergedBy::Person,
            },
        ] {
            let draft_failed = failed(Fault::Draft(Draft::CheckFailed));
            let again = Event::Relabelled {
                label: "2".into(),
                labels: vec![],
            };
            let item = after(&[admitted(), started(), draft_failed, finish, again]).unwrap();
            assert_eq!((item.stage, item.failed_drafts), (Stage::Ready, 0));
        }
    }

    #[test]
    fn a_crash_forgets_what_shipru_was_about_to_do() {
        let pushing = with(
            until_reviewing(),
            [Event::Intended {
                action: Action::OpenPullRequest,
            }],
        );
        assert_eq!(after(&pushing).unwrap().pending, Some(Action::OpenPullRequest));
        assert!(after(&with(pushing.clone(), [Event::Intended { action: Action::Push }])).is_err());
        let settled = Event::Settled {
            action: Action::OpenPullRequest,
            done: false,
        };
        assert_eq!(after(&with(pushing, [settled])).unwrap().pending, None);
    }

    #[test]
    fn one_issue_becomes_two_items() {
        let id = |text: &str| text.parse::<ItemId>();
        assert_eq!(id("Acme/App#7").unwrap(), id("acme/app#7").unwrap());
        for bad in [
            "acme/app",
            "app#7",
            "acme/app#07",
            "acme/app#0",
            "acme/app#+7",
            "acme/a/b#7",
            "acme/#7",
            "a b/c#7",
        ] {
            assert!(id(bad).is_err(), "{bad}");
        }
    }

    fn any_event() -> impl Strategy<Value = Event> {
        let head = || prop_oneof![Just("a".to_owned()), Just("b".to_owned())];
        let fault = prop_oneof![
            Just(Fault::Ours(Ours::Unreachable)),
            Just(Fault::Draft(Draft::CheckFailed)),
            Just(Fault::Issue(Issue::NoAcceptance)),
        ];
        let action = || prop_oneof![Just(Action::Push), Just(Action::Merge)];
        prop_oneof![
            1 => Just(admitted()),
            1 => Just(Event::Relabelled { label: "2".into(), labels: vec![] }),
            3 => Just(started()),
            3 => head().prop_map(|h| committed(&h)),
            2 => head().prop_map(|head| Event::CaughtUp { head }),
            3 => head().prop_map(|head| Event::CheckPassed { head }),
            3 => head().prop_map(|head| Event::Approved { head, by: "two".into() }),
            1 => head().prop_map(|head| Event::ReviewSkipped { head, why: Unreviewed::Label }),
            2 => head().prop_map(|head| Event::Merged { head, commit: "m".into(), by: MergedBy::Shipru }),
            1 => fault.prop_map(failed),
            1 => Just(Event::Stopped { why: StopReason::NoAgent }),
            1 => Just(Event::Withdrawn { why: Cancelled::Closed }),
            1 => action().prop_map(|action| Event::Intended { action }),
            1 => action().prop_map(|action| Event::Settled { action, done: true }),
        ]
    }

    proptest! {
        /// Whatever order events arrive in, Shipru lands only a commit that was
        /// checked, and reviewed or excused, after it was written.
        #[test]
        fn some_order_of_events_lands_an_unchecked_commit(events in prop::collection::vec(any_event(), 1..60)) {
            let (mut item, mut written, mut checked, mut passed) = (None, None, false, false);
            for event in &events {
                let Ok(next) = Item::after(item.as_ref(), event) else { continue };
                match event {
                    Event::Committed { head, .. } | Event::CaughtUp { head } => (written, checked, passed) = (Some(head.clone()), false, false),
                    Event::CheckPassed { .. } => checked = true,
                    Event::Approved { .. } | Event::ReviewSkipped { .. } => passed = true,
                    Event::Failed { fault: Fault::Draft(_), .. } | Event::Relabelled { .. } => written = None,
                    Event::Merged { head, .. } => prop_assert!(checked && passed && written.as_ref() == Some(head)),
                    _ => {}
                }
                item = Some(next);
            }
        }
    }

    #[test]
    fn two_issues_that_share_a_branch() {
        let id = |text: &str| text.parse::<ItemId>().unwrap();
        let (own, other) = (id("o/r#7"), id("o/tracker#7:O/R"));
        assert_eq!((own.repo(), other.repo()), ("o/r", "o/r"));
        assert_ne!(own.key(), other.key());
        assert_eq!(other.to_string().parse(), Ok(other));
        assert_eq!(id("o/r#7:o/r"), own);
        assert!("o/r#7:../x".parse::<ItemId>().is_err());
    }
}
