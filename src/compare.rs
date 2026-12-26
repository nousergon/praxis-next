//! Which model is best at this code: each one gets issues that people already solved, starts from the code as it
//! was, and is graded by the tests of the change that solved it. Nothing here reaches GitHub.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use shipru_core::{Draft, Fault, ItemId, Ours, Work};
use tracing::{info, warn};

use crate::{
    engine::{Agent, Failure, Issue, Trouble, Workshop},
    git::{Remote, Repo},
    report,
    workshop::{Shop, Source},
};

/// Raised when a field goes or changes its meaning. A new field doesn't raise it.
const FORMAT: u32 = 1;
const DAY: u64 = 24 * 60 * 60 * 1000;
/// With fewer tasks than this, the best of two equal models is a matter of luck.
const ENOUGH: usize = 10;

/// An issue that was solved, and the commit on the default branch that did it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    /// `owner/name#7`, or `owner/tracker#7:owner/name` if the issue is not where the code is.
    issue: String,
    commit: String,
}

/// One line of the record. Lines are only ever added.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    /// Milliseconds since 1970, UTC.
    at: u64,
    issue: String,
    commit: String,
    labels: Vec<String>,
    #[serde(flatten)]
    outcome: Outcome,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Outcome {
    /// It can't tell a good change from a bad one, so no model gets it.
    Unusable { why: Unusable },
    Tried {
        work: Work,
        /// `None` if the session ended through no fault of the model's.
        solved: Option<bool>,
        /// Why not, if it wasn't.
        fault: Option<Fault>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Unusable {
    /// The change has none of the project's tests in it.
    NoTests,
    /// The change needs something that was not installed before it.
    NewDependency,
    /// The check fails with the whole change.
    BrokenAfter,
    /// The tests pass without the change.
    ProvesNothing,
}

impl Unusable {
    fn words(self) -> &'static str {
        match self {
            Self::NoTests => "the change has no tests",
            Self::NewDependency => "the change needs a new dependency",
            Self::BrokenAfter => "the check fails with the change",
            Self::ProvesNothing => "its tests pass without the change",
        }
    }
}

/// Where a model finds the code: a repository that ends where the change began, so the answer is nowhere in it.
pub struct Past(pub PathBuf);

impl Past {
    fn place(&self, repo: &str) -> PathBuf {
        self.0.join("past").join(format!("{repo}.git"))
    }
}

impl Source for Past {
    fn remote(&self, repo: &str) -> Result<Remote, Trouble> {
        Ok(Remote {
            url: format!("file://{}", self.place(repo).display()),
            token: None,
        })
    }
}

/// The record of all comparisons, in a file with one line of JSON for each result.
pub struct Book {
    file: PathBuf,
    pub records: Vec<Record>,
}

impl Book {
    pub fn open(folder: &Path) -> io::Result<Self> {
        let file = folder.join("compare.jsonl");
        let text = match fs::read_to_string(&file) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
            text => text?,
        };
        Ok(Self {
            records: lines(&text)?,
            file,
        })
    }

    fn add(&mut self, task: &Task, issue: &Issue, outcome: Outcome) -> io::Result<()> {
        let record = Record {
            at: now(),
            issue: task.issue.clone(),
            commit: task.commit.clone(),
            labels: issue.labels.clone(),
            outcome,
        };
        let line = format!("{}\n", serde_json::to_string(&record)?);
        let mut file = fs::OpenOptions::new().append(true).create(true).open(&self.file)?;
        file.write_all(line.as_bytes())?;
        file.sync_all()?;
        self.records.push(record);
        Ok(())
    }

    fn of<'a>(&'a self, task: &'a Task) -> impl Iterator<Item = &'a Outcome> {
        let same = |record: &&Record| record.issue == task.issue && record.commit == task.commit;
        self.records.iter().filter(same).map(|record| &record.outcome)
    }

    /// How often a model was graded on a task.
    fn graded(&self, task: &Task, agent: &str, model: &str) -> usize {
        self.of(task)
            .filter(|outcome| match outcome {
                Outcome::Tried { work, solved, .. } => {
                    solved.is_some() && work.agent.name == agent && work.agent.model == model
                }
                Outcome::Unusable { .. } => false,
            })
            .count()
    }

    /// What an agent may still spend today. `None` if it is at its limit.
    fn left(&self, agent: &Agent) -> Option<Option<u64>> {
        let since = now().saturating_sub(DAY);
        let (mut cost, mut tokens) = (0, 0);
        for record in self.records.iter().filter(|record| record.at >= since) {
            if let Outcome::Tried { work, .. } = &record.outcome
                && work.agent.name == agent.name
            {
                cost += work.cost.unwrap_or(0);
                tokens += work.tokens.map_or(0, |used| used.input + used.output);
            }
        }
        let over = |used, limit: Option<u64>| limit.is_some_and(|limit| used >= limit);
        if over(cost, agent.daily_cost) || over(tokens, agent.daily_tokens) {
            return None;
        }
        Some(agent.daily_cost.map(|limit| limit - cost))
    }
}

