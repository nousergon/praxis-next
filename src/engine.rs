//! The loop: look at an item, do the next thing, record what happened.
//!
//! The outside world is behind two traits, so the whole loop runs in a test
//! with a fake GitHub and fake agents.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::{
        Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::Deserialize;
use shipru_core::{
    Action, Cancelled, Draft, Event, Fault, Item, ItemId, LINEAR, MergedBy, Ours, Review, Stage, StopReason,
    Unreviewed, Verdict, Work,
};
use tracing::{field::debug, info, warn};

use crate::{
    alert::Alerts,
    compare::Choice,
    ledger::{self, Ledger, Waiting},
    log,
};

/// How often one change is brought up to date and reviewed again. Few ever need three.
const CATCH_UPS: u32 = 10;

/// How long an agent that failed us rests at first, and how often an unmerged pull request is looked at.
const REST: Duration = Duration::from_secs(60);

const HOUR: Duration = Duration::from_secs(60 * 60);

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// How long GitHub may take to merge what it was asked to, with all its checks.
const UNMERGED: Duration = Duration::from_secs(6 * 60 * 60);

/// How long after a change landed it is looked at again.
const AGED: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// Something that went wrong, and what to say about it.
#[derive(Debug, Clone)]
pub struct Failure {
    pub fault: Fault,
    pub detail: String,
}

/// Trouble outside the item: GitHub did not answer, or refused our sign-in.
#[derive(Debug, Clone)]
pub struct Trouble {
    pub what: Ours,
    pub detail: String,
}

impl From<Trouble> for Failure {
    fn from(trouble: Trouble) -> Self {
        Self {
            fault: Fault::Ours(trouble.what),
            detail: trouble.detail,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Issue {
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub open: bool,
    /// The latest act of putting the ready label on. `None` if the label is off.
    pub label: Option<String>,
    /// It waits for another open issue.
    pub blocked: bool,
    /// Why it can't be worked on as it is.
    pub problem: Option<shipru_core::Issue>,
    /// It is a pull request that somebody else offers for review.
    pub offered: bool,
}

/// Somebody else's pull request that waits for a review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// What it says it does, and the issues it closes.
    pub issue: Issue,
    pub head: String,
    /// Whose models wrote it, as far as its own words tell.
    pub families: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pull {
    pub number: u64,
    pub head: String,
    pub state: PullState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullState {
    Open,
    Closed,
    Merged {
        commit: String,
        /// By us or by GitHub's queue, and not by a person's click.
        automatic: bool,
    },
}

/// What a review found, and between which families of models.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    pub pull: u64,
    pub head: String,
    pub passed: bool,
    pub text: String,
    pub reviewer: String,
    /// Empty if a person wrote it.
    pub writers: Vec<String>,
}

/// GitHub. Every change has a question that tells whether it was already made,
/// so a crash in the middle never makes it twice.
pub trait Hub: Sync {
    /// Where issues and offers come from: each repository, and each team in Linear.
    fn places(&self) -> Vec<String>;
    /// Every open issue with the ready label in one of them.
    fn ready(&self, place: &str) -> Result<Vec<(ItemId, Issue)>, Trouble>;
    fn issue(&self, id: &ItemId) -> Result<Issue, Trouble>;

    /// Every open pull request with the review label in one of them. Shipru answers these, and changes and merges nothing
    /// in them.
    fn offers(&self, place: &str) -> Result<Vec<(ItemId, Offer)>, Trouble>;
    /// One of those, if it still is.
    fn offer(&self, id: &ItemId) -> Result<Option<Offer>, Trouble>;

    fn pushed(&self, id: &ItemId) -> Result<Option<String>, Trouble>;
    /// `false` if someone else's commits are there. They are never overwritten. GitHub wants to know beforehand whether
    /// workflow files change.
    fn push(&self, id: &ItemId, head: &str, workflows: bool) -> Result<bool, Trouble>;

    fn pull(&self, id: &ItemId) -> Result<Option<Pull>, Trouble>;
    fn open_pull(&self, id: &ItemId, title: &str, text: &str) -> Result<(), Trouble>;

    /// Whether the operator has a program that wants each verdict.
    fn tells(&self) -> bool;
    /// Hands it what a review found. It may be told twice.
    fn tell(&self, id: &ItemId, told: &Told) -> Result<(), Trouble>;
    fn has_verdict(&self, id: &ItemId, head: &str) -> Result<bool, Trouble>;
    /// Also puts those of the issue's labels on the pull request that the operator wants there.
    fn write_verdict(&self, id: &ItemId, head: &str, text: &str, labels: &[String]) -> Result<(), Trouble>;

    fn merge_requested(&self, id: &ItemId, head: &str) -> Result<bool, Trouble>;
    /// For this pull request at this commit, and never for one that took its place.
    fn request_merge(&self, id: &ItemId, pull: &Pull) -> Result<(), Trouble>;

    /// Takes back our request to merge, if GitHub still has one. Without it, whatever is pushed next could merge.
    fn call_off(&self, id: &ItemId) -> Result<(), Trouble>;

    /// Marks the pull request as waiting for a person, if the settings have a label for that.
    fn hand_over(&self, id: &ItemId) -> Result<(), Trouble>;
    /// What keeps this commit from ever merging, if anything does. A person who asks for changes is such a thing.
    fn blocked(&self, id: &ItemId, head: &str) -> Result<Option<Blocked>, Trouble>;

    /// Whether people who can't see the code may read the issue. Then no comment on it tells what is in the code.
    fn leaks(&self, id: &ItemId) -> Result<bool, Trouble>;
    /// `mark` is hidden in the comment and finds it again.
    fn has_comment(&self, id: &ItemId, mark: &str) -> Result<bool, Trouble>;
    fn comment(&self, id: &ItemId, mark: &str, text: &str) -> Result<(), Trouble>;
}

/// What an agent session gave back, with what it used even if it failed.
pub struct Session<T> {
    pub work: Option<Work>,
    pub result: Result<T, Failure>,
}

pub struct Change {
    pub head: String,
    /// 0 if the writer says that the code already does what the issue asks. Then `head` is that code.
    pub files: u32,
    pub added: u32,
    pub removed: u32,
}

/// The agents, the sandbox and the local copies of the code.
pub trait Workshop: Sync {
    /// Whether an agent may begin something now.
    fn ready(&self, agent: &str) -> bool;
    /// `budget` is what the session may cost, in millionths of a US dollar.
    fn write(
        &self,
        id: &ItemId,
        issue: &Issue,
        writer: &str,
        findings: Option<&str>,
        budget: Option<u64>,
    ) -> Session<Change>;
    fn check(&self, id: &ItemId, head: &str) -> Result<(), Failure>;
    fn review(&self, id: &ItemId, issue: &Issue, head: &str, reviewer: &str, budget: Option<u64>) -> Session<Verdict>;
    /// The same change with the newest code merged into it.
    fn catch_up(&self, id: &ItemId, head: &str) -> Result<String, Failure>;
    /// How many lines a landed change added, and how many were still there at `then`, in seconds since 1970.
    fn kept(&self, id: &ItemId, commit: &str, then: u64) -> Result<(u32, u32), Trouble>;
    /// The files in a change that only a person may merge.
    fn held(&self, id: &ItemId, head: &str) -> Result<Vec<String>, Failure>;
    /// Every agent that wrote into the branch of this item. A new draft builds on the last one.
    fn writers(&self, id: &ItemId) -> Result<Vec<String>, Trouble>;
    /// Whether it changes workflow files. GitHub runs those with the repository's secrets as soon as they are pushed, so
    /// nothing may leave this machine before a review has passed it.
    fn changes_workflows(&self, id: &ItemId, head: &str) -> Result<bool, Failure>;
}

#[derive(Debug, Clone)]
pub struct Agent {
    pub name: String,
    pub family: String,
    /// It stops once it says that it used this much in 24 hours: millionths of a dollar, and tokens.
    pub daily_cost: Option<u64>,
    pub daily_tokens: Option<u64>,
    /// Labels of issues that it may not write.
    pub not_for: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewBy {
    OtherFamily,
    Any,
    Off,
}

#[derive(Debug, Clone)]
pub struct Settings {
    /// The repositories to change. An item of any other waits until its repository is back.
    pub repos: Vec<String>,
    /// The most urgent first.
    pub priority_labels: Vec<String>,
    /// Tried in order.
    pub writers: Vec<Agent>,
    /// Puts them in another order for each issue.
    pub choice: Option<Choice>,
    pub reviewers: Vec<Agent>,
    pub review_by: ReviewBy,
    pub unreviewed_labels: Vec<String>,
    /// Failed drafts before the item stops.
    pub attempts: u32,
    /// Tells a person if fewer were finished in 24 hours while others waited all that time.
    pub finished_a_day: Option<u32>,
    /// While this file is there, no new issue is begun.
    pub pause_file: PathBuf,
    /// The repositories where Shipru asks GitHub to merge. In any other a person does.
    pub land: Vec<String>,
    /// Items worked on at the same time. One more review of someone else's pull request goes on beside them.
    pub parallel: usize,
}

/// Why GitHub will not merge a change, however long we wait.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocked {
    Draft(Draft, String),
    /// It lacks the newest code, and the repository's rules ask for that.
    Behind,
    /// Someone else told GitHub not to merge it.
    TakenOver,
}

/// What to do with an item after a step.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    Again,
    Later,
    Finished,
}

enum Interrupted {
    Failed(Failure, Option<String>),
    Ledger(ledger::Error),
}

impl From<ledger::Error> for Interrupted {
    fn from(error: ledger::Error) -> Self {
        Self::Ledger(error)
    }
}

impl From<Trouble> for Interrupted {
    fn from(trouble: Trouble) -> Self {
        Self::Failed(trouble.into(), None)
    }
}

pub struct Engine<H, W> {
    ledger: Mutex<Ledger>,
    hub: H,
    workshop: W,
    settings: Settings,
    alerts: Alerts,
    /// Agents that failed us, and items that something of ours kept from going on.
    resting: Mutex<Resting>,
    /// The sessions now running with a budget: how many each agent has, and what they may still cost together.
    held: Mutex<HashMap<String, (usize, u64)>>,
}

/// A session's part of what its agent may spend. No other session can have it until this one's cost is in the ledger.
struct Allowance<'a> {
    held: &'a Mutex<HashMap<String, (usize, u64)>>,
    agent: &'a str,
    /// `None` if the agent has no limit.
    budget: Option<u64>,
}

impl Drop for Allowance<'_> {
    fn drop(&mut self) {
        if let (Some(budget), Some((sessions, sum))) = (self.budget, lock(self.held).get_mut(self.agent)) {
            *sessions -= 1;
            *sum -= budget;
        }
    }
}

