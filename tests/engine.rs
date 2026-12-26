//! The whole loop against a fake GitHub and fake agents.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    path::PathBuf,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};

use shipru::{
    alert::Alerts,
    engine::{
        Agent, Blocked, Change, Engine, Failure, Hub, Issue, Next, Offer, Pull, PullState, ReviewBy, Session, Settings,
        Told, Trouble, Workshop,
    },
    ledger::{Ledger, Reader},
};
use shipru_core::{
    Draft, Event, Fault, Finding, Item, ItemId, MergedBy, Ours, Role, Seconds, Stage, StopReason, Verdict, Work,
};
use tempfile::TempDir;

/// Everything outside Shipru. It outlives a crash, as GitHub does.
#[derive(Default)]
struct World(Mutex<State>);

#[derive(Default)]
struct State {
    issues: BTreeMap<ItemId, Issue>,
    offer: Option<Offer>,
    /// What it is by the end of the next review.
    pushed: Option<Offer>,
    branch: BTreeMap<ItemId, String>,
    pulls: BTreeMap<ItemId, Pull>,
    /// Items whose pull request was opened, in order.
    opened: Vec<ItemId>,
    verdicts: HashMap<String, String>,
    merging: BTreeSet<String>,
    comments: Vec<String>,
    /// Every change made on GitHub, in order.
    changes: Vec<String>,
    drafts: u32,
    asked: Vec<String>,
    /// Answers for the next checks and reviews. Empty means they pass.
    checks: Vec<Result<(), Failure>>,
    reviews: Vec<Result<Verdict, Failure>>,
    writes: Vec<Failure>,
    /// The writer says that there is nothing to change.
    already_done: bool,
    held: Vec<String>,
    /// Whose lines are in the branch.
    wrote: Vec<String>,
    /// Agents whose plan is used up.
    resting: Vec<String>,
    blocked: Vec<Blocked>,
    /// A person merges, before GitHub does what it was asked to.
    clicked: bool,
    /// GitHub merges while it is being asked not to.
    faster: bool,
    /// The issue is public and the code isn't.
    leaks: bool,
    /// Someone else pushed to the branch.
    overtaken: bool,
    /// How often GitHub still shows the pull request at the commit before the last one, and that commit.
    late: u32,
    before: Option<String>,
    /// How often a draft finds newer code to take in.
    moved: u32,
    /// What each session was allowed to cost, and how many must have begun before the first one ends.
    budgets: Vec<Option<u64>>,
    together: usize,
    /// GitHub doesn't answer.
    dark: bool,
    /// The operator's program: what it got, whether there is one, and whether it fails.
    told: Vec<Told>,
    tells: bool,
    deaf: bool,
    /// GitHub doesn't say whether a verdict is there.
    mute: bool,
    /// Crash at this call to the outside, before it or after it.
    fuse: Option<(u32, bool)>,
}

struct Crash;

const REFUSED: Trouble = Trouble {
    what: Ours::Refused,
    detail: String::new(),
};