/// Reads one JSON value from each line.
fn lines<T: for<'a> Deserialize<'a>>(text: &str) -> io::Result<Vec<T>> {
    let line = |(n, line): (usize, &str)| {
        serde_json::from_str(line).map_err(|error| io::Error::other(format!("line {}: {error}", n + 1)))
    };
    text.lines().enumerate().map(line).collect()
}

/// Gives each task to each agent until it was graded `times` times. `origin` is where the real code is, and `read` finds
/// an issue's text.
/// What is on record already is not done again, so it can be stopped and started.
pub fn run<O: Source>(
    origin: &O,
    read: impl Fn(&ItemId) -> Result<Issue, Trouble>,
    shop: &Shop<Past>,
    agents: &[Agent],
    tasks: &[Task],
    times: usize,
    book: &mut Book,
) -> Result<(), Failure> {
    let mut out: BTreeSet<&str> = BTreeSet::new();
    let mut unread = Vec::new();
    for task in tasks {
        let id: ItemId = task.issue.parse().map_err(|_| wrong(&task.issue, "is not an issue"))?;
        if matches!(book.of(task).next(), Some(Outcome::Unusable { .. })) {
            continue;
        }
        let missing = |agent: &Agent| {
            let model = shop.programs.get(&agent.name).map_or("", |program| &program.model);
            times.saturating_sub(book.graded(task, &agent.name, model))
        };
        let mut sittings: Vec<_> = agents
            .iter()
            .flat_map(|agent| (0..missing(agent)).map(move |nth| (nth, agent)))
            .collect();
        sittings.sort_by_key(|(nth, _)| *nth);
        sittings.retain(|(_, agent)| !out.contains(agent.name.as_str()));
        if sittings.is_empty() || shop.stopping() {
            continue;
        }
        let issue = match read(&id) {
            Ok(issue) if !issue.title.is_empty() => issue,
            // The others can go on. It is said at the end.
            Ok(_)
            | Err(Trouble {
                what: Ours::Refused, ..
            }) => {
                unread.push(task.issue.as_str());
                continue;
            }
            Err(trouble) => return Err(trouble.into()),
        };
        let exam = match Exam::prepare(origin, shop, task, &id)? {
            Ok(exam) => exam,
            Err(why) => {
                info!(issue = task.issue, why = why.words(), "not usable");
                book.add(task, &issue, Outcome::Unusable { why }).map_err(unwritten)?;
                continue;
            }
        };
        for (_, agent) in sittings {
            let name = agent.name.as_str();
            if shop.stopping() || out.contains(name) {
                continue;
            }
            if !shop.ready(name) {
                warn!(agent = name, "its `ready_command` says no");
                out.insert(name);
                continue;
            }
            let Some(budget) = book.left(agent) else {
                warn!(agent = name, "it is at its daily limit");
                out.insert(name);
                continue;
            };
            let (work, result) = exam.sit(shop, &issue, name, budget);
            let slow = |work: &Work| u64::from(work.took.0) >= shop.limits.write.as_secs();
            let fault = result.as_ref().err().map(|failure| failure.fault);
            let solved = match fault {
                None => Some(true),
                // Nothing of ours counts against a model, but it had the same time as the others.
                Some(Fault::Ours(_)) if !work.as_ref().is_some_and(slow) => None,
                Some(_) => Some(false),
            };
            if solved.is_none() {
                // Another try now would most likely end the same way.
                warn!(agent = name, ?fault, "it can't go on");
                out.insert(name);
            }
            if let Some(work) = work {
                info!(issue = task.issue, agent = name, solved, "tried");
                book.add(task, &issue, Outcome::Tried { work, solved, fault })
                    .map_err(unwritten)?;
            }
        }
    }
    if unread.is_empty() {
        return Ok(());
    }
    Err(wrong(&unread.join(", "), "can't be found, or Shipru may not read it"))
}