impl<H: Hub, W: Workshop> Engine<H, W> {
    pub fn new(ledger: Ledger, hub: H, workshop: W, settings: Settings, alerts: Alerts) -> Self {
        Self {
            ledger: Mutex::new(ledger),
            hub,
            workshop,
            settings,
            alerts,
            resting: Mutex::default(),
            held: Mutex::default(),
        }
    }

    /// Works until `stop` is set. A ledger that can't be trusted ends it at once.
    pub fn run(&self, stop: &AtomicBool) -> Result<(), ledger::Error> {
        let queue = Queue::default();
        std::thread::scope(|scope| {
            // The first only reviews what others offer: whoever waits for that shouldn't wait for a draft to end.
            let workers: Vec<_> = (0..=self.settings.parallel.max(1))
                .map(|place| {
                    let queue = &queue;
                    log::spawn(scope, move || self.work(queue, place == 0, stop))
                })
                .collect();
            let mut result = Ok(());
            let mut looked: Option<Instant> = None;
            let mut looked_back: Option<Instant> = None;
            while !stop.load(Ordering::Relaxed) {
                if looked.is_none_or(|at| at.elapsed() >= REST) {
                    looked = Some(Instant::now());
                    result = self.admit();
                }
                if result.is_ok() && looked_back.is_none_or(|at| at.elapsed() >= HOUR) {
                    looked_back = Some(Instant::now());
                    result = self
                        .look_back(SystemTime::now())
                        .and_then(|()| self.keeps_up(SystemTime::now()));
                }
                // A worker only ends early if the ledger failed or it panicked. Then nothing may go on.
                if result.is_err() || workers.iter().any(std::thread::ScopedJoinHandle::is_finished) {
                    stop.store(true, Ordering::Relaxed);
                }
                queue.wait(stop, Duration::from_secs(1));
            }
            queue.wake();
            for worker in workers {
                match worker.join() {
                    Ok(done) => result = result.and(done),
                    Err(panic) => std::panic::resume_unwind(panic),
                }
            }
            result
        })
    }