impl World {
    fn call<T>(&self, act: impl FnOnce(&mut State) -> T) -> T {
        let mut state = self.0.lock().unwrap();
        let burnt = match &mut state.fuse {
            Some((0, before)) => Some(*before),
            Some((left, _)) => {
                *left -= 1;
                None
            }
            None => None,
        };
        if burnt == Some(true) {
            drop(state);
            resume_unwind(Box::new(Crash));
        }
        let answer = act(&mut state);
        drop(state);
        if burnt == Some(false) {
            resume_unwind(Box::new(Crash));
        }
        answer
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    fn waits(&self) -> bool {
        let state = self.state();
        state.budgets.len() < state.together
    }

    fn change(&self, what: String, act: impl FnOnce(&mut State)) -> Result<(), Trouble> {
        self.call(|state| {
            state.changes.push(what);
            act(state);
        });
        Ok(())
    }
}

impl Hub for &World {
    fn places(&self) -> Vec<String> {
        vec!["linear.app/eng".into(), "acme/app".into()]
    }
    fn ready(&self, place: &str) -> Result<Vec<(ItemId, Issue)>, Trouble> {
        if place != "acme/app" {
            return if self.state().dark { Err(REFUSED) } else { Ok(vec![]) };
        }
        Ok(self.call(|s| {
            s.issues
                .clone()
                .into_iter()
                .filter(|(_, i)| i.open && i.label.is_some())
                .collect()
        }))
    }
    fn issue(&self, id: &ItemId) -> Result<Issue, Trouble> {
        Ok(self.call(|s| s.issues[id].clone()))
    }
    fn offers(&self, _: &str) -> Result<Vec<(ItemId, Offer)>, Trouble> {
        Ok(self.call(|s| s.offer.clone().into_iter().map(|offer| (id(), offer)).collect()))
    }
    fn offer(&self, _: &ItemId) -> Result<Option<Offer>, Trouble> {
        Ok(self.call(|s| s.offer.clone()))
    }
    fn pushed(&self, id: &ItemId) -> Result<Option<String>, Trouble> {
        Ok(self.call(|s| s.branch.get(id).cloned()))
    }
    fn push(&self, id: &ItemId, head: &str, _: bool) -> Result<bool, Trouble> {
        if self.state().overtaken {
            return Ok(false);
        }
        self.change(format!("push {head}"), |s| {
            s.branch.insert(id.clone(), head.into());
            if let Some(pull) = s.pulls.get_mut(id) {
                s.before = Some(std::mem::replace(&mut pull.head, head.into()));
            }
        })?;
        Ok(true)
    }
    fn pull(&self, id: &ItemId) -> Result<Option<Pull>, Trouble> {
        Ok(self.call(|s| {
            let mut pull = s.pulls.get(id).cloned();
            if let (Some(pull), Some(before), 1..) = (&mut pull, &s.before, s.late) {
                pull.head.clone_from(before);
                s.late -= 1;
            }
            pull
        }))
    }
    fn open_pull(&self, id: &ItemId, _: &str, _: &str) -> Result<(), Trouble> {
        self.change("open pull".into(), |s| {
            s.opened.push(id.clone());
            let head = s.branch[id].clone();
            s.pulls.insert(
                id.clone(),
                Pull {
                    number: 1,
                    head,
                    state: PullState::Open,
                },
            );
        })
    }
    fn tells(&self) -> bool {
        self.state().tells
    }
    fn tell(&self, _: &ItemId, told: &Told) -> Result<(), Trouble> {
        self.call(|s| {
            if s.deaf {
                return Err(REFUSED);
            }
            s.told.push(told.clone());
            Ok(())
        })
    }
    fn has_verdict(&self, _: &ItemId, head: &str) -> Result<bool, Trouble> {
        self.call(|s| {
            if s.mute {
                Err(REFUSED)
            } else {
                Ok(s.verdicts.contains_key(head))
            }
        })
    }
    fn write_verdict(&self, _: &ItemId, head: &str, text: &str, _: &[String]) -> Result<(), Trouble> {
        self.change(format!("verdict {head}"), |s| {
            s.verdicts.insert(head.into(), text.into());
        })
    }
    fn merge_requested(&self, _: &ItemId, head: &str) -> Result<bool, Trouble> {
        Ok(self.call(|s| s.merging.contains(head)))
    }
    fn request_merge(&self, _: &ItemId, Pull { head, .. }: &Pull) -> Result<(), Trouble> {
        self.change(format!("merge {head}"), |s| {
            s.merging.insert(head.clone());
        })
    }
    fn call_off(&self, id: &ItemId) -> Result<(), Trouble> {
        self.call(|s| {
            let asked = !s.merging.is_empty() && s.pulls.get(id).is_some_and(|pull| pull.state == PullState::Open);
            if asked && s.faster {
                s.pulls.get_mut(id).unwrap().state = PullState::Merged {
                    commit: "m".into(),
                    automatic: true,
                };
            } else if asked {
                s.merging.clear();
                s.changes.push("call off".into());
            }
        });
        Ok(())
    }
    fn hand_over(&self, _: &ItemId) -> Result<(), Trouble> {
        Ok(())
    }
    fn blocked(&self, _: &ItemId, _: &str) -> Result<Option<Blocked>, Trouble> {
        Ok(self.call(|s| s.blocked.pop()))
    }
    fn leaks(&self, _: &ItemId) -> Result<bool, Trouble> {
        Ok(self.call(|s| s.leaks))
    }
    fn has_comment(&self, _: &ItemId, mark: &str) -> Result<bool, Trouble> {
        Ok(self.call(|s| s.comments.iter().any(|c| c.starts_with(mark))))
    }
    fn comment(&self, _: &ItemId, mark: &str, text: &str) -> Result<(), Trouble> {
        self.change("comment".into(), |s| s.comments.push(format!("{mark} {text}")))
    }
}

impl Workshop for &World {
    fn ready(&self, agent: &str) -> bool {
        !self.state().resting.iter().any(|name| name == agent)
    }
    fn catch_up(&self, _: &ItemId, head: &str) -> Result<String, Failure> {
        Ok(self.call(|s| {
            let newer = s.moved > 0;
            s.moved = s.moved.saturating_sub(1);
            head.to_owned() + if newer { "+" } else { "" }
        }))
    }
    fn kept(&self, _: &ItemId, _: &str, _: u64) -> Result<(u32, u32), Trouble> {
        Ok(self.call(|_| (3, 10)))
    }
    fn held(&self, _: &ItemId, _: &str) -> Result<Vec<String>, Failure> {
        Ok(self.call(|s| s.held.clone()))
    }
    fn writers(&self, _: &ItemId) -> Result<Vec<String>, Trouble> {
        Ok(self.call(|s| s.wrote.clone()))
    }
    fn changes_workflows(&self, _: &ItemId, _: &str) -> Result<bool, Failure> {
        Ok(self.call(|s| s.held.iter().any(|file| file.starts_with(".github/workflows"))))
    }
    fn write(
        &self,
        _: &ItemId,
        _: &Issue,
        writer: &str,
        findings: Option<&str>,
        budget: Option<u64>,
    ) -> Session<Change> {
        self.state().budgets.push(budget);
        while self.waits() {
            std::thread::yield_now();
        }
        self.call(|s| {
            s.asked.push(format!("{writer} writes, told {findings:?}"));
            if let Some(failure) = s.writes.pop() {
                return Session {
                    work: Some(work(writer, Role::Writer)),
                    result: Err(failure),
                };
            }
            s.drafts += 1;
            s.wrote.push(writer.into());
            Session {
                work: Some(work(writer, Role::Writer)),
                result: Ok(Change {
                    head: format!("c{}", s.drafts),
                    files: u32::from(!s.already_done),
                    added: 1,
                    removed: 0,
                }),
            }
        })
    }
    fn check(&self, _: &ItemId, _: &str) -> Result<(), Failure> {
        self.call(|s| s.checks.pop().unwrap_or(Ok(())))
    }
    fn review(&self, _: &ItemId, _: &Issue, head: &str, reviewer: &str, _: Option<u64>) -> Session<Verdict> {
        self.call(|s| {
            s.asked.push(format!("{reviewer} reviews {head}"));
            s.offer = s.pushed.take().or(s.offer.take());
            Session {
                work: Some(work(reviewer, Role::Reviewer)),
                result: s.reviews.pop().unwrap_or(Ok(Verdict::Pass)),
            }
        })
    }
}

fn work(name: &str, role: Role) -> Work {
    Work {
        role,
        agent: shipru_core::Agent {
            name: name.into(),
            program: "fake".into(),
            model: "fake".into(),
            family: "fake".into(),
        },
        instructions: String::new(),
        took: Seconds(1),
        tokens: None,
        cost: Some(2),
        findings: None,
    }
}

fn agent(name: &str, family: &str) -> Agent {
    Agent {
        name: name.into(),
        family: family.into(),
        daily_cost: None,
        daily_tokens: None,
        not_for: vec![],
    }
}

fn settings() -> Settings {
    let agents = vec![agent("one", "red"), agent("two", "blue"), agent("three", "green")];
    Settings {
        repos: vec!["acme/app".into()],
        priority_labels: vec!["P0".into(), "P1".into()],
        writers: agents[..2].to_vec(),
        choice: None,
        reviewers: agents,
        review_by: ReviewBy::OtherFamily,
        unreviewed_labels: vec!["small".into()],
        attempts: 2,
        finished_a_day: None,
        pause_file: PathBuf::new(),
        land: vec!["acme/app".into()],
        parallel: 2,
    }
}

fn id() -> ItemId {
    "acme/app#1".parse().unwrap()
}

fn ours(what: Ours) -> Failure {
    Failure {
        fault: Fault::Ours(what),
        detail: "down".into(),
    }
}

struct Setup {
    dir: TempDir,
    world: World,
    settings: Settings,
    alerts: Option<String>,
}

impl Setup {
    fn new() -> Self {
        let world = World::default();
        let issue = Issue {
            title: "Fix it".into(),
            body: String::new(),
            labels: vec!["ready".into()],
            open: true,
            blocked: false,
            label: Some("1".into()),
            problem: None,
            offered: false,
        };
        world.state().issues.insert(id(), issue);
        Self {
            dir: tempfile::tempdir().unwrap(),
            world,
            settings: settings(),
            alerts: None,
        }
    }

    fn engine(&self) -> Engine<&World, &World> {
        let ledger = Ledger::open(&self.dir.path().join("shipru.db")).unwrap();
        Engine::new(
            ledger,
            &self.world,
            &self.world,
            self.settings.clone(),
            Alerts::new(self.alerts.clone()),
        )
    }