/// A task that was shown to tell a good change from a bad one.
struct Exam {
    id: ItemId,
    repo: Repo,
    base: String,
    commit: String,
    /// Where the project has its tests and what says how they run. All of it comes from the change, never from a draft.
    places: Vec<String>,
    /// The test files that the change added or altered, with a space between them.
    tests: String,
    /// Every test that passes with the change.
    passed: BTreeSet<String>,
}

impl Exam {
    fn prepare<O: Source>(
        origin: &O,
        shop: &Shop<Past>,
        task: &Task,
        id: &ItemId,
    ) -> Result<Result<Self, Unusable>, Failure> {
        let project = shop
            .projects
            .get(id.repo())
            .ok_or_else(|| wrong(id.repo(), "is not in the settings"))?;
        if project.tests.is_empty() {
            return Err(wrong(id.repo(), "needs `tests` in the settings: where its tests are"));
        }
        let repo = Repo::open(&shop.dir, id.repo())?;
        repo.fetch(&origin.remote(id.repo())?)?;
        let (base, commit) = repo.step(&task.commit)?;
        repo.end_at(&base, &shop.source.place(id.repo()))?;
        let mut tests = repo.touched(&base, &commit, &project.tests)?;
        tests.retain(|file| matches!(repo.find(&format!("{commit}:{file}")), Ok(Some(_))));
        let mut exam = Self {
            id: id.clone(),
            repo,
            base,
            commit,
            places: [&project.tests[..], &project.test_settings].concat(),
            tests: tests.join(" "),
            passed: BTreeSet::new(),
        };
        let lists = project.install.iter().flat_map(|install| install.lists.clone());
        let lists: Vec<_> = lists.collect();
        if exam.tests.is_empty() {
            return Ok(Err(Unusable::NoTests));
        }
        if !exam.repo.touched(&exam.base, &exam.commit, &lists)?.is_empty() {
            return Ok(Err(Unusable::NewDependency));
        }
        let Some(passed) = exam.passed(shop, &exam.commit)? else {
            return Ok(Err(Unusable::BrokenAfter));
        };
        if passed.is_empty() {
            return Err(wrong(id.repo(), "has a check that writes no JUnit report to $REPORT"));
        }
        exam.passed = passed;
        if exam.grade(shop, &exam.base)?.is_ok() {
            return Ok(Err(Unusable::ProvesNothing));
        }
        // The whole change passes, so a draft that starts from here can too.
        shop.trust(id, &exam.base);
        Ok(Ok(exam))
    }

    /// The tests that pass here, or nothing if the check fails.
    fn passed(&self, shop: &Shop<Past>, commit: &str) -> Result<Option<BTreeSet<String>>, Failure> {
        let report = shop.check_with(&self.id, commit, &self.tests)?;
        Ok(report.ok().map(|report| passed(&report)))
    }

    /// A check that ends well proves little, because code under test can end it early. So every test that passes with
    /// the real change has to have run and passed here too.
    fn grade(&self, shop: &Shop<Past>, head: &str) -> Result<Result<(), Failure>, Failure> {
        let head = self.repo.overlay(head, &self.commit, &self.places)?;
        let report = shop.check_with(&self.id, &head, &self.tests)?;
        Ok(report.and_then(|report| {
            let passed = passed(&report);
            let missing: Vec<_> = self.passed.difference(&passed).map(String::as_str).collect();
            if missing.is_empty() {
                return Ok(());
            }
            Err(Failure {
                fault: Fault::Draft(Draft::CheckFailed),
                detail: format!("These tests did not pass: {}", missing.join(", ")),
            })
        }))
    }

    fn sit(
        &self,
        shop: &Shop<Past>,
        issue: &Issue,
        agent: &str,
        budget: Option<u64>,
    ) -> (Option<Work>, Result<(), Failure>) {
        // Whoever came before left a draft, and the next one would go on from it.
        if let Err(trouble) = self.repo.forget(&self.id.key(), &self.base) {
            return (None, Err(trouble.into()));
        }
        let session = shop.write(&self.id, issue, agent, None, budget);
        let graded = session.result.and_then(|change| self.grade(shop, &change.head)?);
        (session.work, graded)
    }
}

fn passed(report: &str) -> BTreeSet<String> {
    let tests = report::read(report).unwrap_or_default().into_iter();
    tests.filter_map(|(name, passed)| passed.then_some(name)).collect()
}

/// The user's wish that the cheapest model with a good record goes first.
#[derive(Debug, Clone)]
pub struct Choice {
    folder: PathBuf,
    /// Labels that tell one kind of issue from another. An issue is of the first kind it has.
    kinds: Vec<String>,
    /// Each agent and the model it has now. What another model did says nothing about it.
    models: BTreeMap<String, String>,
}

