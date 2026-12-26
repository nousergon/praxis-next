//! Every number Shipru reports, computed from the ledger and nothing else.
//! What an agent did not say stays unknown, and is counted as unknown.

use std::{
    collections::BTreeMap,
    fmt::{self, Write},
};

use serde::Serialize;
use shipru_core::{Event, Fault, MergedBy, Ours, Role, Stage, StopReason, Tokens, Work};

use crate::ledger::Entry;

/// Raised when a field goes or changes its meaning. A new field doesn't raise it.
const FORMAT: u32 = 1;

#[derive(Debug, Serialize)]
pub struct Metrics {
    pub format: u32,
    pub total: Total,
    /// What each model did, as a writer and as a reviewer.
    pub models: Vec<Model>,
    pub rounds: Vec<Round>,
}

/// An issue from being labelled to its end. Labelling it again starts another round.
#[derive(Debug, Serialize)]
pub struct Round {
    pub item: String,
    pub labels: Vec<String>,
    /// Milliseconds since 1970, UTC.
    pub taken: u64,
    pub ended: Option<u64>,
    /// It is somebody else's pull request, and only its review was asked for.
    pub offered: bool,
    pub stage: &'static str,
    pub why: Option<StopReason>,
    /// What keeps it from going on, and how often in a row it did. It is our fault, not the item's.
    pub trouble: Option<Ours>,
    pub tries: u32,
    /// It landed exactly as an agent wrote it, and Shipru merged it.
    pub unaided: bool,
    /// A person merged something other than a draft of ours.
    pub edited: bool,
    /// Two weeks after it landed: the lines it added, and those still there. `None` before that.
    pub aged: Option<Aged>,
    pub drafts: u32,
    /// The size of the last draft.
    pub files: u32,
    pub added: u32,
    pub removed: u32,
    /// Seconds spent in each stage.
    pub seconds: BTreeMap<&'static str, u64>,
    pub faults: Faults,
    /// What failed and in which stage, in order.
    pub failures: Vec<Failed>,
    pub sessions: Vec<Work>,
    /// Every version of its drafts, the one that counts last.
    #[serde(skip)]
    versions: Vec<Version>,
}