    /// Runs until the item needs something from outside, and then lets GitHub merge what it was asked to.
    fn drive(&self) {
        let engine = self.engine();
        engine.admit().unwrap();
        for _ in 0..50 {
            match engine.step(&id()).unwrap() {
                Next::Again => {}
                Next::Finished => return,
                Next::Later => {
                    let mut state = self.world.state();
                    let head = state.pulls.get(&id()).map(|pull| pull.head.clone());
                    if !head.is_some_and(|head| state.merging.contains(&head)) {
                        return;
                    }
                    state.pulls.get_mut(&id()).unwrap().state = PullState::Merged {
                        commit: "m".into(),
                        automatic: !state.clicked,
                    };
                }
            }
        }
        panic!("it never settles");
    }

    fn item(&self) -> Item {
        Ledger::open(&self.dir.path().join("shipru.db"))
            .unwrap()
            .item(&id())
            .unwrap()
            .unwrap()
    }

    fn merged_by(&self) -> MergedBy {
        let reader = Reader::open(&self.dir.path().join("shipru.db")).unwrap();
        let mut merges = reader
            .entries()
            .unwrap()
            .into_iter()
            .filter_map(|entry| match entry.event {
                Event::Merged { by, .. } => Some(by),
                _ => None,
            });
        merges.next().unwrap()
    }