    fn work(&self, queue: &Queue, only_offers: bool, stop: &AtomicBool) -> Result<(), ledger::Error> {
        while !stop.load(Ordering::Relaxed) {
            let mut unfinished = self.ledger().unfinished()?;
            unfinished.retain(|item| item.offered || !only_offers);
            let Some(id) = queue.take(self.in_order(unfinished)) else {
                queue.wait(stop, Duration::from_secs(1));
                continue;
            };
            let next = self.step(&id);
            queue.give_back(&id, matches!(next, Ok(Next::Later)));
            next?;
        }
        Ok(())
    }

    /// What has begun is finished first. Then the most urgent, then the oldest.
    fn in_order(&self, mut items: Vec<Waiting>) -> Vec<ItemId> {
        let paused = self.settings.pause_file.exists();
        items.retain(|item| {
            let known = self.settings.repos.iter().any(|repo| repo == item.id.repo());
            let rests = lock(&self.resting).has(&item.id.to_string(), Instant::now());
            known && !rests && (item.begun || !paused)
        });
        let urgent = &self.settings.priority_labels;
        items.sort_by_key(|item| {
            let place = urgent.iter().position(|label| item.labels.contains(label));
            (!item.begun, place.unwrap_or(urgent.len()))
        });
        items.into_iter().map(|item| item.id).collect()
    }

    /// Takes in every issue that was labelled since the last look, and shows that it could look everywhere. A place that
    /// can't be reached keeps no other waiting.
    pub fn admit(&self) -> Result<(), ledger::Error> {
        let mut unseen = BTreeMap::new();
        for place in self.hub.places() {
            let listed = self.hub.ready(&place);
            match listed.and_then(|ready| Ok((ready, self.hub.offers(&place)?))) {
                Ok((ready, offers)) => self.take_in(ready, offers)?,
                Err(trouble) => {
                    warn!(place, fault = ?trouble.what, detail = trouble.detail, "can't list issues");
                    let who = if place.starts_with(LINEAR) { "Linear" } else { "GitHub" };
                    unseen.insert(who, trouble.what);
                }
            }
        }
        for (who, what) in &unseen {
            self.alerts.fault(*what, who);
        }
        // A Shipru that can't see its issues is as good as dead.
        if unseen.is_empty() {
            self.ledger().alive()?;
        }
        Ok(())
    }

    fn take_in(&self, ready: Vec<(ItemId, Issue)>, offers: Vec<(ItemId, Offer)>) -> Result<(), ledger::Error> {
        for (id, issue) in ready {
            if issue.blocked {
                continue;
            }
            let Some(label) = issue.label else { continue };
            let (label, labels) = (label, issue.labels);
            let event = match self.item(&id)? {
                None => Event::Admitted { label, labels },
                // One that was closed, or named another repository for a while, is wanted again as soon as it is listed.
                Some(item) if item.stage == Stage::Withdrawn => Event::Relabelled { label, labels },
                Some(item) if !item.stage.unfinished() && item.label != label => Event::Relabelled { label, labels },
                Some(_) => continue,
            };
            self.record(&id, &event)?;
        }
        for (id, offer) in offers {
            let label = offer.issue.label.as_deref();
            let new = match self.item(&id)? {
                None => label.is_some(),
                Some(item) => !item.stage.unfinished() && label.is_some_and(|label| label != item.label),
            };
            if new {
                self.record(&id, &offered(offer))?;
            }
        }
        Ok(())
    }

    /// Looks again at what landed two weeks ago. A weak test lets much land, and little of that stays.
    pub fn look_back(&self, now: SystemTime) -> Result<(), ledger::Error> {
        let age = u64::try_from(AGED.as_millis()).unwrap_or(u64::MAX);
        let now = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
        let until = u64::try_from(now).unwrap_or(u64::MAX).saturating_sub(age);
        let landed = self.ledger().unaged(until)?;
        for (id, commit, at) in landed {
            if !self.settings.repos.iter().any(|repo| repo == id.repo()) {
                continue;
            }
            match self.workshop.kept(&id, &commit, (at + age) / 1000) {
                Ok((kept, added)) => drop(self.record(&id, &Event::Aged { kept, added })?),
                Err(trouble) => warn!(item = %id, fault = ?trouble.what, "can't look at it again"),
            }
        }
        Ok(())
    }

    /// Tells a person if GitHub leaves a change unmerged, or if too little was finished in the last day although there
    /// was work all along. An empty queue is fine, and so is a change that waits for a person to merge it.
    pub fn keeps_up(&self, now: SystemTime) -> Result<(), ledger::Error> {
        let before = |time| {
            let then = now.duration_since(UNIX_EPOCH).unwrap_or_default().saturating_sub(time);
            u64::try_from(then.as_millis()).unwrap_or(u64::MAX)
        };
        let mut waiting = self.ledger().unfinished()?;
        let mut unmerged = vec![];
        for item in &waiting {
            if item.stage == Stage::Landing
                && self.lands(&item.id)
                && item.last <= before(UNMERGED)
                && self.item(&item.id)?.is_some_and(|item| item.asked)
            {
                unmerged.push(item.id.to_string());
            }
        }
        self.alerts.unmerged(&unmerged);
        let Some(wanted) = self.settings.finished_a_day else {
            return Ok(());
        };
        let day_ago = before(DAY);
        let finished = self.ledger().finished(day_ago)?;
        waiting.retain(|item| item.since <= day_ago && (item.stage != Stage::Landing || self.lands(&item.id)));
        if finished < wanted && !waiting.is_empty() && !self.settings.pause_file.exists() {
            let waiting: Vec<_> = waiting.iter().map(|item| item.id.to_string()).collect();
            self.alerts.slow(finished, wanted, &waiting);
        }
        Ok(())
    }