#[derive(Debug, Clone)]
struct Version {
    head: String,
    model: String,
    files: u32,
    added: u32,
    removed: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Failed {
    pub stage: &'static str,
    #[serde(flatten)]
    pub fault: Fault,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Aged {
    pub kept: u32,
    pub added: u32,
}

impl Aged {
    /// Whether most of it is still there. A change that only removed lines can't be told.
    fn stands(self) -> Option<bool> {
        (self.added > 0).then(|| u64::from(self.kept) * 2 >= u64::from(self.added))
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Faults {
    pub ours: u32,
    pub draft: u32,
    pub issue: u32,
}

#[derive(Debug, Default, Serialize)]
pub struct Total {
    pub taken: u32,
    pub landed: u32,
    pub unaided: u32,
    /// The code already did what the issue asks, and a reviewer agreed.
    pub already_done: u32,
    /// Other people's pull requests that got a review. They are in no other number here but the faults of ours and `used`.
    pub reviewed: u32,
    pub stopped: u32,
    pub withdrawn: u32,
    pub unfinished: u32,
    /// Landed rounds that were looked at again two weeks later, and those of which most was still there.
    pub aged: u32,
    pub standing: u32,
    pub faults: Faults,
    /// Failed drafts and reviews are in it too.
    pub used: Used,
    /// The middle one of all landed rounds, from label to landed.
    pub median_seconds_to_land: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct Model {
    pub model: String,
    pub role: Role,
    pub used: Used,
    /// Rounds that ended with this model's draft, and how many of those landed. Only for a writer.
    pub ended: u32,
    pub landed: u32,
    /// Of those, how many were looked at again two weeks later, and how many still stood.
    pub aged: u32,
    pub standing: u32,
}

#[derive(Debug, Default, Serialize)]
pub struct Used {
    pub sessions: u32,
    pub seconds: u64,
    pub tokens: Tokens,
    /// Millionths of a US dollar.
    pub cost: u64,
    /// Sessions whose agent did not say. The sums above leave them out.
    pub unknown_tokens: u32,
    pub unknown_cost: u32,
}

impl Used {
    fn add(&mut self, work: &Work) {
        self.sessions += 1;
        self.seconds += u64::from(work.took.0);
        match work.tokens {
            Some(tokens) => {
                self.tokens.input += tokens.input;
                self.tokens.output += tokens.output;
                self.tokens.cached += tokens.cached;
            }
            None => self.unknown_tokens += 1,
        }
        match work.cost {
            Some(cost) => self.cost += cost,
            None => self.unknown_cost += 1,
        }
    }
}

impl Faults {
    fn add(&mut self, fault: Fault) {
        match fault {
            Fault::Ours(_) => self.ours += 1,
            Fault::Draft(_) => self.draft += 1,
            Fault::Issue(_) => self.issue += 1,
        }
    }
}

impl Metrics {
    /// `entries` are in order within each item. Only rounds taken at `since` or later count.
    pub fn of(entries: &[Entry], since: u64, now: u64) -> Self {
        let mut rounds: Vec<Round> = vec![];
        for (n, entry) in entries.iter().enumerate() {
            if let Event::Admitted { labels, .. } | Event::Relabelled { labels, .. } = &entry.event {
                rounds.push(Round::new(entry, labels));
            }
            if let Event::Offered { labels, .. } = &entry.event {
                let id = entry.id.to_string();
                // A newer commit before its review is still the same request.
                if rounds.last().is_none_or(|last| last.item != id || last.ended.is_some()) {
                    rounds.push(Round::new(entry, labels));
                }
            }
            if let Event::Merged { head, .. } = &entry.event {
                land_the_round_of(head, &mut rounds);
            }
            if let Some(round) = rounds.last_mut() {
                let next = entries.get(n + 1).filter(|next| next.id == entry.id);
                round.note(entry, next.map_or(now, |next| next.at));
            }
        }
        rounds.retain(|round| round.taken >= since);
        Self {
            format: FORMAT,
            total: total(&rounds),
            models: models(&rounds),
            rounds,
        }
    }
}

/// A person may merge a draft after the label was put on again, whatever newer rounds did meanwhile. Then the round of that
/// draft landed after all, and what came after it belongs to it.
fn land_the_round_of(head: &str, rounds: &mut Vec<Round>) {
    let Some(item) = rounds.last().map(|round| round.item.clone()) else {
        return;
    };
    let wrote = |round: &Round| round.item == item && round.versions.iter().any(|one| one.head == head);
    // A later writer that only says why the draft is right as it is hands in the same commit again.
    let Some(at) = rounds.iter().position(wrote) else {
        return;
    };
    let later = rounds.split_off(at + 1);
    let Some(landed) = rounds.last_mut().filter(|_| !later.is_empty()) else {
        return;
    };
    (landed.ended, landed.why) = (None, None);
    for round in later {
        landed.drafts += round.drafts;
        landed.sessions.extend(round.sessions);
        for failed in round.failures {
            landed.faults.add(failed.fault);
            landed.failures.push(failed);
        }
        for (stage, seconds) in round.seconds {
            *landed.seconds.entry(stage).or_default() += seconds;
        }
    }
}

impl Round {
    fn new(entry: &Entry, labels: &[String]) -> Self {
        Self {
            item: entry.id.to_string(),
            labels: labels.to_vec(),
            taken: entry.at,
            ended: None,
            offered: entry.after.offered.is_some(),
            stage: entry.after.stage.name(),
            why: None,
            trouble: None,
            tries: 0,
            unaided: false,
            edited: false,
            aged: None,
            drafts: 0,
            files: 0,
            added: 0,
            removed: 0,
            seconds: BTreeMap::new(),
            faults: Faults::default(),
            failures: vec![],
            sessions: vec![],
            versions: vec![],
        }
    }

    fn counts(&mut self, version: Version) {
        (self.files, self.added, self.removed) = (version.files, version.added, version.removed);
        self.versions.push(version);
    }

    fn note(&mut self, entry: &Entry, until: u64) {
        let stage = entry.after.stage;
        let before = std::mem::replace(&mut self.stage, stage.name());
        if stage.unfinished() {
            *self.seconds.entry(stage.name()).or_default() += until.saturating_sub(entry.at) / 1000;
        } else {
            self.ended.get_or_insert(entry.at);
        }
        match &entry.event {
            Event::Failed {
                fault: Fault::Ours(what),
                ..
            } => {
                self.trouble = Some(*what);
                self.tries += 1;
            }
            // None of these is progress.
            Event::Started { .. } | Event::Worked(_) | Event::Intended { .. } | Event::Settled { .. } => {}
            _ => (self.trouble, self.tries) = (None, 0),
        }
        match &entry.event {
            Event::Committed {
                head,
                files,
                added,
                removed,
                ..
            } => {
                self.drafts += 1;
                let mut writers = self.sessions.iter().rev().filter(|work| work.role == Role::Writer);
                self.counts(Version {
                    head: head.clone(),
                    model: writers.next().map(|work| work.agent.model.clone()).unwrap_or_default(),
                    files: *files,
                    added: *added,
                    removed: *removed,
                });
            }
            Event::Aged { kept, added } => {
                self.aged = Some(Aged {
                    kept: *kept,
                    added: *added,
                });
            }
            Event::Worked(work) => self.sessions.push(work.clone()),
            Event::Failed { fault, .. } => {
                self.faults.add(*fault);
                self.failures.push(Failed {
                    stage: before,
                    fault: *fault,
                });
            }
            Event::Stopped { why } => self.why = Some(*why),
            Event::CaughtUp { head } => {
                if let Some(last) = self.versions.last().cloned() {
                    self.counts(Version {
                        head: head.clone(),
                        ..last
                    });
                }
            }
            Event::Merged { by, head, .. } => {
                self.unaided = *by == MergedBy::Shipru;
                let ours = self.versions.iter().find(|one| one.head == *head).cloned();
                self.edited = ours.is_none();
                // The newest one may still have been on its way.
                ours.into_iter().for_each(|merged| self.counts(merged));
            }
            _ => {}
        }
    }
}

/// For a person. Rates are left to the reader while there are few results.
impl fmt::Display for Metrics {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Total {
            taken,
            landed,
            unaided,
            already_done,
            stopped,
            withdrawn,
            unfinished,
            ..
        } = self.total;
        writeln!(
            out,
            "{taken} taken: {landed} landed ({unaided} unaided), {already_done} already done, {stopped} stopped, {withdrawn} withdrawn, {unfinished} unfinished"
        )?;
        let Faults { ours, draft, issue } = self.total.faults;
        writeln!(out, "Failures: {ours} ours, {draft} the draft's, {issue} the issue's")?;
        if let Some(seconds) = self.total.median_seconds_to_land {
            writeln!(out, "Half landed within {} minutes", seconds.div_ceil(60))?;
        }
        if self.total.reviewed > 0 {
            writeln!(out, "Reviewed {} pull requests of others", self.total.reviewed)?;
        }
        if self.total.aged > 0 {
            let Total { aged, standing, .. } = self.total;
            writeln!(out, "Two weeks after landing, {standing} of {aged} still stand")?;
        }
        writeln!(
            out,
            "\n{:<24} {:<9} {:>8} {:>8} {:>12} {:>10}  landed",
            "model", "role", "sessions", "minutes", "tokens", "cost"
        )?;
        for Model {
            model,
            role,
            used,
            ended,
            landed,
            ..
        } in &self.models
        {
            let (role, landed) = match role {
                Role::Writer => ("writer", format!("{landed} of {ended}")),
                Role::Reviewer => ("reviewer", String::new()),
            };
            let tokens = known(
                used.unknown_tokens,
                used.sessions,
                (used.tokens.input + used.tokens.output).to_string(),
            );
            let cost = known(
                used.unknown_cost,
                used.sessions,
                format!("${}.{:02}", used.cost / 1_000_000, used.cost % 1_000_000 / 10_000),
            );
            let (sessions, minutes) = (used.sessions, used.seconds.div_ceil(60));
            writeln!(
                out,
                "{model:<24} {role:<9} {sessions:>8} {minutes:>8} {tokens:>12} {cost:>10}  {landed}"
            )?;
        }
        Ok(())
    }
}

impl Metrics {
    /// The same numbers in Prometheus's text format, so other monitors and Grafana can show them. Only grows, if it is
    /// asked for everything since the start.
    pub fn prometheus(&self) -> String {
        let mut out = String::new();
        let mut family = |name: &str, kind: &str, help: &str, rows: Vec<(String, String)>| {
            let _ = writeln!(out, "# HELP shipru_{name} {help}\n# TYPE shipru_{name} {kind}");
            for (labels, value) in rows {
                let _ = writeln!(out, "shipru_{name}{labels} {value}");
            }
        };
        let total = &self.total;
        let ends = [
            ("landed", total.landed),
            ("already_done", total.already_done),
            ("stopped", total.stopped),
            ("withdrawn", total.withdrawn),
        ];
        let by = |name: &str, counts: &[(&str, u32)]| -> Vec<_> {
            let row = |(value, count): &(&str, u32)| (format!("{{{name}=\"{value}\"}}"), count.to_string());
            counts.iter().map(row).collect()
        };
        let one = |count: u32| vec![(String::new(), count.to_string())];
        family(
            "issues_ended_total",
            "counter",
            "Issues that ended, by how.",
            by("end", &ends),
        );
        let help = "Issues that landed without anyone's help.";
        family("issues_unaided_total", "counter", help, one(total.unaided));
        family(
            "issues_open",
            "gauge",
            "Issues taken and not ended.",
            one(total.unfinished),
        );
        let help = "Pull requests of others that got a review.";
        family("reviews_total", "counter", help, one(total.reviewed));
        let Faults { ours, draft, issue } = total.faults;
        let whose = [("shipru", ours), ("draft", draft), ("issue", issue)];
        family(
            "failures_total",
            "counter",
            "Failed steps, by whose fault.",
            by("fault", &whose),
        );

        let each = |value: fn(&Used) -> String| -> Vec<_> {
            self.models
                .iter()
                .map(|one| (one.labels(""), value(&one.used)))
                .collect()
        };
        let help = "Sessions with a model.";
        family(
            "sessions_total",
            "counter",
            help,
            each(|used| used.sessions.to_string()),
        );
        let help = "How long those took.";
        family(
            "session_seconds_total",
            "counter",
            help,
            each(|used| used.seconds.to_string()),
        );
        let help = "What those cost in US dollars, as far as it is known.";
        let cost = |used: &Used| format!("{}.{:06}", used.cost / 1_000_000, used.cost % 1_000_000);
        family("cost_usd_total", "counter", help, each(cost));
        let help = "Sessions whose cost is not known.";
        family(
            "sessions_unknown_cost_total",
            "counter",
            help,
            each(|used| used.unknown_cost.to_string()),
        );
        let tokens = self.models.iter().flat_map(|one| {
            let Tokens { input, output, cached } = one.used.tokens;
            [("input", input), ("output", output), ("cached", cached)]
                .map(|(kind, count)| (one.labels(&format!(",kind=\"{kind}\"")), count.to_string()))
        });
        let help = "Tokens, as far as they are known. The cached ones are part of the input.";
        family("tokens_total", "counter", help, tokens.collect());
        let writers = || self.models.iter().filter(|one| one.role == Role::Writer);
        let help = "Issues that ended with this model's draft.";
        let ended = writers().map(|one| (one.labels(""), one.ended.to_string())).collect();
        family("drafts_ended_total", "counter", help, ended);
        let landed = writers().map(|one| (one.labels(""), one.landed.to_string())).collect();
        family("drafts_landed_total", "counter", "Those of them that landed.", landed);
        out
    }
}

impl Model {
    fn labels(&self, more: &str) -> String {
        let name = self
            .model
            .replace('\\', r"\\")
            .replace('"', "\\\"")
            .replace('\n', r"\n");
        let role = match self.role {
            Role::Writer => "writer",
            Role::Reviewer => "reviewer",
        };
        format!("{{model=\"{name}\",role=\"{role}\"{more}}}")
    }
}

/// A sum that misses some sessions says so.
fn known(unknown: u32, sessions: u32, sum: String) -> String {
    match unknown {
        0 => sum,
        _ if unknown == sessions => "unknown".into(),
        _ => format!("over {sum}"),
    }
}

fn total(rounds: &[Round]) -> Total {
    let mut total = Total::default();
    let mut waits = vec![];
    for round in rounds {
        round.sessions.iter().for_each(|work| total.used.add(work));
        total.faults.ours += round.faults.ours;
        if round.offered {
            total.reviewed += u32::from(round.stage == Stage::Reviewed.name());
            continue;
        }
        total.taken += 1;
        total.unaided += u32::from(round.unaided);
        let landed = round.stage == Stage::Landed.name();
        *(match round.stage {
            _ if landed => &mut total.landed,
            stage if stage == Stage::AlreadyDone.name() => &mut total.already_done,
            stage if stage == Stage::Stopped.name() => &mut total.stopped,
            stage if stage == Stage::Withdrawn.name() => &mut total.withdrawn,
            _ => &mut total.unfinished,
        }) += 1;
        let stands = round.aged.and_then(Aged::stands);
        total.aged += u32::from(stands.is_some());
        total.standing += u32::from(stands == Some(true));
        waits.extend(
            round
                .ended
                .filter(|_| landed)
                .map(|ended| ended.saturating_sub(round.taken) / 1000),
        );
        total.faults.draft += round.faults.draft;
        total.faults.issue += round.faults.issue;
    }
    waits.sort_unstable();
    total.median_seconds_to_land = waits.get(waits.len() / 2).copied();
    total
}

fn models(rounds: &[Round]) -> Vec<Model> {
    let mut models: BTreeMap<(String, bool), Model> = BTreeMap::new();
    for round in rounds {
        for work in &round.sessions {
            let model = &work.agent.model;
            let known = models.entry((model.clone(), work.role == Role::Reviewer));
            let known = known.or_insert_with(|| Model {
                model: model.clone(),
                role: work.role,
                used: Used::default(),
                ended: 0,
                landed: 0,
                aged: 0,
                standing: 0,
            });
            known.used.add(work);
        }
        let last = round
            .versions
            .last()
            // Nothing to change says nothing about how well a model writes.
            .filter(|_| round.ended.is_some() && round.stage != Stage::AlreadyDone.name());
        if let Some(known) = last.and_then(|last| models.get_mut(&(last.model.clone(), false))) {
            known.ended += 1;
            known.landed += u32::from(round.stage == Stage::Landed.name());
            let stands = round.aged.and_then(Aged::stands);
            known.aged += u32::from(stands.is_some());
            known.standing += u32::from(stands == Some(true));
        }
    }
    models.into_values().collect()
}

#[cfg(test)]
mod tests {
    use shipru_core::{Agent, Cancelled, Draft, Item, ItemId, Seconds};

    use super::*;

    fn work(role: Role, model: &str, cost: Option<u64>) -> Event {
        Event::Worked(Work {
            role,
            agent: Agent {
                name: "a".into(),
                program: "p".into(),
                model: model.into(),
                family: "f".into(),
            },
            instructions: String::new(),
            took: Seconds(60),
            tokens: None,
            cost,
            findings: None,
        })
    }

    /// One event each second.
    fn entries(id: &str, events: &[Event]) -> Vec<Entry> {
        let id: ItemId = id.parse().unwrap();
        let mut before = None;
        let entry = |(at, event): (u64, &Event)| {
            let after = Item::after(before.as_ref(), event).unwrap();
            before = Some(after.clone());
            Entry {
                id: id.clone(),
                at: at * 1000,
                event: event.clone(),
                after,
            }
        };
        (0..).zip(events).map(entry).collect()
    }

    fn committed(head: &str) -> Event {
        Event::Committed {
            head: head.into(),
            files: 1,
            added: 2,
            removed: 3,
        }
    }

    #[test]
    fn a_monitor_can_not_read_a_name_or_takes_an_unknown_cost_for_none() {
        let admitted = Event::Admitted {
            label: "1".into(),
            labels: vec![],
        };
        let started = Event::Started { writer: "a".into() };
        let paid = work(Role::Writer, "a \"b\"\\c", Some(1_500_000));
        let all = entries("o/r#1", &[admitted, started, paid, work(Role::Writer, "x", None)]);
        let text = Metrics::of(&all, 0, 9000).prometheus();
        for line in [
            "# TYPE shipru_issues_ended_total counter",
            "shipru_issues_open 1",
            r#"shipru_cost_usd_total{model="a \"b\"\\c",role="writer"} 1.500000"#,
            r#"shipru_sessions_unknown_cost_total{model="x",role="writer"} 1"#,
            r#"shipru_tokens_total{model="x",role="writer",kind="input"} 0"#,
        ] {
            assert!(text.lines().any(|one| one == line), "{line} is not in\n{text}");
        }
    }

    #[test]
    fn a_draft_that_landed_after_the_label_was_put_on_again_counts_for_nobody() {
        let withdrawn = Event::Withdrawn {
            why: Cancelled::Unlabelled,
        };
        let again = |label: &str| Event::Relabelled {
            label: label.into(),
            labels: vec![],
        };
        let started = Event::Started { writer: "a".into() };
        let first = [
            Event::Admitted {
                label: "1".into(),
                labels: vec![],
            },
            started.clone(),
            work(Role::Writer, "good", Some(5)),
            committed("a"),
        ];
        let merged = Event::Merged {
            head: "a".into(),
            commit: "m".into(),
            by: MergedBy::Person,
        };
        let twice = vec![withdrawn.clone(), again("2"), withdrawn.clone(), again("3")];
        let another = work(Role::Writer, "other", Some(1));
        let next = vec![started, another, committed("b")];
        let relabelled = vec![withdrawn, again("2")];
        let drafted = [&relabelled[..], &next].concat();
        // The pull request still shows the first draft while the next one is checked.
        let failed = Event::Failed {
            fault: Fault::Draft(Draft::ReviewFindings),
            detail: String::new(),
            agent: None,
        };
        let replaced = [&[failed], &next[..], &relabelled].concat();
        let same = [&drafted[..4], &[committed("a")]].concat();
        for (between, drafts) in [(twice, 1), (drafted, 2), (replaced, 2), (same, 2)] {
            let events = [&first[..], &between, std::slice::from_ref(&merged)].concat();
            let metrics = Metrics::of(&entries("o/r#1", &events), 0, 9000);
            assert_eq!((metrics.total.landed, metrics.total.withdrawn), (1, 0));
            assert_eq!((metrics.rounds[0].edited, metrics.rounds[0].drafts), (false, drafts));
            let good = metrics.models.iter().find(|one| one.model == "good").unwrap();
            assert_eq!((good.ended, good.landed), (1, 1));
        }
    }

    #[test]
    fn a_model_looks_better_or_cheaper_than_it_was() {
        let (admitted, started) = (
            Event::Admitted {
                label: "1".into(),
                labels: vec!["bug".into()],
            },
            Event::Started { writer: "a".into() },
        );
        let failed = |fault| Event::Failed {
            fault,
            detail: String::new(),
            agent: None,
        };
        let merged = |head: &str, by| Event::Merged {
            head: head.into(),
            commit: "m".into(),
            by,
        };
        let mut all = entries(
            "o/r#1",
            &[
                admitted.clone(),
                started.clone(),
                work(Role::Writer, "cheap", Some(5)),
                committed("a"),
                failed(Fault::Draft(Draft::CheckFailed)),
                started.clone(),
                failed(Fault::Ours(Ours::AgentStopped)),
                started.clone(),
                work(Role::Writer, "good", None),
                committed("b"),
                Event::CheckPassed { head: "b".into() },
                work(Role::Reviewer, "cheap", Some(1)),
                Event::Approved {
                    head: "b".into(),
                    by: "x".into(),
                },
                Event::CaughtUp { head: "b+".into() },
                Event::CheckPassed { head: "b+".into() },
                Event::Approved {
                    head: "b+".into(),
                    by: "x".into(),
                },
                merged("b+", MergedBy::Shipru),
                Event::Aged { kept: 4, added: 9 },
            ],
        );
        all.extend(entries(
            "o/r#2",
            &[
                admitted.clone(),
                started,
                work(Role::Writer, "good", Some(7)),
                committed("c"),
                merged("other", MergedBy::Person),
            ],
        ));
        all.extend(entries("o/r#3", &[admitted]));

        let Metrics {
            total, models, rounds, ..
        } = Metrics::of(&all, 0, 9000);
        assert_eq!(
            (total.taken, total.landed, total.unaided, total.unfinished),
            (3, 2, 1, 1)
        );
        // One was looked at two weeks later, and less than half of it was left.
        assert_eq!((total.aged, total.standing), (1, 0));
        assert_eq!((total.faults.ours, total.faults.draft), (1, 1));
        // Work that failed is paid for too, and an unknown cost is not a cost of zero.
        assert_eq!(
            (total.used.cost, total.used.unknown_cost, total.used.unknown_tokens),
            (13, 1, 4)
        );
        assert_eq!(total.median_seconds_to_land, Some(16));

        let models: Vec<_> = models
            .iter()
            .map(|m| (m.model.as_str(), m.role, m.ended, m.landed))
            .collect();
        let writer = |model, ended, landed| (model, Role::Writer, ended, landed);
        assert_eq!(
            models,
            [
                writer("cheap", 0, 0),
                ("cheap", Role::Reviewer, 0, 0),
                writer("good", 2, 2)
            ]
        );

        assert_eq!((rounds[0].drafts, rounds[0].edited, rounds[1].edited), (2, false, true));
        assert_eq!(
            serde_json::to_value(&rounds[0].failures).unwrap(),
            serde_json::json!([
                { "stage": "checking", "whose": "draft", "what": "check_failed" },
                { "stage": "drafting", "whose": "ours", "what": "agent_stopped" },
            ]),
            "a failure is counted against the step after it"
        );
        assert_eq!(rounds[0].seconds.values().sum::<u64>(), 16);
        assert_eq!(rounds[2].seconds["ready"], 9, "the wait until now is missing");
        assert!(Metrics::of(&all, 1, 9000).rounds.is_empty());

        // What still goes wrong shows, and what is over doesn't.
        let stuck = &all[..7];
        let round = &Metrics::of(stuck, 0, 9000).rounds[0];
        assert_eq!((round.trouble, round.tries), (Some(Ours::AgentStopped), 1));
        assert_eq!((rounds[0].trouble, rounds[0].tries), (None, 0));
    }
}