    fn changes(&self) -> Vec<String> {
        self.world.state().changes.clone()
    }
}

#[test]
fn a_crash_does_something_twice_or_never() {
    let all = ["push c1", "open pull", "verdict c1", "merge c1"];
    for before in [true, false] {
        for calls in 0.. {
            let setup = Setup::new();
            setup.world.state().fuse = Some((calls, before));
            let crashed = catch_unwind(AssertUnwindSafe(|| setup.drive())).is_err();
            setup.world.state().fuse = None;
            setup.drive();

            assert_eq!(setup.item().stage, Stage::Landed, "crash at call {calls}");
            assert_eq!(setup.merged_by(), MergedBy::Shipru, "crash at call {calls}");
            let changes: Vec<_> = setup.changes().iter().map(|c| c.replace("c2", "c1")).collect();
            assert_eq!(changes, all, "crash at call {calls}, before it: {before}");
            if !crashed {
                assert!(calls > 15, "the fuse never burnt");
                break;
            }
        }
    }
}

#[test]
fn a_pull_request_of_others_is_judged_by_its_own_kind_or_twice_or_changed() {
    let offer = |head: &str, label: &str| Offer {
        issue: Issue {
            label: Some(label.into()),
            // It excuses an issue's change, not a review that somebody asked for.
            labels: vec!["small".into()],
            offered: true,
            ..Issue::default()
        },
        head: head.into(),
        families: vec!["red".into(), "blue".into()],
    };
    for before in [true, false] {
        for calls in 0.. {
            let setup = Setup::new();
            setup.world.state().issues.clear();
            setup.world.state().offer = Some(offer("p1", "1"));
            setup.engine().admit().unwrap();
            // Its author pushed before anyone looked.
            setup.world.state().offer = Some(offer("p2", "1"));
            setup.world.state().fuse = Some((calls, before));
            let crashed = catch_unwind(AssertUnwindSafe(|| setup.drive())).is_err();
            setup.world.state().fuse = None;
            setup.drive();
            assert_eq!(setup.item().stage, Stage::Reviewed);
            let state = setup.world.state();
            assert_eq!(state.changes, ["comment"], "crash at call {calls}, before it: {before}");
            assert!(state.comments[0].contains("PASS at head p2"), "{:?}", state.comments);
            assert!(
                state.asked.iter().all(|asked| asked == "three reviews p2"),
                "{:?}",
                state.asked
            );
            if !crashed {
                break;
            }
        }
    }

    let setup = Setup::new();
    setup.world.state().issues.clear();
    setup.world.state().offer = Some(offer("p1", "1"));
    setup.world.state().reviews = vec![Ok(Verdict::Fail {
        findings: vec![Finding {
            file: "a".into(),
            line: 3,
            problem: "wrong".into(),
        }],
    })];
    setup.drive();
    // The label is still on, and only putting it on again asks for more.
    setup.world.state().offer = Some(offer("p2", "1"));
    setup.drive();
    assert_eq!(setup.world.state().comments.len(), 1);
    assert!(setup.world.state().comments[0].contains("FAIL at head p1**\n\na:3: wrong"));
    setup.world.state().offer = Some(offer("p2", "2"));
    // Its author pushes while the review runs, and in the next one says that the reviewer's family wrote it.
    setup.world.state().pushed = Some(offer("p3", "2"));
    setup.drive();
    assert_eq!(setup.world.state().comments.len(), 2);
    assert!(setup.world.state().comments[1].contains("PASS at head p3"));
    let mut own = offer("p4", "3");
    setup.world.state().offer = Some(own.clone());
    own.families.push("green".into());
    setup.world.state().pushed = Some(own);
    setup.drive();
    assert_eq!(setup.item().stage, Stage::Stopped, "nobody else may review it");
    let reader = Reader::open(&setup.dir.path().join("shipru.db")).unwrap();
    let total = shipru::metrics::Metrics::of(&reader.entries().unwrap(), 0, 0).total;
    assert_eq!((total.reviewed, total.taken, total.faults.draft), (2, 0, 0));
}

#[test]
fn a_verdict_that_the_operators_program_never_gets_or_that_names_the_wrong_reviewer() {
    let told = |pull: u64, head: &str, passed, writers: &[&str]| {
        let writers: Vec<_> = writers.iter().map(ToString::to_string).collect();
        (pull, head.to_owned(), passed, "green".to_owned(), writers)
    };
    let got = |setup: &Setup| {
        let state = setup.world.state();
        let all = state.told.iter().cloned();
        all.map(|t| (t.pull, t.head, t.passed, t.reviewer, t.writers))
            .collect::<Vec<_>>()
    };
    let setup = Setup::new();
    setup.world.state().tells = true;
    setup.world.state().deaf = true;
    setup.drive();
    assert_eq!(
        setup.changes(),
        ["push c1", "open pull"],
        "nothing merges before it knows"
    );
    setup.world.state().deaf = false;
    // Its own check is there already, from before the operator had such a program.
    setup.world.state().verdicts.insert("c1".into(), String::new());
    setup.drive();
    assert_eq!(setup.changes(), ["push c1", "open pull", "merge c1"]);
    let mut own = told(1, "c1", true, &["red"]);
    own.3 = "blue".into();
    assert_eq!(got(&setup), [own]);

    // A person opens another pull request for the same commit.
    let mut setup = Setup::new();
    setup.world.state().tells = true;
    setup.settings.land = vec![];
    setup.drive();
    setup.world.state().pulls.get_mut(&id()).unwrap().number = 2;
    setup.settings.land = vec!["acme/app".into()];
    setup.drive();
    let pulls: Vec<_> = setup.world.state().told.iter().map(|told| told.pull).collect();
    assert_eq!(pulls, [1, 2]);

    // GitHub was asked to merge before the operator had such a program.
    let setup = Setup::new();
    let step = || assert_ne!(setup.engine().step(&id()).unwrap(), Next::Finished);
    setup.engine().admit().unwrap();
    while !setup.world.state().merging.contains("c1") {
        step();
    }
    setup.world.state().tells = true;
    setup.world.state().deaf = true;
    step();
    assert_eq!(setup.changes().last().unwrap(), "call off");
    setup.world.state().deaf = false;
    setup.drive();
    assert_eq!(setup.changes().last().unwrap(), "merge c1");
    assert_eq!(setup.item().stage, Stage::Landed);

    let mut setup = Setup::new();
    setup.world.state().tells = true;
    setup.settings.review_by = ReviewBy::Off;
    setup.drive();
    assert_eq!(setup.changes(), ["push c1", "open pull", "verdict c1", "merge c1"]);
    assert!(setup.world.state().told.is_empty(), "nobody reviewed it");

    let setup = Setup::new();
    setup.world.state().tells = true;
    setup.world.state().issues.clear();
    setup.world.state().offer = Some(Offer {
        issue: Issue {
            label: Some("1".into()),
            offered: true,
            ..Issue::default()
        },
        head: "p1".into(),
        families: vec!["red".into(), "blue".into()],
    });
    setup.world.state().reviews = vec![Ok(Verdict::Fail {
        findings: vec![Finding {
            file: "a".into(),
            line: 3,
            problem: "wrong".into(),
        }],
    })];
    setup.drive();
    assert_eq!(got(&setup), [told(1, "p1", false, &["blue", "red"])]);
    assert_eq!(setup.world.state().told[0].text, "a:3: wrong");
    assert_eq!(
        setup.changes(),
        Vec::<String>::new(),
        "it takes the place of the comment"
    );
}

#[test]
fn a_crash_while_stopping_tells_the_author_twice_or_never() {
    for calls in 0.. {
        let mut setup = Setup::new();
        setup.settings.reviewers.clear();
        setup.world.state().fuse = Some((calls, false));
        let crashed = catch_unwind(AssertUnwindSafe(|| setup.drive())).is_err();
        setup.world.state().fuse = None;
        setup.drive();
        assert_eq!(setup.changes(), ["comment"], "crash at call {calls}");
        assert_eq!((setup.item().stage, setup.world.state().drafts), (Stage::Stopped, 0));
        if !crashed {
            break;
        }
    }
}

#[test]
fn an_issue_that_was_solved_already_is_drafted_until_it_stops() {
    for calls in 0.. {
        let setup = Setup::new();
        setup.world.state().already_done = true;
        // This label excuses a change that the project's check covers. No check covers this.
        let labels = vec!["small".into()];
        setup.world.state().issues.get_mut(&id()).unwrap().labels = labels;
        setup.world.state().fuse = Some((calls, false));
        let crashed = catch_unwind(AssertUnwindSafe(|| setup.drive())).is_err();
        setup.world.state().fuse = None;
        setup.drive();
        assert_eq!(setup.changes(), ["comment"], "crash at call {calls}");
        assert_eq!(setup.item().stage, Stage::AlreadyDone, "crash at call {calls}");
        let said = setup.world.state().comments[0].clone();
        assert!(said.contains("Reviewed and passed by"), "{said}");
        if !crashed {
            break;
        }
    }
}

#[test]
fn a_writer_that_says_there_is_nothing_to_do_is_believed() {
    let setup = Setup::new();
    setup.world.state().already_done = true;
    let missing = Finding {
        file: "a.rs".into(),
        line: 3,
        problem: "nothing retries".into(),
    };
    setup.world.state().reviews = vec![Ok(Verdict::Fail {
        findings: vec![missing],
    })];
    setup.drive();
    assert_eq!(
        setup.world.state().asked[1..3],
        ["two reviews c1", r#"two writes, told Some("a.rs:3: nothing retries")"#]
    );
}

#[test]
fn a_retry_opens_a_second_pull_request_or_forgets_the_findings() {
    let setup = Setup::new();
    let finding = Finding {
        file: "a.rs".into(),
        line: 3,
        problem: "off by one".into(),
    };
    setup.world.state().reviews = vec![Ok(Verdict::Fail {
        findings: vec![finding],
    })];
    setup.drive();
    assert_eq!(
        setup.changes(),
        ["push c1", "open pull", "push c2", "verdict c2", "merge c2"]
    );
    assert_eq!(
        setup.world.state().asked,
        [
            "one writes, told None",
            "two reviews c1",
            r#"two writes, told Some("a.rs:3: off by one")"#,
            "three reviews c2"
        ]
    );
}

#[test]
fn a_fail_without_a_defect_costs_the_draft_an_attempt() {
    let setup = Setup::new();
    setup.world.state().reviews = vec![Ok(Verdict::Pass), Ok(Verdict::Fail { findings: vec![] })];
    setup.drive();
    assert_eq!(setup.world.state().asked[1..], ["two reviews c1", "three reviews c1"]);
    assert_eq!((setup.item().stage, setup.item().failed_drafts), (Stage::Landed, 0));
}

#[test]
fn a_model_that_is_down_is_blamed_on_the_item() {
    let setup = Setup::new();
    setup.world.state().writes = vec![ours(Ours::Unreachable)];
    setup.drive();
    assert_eq!(
        setup.world.state().asked[..2],
        ["one writes, told None", "two writes, told None"]
    );
    assert_eq!((setup.item().stage, setup.item().failed_drafts), (Stage::Landed, 0));

    let setup = Setup::new();
    setup.world.state().writes = vec![ours(Ours::Credential), ours(Ours::Credential)];
    setup.drive();
    assert_eq!((setup.item().stage, setup.item().failed_drafts), (Stage::Drafting, 0));
}

#[test]
fn an_empty_account_costs_the_issue_a_try_or_needs_a_person_after_the_top_up() {
    let setup = Setup::new();
    setup.world.state().writes = vec![ours(Ours::Unpaid), ours(Ours::Unpaid)];
    setup.drive();
    assert_eq!((setup.item().stage, setup.item().failed_drafts), (Stage::Drafting, 0));
    // The next look comes by itself, after at most an hour.
    setup.drive();
    assert_eq!((setup.item().stage, setup.item().failed_drafts), (Stage::Landed, 0));
}

#[test]
fn a_model_reviews_its_own_lines_in_somebody_elses_draft() {
    let mut setup = Setup::new();
    // Only these two may review, so a second draft by the other one would leave nobody who wrote none of it.
    setup.settings.reviewers.truncate(2);
    let finding = Finding {
        file: "a.rs".into(),
        line: 3,
        problem: "off by one".into(),
    };
    setup.world.state().reviews = vec![Ok(Verdict::Fail {
        findings: vec![finding],
    })];
    setup.drive();
    let state = setup.world.state();
    assert_eq!(state.asked[2], r#"one writes, told Some("a.rs:3: off by one")"#);
    assert_eq!(state.asked[3], "two reviews c2");
}

#[test]
fn an_issue_stops_for_an_unknown_former_writer_although_anyone_may_review_it() {
    let setup = Setup::new();
    setup.world.state().wrote = vec!["gone".into()];
    setup.drive();
    assert_eq!(setup.item().stage, Stage::Stopped, "nobody can say who may review that");

    let mut setup = Setup::new();
    setup.settings.review_by = ReviewBy::Any;
    setup.world.state().wrote = vec!["gone".into()];
    setup.drive();
    assert_eq!(setup.item().stage, Stage::Landed);

    let setup = Setup::new();
    setup.world.state().wrote = vec!["gone".into()];
    setup.world.state().issues.get_mut(&id()).unwrap().labels = vec!["small".into()];
    setup.drive();
    assert_eq!(setup.item().stage, Stage::Landed);
}

#[test]
fn an_item_is_drafted_for_ever() {
    let setup = Setup::new();
    let broken = || {
        Err(Failure {
            fault: Fault::Draft(Draft::CheckFailed),
            detail: "test_add failed".into(),
        })
    };
    setup.world.state().checks = vec![broken(), broken()];
    setup.drive();
    assert_eq!((setup.item().stage, setup.world.state().drafts), (Stage::Stopped, 2));
    assert!(setup.world.state().comments[0].contains("test_add failed"));

    setup.world.state().issues.get_mut(&id()).unwrap().label = Some("2".into());
    setup.drive();
    assert_eq!(setup.item().stage, Stage::Landed, "labelling it again did nothing");
}

#[test]
fn an_issue_shows_private_code_to_people_who_may_not_see_it() {
    let setup = Setup::new();
    let failure = |fault| Failure {
        fault: Fault::Draft(fault),
        detail: "fn secret".into(),
    };
    setup.world.state().leaks = true;
    setup.world.state().checks = vec![Err(failure(Draft::CheckFailed)), Err(failure(Draft::CheckFailed))];
    setup.drive();
    let said = setup.world.state().comments[0].clone();
    assert!(
        said.contains("every draft failed") && !said.contains("fn secret") && !said.contains("acme/app"),
        "{said}"
    );

    let setup = Setup::new();
    setup.world.state().leaks = true;
    setup.world.state().held = vec!["src/secret.rs".into()];
    setup.drive();
    let said = setup.world.state().comments[0].clone();
    assert!(
        said.contains("only a person may merge it.") && !said.contains("secret"),
        "{said}"
    );
}

#[test]
fn a_merge_by_a_person_is_lost_when_the_label_is_put_on_again() {
    let mut setup = Setup::new();
    setup.settings.land = vec![];
    let engine = setup.engine();
    engine.admit().unwrap();
    while engine.step(&id()).unwrap() == Next::Again {}
    setup.world.state().issues.get_mut(&id()).unwrap().label = Some("2".into());
    assert_eq!(engine.step(&id()).unwrap(), Next::Again);
    // The merge closes the issue, so no listing has it any more.
    setup.world.state().issues.get_mut(&id()).unwrap().open = false;
    setup.world.state().pulls.get_mut(&id()).unwrap().state = PullState::Merged {
        commit: "m".into(),
        automatic: false,
    };
    assert_eq!(engine.step(&id()).unwrap(), Next::Finished);
    drop(engine);
    assert_eq!(setup.item().stage, Stage::Landed);
}

#[test]
fn a_merge_that_was_faster_than_its_end_is_never_recorded() {
    // The label is new, the settings no longer let it merge, or a person asks for changes: each calls the merge off.
    for end in ["label", "settings", "asked"] {
        let mut setup = Setup::new();
        let engine = setup.engine();
        engine.admit().unwrap();
        while engine.step(&id()).unwrap() == Next::Again {}
        drop(engine);
        setup.world.state().faster = true;
        match end {
            "label" => setup.world.state().issues.get_mut(&id()).unwrap().label = Some("2".into()),
            "settings" => setup.settings.land = vec![],
            _ => setup.world.state().blocked = vec![Blocked::Draft(Draft::ReviewFindings, "no".into())],
        }
        setup.drive();
        let item = setup.item();
        assert_eq!(item.stage, Stage::Landed, "{end}");
        assert_eq!(setup.world.state().drafts, 1, "{end}");
    }
}

#[test]
fn a_draft_blamed_for_what_the_newest_code_has_mended() {
    let setup = Setup::new();
    setup.world.state().moved = 1;
    setup.world.state().checks = vec![Err(Failure {
        fault: Fault::Draft(Draft::CheckFailed),
        detail: "red".into(),
    })];
    setup.drive();
    let state = setup.world.state();
    assert_eq!((state.drafts, &state.changes[0][..]), (1, "push c1+"));
}

#[test]
fn a_change_someone_else_pushed_lands_unreviewed() {
    let setup = Setup::new();
    let engine = setup.engine();
    engine.admit().unwrap();
    while engine.step(&id()).unwrap() == Next::Again {}
    drop(engine);
    setup.world.state().pulls.get_mut(&id()).unwrap().head = "theirs".into();
    setup.drive();
    assert_eq!(setup.item().stage, Stage::Stopped);
    assert!(setup.world.state().comments[0].contains("someone else"));
}

#[test]
fn work_goes_on_after_the_issue_was_closed() {
    let setup = Setup::new();
    let engine = setup.engine();
    engine.admit().unwrap();
    engine.step(&id()).unwrap();
    drop(engine);
    setup.world.state().issues.get_mut(&id()).unwrap().open = false;
    setup.drive();
    assert_eq!((setup.item().stage, setup.changes().len()), (Stage::Withdrawn, 0));
}

#[test]
fn a_change_that_a_person_wants_written_again_only_waits_to_be_merged() {
    let mut setup = Setup::new();
    setup.settings.land = vec![];
    setup.drive();
    assert_eq!((setup.item().stage, setup.world.state().drafts), (Stage::Landing, 1));
    setup.world.state().issues.get_mut(&id()).unwrap().label = Some("2".into());
    setup.drive();
    setup.drive();
    assert_eq!((setup.item().stage, setup.world.state().drafts), (Stage::Landing, 2));
}

#[test]
fn an_issue_that_was_opened_again_waits_for_ever() {
    let setup = Setup::new();
    let engine = setup.engine();
    let open = |open| setup.world.state().issues.get_mut(&id()).unwrap().open = open;
    engine.admit().unwrap();
    open(false);
    assert_eq!(engine.step(&id()).unwrap(), Next::Finished);
    open(true);
    drop(engine);
    setup.drive();
    assert_eq!(setup.item().stage, Stage::Landed);
}

#[test]
fn shipru_merges_when_a_person_should() {
    let mut setup = Setup::new();
    setup.settings.land = vec!["acme/other".into()];
    setup.drive();
    assert_eq!(setup.changes(), ["push c1", "open pull", "verdict c1"]);
    assert_eq!(setup.item().stage, Stage::Landing);
}

#[test]
fn many_items_at_once_get_mixed_up() {
    let setup = Setup::new();
    let issue = setup.world.state().issues[&id()].clone();
    for number in 2..=20 {
        setup
            .world
            .state()
            .issues
            .insert(format!("acme/app#{number}").parse().unwrap(), issue.clone());
    }
    let engine = setup.engine();
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| engine.run(&stop).unwrap());
        while setup.world.state().merging.len() < 20 {
            std::thread::yield_now();
        }
        stop.store(true, Ordering::Relaxed);
    });
    drop(engine);
    let ledger = Ledger::open(&setup.dir.path().join("shipru.db")).unwrap();
    assert_eq!(ledger.verify().unwrap()[&Stage::Landing], 20);
    assert_eq!(setup.changes().len(), 80);
}