    /// Does the next thing for one item, and records it.
    pub fn step(&self, id: &ItemId) -> Result<Next, ledger::Error> {
        let Some(item) = self.item(id)? else {
            return Ok(Next::Finished);
        };
        if !item.stage.unfinished() {
            return Ok(Next::Finished);
        }
        let result = match self.advance(id, &item) {
            Err(Interrupted::Failed(
                Failure {
                    fault: Fault::Issue(why),
                    ..
                },
                _,
            )) => self.stop(id, &item, StopReason::Issue(why)),
            result => result,
        };
        match result {
            Ok(next) => {
                lock(&self.resting).0.remove(&id.to_string());
                Ok(next)
            }
            Err(Interrupted::Ledger(error)) => Err(error),
            Err(Interrupted::Failed(failure, agent)) => {
                let ours = matches!(failure.fault, Fault::Ours(_));
                if ours && failure.fault != Fault::Ours(Ours::NoVerdict) {
                    let who = agent.clone().unwrap_or_else(|| id.to_string());
                    lock(&self.resting).failed(who, Instant::now());
                } else if !ours {
                    lock(&self.resting).0.remove(&id.to_string());
                }
                if let Fault::Ours(what) = failure.fault {
                    self.alerts.fault(what, agent.as_deref().unwrap_or(id.repo()));
                }
                // Another agent may be able to do it now. Without one, only time helps.
                let next = if ours && agent.is_none() {
                    Next::Later
                } else {
                    Next::Again
                };
                self.record(
                    id,
                    &Event::Failed {
                        fault: failure.fault,
                        detail: failure.detail,
                        agent,
                    },
                )?;
                Ok(next)
            }
        }
    }

    /// Whether all that is left is for someone to merge it.
    pub fn waits_to_land(&self, id: &ItemId) -> Result<bool, ledger::Error> {
        Ok(self.item(id)?.is_some_and(|item| item.stage == Stage::Landing))
    }

    /// Reviews somebody else's pull request, and says what came out of it.
    fn answer(&self, id: &ItemId, item: &Item) -> Result<Next, Interrupted> {
        let Some(offer) = self.hub.offer(id)? else {
            let why = Cancelled::Unlabelled;
            self.record(id, &Event::Withdrawn { why })?;
            return Ok(Next::Finished);
        };
        if let Some(why) = offer.issue.problem {
            return self.stop(id, item, StopReason::Issue(why));
        }
        let head = item.head.as_deref().unwrap_or_default();
        // Its author may push, or say who wrote it, while the review runs. Then that review is worth nothing.
        if offer.head != head || Some(&offer.families) != item.offered.as_ref() {
            self.record(id, &offered(offer))?;
            return Ok(Next::Again);
        }
        if item.stage == Stage::Reviewing {
            return self.review(id, item, &offer.issue, head, false);
        }
        let mark = format!("review-{}-{head}", item.label);
        let (word, text) = match &item.findings {
            Some(findings) => ("FAIL", findings.clone()),
            None => ("PASS", self.reviewed(item, &[])),
        };
        let comment = format!("**{word} at head {head}**\n\n{text}");
        if !self.tell(id, item, id.number(), head, offer.families, text)? {
            let told = || self.hub.has_comment(id, &mark);
            self.once(id, Action::Comment, told, || {
                self.hub.comment(id, &mark, &comment).map(|()| true)
            })?;
        }
        self.record(id, &Event::Answered { head: head.to_owned() })?;
        Ok(Next::Finished)
    }