impl Choice {
    pub fn new(folder: PathBuf, kinds: Vec<String>, models: BTreeMap<String, String>) -> Self {
        Self { folder, kinds, models }
    }

    /// Sorts agents for an issue with these labels. First those that solved at least half of what they were given,
    /// by what a solved task cost them. Then those with too short a record, as the user wrote them. Then the rest.
    pub fn sort(&self, agents: &mut [&Agent], labels: &[String]) -> io::Result<()> {
        let kind = |labels: &[String]| self.kinds.iter().find(|kind| labels.contains(kind)).cloned();
        let wanted = kind(labels);
        let records: Vec<_> = Book::open(&self.folder)?
            .records
            .into_iter()
            .filter(|record| kind(&record.labels) == wanted)
            .collect();
        let comparison = Comparison::of(&records, &self.models);
        if comparison.tasks < ENOUGH {
            return Ok(());
        }
        let place = |agent: &Agent| {
            let one = comparison.models.iter().find(|one| one.agent == agent.name);
            one.map_or((1, false, 0), |one| {
                let bad = one.solved * 2 < one.tried;
                (
                    if bad { 2 } else { 0 },
                    one.unknown_cost > 0,
                    one.cost / u64::from(one.solved.max(1)),
                )
            })
        };
        agents.sort_by_key(|agent| place(agent));
        info!(
            kind = wanted,
            tasks = comparison.tasks,
            first = agents.first().map(|agent| &agent.name),
            "chose by record"
        );
        Ok(())
    }
}

/// Every number that compares models, computed from the record and nothing else.
#[derive(Debug, Serialize)]
pub struct Comparison<'a> {
    pub format: u32,
    /// Tasks that every model here was graded on. Only those are counted below.
    pub tasks: usize,
    /// The best first: whoever solved most, then whoever cost least.
    pub models: Vec<Standing>,
    pub records: &'a [Record],
}

#[derive(Debug, Default, Serialize)]
pub struct Standing {
    pub agent: String,
    pub model: String,
    pub tried: u32,
    pub solved: u32,
    pub seconds: u64,
    /// Millionths of a US dollar.
    pub cost: u64,
    /// Sessions whose agent did not say. The sum above leaves them out.
    pub unknown_cost: u32,
}

impl<'a> Comparison<'a> {
    /// `models` has each agent that counts, and the model it has now.
    pub fn of(records: &'a [Record], models: &BTreeMap<String, String>) -> Self {
        let mut graded: BTreeMap<(&str, &str), BTreeSet<(&str, &str)>> = BTreeMap::new();
        let tries = || {
            records.iter().filter_map(|record| match &record.outcome {
                Outcome::Tried {
                    work,
                    solved: Some(solved),
                    ..
                } if models.get(&work.agent.name) == Some(&work.agent.model) => Some((
                    (work.agent.name.as_str(), work.agent.model.as_str()),
                    (record.issue.as_str(), record.commit.as_str()),
                    work,
                    *solved,
                )),
                _ => None,
            })
        };
        for (who, task, ..) in tries() {
            graded.entry(who).or_default().insert(task);
        }
        let mut sets = graded.values().cloned();
        let first = sets.next().unwrap_or_default();
        let shared = sets.fold(first, |all, next| &all & &next);
        let mut standings: BTreeMap<_, Standing> = BTreeMap::new();
        for (who, task, work, solved) in tries() {
            let standing = standings.entry(who).or_insert_with(|| Standing {
                agent: who.0.to_owned(),
                model: who.1.to_owned(),
                ..Standing::default()
            });
            if shared.contains(&task) {
                standing.tried += 1;
                standing.solved += u32::from(solved);
                standing.seconds += u64::from(work.took.0);
                standing.cost += work.cost.unwrap_or(0);
                standing.unknown_cost += u32::from(work.cost.is_none());
            }
        }
        let mut models: Vec<_> = standings.into_values().collect();
        models.sort_by(|a, b| {
            let share = |x: &Standing, y: &Standing| u64::from(x.solved) * u64::from(y.tried);
            let cost = |x: &Standing, y: &Standing| (x.unknown_cost > 0, x.cost * u64::from(y.tried));
            share(b, a).cmp(&share(a, b)).then(cost(a, b).cmp(&cost(b, a)))
        });
        Self {
            format: FORMAT,
            tasks: shared.len(),
            models,
            records,
        }
    }
}