#[test]
fn a_change_that_can_never_merge_waits_forever() {
    let setup = Setup::new();
    setup.world.state().blocked = vec![Blocked::Draft(Draft::CheckFailed, "lint failed".into())];
    setup.drive();
    let state = setup.world.state();
    assert!(
        state.asked.contains(&r#"two writes, told Some("lint failed")"#.into()),
        "{:?}",
        state.asked
    );
    assert_eq!(state.merging.iter().next_back().unwrap(), "c2");
}

#[test]
fn a_review_by_a_sibling_looks_like_an_independent_one() {
    for (family, said) in [("red", "the same family"), ("blue", "another family")] {
        let mut setup = Setup::new();
        setup.settings.review_by = ReviewBy::Any;
        setup.settings.reviewers = vec![agent("two", family)];
        setup.settings.writers.truncate(1);
        setup.drive();
        let state = setup.world.state();
        assert!(state.verdicts["c1"].contains(said), "{:?}", state.verdicts);
    }
}

#[test]
fn a_person_who_pushed_first_is_overruled_or_waited_for_for_ever() {
    let setup = Setup::new();
    setup.world.state().overtaken = true;
    setup.drive();
    assert_eq!(setup.changes(), ["comment"]);
    assert_eq!(setup.item().stage, Stage::Stopped);
}

#[test]
fn what_someone_else_pushes_or_nobody_wants_merges_because_we_had_asked() {
    for change in ["closed", "pushed", "held", "level", "red", "behind"] {
        let mut setup = Setup::new();
        let engine = setup.engine();
        engine.admit().unwrap();
        while engine.step(&id()).unwrap() == Next::Again {}
        drop(engine);
        match change {
            "closed" => setup.world.state().issues.get_mut(&id()).unwrap().open = false,
            "pushed" => setup.world.state().pulls.get_mut(&id()).unwrap().head = "theirs".into(),
            "held" => setup.world.state().held = vec!["migrations/1".into()],
            "red" => setup.world.state().blocked = vec![Blocked::Draft(Draft::CheckFailed, "red".into())],
            "behind" => setup.world.state().blocked = vec![Blocked::Behind],
            _ => setup.settings.land.clear(),
        }
        // Nothing that fails on the way may keep the merge we asked for.
        let silent = setup.world.state().blocked.is_empty();
        setup.world.state().mute = silent;
        drop(setup.engine().step(&id()));
        assert_eq!(setup.changes()[4], "call off", "{change}");
        assert!(setup.world.state().merging.is_empty());
    }
}

#[test]
fn a_push_that_github_shows_late_looks_like_someone_elses() {
    let setup = Setup::new();
    let mut state = setup.world.state();
    state.issues.get_mut(&id()).unwrap().labels = vec!["small".into()];
    state.blocked = vec![Blocked::Draft(Draft::Conflict, "it moved".into())];
    // Once while it is published, and once when it should land.
    state.late = 2;
    drop(state);
    setup.drive();
    assert_eq!(setup.item().stage, Stage::Landing);
    setup.drive();
    assert_eq!(setup.item().stage, Stage::Landed);
    assert!(setup.world.state().comments.is_empty());
}

#[test]
fn a_person_who_stops_a_merge_is_overruled() {
    let setup = Setup::new();
    setup.world.state().blocked = vec![Blocked::TakenOver];
    setup.drive();
    assert_eq!(setup.changes(), ["push c1", "open pull", "verdict c1", "comment"]);
    assert_eq!(setup.item().stage, Stage::Stopped);
}

#[test]
fn an_agent_that_works_past_its_daily_limit() {
    let mut setup = Setup::new();
    // Each session in these tests costs 2, so after one there is not enough for another.
    setup.settings.writers[0].daily_cost = Some(3);
    setup.settings.writers[1].daily_cost = Some(3);
    setup.settings.attempts = 9;
    setup.world.state().checks = vec![
        Err(Failure {
            fault: Fault::Draft(Draft::CheckFailed),
            detail: "red".into(),
        });
        9
    ];
    setup.drive();
    let asked = setup.world.state().asked.clone();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(
        asked[0].starts_with("one writes") && asked[1].starts_with("two writes"),
        "{asked:?}"
    );
}

#[test]
fn sessions_at_the_same_time_that_are_each_given_all_the_money() {
    let mut setup = Setup::new();
    for writer in &mut setup.settings.writers {
        writer.daily_cost = Some(100);
    }
    let mut state = setup.world.state();
    state.together = 2;
    let issue = state.issues[&id()].clone();
    state.issues.insert("acme/app#2".parse().unwrap(), issue);
    drop(state);
    let engine = setup.engine();
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| engine.run(&stop).unwrap());
        while setup.world.state().merging.len() < 2 {
            std::thread::yield_now();
        }
        stop.store(true, Ordering::Relaxed);
    });
    assert_eq!(setup.world.state().budgets, [Some(50), Some(50)]);
}