    fn advance(&self, id: &ItemId, item: &Item) -> Result<Next, Interrupted> {
        if item.offered.is_some() {
            return self.answer(id, item);
        }
        let issue = self.hub.issue(id)?;
        let pull = self.hub.pull(id)?;
        if let Some(Pull {
            head,
            state: PullState::Merged { commit, automatic },
            ..
        }) = pull
        {
            // The queue also takes what a person put there, so our own request has to be on record.
            let asked = item.asked || item.pending == Some(Action::Merge);
            let ours = automatic && asked && item.stage == Stage::Landing && item.head.as_ref() == Some(&head);
            let by = if ours { MergedBy::Shipru } else { MergedBy::Person };
            self.record(id, &Event::Merged { head, commit, by })?;
            return Ok(Next::Finished);
        }
        // A crash hid whether GitHub got our request to merge. That decides later who merged it.
        let settled;
        let item = if item.pending == Some(Action::Merge) {
            let done = self.hub.merge_requested(id, item.head.as_deref().unwrap_or_default())?;
            let action = Action::Merge;
            settled = self.record(id, &Event::Settled { action, done })?;
            &settled
        } else {
            item
        };
        if !issue.open || issue.label.as_ref() != Some(&item.label) {
            let why = if issue.open {
                Cancelled::Unlabelled
            } else {
                Cancelled::Closed
            };
            if !self.let_go(id, item)? {
                return Ok(Next::Again);
            }
            let withdrawn = Event::Withdrawn { why };
            let Some(label) = issue.label.filter(|_| issue.open) else {
                self.record(id, &withdrawn)?;
                return Ok(Next::Finished);
            };
            // Taken off and put on again, the label asks for another round. The item never leaves our work for that: a
            // person may merge at any moment, which closes the issue, and then no listing would bring it back.
            let labels = issue.labels;
            let relabelled = Event::Relabelled { label, labels };
            let [ended, begun] = self.ledger().record_both(id, [&withdrawn, &relabelled])?;
            log(id, &withdrawn, &ended);
            log(id, &relabelled, &begun);
            return Ok(Next::Again);
        }

        // Once the change is reviewed, new words in the issue no longer matter.
        if let Some(why) = issue.problem.filter(|_| item.stage != Stage::Landing) {
            let fault = Fault::Issue(why);
            return Err(Interrupted::Failed(
                Failure {
                    fault,
                    detail: String::new(),
                },
                None,
            ));
        }

        let head = item.head.as_deref().unwrap_or_default();
        match item.stage {
            Stage::Ready if issue.blocked => Ok(Next::Later),
            Stage::Ready | Stage::Drafting => self.draft(id, item, &issue),
            Stage::Checking => {
                if let Err(failure) = self.workshop.check(id, head) {
                    let code = matches!(failure.fault, Fault::Draft(_) | Fault::Ours(Ours::BrokenBase));
                    // The newest code may have mended what failed. Then the draft is no worse than before.
                    if code
                        && item.caught_up < CATCH_UPS
                        && let Ok(newer) = self.workshop.catch_up(id, head)
                        && newer != head
                    {
                        self.record(id, &Event::CaughtUp { head: newer })?;
                        return Ok(Next::Again);
                    }
                    return Err(Interrupted::Failed(failure, None));
                }
                self.record(id, &Event::CheckPassed { head: head.to_owned() })?;
                Ok(Next::Again)
            }
            Stage::Reviewing if item.no_change => self.review(id, item, &issue, head, false),
            Stage::Reviewing => {
                if pull.is_some_and(|pull| pull.state == PullState::Closed) {
                    return self.stop(id, item, StopReason::TakenOver);
                }
                let workflows = self.changes_workflows(id, head)?;
                if !workflows && !self.publish(id, &issue, head, false)? {
                    return self.stop(id, item, StopReason::TakenOver);
                }
                self.review(id, item, &issue, head, workflows)
            }
            Stage::Landing if item.no_change => self.already_done(id, item, head),
            Stage::Landing => {
                let land = self.lands(id);
                let closed = pull.as_ref().is_some_and(|pull| pull.state == PullState::Closed);
                let shown = pull.as_ref().map(|pull| pull.head.clone());
                let Some(pull) = pull.filter(|pull| !closed && pull.head == head) else {
                    if !closed && self.changes_workflows(id, head)? && self.publish(id, &issue, head, true)? {
                        return Ok(Next::Later);
                    }
                    // For minutes after a push, GitHub may show the commit before it, or no pull request yet.
                    let ours = match &shown {
                        Some(shown) => self.ledger().has_head(id, shown)?,
                        None => true,
                    };
                    if ours && !closed {
                        if !self.let_go(id, item)? {
                            return Ok(Next::Again);
                        }
                        let detail = "GitHub doesn't show the pull request at its last commit yet.".into();
                        return Err(Trouble {
                            what: Ours::Unreachable,
                            detail,
                        }
                        .into());
                    }
                    return self.stop(id, item, StopReason::TakenOver);
                };
                let held = self.workshop.held(id, head);
                // The settings may have changed since we asked. What may merge without a person is decided every time,
                // before anything else that can fail.
                if (!land || !held.as_ref().is_ok_and(Vec::is_empty)) && !self.let_go(id, item)? {
                    return Ok(Next::Again);
                }
                let reviewed = matches!(item.review, Some(Review::By(_)));
                if reviewed && item.told != Some(pull.number) && self.hub.tells() {
                    // Whoever waits for that program's word must not see a merge before it.
                    if !self.let_go(id, item)? {
                        return Ok(Next::Again);
                    }
                    let writers = self.writers(id, item)?;
                    let text = self.reviewed(item, &writers);
                    let family = |name: &String| self.family(name).map_or("unknown", String::as_str).to_owned();
                    self.tell(id, item, pull.number, head, writers.iter().map(family).collect(), text)?;
                }
                self.once(
                    id,
                    Action::WriteVerdict,
                    || self.hub.has_verdict(id, head),
                    || {
                        let text = self.reviewed(item, &self.writers(id, item)?);
                        self.hub.write_verdict(id, head, &text, &issue.labels).map(|()| true)
                    },
                )?;
                let held = held.map_err(|failure| Interrupted::Failed(failure, None))?;
                let blocked = self.hub.blocked(id, head)?;
                // What comes next is another commit, and GitHub would merge that one before anyone reviewed it.
                if blocked.is_some() && !self.let_go(id, item)? {
                    return Ok(Next::Again);
                }
                match blocked {
                    Some(Blocked::Draft(what, detail)) => {
                        let fault = Fault::Draft(what);
                        return Err(Interrupted::Failed(Failure { fault, detail }, None));
                    }
                    Some(Blocked::Behind) if land && held.is_empty() => {
                        if item.caught_up == CATCH_UPS {
                            return self.stop(id, item, StopReason::Outpaced);
                        }
                        let newer = self.workshop.catch_up(id, head);
                        let newer = newer.map_err(|failure| Interrupted::Failed(failure, None))?;
                        if newer == head {
                            return Ok(Next::Later);
                        }
                        self.record(id, &Event::CaughtUp { head: newer })?;
                        return Ok(Next::Again);
                    }
                    Some(Blocked::TakenOver) if land && held.is_empty() => {
                        return self.stop(id, item, StopReason::TakenOver);
                    }
                    _ => {}
                }
                if !held.is_empty() {
                    let mark = format!("held-{head}");
                    let because = if self.hub.leaks(id)? {
                        ". The pull request shows what it changes.".to_owned()
                    } else {
                        format!(", because of this:\n\n- `{}`", held.join("`\n- `"))
                    };
                    let text = format!("This is reviewed and ready, but only a person may merge it{because}");
                    let told = || self.hub.has_comment(id, &mark);
                    self.once(id, Action::Comment, told, || {
                        self.hub.hand_over(id)?;
                        self.hub.comment(id, &mark, &text).map(|()| true)
                    })?;
                } else if land {
                    self.once(
                        id,
                        Action::Merge,
                        || self.hub.merge_requested(id, head),
                        || self.hub.request_merge(id, &pull).map(|()| true),
                    )?;
                }
                Ok(Next::Later)
            }
            Stage::Landed | Stage::AlreadyDone | Stage::Reviewed | Stage::Stopped | Stage::Withdrawn => {
                Ok(Next::Finished)
            }
        }
    }

