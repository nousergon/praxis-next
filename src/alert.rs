//! Tells a person when something needs one, through a web address of their choice.

use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use serde_json::json;
use shipru_core::{Ours, StopReason};
use tracing::warn;

use crate::github::web;

/// The same trouble is not told again before this.
const QUIET: Duration = Duration::from_secs(6 * 60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// Within this time, trouble that often passes by itself counts together.
const TOGETHER: Duration = Duration::from_secs(60 * 60);

#[derive(Default)]
pub struct Alerts {
    /// `None` tells nobody. The log and the ledger have it all the same.
    address: Option<String>,
    faults: Mutex<HashMap<String, Seen>>,
}

#[derive(Default)]
struct Seen {
    times: Vec<Instant>,
    told: Option<Instant>,
}

impl Alerts {
    pub fn new(address: Option<String>) -> Self {
        Self {
            address,
            faults: Mutex::default(),
        }
    }

    /// The author reads why on the issue. This is for whoever runs Shipru.
    pub fn stopped(&self, item: &str, why: StopReason) {
        let kind = match why {
            StopReason::OutOfAttempts => "stopped_out_of_attempts",
            StopReason::NoAgent => "stopped_no_agent",
            StopReason::NoVerdict => "stopped_no_verdict",
            StopReason::TakenOver => "stopped_taken_over",
            StopReason::Outpaced => "stopped_outpaced",
            StopReason::Issue(_) => "stopped_issue",
        };
        if self.told(kind, QUIET) {
            return;
        }
        self.send(
            kind,
            kind,
            item,
            &format!(
                "Shipru stopped work on {item}. The issue says why. For the next 6 hours, no other issue that stops for \
                 the same reason is told here. `shipru log` has them all."
            ),
        );
    }

    /// One of our own faults. `who` is the agent or repository that it is about.
    pub fn fault(&self, what: Ours, who: &str) {
        let (enough, kind, act) = match what {
            Ours::Unreachable => (3, "fault_unreachable", "Check the network and githubstatus.com"),
            Ours::AgentStopped => (
                3,
                "fault_agent_stopped",
                "Run `shipru doctor`, and see its last sessions in the ledger",
            ),
            Ours::Credential => (1, "fault_credential", "Sign in again, or replace its key"),
            Ours::Unpaid => (
                1,
                "fault_unpaid",
                "Top up its account, or wait until its plan starts again. Shipru tries about once an hour and goes on by itself",
            ),
            Ours::Refused => (1, "fault_refused", "Check that Shipru has the permissions it needs"),
            Ours::BrokenBase => (
                1,
                "fault_broken_base",
                "Its default branch fails its own check. Repair that first",
            ),
            Ours::Sandbox => (1, "fault_sandbox", "Run `shipru doctor`"),
            Ours::Git => (1, "fault_git", "Check the disk that Shipru uses"),
            // The next agent is asked, and a stop or a limit is by choice.
            Ours::NoVerdict | Ours::Interrupted | Ours::Spent => return,
        };
        let now = Instant::now();
        let mut faults = self.faults.lock().unwrap_or_else(PoisonError::into_inner);
        let key = format!("{kind} {who}");
        let seen = faults.entry(key.clone()).or_default();
        seen.times.retain(|time| now.duration_since(*time) < TOGETHER);
        seen.times.push(now);
        if seen.times.len() < enough || seen.told.is_some_and(|told| now.duration_since(told) < QUIET) {
            return;
        }
        seen.told = Some(now);
        drop(faults);
        self.send(
            &key,
            kind,
            who,
            &format!("Shipru can't go on with {who}: {}. {act}.", what.words()),
        );
    }

    /// Fewer issues were finished in a day than the operator wants, and these waited all that time.
    pub fn slow(&self, finished: u32, wanted: u32, waiting: &[String]) {
        if self.told("slow", DAY) {
            return;
        }
        let (count, first) = (waiting.len(), &waiting[..waiting.len().min(5)]);
        self.send(
            "slow",
            "slow",
            &first.join(", "),
            &format!(
                "Shipru finished {finished} issues in the last 24 hours, and you want {wanted}. {count} waited all that \
                 time, such as {}. `shipru log` says what each waits for.",
                first.join(", ")
            ),
        );
    }

    /// GitHub was asked to merge these and does not.
    pub fn unmerged(&self, items: &[String]) {
        if items.is_empty() || self.told("unmerged", QUIET) {
            return;
        }
        let first = items[..items.len().min(5)].join(", ");
        self.send(
            "unmerged",
            "unmerged",
            &first,
            &format!(
                "GitHub was asked to merge {} reviewed changes more than 6 hours ago and has not, such as {first}. See on \
                 the pull request what it waits for.",
                items.len()
            ),
        );
    }

    /// Whether this was told within `quiet`. If not, it is now.
    fn told(&self, kind: &str, quiet: Duration) -> bool {
        let now = Instant::now();
        let mut faults = self.faults.lock().unwrap_or_else(PoisonError::into_inner);
        let told = &mut faults.entry(kind.to_owned()).or_default().told;
        let lately = told.is_some_and(|told| now.duration_since(told) < quiet);
        if !lately {
            *told = Some(now);
        }
        lately
    }

    /// `text` is what Slack and others that take the same form show. What could not be sent counts as not told, under `key`.
    fn send(&self, key: &str, kind: &str, about: &str, text: &str) {
        let Some(address) = &self.address else { return };
        let alert = json!({ "text": text, "kind": kind, "about": about });
        // The address may hold a secret, and so may an error about it.
        let answer = web(Duration::from_secs(10)).post(address).send_json(alert);
        if !answer.is_ok_and(|answer| answer.status().is_success()) {
            warn!(kind, about, "an alert could not be sent");
            let mut faults = self.faults.lock().unwrap_or_else(PoisonError::into_inner);
            faults.entry(key.to_owned()).or_default().told = None;
        }
    }
}