#[test]
fn a_shipru_that_cannot_see_its_issues_looks_healthy() {
    let setup = Setup::new();
    let seen = || {
        Reader::seen(&setup.dir.path().join("shipru.db"))
            .unwrap()
            .unwrap()
            .as_secs()
    };
    let engine = setup.engine();
    setup.world.state().dark = true;
    engine.admit().unwrap();
    assert!(seen() > 1000);
    engine.step(&id()).unwrap();
    assert_eq!(setup.world.state().drafts, 1, "what it does see waits for the rest");
    setup.world.state().dark = false;
    engine.admit().unwrap();
    assert!(seen() < 5);
}

#[test]
fn a_shipru_that_is_busy_with_a_slow_draft_looks_stuck() {
    let setup = Setup::new();
    // Its writer goes on until there are two.
    setup.world.state().together = 2;
    let engine = setup.engine();
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| engine.run(&stop).unwrap());
        while setup.world.state().budgets.is_empty() {
            std::thread::yield_now();
        }
        let ledger = setup.dir.path().join("shipru.db");
        let healthy = || Reader::seen(&ledger).unwrap().unwrap().as_secs() < 5;
        let healthy = (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            healthy()
        });
        stop.store(true, Ordering::Relaxed);
        setup.world.state().together = 0;
        assert!(healthy);
    });
}