    fn draft(&self, id: &ItemId, item: &Item, issue: &Issue) -> Result<Next, Interrupted> {
        if item.failed_drafts >= self.settings.attempts {
            return self.stop(id, item, StopReason::OutOfAttempts);
        }
        // A draft that nobody may review can't land, so it isn't written. It builds on what others wrote before it.
        let wrote = self.workshop.writers(id)?;
        let before = self.barred(&wrote);
        let usable = |writer: &&Agent| {
            !writer.not_for.iter().any(|label| issue.labels.contains(label))
                && (self.skips_review(issue).is_some()
                    || before.as_ref().is_some_and(|before| {
                        let all = [&before[..], std::slice::from_ref(&writer.family)].concat();
                        self.reviewers(&all).next().is_some()
                    }))
        };
        let mut writers: Vec<_> = self.settings.writers.iter().filter(usable).collect();
        if writers.is_empty() {
            return self.stop(id, item, StopReason::NoAgent);
        }
        if let Some(choice) = &self.settings.choice
            && let Err(error) = choice.sort(&mut writers, &issue.labels)
        {
            warn!(%error, "the results of shipru compare can't be read");
        }
        let turn = item.failed_drafts as usize % writers.len();
        writers.rotate_left(turn);
        let allowed = writers.into_iter().find_map(|agent| Some((agent, self.allow(agent)?)));
        let Some((writer, allowance)) = allowed else {
            return Ok(Next::Later);
        };

        self.record(
            id,
            &Event::Started {
                writer: writer.name.clone(),
            },
        )?;
        let session = self
            .workshop
            .write(id, issue, &writer.name, item.findings.as_deref(), allowance.budget);
        let change = self.finish(id, &writer.name, session);
        drop(allowance);
        let Change {
            head,
            files,
            added,
            removed,
        } = change?;
        self.record(
            id,
            &Event::Committed {
                head,
                files,
                added,
                removed,
            },
        )?;
        Ok(Next::Again)
    }

    /// `must` says that nothing excuses this change from a review.
    fn review(&self, id: &ItemId, item: &Item, issue: &Issue, head: &str, must: bool) -> Result<Next, Interrupted> {
        let skips = self.skips_review(issue).filter(|_| !must);
        // The check says nothing about a claim that no change is needed. So a label alone doesn't excuse it.
        if let Some(why) = skips.filter(|why| !item.no_change || *why == Unreviewed::Off) {
            self.record(
                id,
                &Event::ReviewSkipped {
                    head: head.to_owned(),
                    why,
                },
            )?;
            return Ok(Next::Again);
        }
        let families = match &item.offered {
            Some(families) => Some(families.clone()),
            None => self.barred(&self.writers(id, item)?),
        };
        let Some(families) = families else {
            return self.stop(id, item, StopReason::NoAgent);
        };
        let mut left = self
            .reviewers(&families)
            .filter(|agent| !item.no_verdict.contains(&agent.name))
            .peekable();
        if left.peek().is_none() {
            let why = if item.no_verdict.is_empty() {
                StopReason::NoAgent
            } else {
                StopReason::NoVerdict
            };
            return self.stop(id, item, why);
        }
        let Some((reviewer, allowance)) = left.find_map(|agent| Some((agent, self.allow(agent)?))) else {
            return Ok(Next::Later);
        };

        let session = self.workshop.review(id, issue, head, &reviewer.name, allowance.budget);
        let verdict = self.finish(id, &reviewer.name, session);
        drop(allowance);
        let failed = |fault, detail| {
            Err(Interrupted::Failed(
                Failure { fault, detail },
                Some(reviewer.name.clone()),
            ))
        };
        match verdict? {
            Verdict::Pass => {
                self.record(
                    id,
                    &Event::Approved {
                        head: head.to_owned(),
                        by: reviewer.name.clone(),
                    },
                )?;
                Ok(Next::Again)
            }
            Verdict::Fail { findings } if findings.is_empty() => failed(
                Fault::Ours(Ours::NoVerdict),
                "The review failed the change without naming a defect.".into(),
            ),
            Verdict::Fail { findings } => {
                let list = findings.iter().map(|f| format!("{}:{}: {}", f.file, f.line, f.problem));
                failed(Fault::Draft(Draft::ReviewFindings), list.collect::<Vec<_>>().join("\n"))
            }
        }
    }

    fn changes_workflows(&self, id: &ItemId, head: &str) -> Result<bool, Interrupted> {
        let known = self.workshop.changes_workflows(id, head);
        known.map_err(|failure| Interrupted::Failed(failure, None))
    }

    /// Pushes a change and opens its pull request. `false` if someone else's commits are there.
    fn publish(&self, id: &ItemId, issue: &Issue, head: &str, workflows: bool) -> Result<bool, Interrupted> {
        let pushed = self.once(
            id,
            Action::Push,
            || Ok(self.hub.pushed(id)?.as_deref() == Some(head)),
            || self.hub.push(id, head, workflows),
        )?;
        if pushed {
            self.once(
                id,
                Action::OpenPullRequest,
                || Ok(self.hub.pull(id)?.is_some()),
                || {
                    let text = introduce(id);
                    self.hub.open_pull(id, &issue.title, &text).map(|()| true)
                },
            )?;
        }
        Ok(pushed)
    }

    /// Records what a session used before looking at how it ended.
    fn finish<T>(&self, id: &ItemId, agent: &str, session: Session<T>) -> Result<T, Interrupted> {
        let ran = session.work.is_some();
        if let Some(work) = session.work {
            self.record(id, &Event::Worked(work))?;
        }
        if session.result.is_ok() {
            lock(&self.resting).0.remove(agent);
        }
        // If no session ran, the agent had no part in the failure.
        let agent = ran.then(|| agent.to_owned());
        session.result.map_err(|failure| Interrupted::Failed(failure, agent))
    }

    fn skips_review(&self, issue: &Issue) -> Option<Unreviewed> {
        if self.settings.review_by == ReviewBy::Off {
            return Some(Unreviewed::Off);
        }
        // A review that somebody asked for is not excused.
        let excused = !issue.offered
            && issue
                .labels
                .iter()
                .any(|label| self.settings.unreviewed_labels.contains(label));
        excused.then_some(Unreviewed::Label)
    }

    /// Who may review what models of these families wrote.
    fn reviewers<'a>(&'a self, families: &'a [String]) -> impl Iterator<Item = &'a Agent> {
        let any = self.settings.review_by == ReviewBy::Any;
        self.settings
            .reviewers
            .iter()
            .filter(move |agent| any || !families.contains(&agent.family))
    }

    /// Everyone who wrote what is under review. Who says that nothing has to change has no commit.
    fn writers(&self, id: &ItemId, item: &Item) -> Result<Vec<String>, Trouble> {
        let mut writers = self.workshop.writers(id)?;
        writers.extend(item.writer.clone().filter(|last| !writers.contains(last)));
        Ok(writers)
    }

