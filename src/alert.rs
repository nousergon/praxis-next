//! Tells a person when something needs one, through a web address of their choice.

use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use praxis_core::{Ours, StopReason};
use serde_json::json;
use tracing::warn;

use crate::github::web;

/// The same trouble is not told again before this.
const QUIET: Duration = Duration::from_secs(6 * 60 * 60);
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

    /// The author reads why on the issue. This is for whoever runs Praxis.
    pub fn stopped(&self, item: &str, why: StopReason) {
        let kind = match why {
            StopReason::OutOfAttempts => "stopped_out_of_attempts",
            StopReason::NoAgent => "stopped_no_agent",
            StopReason::NoVerdict => "stopped_no_verdict",
            StopReason::TakenOver => "stopped_taken_over",
            StopReason::Outpaced => "stopped_outpaced",
            StopReason::Issue(_) => "stopped_issue",
        };
        self.send(
            kind,
            item,
            &format!("Praxis stopped work on {item}. The issue says why."),
        );
    }

    /// One of our own faults. `who` is the agent or repository that it is about.
    pub fn fault(&self, what: Ours, who: &str) {
        let (enough, kind, act) = match what {
            Ours::Unreachable => (3, "fault_unreachable", "Check the network and githubstatus.com"),
            Ours::AgentStopped => (
                3,
                "fault_agent_stopped",
                "Run `praxis doctor`, and see its last sessions in the ledger",
            ),
            Ours::Credential => (1, "fault_credential", "Sign in again, or replace its key"),
            Ours::Refused => (1, "fault_refused", "Check that Praxis has the permissions it needs"),
            Ours::BrokenBase => (
                1,
                "fault_broken_base",
                "Its default branch fails its own check. Repair that first",
            ),
            Ours::Sandbox => (1, "fault_sandbox", "Run `praxis doctor`"),
            Ours::Git => (1, "fault_git", "Check the disk that Praxis uses"),
            // The next agent is asked, and a stop or a limit is by choice.
            Ours::NoVerdict | Ours::Interrupted | Ours::Spent => return,
        };
        let now = Instant::now();
        let mut faults = self.faults.lock().unwrap_or_else(PoisonError::into_inner);
        let seen = faults.entry(format!("{kind} {who}")).or_default();
        seen.times.retain(|time| now.duration_since(*time) < TOGETHER);
        seen.times.push(now);
        if seen.times.len() < enough || seen.told.is_some_and(|told| now.duration_since(told) < QUIET) {
            return;
        }
        seen.told = Some(now);
        drop(faults);
        self.send(
            kind,
            who,
            &format!("Praxis can't go on with {who}: {}. {act}.", what.words()),
        );
    }

    /// `text` is what Slack and others that take the same form show.
    fn send(&self, kind: &str, about: &str, text: &str) {
        let Some(address) = &self.address else { return };
        let alert = json!({ "text": text, "kind": kind, "about": about });
        // The address may hold a secret, and so may an error about it.
        if web(Duration::from_secs(10)).post(address).send_json(alert).is_err() {
            warn!(kind, about, "an alert could not be sent");
        }
    }
}