#[test]
fn a_review_that_others_asked_for_waits_until_a_draft_ends() {
    let setup = Setup::new();
    let mut state = setup.world.state();
    let issue = state.issues.remove(&id()).unwrap();
    for other in ["acme/app#2", "acme/app#3"] {
        state.issues.insert(other.parse().unwrap(), issue.clone());
    }
    // Both writers go on until there are three.
    state.together = 3;
    drop(state);
    let engine = setup.engine();
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| engine.run(&stop).unwrap());
        while setup.world.state().budgets.len() < 2 {
            std::thread::yield_now();
        }
        setup.world.state().offer = Some(Offer {
            issue: Issue { offered: true, ..issue },
            head: "p1".into(),
            families: vec!["red".into()],
        });
        engine.admit().unwrap();
        let answered = (0..500).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            !setup.world.state().comments.is_empty()
        });
        stop.store(true, Ordering::Relaxed);
        setup.world.state().together = 0;
        assert!(answered);
    });
}

#[test]
fn a_change_to_the_rules_that_merges_by_itself_or_waits_without_a_word() {
    for lands in [true, false] {
        let mut setup = Setup::new();
        if !lands {
            setup.settings.land.clear();
        }
        setup.world.state().held = vec![".github/ci.yml".into()];
        setup.drive();
        setup.drive();
        let state = setup.world.state();
        assert!(state.merging.is_empty());
        assert_eq!(state.comments.len(), 1, "{:?}", state.comments);
        assert!(state.comments[0].contains(".github/ci.yml"));
    }
}

#[test]
fn a_workflow_that_runs_before_anyone_reviewed_it() {
    let mut setup = Setup::new();
    // Not even a label that excuses other changes.
    setup.settings.unreviewed_labels = vec!["easy".into()];
    setup.world.state().issues.get_mut(&id()).unwrap().labels = vec!["easy".into()];
    setup.world.state().held = vec![".github/workflows/ci.yml".into()];
    let finding = Finding {
        file: ".github/workflows/ci.yml".into(),
        line: 1,
        problem: "it prints a secret".into(),
    };
    setup.world.state().reviews = vec![Ok(Verdict::Fail {
        findings: vec![finding],
    })];
    setup.drive();
    setup.drive();
    let state = setup.world.state();
    assert_eq!(state.asked.iter().filter(|asked| asked.contains("reviews")).count(), 2);
    assert_eq!(state.changes, ["push c2", "open pull", "verdict c2", "comment"]);
}

#[test]
fn an_item_of_a_former_repository_is_worked_on() {
    let setup = Setup::new();
    let former: ItemId = "acme/old#1".parse().unwrap();
    let mut ledger = Ledger::open(&setup.dir.path().join("shipru.db")).unwrap();
    let labelled = Event::Admitted {
        label: "1".into(),
        labels: vec![],
    };
    ledger.record(&former, &labelled).unwrap();
    drop(ledger);

    let (engine, stop) = (setup.engine(), AtomicBool::new(false));
    std::thread::scope(|scope| {
        // The outside world doesn't know the former item and panics if asked.
        let run = scope.spawn(|| engine.run(&stop));
        while !run.is_finished() && setup.world.state().merging.is_empty() {
            std::thread::sleep(Duration::from_millis(5));
        }
        stop.store(true, Ordering::Relaxed);
        run.join().unwrap().unwrap();
    });
}

#[test]
fn a_repository_that_wants_the_newest_code_waits_for_ever_or_gets_code_nobody_reviewed() {
    let setup = Setup::new();
    setup.world.state().blocked = vec![Blocked::Behind];
    setup.world.state().moved = 1;
    setup.drive();
    let state = setup.world.state();
    assert_eq!(
        state.changes,
        [
            "push c1",
            "open pull",
            "verdict c1",
            "push c1+",
            "verdict c1+",
            "merge c1+"
        ]
    );
    assert_eq!(state.asked.len(), 3, "{:?}", state.asked);
    drop(state);
    assert_eq!(setup.item().stage, Stage::Landed);
}

#[test]
fn a_change_that_never_catches_up_is_reviewed_for_ever() {
    let setup = Setup::new();
    setup.world.state().blocked = vec![Blocked::Behind; 20];
    setup.world.state().moved = 20;
    setup.drive();
    assert_eq!(setup.item().stage, Stage::Stopped);
}

#[test]
fn a_merge_by_a_person_counts_as_unaided() {
    let by = |setup: Setup| {
        setup.drive();
        setup.merged_by()
    };
    assert_eq!(by(Setup::new()), MergedBy::Shipru);

    let clicked = Setup::new();
    clicked.world.state().clicked = true;
    assert_eq!(by(clicked), MergedBy::Person);

    // It was held, and a person put it in GitHub's queue.
    let held = Setup::new();
    held.world.state().held = vec!["a.lock".into()];
    held.drive();
    held.world.state().pulls.get_mut(&id()).unwrap().state = PullState::Merged {
        commit: "m".into(),
        automatic: true,
    };
    assert_eq!(by(held), MergedBy::Person);
}

#[test]
fn a_person_who_is_needed_hears_nothing_or_hears_it_all_the_time() {
    let inbox = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let mut setup = Setup::new();
    setup.alerts = Some(format!("http://{}", inbox.server_addr()));
    let told = std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let mut told = vec![];
            while let Ok(Some(mut request)) = inbox.recv_timeout(Duration::from_secs(1)) {
                let alert: serde_json::Value = serde_json::from_reader(request.as_reader()).unwrap();
                told.push(format!("{} {}", alert["kind"], alert["about"]).replace('"', ""));
                // It refuses one alert, which then has to come again.
                let status = if told.len() == 2 { 500 } else { 200 };
                request.respond(tiny_http::Response::empty(status)).unwrap();
            }
            told
        });
        // One session that ends too soon happens. A refused sign-in never passes by itself.
        setup.world.state().writes = vec![ours(Ours::Credential), ours(Ours::AgentStopped)];
        setup.drive();
        let alerts = Alerts::new(setup.alerts.clone());
        for _ in 0..9 {
            alerts.fault(Ours::AgentStopped, "one");
            alerts.stopped("o/r#1", StopReason::NoAgent);
        }
        reader.join().unwrap()
    });
    assert_eq!(
        told,
        [
            "fault_credential two",
            "stopped_no_agent o/r#1",
            "stopped_no_agent o/r#1",
            "fault_agent_stopped one"
        ]
    );
}

#[test]
fn a_shipru_that_finishes_too_little_says_nothing_or_calls_an_empty_queue_a_fault() {
    let inbox = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let mut setup = Setup::new();
    setup.alerts = Some(format!("http://{}", inbox.server_addr()));
    setup.settings.finished_a_day = Some(1);
    setup.settings.pause_file = setup.dir.path().join("paused");
    let told = |setup: &Setup, days: u32| {
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                let request = inbox.recv_timeout(Duration::from_millis(300)).unwrap();
                request.is_some_and(|request| request.respond(tiny_http::Response::empty(200)).is_ok())
            });
            let now = SystemTime::now() + Duration::from_secs(24 * 60 * 60) * days;
            setup.engine().keeps_up(now).unwrap();
            reader.join().unwrap()
        })
    };
    assert!(!told(&setup, 2), "the queue is empty");
    setup.engine().admit().unwrap();
    assert!(!told(&setup, 0), "it was labelled just now");
    assert!(told(&setup, 2));
    std::fs::write(&setup.settings.pause_file, "").unwrap();
    assert!(!told(&setup, 2), "it is paused");
}