    /// The families that may not review what these agents wrote. `None` if nobody can say.
    fn barred(&self, writers: &[String]) -> Option<Vec<String>> {
        match self.settings.review_by {
            ReviewBy::OtherFamily => self.families(writers),
            ReviewBy::Any | ReviewBy::Off => Some(vec![]),
        }
    }

    /// The families of these agents. `None` if the settings no longer know one.
    fn families(&self, names: &[String]) -> Option<Vec<String>> {
        names.iter().map(|name| self.family(name).cloned()).collect()
    }

    fn family(&self, name: &str) -> Option<&String> {
        let mut agents = self.settings.writers.iter().chain(&self.settings.reviewers);
        agents.find(|agent| agent.name == name).map(|agent| &agent.family)
    }

    /// Hands the verdict to the operator's own program, and says whether that has it. Only the ledger knows, because
    /// what GitHub shows of us may be older than the program.
    fn tell(
        &self,
        id: &ItemId,
        item: &Item,
        pull: u64,
        head: &str,
        mut writers: Vec<String>,
        text: String,
    ) -> Result<bool, Interrupted> {
        let Some(Review::By(reviewer)) = &item.review else {
            return Ok(false);
        };
        let done = item.told == Some(pull);
        if done || !self.hub.tells() {
            return Ok(done);
        }
        writers.sort();
        writers.dedup();
        self.hub.tell(
            id,
            &Told {
                pull,
                head: head.to_owned(),
                passed: item.findings.is_none() || item.offered.is_none(),
                text,
                reviewer: self.family(reviewer).map_or("unknown", String::as_str).to_owned(),
                writers,
            },
        )?;
        let head = head.to_owned();
        self.record(id, &Event::Told { head, pull })?;
        Ok(true)
    }

    /// The verdict in words. It says so if the review was not independent.
    fn reviewed(&self, item: &Item, writers: &[String]) -> String {
        match &item.review {
            Some(Review::By(reviewer)) if let Some(families) = &item.offered => {
                let by = self
                    .family(reviewer)
                    .map_or_else(|| "an unknown family", String::as_str);
                let of = match families.as_slice() {
                    [] => "It names no model that wrote it.".into(),
                    families if self.family(reviewer).is_some_and(|own| families.contains(own)) => {
                        "Models of the same family wrote it.".into()
                    }
                    families => format!("Models of {} wrote it.", families.join(" and ")),
                };
                format!("Reviewed and passed by {reviewer}, a model of {by}. {of}")
            }
            Some(Review::By(reviewer)) => {
                let kin = match (self.families(writers), self.family(reviewer)) {
                    (Some(wrote), Some(other)) if !wrote.contains(other) => "another family of models",
                    (Some(_), Some(_)) => "the same family of models, in a new session",
                    // The settings changed since.
                    _ => "a family of models that is no longer known",
                };
                let did = if item.no_change { "Found" } else { "Written" };
                let writers = writers.join(" and ");
                format!("{did} by {writers}. Reviewed and passed by {reviewer}, from {kin}.")
            }
            Some(Review::Skipped(Unreviewed::Label)) => "Not reviewed. The issue's label says it needs none.".into(),
            Some(Review::Skipped(Unreviewed::Off)) => "Not reviewed. The settings turn review off.".into(),
            None => "Not reviewed.".into(),
        }
    }

    /// Gives an agent a part of what is left of its day, unless it rests or has used that.
    fn allow<'a>(&'a self, agent: &'a Agent) -> Option<Allowance<'a>> {
        if lock(&self.resting).has(&agent.name, Instant::now()) {
            return None;
        }
        if !self.workshop.ready(&agent.name) {
            return None;
        }
        // One session at a time asks, so no two get the same money.
        let mut held = lock(&self.held);
        // If the ledger can't say what was used, nothing more may be.
        let used = self.ledger().used(&agent.name, DAY).ok()?;
        if agent.daily_tokens.is_some_and(|limit| used.tokens >= limit) {
            return None;
        }
        let budget = match agent.daily_cost {
            None => None,
            Some(limit) => {
                let (sessions, sum) = held.entry(agent.name.clone()).or_default();
                let left = limit.saturating_sub(used.cost).saturating_sub(*sum);
                // With less than its dearest session cost, the next one would likely be ended halfway.
                if left == 0 || left < used.dearest {
                    return None;
                }
                let others = self.settings.parallel.saturating_sub(*sessions).max(1);
                let budget = (left / others as u64).max(used.dearest).max(1);
                *sessions += 1;
                *sum += budget;
                Some(budget)
            }
        };
        Some(Allowance {
            held: &self.held,
            agent: &agent.name,
            budget,
        })
    }

    /// Takes back our request to merge. One that a person made stays. `false` if GitHub has merged it already: then the
    /// item landed, whatever else was about to happen to it.
    fn let_go(&self, id: &ItemId, item: &Item) -> Result<bool, Trouble> {
        if !item.asked && item.pending != Some(Action::Merge) {
            return Ok(true);
        }
        self.hub.call_off(id)?;
        let pull = self.hub.pull(id)?;
        Ok(!pull.is_some_and(|pull| matches!(pull.state, PullState::Merged { .. })))
    }

    /// Tells the issue's author why, then stops. In that order, so a crash can't leave them untold.
    fn stop(&self, id: &ItemId, item: &Item, why: StopReason) -> Result<Next, Interrupted> {
        if !self.let_go(id, item)? {
            return Ok(Next::Again);
        }
        let mark = format!("stopped-{}", item.label);
        let last = match &item.findings {
            Some(_) if self.hub.leaks(id)? => {
                "\n\nNot everyone who reads this may see the code, so the last problem is only in what `shipru log` shows."
                    .to_owned()
            }
            Some(text) => format!("\n\nThe last problem:\n\n{text}"),
            None => String::new(),
        };
        let text = explain(why, &last);
        self.once(
            id,
            Action::Comment,
            || self.hub.has_comment(id, &mark),
            || self.hub.comment(id, &mark, &text).map(|()| true),
        )?;
        self.record(id, &Event::Stopped { why })?;
        self.alerts.stopped(&id.to_string(), why);
        Ok(Next::Finished)
    }

    fn lands(&self, id: &ItemId) -> bool {
        self.settings.land.iter().any(|repo| repo == id.repo())
    }