impl fmt::Display for Comparison<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(out, "On the {} tasks that every model was graded on:\n", self.tasks)?;
        writeln!(
            out,
            "{:<14} {:<28} {:>10} {:>9} {:>10}",
            "agent", "model", "solved", "minutes", "cost"
        )?;
        for one in &self.models {
            let cost = match one.unknown_cost {
                0 => format!("${}.{:02}", one.cost / 1_000_000, one.cost % 1_000_000 / 10_000),
                _ => "unknown".into(),
            };
            let solved = format!("{} of {}", one.solved, one.tried);
            let minutes = one.seconds.div_ceil(60);
            writeln!(
                out,
                "{:<14} {:<28} {solved:>10} {minutes:>9} {cost:>10}",
                one.agent, one.model
            )?;
        }
        if self.tasks < ENOUGH {
            writeln!(out, "\nThat is too few to choose a model by. {ENOUGH} is the least.")?;
        }
        let mut unusable = self.records.iter().filter_map(|record| match record.outcome {
            Outcome::Unusable { why } => Some((&record.issue, why)),
            Outcome::Tried { .. } => None,
        });
        if let Some(first) = unusable.next() {
            writeln!(out, "\nNot used:")?;
            for (issue, why) in std::iter::once(first).chain(unusable) {
                writeln!(out, "  {issue}: {}", why.words())?;
            }
        }
        Ok(())
    }
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
}

fn wrong(what: &str, why: &str) -> Failure {
    Failure {
        fault: Fault::Ours(Ours::Git),
        detail: format!("{what} {why}"),
    }
}

fn unwritten(error: io::Error) -> Failure {
    wrong("the record of comparisons", &format!("can't be written: {error}"))
}

#[cfg(test)]
mod tests {
    use shipru_core::{Role, Seconds};

    use super::*;

    /// One agent's results on ten tasks of a kind, `solved` of them good, each at this cost.
    fn results(agent: &str, model: &str, kind: &str, solved: usize, cost: Option<u64>) -> Vec<Record> {
        let record = |n| Record {
            at: 0,
            issue: format!("o/r#{n}"),
            commit: "c".into(),
            labels: vec![kind.into()],
            outcome: Outcome::Tried {
                work: Work {
                    role: Role::Writer,
                    agent: shipru_core::Agent {
                        name: agent.into(),
                        program: "p".into(),
                        model: model.into(),
                        family: "f".into(),
                    },
                    instructions: String::new(),
                    took: Seconds(1),
                    tokens: None,
                    cost,
                    findings: None,
                },
                solved: Some(n < solved),
                fault: None,
            },
        };
        (0..ENOUGH).map(record).collect()
    }

    #[test]
    fn a_model_is_chosen_for_its_price_alone_or_without_a_record() {
        let agents = ["dear", "bad", "new", "cheap", "unpriced"].map(|name| Agent {
            name: name.into(),
            family: "f".into(),
            daily_cost: None,
            daily_tokens: None,
            not_for: vec![],
        });
        let models = agents.iter().map(|agent| (agent.name.clone(), "now".into())).collect();
        let first = |records: &[Record], label: &str| {
            let dir = tempfile::tempdir().unwrap();
            let lines = records
                .iter()
                .map(|record| serde_json::to_string(record).unwrap() + "\n");
            fs::write(dir.path().join("compare.jsonl"), lines.collect::<String>()).unwrap();
            let choice = Choice::new(
                dir.path().into(),
                vec!["easy".into(), "hard".into()],
                BTreeMap::clone(&models),
            );
            let mut order: Vec<_> = agents.iter().collect();
            choice.sort(&mut order, &["bug".into(), label.into()]).unwrap();
            order.iter().map(|agent| agent.name.clone()).collect::<Vec<_>>()
        };
        let mut all = [
            results("dear", "now", "hard", 10, Some(10)),
            results("cheap", "now", "hard", 5, Some(4)),
            results("bad", "now", "hard", 4, Some(1)),
            results("unpriced", "now", "hard", 10, None),
            // Another model had this agent's name then.
            results("new", "before", "hard", 10, Some(1)),
        ]
        .concat();
        assert_eq!(first(&all, "hard"), ["cheap", "dear", "unpriced", "new", "bad"]);
        assert_eq!(first(&all, "easy")[0], "dear", "nothing is known about easy ones");
        all.retain(|record| record.issue != "o/r#0");
        assert_eq!(first(&all, "hard")[0], "dear", "nine tasks are too few");
    }
}