#[test]
fn a_change_that_github_never_merges_is_told_to_nobody() {
    let inbox = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let mut setup = Setup::new();
    setup.alerts = Some(format!("http://{}", inbox.server_addr()));
    let engine = setup.engine();
    engine.admit().unwrap();
    while engine.step(&id()).unwrap() == Next::Again {}
    let told = |hours: u32| {
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                let mut request = inbox.recv_timeout(Duration::from_millis(300)).unwrap()?;
                let text = std::io::read_to_string(request.as_reader()).unwrap();
                request.respond(tiny_http::Response::empty(200)).unwrap();
                Some(text)
            });
            let now = SystemTime::now() + Duration::from_secs(60 * 60) * hours;
            engine.keeps_up(now).unwrap();
            reader.join().unwrap()
        })
    };
    assert_eq!(told(5), None);
    assert!(told(7).unwrap().contains(&id().to_string()));
    assert_eq!(told(7), None, "it was told already");
}

#[test]
fn a_pause_starts_new_work_or_leaves_begun_work_lying() {
    let mut setup = Setup::new();
    setup.settings.pause_file = setup.dir.path().join("paused");
    std::fs::write(&setup.settings.pause_file, "").unwrap();
    let begun: ItemId = "acme/app#2".parse().unwrap();
    let issue = setup.world.state().issues[&id()].clone();
    setup.world.state().issues.insert(begun.clone(), issue);
    let engine = setup.engine();
    engine.admit().unwrap();
    // One whose draft failed was begun too.
    setup.world.state().checks = vec![Err(Failure {
        fault: Fault::Draft(Draft::CheckFailed),
        detail: "red".into(),
    })];
    engine.step(&begun).unwrap();
    engine.step(&begun).unwrap();
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let run = scope.spawn(|| engine.run(&stop));
        while !run.is_finished() && setup.world.state().merging.is_empty() {
            std::thread::sleep(Duration::from_millis(5));
        }
        stop.store(true, Ordering::Relaxed);
        run.join().unwrap().unwrap();
    });
    assert_eq!(setup.world.state().opened, [begun]);
    assert_eq!(setup.world.state().drafts, 2);
}

#[test]
fn an_issue_is_begun_before_the_one_it_builds_on() {
    let setup = Setup::new();
    let block = |blocked| setup.world.state().issues.get_mut(&id()).unwrap().blocked = blocked;
    block(true);
    setup.engine().admit().unwrap();
    assert!(setup.engine().step(&id()).unwrap() == Next::Finished, "it was taken");
    block(false);
    setup.engine().admit().unwrap();
    block(true);
    assert_eq!(setup.engine().step(&id()).unwrap(), Next::Later);
    block(false);
    setup.drive();
    assert_eq!(setup.item().stage, Stage::Landed);
}

#[test]
fn an_urgent_issue_waits_behind_the_others_or_begun_work_is_left_lying() {
    let mut setup = Setup::new();
    setup.settings.parallel = 1;
    let issue = setup.world.state().issues.remove(&id()).unwrap();
    let mut ledger = Ledger::open(&setup.dir.path().join("shipru.db")).unwrap();
    for (number, label) in [(1, "none"), (2, "P1"), (3, "P0"), (4, "none")] {
        let id: ItemId = format!("acme/app#{number}").parse().unwrap();
        let labels = vec![label.to_owned()];
        ledger
            .record(
                &id,
                &Event::Admitted {
                    label: "1".into(),
                    labels,
                },
            )
            .unwrap();
        if number == 4 {
            ledger.record(&id, &Event::Started { writer: "one".into() }).unwrap();
        }
        setup.world.state().issues.insert(id, issue.clone());
    }
    drop(ledger);
    let (engine, stop) = (setup.engine(), AtomicBool::new(false));
    std::thread::scope(|scope| {
        let run = scope.spawn(|| engine.run(&stop));
        while !run.is_finished() && setup.world.state().opened.len() < 4 {
            std::thread::sleep(Duration::from_millis(5));
        }
        stop.store(true, Ordering::Relaxed);
        run.join().unwrap().unwrap();
    });
    let opened: Vec<_> = setup.world.state().opened.iter().map(ItemId::number).collect();
    assert_eq!(opened, [4, 3, 2, 1]);
}

#[test]
fn a_landed_change_is_never_looked_at_again_or_too_soon_or_twice() {
    let setup = Setup::new();
    setup.drive();
    assert_eq!(setup.item().stage, Stage::Landed);
    let day = Duration::from_secs(24 * 60 * 60);
    let engine = setup.engine();
    let aged = |days| {
        engine.look_back(SystemTime::now() + day * days).unwrap();
        let reader = Reader::open(&setup.dir.path().join("shipru.db")).unwrap();
        let entries = reader.entries().unwrap();
        entries
            .iter()
            .filter(|entry| matches!(entry.event, Event::Aged { .. }))
            .count()
    };
    assert_eq!((aged(13), aged(15), aged(16)), (0, 1, 1));
}

#[test]
fn a_cheap_agent_writes_what_is_too_hard_for_it_or_a_used_up_plan_is_used_on() {
    let writes = |change: &dyn Fn(&mut Agent)| {
        let mut setup = Setup::new();
        setup
            .world
            .state()
            .issues
            .get_mut(&id())
            .unwrap()
            .labels
            .push("hard".into());
        change(&mut setup.settings.writers[0]);
        setup.drive();
        setup.world.state().asked[0].clone()
    };
    assert!(writes(&|one| one.not_for = vec!["easy".into()]).starts_with("one"));
    assert!(writes(&|one| one.not_for = vec!["hard".into()]).starts_with("two"));

    let setup = Setup::new();
    setup.world.state().resting = vec!["one".into()];
    setup.drive();
    assert!(setup.world.state().asked[0].starts_with("two"));
}

#[test]
fn an_issue_pays_for_a_conflict_that_someone_else_made() {
    let conflict = || Blocked::Draft(Draft::Conflict, "no longer merges".into());
    let setup = Setup::new();
    setup.world.state().blocked = vec![conflict()];
    setup.drive();
    assert_eq!(setup.item().failed_drafts, 0);

    let setup = Setup::new();
    setup.world.state().blocked = vec![conflict(), conflict(), conflict()];
    setup.drive();
    assert_eq!(setup.item().stage, Stage::Stopped, "it is written for ever");
}

#[test]
fn a_change_that_needs_no_review_waits_for_one_or_says_that_it_had_one() {
    let setup = Setup::new();
    setup.world.state().issues.get_mut(&id()).unwrap().labels = vec!["ready".into(), "small".into()];
    setup.drive();
    let state = setup.world.state();
    assert_eq!(state.asked.len(), 1, "{:?}", state.asked);
    assert!(state.verdicts["c1"].contains("Not reviewed"), "{:?}", state.verdicts);
    assert!(state.merging.contains("c1"));
}