    /// Says on the issue that there was nothing to do. A person closes it: nothing on GitHub keeps the code as it is
    /// until an issue is closed, as a merge does.
    fn already_done(&self, id: &ItemId, item: &Item, head: &str) -> Result<Next, Interrupted> {
        let mark = format!("already-done-{}-{head}", item.label);
        let text = format!(
            "The code already does what this issue asks, as of {head}, so nothing was changed. {}\n\n\
             If that is right, close the issue. If not, say what is missing, and remove the label and add it again.",
            self.reviewed(item, &self.writers(id, item)?)
        );
        let told = || self.hub.has_comment(id, &mark);
        self.once(id, Action::Comment, told, || {
            self.hub.comment(id, &mark, &text).map(|()| true)
        })?;
        self.record(id, &Event::AlreadyDone { head: head.to_owned() })?;
        Ok(Next::Finished)
    }

    /// Changes GitHub at most once. It asks first, and writes down what it is
    /// about to do before doing it. Returns whether it is done now.
    fn once(
        &self,
        id: &ItemId,
        action: Action,
        done: impl Fn() -> Result<bool, Trouble>,
        act: impl Fn() -> Result<bool, Trouble>,
    ) -> Result<bool, Interrupted> {
        let already = done()?;
        if let Some(pending) = self.item(id)?.and_then(|item| item.pending) {
            self.record(
                id,
                &Event::Settled {
                    action: pending,
                    done: pending == action && already,
                },
            )?;
        }
        if already {
            return Ok(true);
        }
        self.record(id, &Event::Intended { action })?;
        let done = act()?;
        self.record(id, &Event::Settled { action, done })?;
        Ok(done)
    }

    fn item(&self, id: &ItemId) -> Result<Option<Item>, ledger::Error> {
        self.ledger().item(id)
    }

    fn record(&self, id: &ItemId, event: &Event) -> Result<Item, ledger::Error> {
        let item = self.ledger().record(id, event)?;
        log(id, event, &item);
        Ok(item)
    }

    fn ledger(&self) -> MutexGuard<'_, Ledger> {
        lock(&self.ledger)
    }
}

fn log(id: &ItemId, event: &Event, item: &Item) {
    // What agents and other services said stays in the ledger. Logs get copied to more places. Why the sandbox
    // can't start is this machine's own word, and its owner needs it. So is the first line on a check that can't pass.
    let kind = serde_json::to_value(event).unwrap_or_default();
    let (fault, why) = match event {
        Event::Failed { fault, detail, .. } => {
            let why = match fault {
                Fault::Ours(Ours::Sandbox) => Some(detail.as_str()),
                Fault::Ours(Ours::BrokenBase) => detail.lines().next(),
                _ => None,
            };
            (Some(debug(fault)), why)
        }
        _ => (None, None),
    };
    info!(item = %id, stage = item.stage.name(), kind = kind["kind"].as_str(), fault, why, "recorded");
}

fn offered(offer: Offer) -> Event {
    Event::Offered {
        label: offer.issue.label.unwrap_or_default(),
        labels: offer.issue.labels,
        head: offer.head,
        families: offer.families,
    }
}

/// What a pull request says about itself.
fn introduce(id: &ItemId) -> String {
    format!(
        "Closes {}\n\nWritten through Shipru. Each commit says who wrote it, and the review is on the last one.",
        id.issue()
    )
}

fn explain(why: StopReason, last: &str) -> String {
    let (what, next) = match why {
        StopReason::OutOfAttempts => ("every draft failed", "Make the issue clearer or smaller"),
        StopReason::NoAgent => (
            "no agent in the settings may write it and have it reviewed",
            "Change the settings",
        ),
        StopReason::NoVerdict => ("no reviewer gave a usable answer", "Review the pull request yourself"),
        StopReason::TakenOver => (
            "someone else changed, closed or held back its pull request",
            "Finish it by hand",
        ),
        StopReason::Outpaced => (
            "the code changed again before each review of it ended",
            "Turn on GitHub's merge queue, which needs no such race",
        ),
        StopReason::Issue(why) => (why.words(), "Correct that"),
    };
    format!("Shipru stopped because {what}.{last}\n\n{next}, or remove the label and add it again to retry.")
}

/// A panic elsewhere never leaves half an entry: the ledger writes in one transaction.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How often in a row each failed, and when to try it again.
#[derive(Default)]
struct Resting(HashMap<String, (u32, Instant)>);

impl Resting {
    /// Twice as long after each failure, up to an hour.
    fn failed(&mut self, who: String, now: Instant) {
        let (times, until) = self.0.entry(who).or_insert((0, now));
        *until = now + REST * 2_u32.pow((*times).min(6));
        *times += 1;
    }

    fn has(&self, who: &str, now: Instant) -> bool {
        self.0.get(who).is_some_and(|(_, until)| *until > now)
    }
}

/// Which items a worker holds, and which wait for something outside.
#[derive(Default)]
struct Queue {
    state: Mutex<(HashSet<ItemId>, HashMap<ItemId, Instant>)>,
    changed: Condvar,
}

impl Queue {
    fn take(&self, unfinished: Vec<ItemId>) -> Option<ItemId> {
        let (held, later) = &mut *lock(&self.state);
        later.retain(|_, until| *until > Instant::now());
        let id = unfinished
            .into_iter()
            .find(|id| !held.contains(id) && !later.contains_key(id))?;
        held.insert(id.clone());
        Some(id)
    }

    fn give_back(&self, id: &ItemId, later: bool) {
        let mut state = lock(&self.state);
        state.0.remove(id);
        if later {
            state.1.insert(id.clone(), Instant::now() + REST);
        }
        drop(state);
        self.wake();
    }

    fn wait(&self, stop: &AtomicBool, most: Duration) {
        if !stop.load(Ordering::Relaxed) {
            drop(self.changed.wait_timeout(lock(&self.state), most));
        }
    }

    fn wake(&self) {
        self.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fault_that_lasts_for_days_is_met_again_every_minute() {
        let (mut resting, start) = (Resting::default(), Instant::now());
        let (mut now, mut tries) = (start, 0);
        while now < start + DAY {
            if !resting.has("o/r#7", now) {
                resting.failed("o/r#7".into(), now);
                tries += 1;
            }
            now += REST;
        }
        assert!((25..35).contains(&tries), "{tries}");
    }
}
