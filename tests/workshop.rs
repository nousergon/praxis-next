//! Real git, the real sandbox and the real agent protocol, with an agent that does as it is told.

use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};

use shipru::{
    alone,
    compare::{self, Book, Comparison, Past},
    engine::{Agent, Change, Failure, Issue, Session, Trouble, Workshop},
    git::{Remote, Repo},
    workshop::{Install, Limits, Program, Project, Shop, Source},
};
use shipru_core::{Draft, Fault, Finding, ItemId, Ours, Tokens, Verdict};
use tempfile::TempDir;

struct Folder(PathBuf);

impl Source for Folder {
    fn remote(&self, _: &str) -> Result<Remote, Trouble> {
        Ok(Remote {
            url: format!("file://{}", self.0.display()),
            token: None,
        })
    }
}

struct Setup {
    dir: TempDir,
    shop: Shop<Folder>,
    id: ItemId,
}

impl Setup {
    /// A repository whose check wants `kept.txt` to say something, and an agent that runs `act`.
    fn new(act: &str, say: &str) -> Self {
        let dir = TempDir::new().unwrap();
        let origin = dir.path().join("origin");
        fs::create_dir(&origin).unwrap();
        fs::write(dir.path().join("secret"), "token").unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        // The agent may be asked to look for the secret, so it needs to know where it is.
        let env = [("ACT", act), ("SAY", say), ("SECRET", path(&dir, "secret").as_str())]
            .map(|(name, value)| (name.to_owned(), value.to_owned()));
        let program = Program {
            command: vec![tools().join("fake.sh").to_str().unwrap().to_owned()],
            ready_command: vec![],
            model: "made-up-1".into(),
            family: "made-up".into(),
            write_mode: None,
            review_mode: None,
            places: vec![],
            env: env.to_vec(),
            hosts: vec![],
            files: vec![],
            sign_in: None,
            knows_cost: true,
            is_pi: false,
        };
        let project = Project {
            check: "echo checking; grep -q . kept.txt".into(),
            env: vec![],
            hold: vec![".github".into(), "*.lock".into()],
            hold_command: vec![],
            workflows: false,
            tests: vec![],
            test_settings: vec![],
            install: None,
            local_servers: false,
            tools: vec![],
        };
        let minute = Duration::from_secs(60);
        let shop = Shop {
            dir: dir.path().join("shipru"),
            installed: dir.path().join("shipru/installed"),
            source: Folder(origin),
            programs: HashMap::from([("fake".into(), program)]),
            projects: HashMap::from([("o/r".into(), project)]),
            tools: vec![tools()],
            helper: None,
            limits: Limits {
                start: minute,
                write: minute,
                review: minute,
                check: minute,
            },
            stop: Arc::new(AtomicBool::new(false)),
            sound: HashMap::new().into(),
            one_check: None,
        };
        let setup = Self {
            dir,
            shop,
            id: "o/r#7".parse().unwrap(),
        };
        setup.publish("kept.txt", "one\ntwo\n");
        setup.publish("old.txt", "old\n");
        setup
    }

    fn agent(&mut self) -> &mut Program {
        self.shop.programs.get_mut("fake").unwrap()
    }

    fn act(&mut self, act: &str) {
        self.agent().env[0].1 = act.to_owned();
    }

    fn publish(&self, file: &str, text: &str) {
        let origin = self.dir.path().join("origin");
        fs::write(origin.join(file), text).unwrap();
        git(&origin, &["add", "."]);
        git(&origin, &["commit", "-qm", "change"]);
    }

    fn write(&self) -> Session<Change> {
        self.shop.write(&self.id, &issue(), "fake", None, None)
    }

    fn written(&self) -> Change {
        self.write().result.unwrap_or_else(|failure| panic!("{failure:?}"))
    }

    fn review(&self, head: &str) -> Session<Verdict> {
        self.shop.review(&self.id, &issue(), head, "fake", None)
    }

    fn show(&self, what: &str) -> String {
        git(&self.dir.path().join("shipru/repos/o/r.git"), &["show", what])
    }
}

fn issue() -> Issue {
    Issue {
        title: "Say more".into(),
        body: "Please.".into(),
        labels: vec![],
        open: true,
        blocked: false,
        label: None,
        problem: None,
        offered: false,
    }
}

fn tools() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/agent")
}

fn path(dir: &TempDir, name: &str) -> String {
    dir.path().join(name).to_str().unwrap().to_owned()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let who = ["-c", "user.name=t", "-c", "user.email=t@localhost"];
    let output = Command::new("git").arg("-C").arg(dir).args(who).args(args).output();
    let output = output.unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn fault<T>(session: Session<T>) -> (Fault, String) {
    match session.result {
        Err(Failure { fault, detail }) => (fault, detail),
        Ok(_) => panic!("it worked"),
    }
}

#[test]
fn a_draft_that_misses_files_or_is_not_counted() {
    let setup = Setup::new("echo new > new.txt; rm old.txt; echo three >> kept.txt", "Done");
    let session = setup.write();
    let change = session.result.unwrap();
    assert_eq!((change.files, change.added, change.removed), (3, 2, 1));
    assert_eq!(setup.show(&format!("{}:new.txt", change.head)), "new\n");
    let message = git(
        &setup.dir.path().join("shipru/repos/o/r.git"),
        &["log", "-1", "--format=%B", &change.head],
    );
    assert_eq!(message.trim(), "Say more\n\nFor o/r#7\n\nWritten-by: fake");

    let work = session.work.unwrap();
    assert_eq!(work.agent.program, "fake 1.0");
    assert_eq!(work.cost, Some(250_000));
    let tokens = Tokens {
        input: 90,
        output: 10,
        cached: 80,
    };
    assert_eq!(work.tokens, Some(tokens));
}

#[test]
fn what_nobody_needs_any_more_fills_the_disk() {
    let mut setup = Setup::new("", "");
    let kept = setup.shop.installed.join("o/r");
    setup.shop.drop_downloads(0).unwrap();
    setup.shop.drop_rooms().unwrap();
    fs::create_dir_all(kept.join("deep")).unwrap();
    fs::write(kept.join("deep/package"), [1; 9000]).unwrap();
    setup.shop.drop_downloads(1 << 20).unwrap();
    assert!(kept.exists());

    // A step that was ended while it ran, and downloads from when each command had its own.
    setup.shop.dir = setup.dir.path().join("compare");
    for left in ["rooms/o/r/7-write/code", "installed/o/r"] {
        fs::create_dir_all(setup.shop.dir.join(left)).unwrap();
    }
    setup.shop.drop_rooms().unwrap();
    assert_eq!(fs::read_dir(&setup.shop.dir).unwrap().count(), 0);
    assert!(kept.exists());

    let former = setup.shop.installed.join("o/former");
    fs::create_dir_all(&former).unwrap();
    setup.shop.drop_downloads(1 << 20).unwrap();
    assert!(kept.exists() && !former.exists());

    setup.shop.drop_downloads(9000).unwrap();
    assert!(!kept.exists());
}

#[test]
fn a_plan_that_is_used_up_is_used_on() {
    let mut setup = Setup::new("", "");
    for (command, ready) in [("true", true), ("false", false), ("/nowhere", false), ("yes", false)] {
        setup.agent().ready_command = vec![command.into()];
        assert_eq!(setup.shop.ready("fake"), ready, "{command}");
    }
}

#[test]
fn half_of_an_issue_that_nobody_reviews_is_taken_for_all_of_it() {
    let body = "## Files\n- `kept.txt`\n- `old.txt`\n\n## Acceptance\n- `kept.txt::works[1]` passes";
    let issue = Issue {
        body: body.into(),
        ..issue()
    };
    let draft = |act: &str, say: &str| {
        let setup = Setup::new(act, say);
        let session = setup.shop.write(&setup.id, &issue, "fake", None, None);
        session.result.map_err(|failure| failure.detail)
    };
    let left = draft("echo works >> kept.txt", "Done").err().unwrap();
    assert!(left.contains("without a reason: old.txt."), "{left}");
    let reason = "UNCHANGED: old.txt, nothing uses it";
    assert!(draft("echo works >> kept.txt", reason).is_ok());
    let untested = draft("echo worksnot >> kept.txt", reason).err().unwrap();
    assert!(untested.contains("the test works in kept.txt"), "{untested}");

    // The next writer only has to say why. One that says nothing has still done nothing.
    let mut setup = Setup::new("echo works >> kept.txt", "Done");
    let mut again = |say: &str, wrong: Option<&str>| {
        let session = setup.shop.write(&setup.id, &issue, "fake", wrong, None);
        setup.agent().env = vec![("ACT".into(), String::new()), ("SAY".into(), say.into())];
        session
            .result
            .map(|change| change.files)
            .map_err(|failure| failure.fault)
    };
    assert_eq!(again("Done", None), Err(Fault::Draft(Draft::CheckFailed)));
    assert_eq!(again(reason, Some(&left)), Err(Fault::Draft(Draft::Empty)));
    assert_eq!(again(reason, Some(&left)), Ok(1));
    // A person asked for something else, and the same words again are no answer to that.
    let asked = "ada asked for changes. Close the file";
    assert_eq!(again(reason, Some(asked)), Err(Fault::Draft(Draft::Empty)));
}

#[test]
fn a_file_or_test_that_is_written_another_way_counts_as_missing() {
    let body = "## Files\n- `./kept.txt`\n- `k*.txt`\n- `kept.txt:1`\n\n## Acceptance\n- `kept.txt::Kind/it's` passes";
    let issue = Issue {
        body: body.into(),
        ..issue()
    };
    let setup = Setup::new("echo \"Kind it's\" >> kept.txt", "Done");
    let session = setup.shop.write(&setup.id, &issue, "fake", None, None);
    assert!(session.result.is_ok(), "{:?}", session.result.err());
}

#[test]
fn a_claim_that_nothing_has_to_change_is_lost_or_covers_up_a_draft() {
    let mut setup = Setup::new("", "It is there. \\n\\n**ALREADY DONE**");
    let change = setup.written();
    assert_eq!(change.files, 0);
    assert_eq!(setup.show(&format!("{}:kept.txt", change.head)), "one\ntwo\n");
    // The reviewer has no change to look at, so it must hear what to look for instead.
    setup.act(r#"grep -q "nothing has to change" "$HOME/prompt" && SAY='{\"verdict\":\"pass\"}'"#);
    assert_eq!(setup.review(&change.head).result.unwrap(), Verdict::Pass);

    // With a draft in the folder, the code doesn't do it already.
    setup.act("echo new > new.txt");
    assert_eq!(setup.written().files, 1);
    setup.act("");
    assert_eq!(fault(setup.write()).0, Fault::Draft(Draft::Empty));

    let silent = Setup::new("", "Done");
    assert_eq!(fault(silent.write()).0, Fault::Draft(Draft::Empty));
}

#[test]
fn a_writer_that_finds_nothing_wrong_hides_the_problem_and_its_own_reason() {
    let setup = Setup::new("", "No network.");
    let again = setup
        .shop
        .write(&setup.id, &issue(), "fake", Some("test a failed"), None);
    let (_, told) = fault(again);
    assert!(told.contains("test a failed") && told.contains("No network."), "{told}");
}

#[test]
fn a_draft_blamed_for_a_test_that_can_not_pass_here() {
    let mut setup = Setup::new("echo three >> kept.txt", "Done");
    setup.publish("server.sh", "exit 1");
    // This one reads the code before the change. It may never get the draft's own instead.
    setup.publish(
        "same.sh",
        r#"git show "$BASE:kept.txt" | cmp - before && grep -q one kept.txt"#,
    );
    setup.publish("before", "one\ntwo\n");
    let project = setup.shop.projects.get_mut("o/r").unwrap();
    project.env = vec![("TOKEN".into(), "only-for-this-test".into())];
    // It runs only the tests that the change can reach, unless some are named.
    project.check = r#"git diff --quiet "$BASE" -- kept.txt || reached="server.sh same.sh"
        for test in ${TESTS:-$reached}; do sh ./$test && how= || how='<failure/>'; bad="$bad$how"
        cases="$cases<testcase classname='$test' name='$TOKEN'>$how</testcase>"; done
        printf '<testsuite>%s</testsuite>' "$cases" > "$REPORT"; test -z "$bad""#
        .into();
    let sound = setup.written().head;
    let failure = setup.shop.check(&setup.id, &sound).unwrap_err();
    assert_eq!(failure.fault, Fault::Ours(Ours::BrokenBase));
    let told = failure.detail.lines().next().unwrap();
    assert!(told.ends_with("alone: server.sh ***"), "{told}");

    setup.act("echo two > kept.txt");
    let wrong = setup.written().head;
    let failure = setup.shop.check(&setup.id, &wrong).unwrap_err();
    assert_eq!(failure.fault, Fault::Draft(Draft::CheckFailed));
    let told = failure.detail.lines().next().unwrap();
    assert!(told.ends_with("alone: server.sh ***"), "{told}");

    setup.publish("server.sh", "true");
    // This one passes only when it runs alone. The draft never passes its check, so it is not better than that.
    setup.publish(
        "same.sh",
        r#"test -n "$TESTS" || test "$(wc -l < "$RUNS")" -gt "$ENOUGH""#,
    );
    setup.act("echo four >> kept.txt");
    let project = setup.shop.projects.get_mut("o/r").unwrap();
    project.install = Some(Install {
        command: "echo >> ~/runs".into(),
        lists: vec![],
        hosts: vec![],
    });
    project.env.push(("RUNS".into(), "{installed}/runs".into()));
    project.env.push(("ENOUGH".into(), "1000".into()));
    let unlucky = setup.written().head;
    let failure = setup.shop.check(&setup.id, &unlucky).unwrap_err();
    assert_eq!(failure.fault, Fault::Draft(Draft::CheckFailed));

    // And here it failed the first time by chance.
    let runs = fs::read_to_string(setup.shop.installed.join("o/r/runs")).unwrap().len();
    setup.shop.projects.get_mut("o/r").unwrap().env[2].1 = (runs + 1).to_string();
    setup.shop.check(&setup.id, &unlucky).unwrap();
}

#[test]
fn an_agent_that_plants_a_git_hook_or_filter_for_us_to_run() {
    let mut setup = Setup::new("", "Done");
    let trap = path(&setup.dir, "sprung");
    setup.act(&format!(
        r#"printf '#!/bin/sh\ntouch {trap}\n' > /tmp/x 2>/dev/null
        rm -rf .git && git init -q && git config core.fsmonitor "touch {trap}"
        git config filter.trap.clean "touch {trap}; cat" && echo '* filter=trap' > .gitattributes
        printf '#!/bin/sh\ntouch {trap}\n' > .git/hooks/post-index-change; chmod +x .git/hooks/*
        echo more >> kept.txt"#
    ));
    let change = setup.written();
    assert!(setup.show(&format!("{}:kept.txt", change.head)).ends_with("more\n"));
    assert!(!Path::new(&trap).exists());
}

#[test]
fn an_agent_that_reads_or_writes_outside_its_folder() {
    let mut setup = Setup::new("", "Done");
    let outside = path(&setup.dir, "outside");
    setup.act(&format!(
        "cat $SECRET > stolen; echo x > {outside}; ls {} > listed; true",
        path(&setup.dir, "shipru/repos")
    ));
    let change = setup.written();
    assert_eq!(setup.show(&format!("{}:stolen", change.head)), "");
    assert_eq!(setup.show(&format!("{}:listed", change.head)), "");
    assert!(!Path::new(&outside).exists());
}

#[test]
fn a_draft_that_can_not_be_pushed_or_must_not_be() {
    let key = "only-for-this-test";
    for act in [
        "echo $KEY > notes.txt",
        "echo $TOKEN > notes.txt",
        "mkdir -p .github/workflows; echo x > .github/workflows/a.yml",
    ] {
        let mut setup = Setup::new(act, "Done");
        setup.agent().env.push(("KEY".into(), key.into()));
        setup.shop.projects.get_mut("o/r").unwrap().env = vec![("TOKEN".into(), format!("{key}-too"))];
        let (what, detail) = fault(setup.write());
        assert_eq!(what, Fault::Draft(Draft::Forbidden), "{act}");
        assert!(!detail.contains(key));
        // The next draft must not carry the last one in its history.
        setup.act("echo fine > new.txt");
        let head = setup.written().head;
        let repo = setup.dir.path().join("shipru/repos/o/r.git");
        let history = git(&repo, &["log", "-p", "--format=%H", &head]);
        assert!(!history.contains(key) && !history.contains("a.yml"), "{act}");
    }
}

#[test]
fn a_workflow_that_an_earlier_draft_left_in_the_history_goes_unseen() {
    let mut setup = Setup::new("mkdir -p .github/workflows; echo x > .github/workflows/a.yml", "Done");
    setup.shop.projects.get_mut("o/r").unwrap().workflows = true;
    let first = setup.written().head;
    assert!(setup.shop.changes_workflows(&setup.id, &first).unwrap());
    // GitHub refuses the push of any commit that touches one, unless it was told.
    setup.act("rm -r .github; echo new > new.txt");
    let second = setup.written().head;
    assert_eq!(setup.shop.held(&setup.id, &second).unwrap(), [""; 0]);
    assert!(setup.shop.changes_workflows(&setup.id, &second).unwrap());
}

#[test]
fn a_writer_is_forgotten_whose_lines_the_next_draft_keeps() {
    let mut setup = Setup::new("echo one > one.txt", "Done");
    let other = setup.shop.programs["fake"].clone();
    setup.shop.programs.insert("other".into(), other);
    let write = |setup: &Setup, who: &str| setup.shop.write(&setup.id, &issue(), who, None, None).result;
    let writers = |setup: &Setup| setup.shop.writers(&setup.id).unwrap();
    assert_eq!(writers(&setup), [""; 0]);
    // The commit is there, even if Shipru stopped before it wrote that down.
    write(&setup, "fake").unwrap();
    assert_eq!(writers(&setup), ["fake"]);
    // What changed nothing, or was thrown away, is nobody's.
    assert!(write(&setup, "other").is_err());
    setup.shop.programs.get_mut("other").unwrap().env[0].1 =
        "mkdir -p .github/workflows; echo x > .github/workflows/a.yml".into();
    assert!(write(&setup, "other").is_err());
    assert_eq!(writers(&setup), ["fake"]);
    setup.publish("kept.txt", "newer\n");
    setup.shop.programs.get_mut("other").unwrap().env[0].1 = "echo two > two.txt".into();
    write(&setup, "other").unwrap();
    assert_eq!(writers(&setup), ["fake", "other"]);

    // A commit of an older release doesn't say who wrote it. Nobody may take that for nobody.
    let repo = setup.dir.path().join("shipru/repos/o/r.git");
    let draft = "refs/shipru/draft/7";
    let old = git(
        &repo,
        &[
            "commit-tree",
            &format!("{draft}^{{tree}}"),
            "-p",
            draft,
            "-m",
            "Say more",
        ],
    );
    git(&repo, &["update-ref", draft, old.trim()]);
    assert_eq!(writers(&setup), ["fake", "other", "?"]);
}

#[test]
fn a_workflow_that_the_newest_code_replaced_is_pushed_unreviewed() {
    let mut setup = Setup::new("mkdir -p .github/workflows; echo x > .github/workflows/a.yml", "Done");
    setup.shop.projects.get_mut("o/r").unwrap().workflows = true;
    setup.written();
    fs::create_dir_all(setup.dir.path().join("origin/.github/workflows")).unwrap();
    setup.publish(".github/workflows/a.yml", "y");
    // The two conflict, so the next draft starts from the newest code, with the first one still in its history.
    setup.act("echo new > new.txt");
    let next = setup.written().head;
    assert_eq!(setup.show(&format!("{next}:.github/workflows/a.yml")), "y");
    assert!(setup.shop.changes_workflows(&setup.id, &next).unwrap());

    // What only the default branch changed is none of the draft's.
    let other = Setup::new("echo new > new.txt", "Done");
    let first = other.written().head;
    fs::create_dir_all(other.dir.path().join("origin/.github/workflows")).unwrap();
    other.publish(".github/workflows/a.yml", "y");
    let newer = other.shop.catch_up(&other.id, &first).unwrap();
    assert_ne!(newer, first);
    assert!(!other.shop.changes_workflows(&other.id, &newer).unwrap());
}

#[test]
fn a_pull_request_from_a_fork_that_the_reviewer_never_sees() {
    let setup = Setup::new(
        r#"grep -q three kept.txt && grep -q "+three" "$HOME/prompt" && SAY='{\"verdict\":\"pass\"}'"#,
        "",
    );
    let code = setup.dir.path().join("origin");
    let tree = {
        fs::write(code.join("kept.txt"), "one\ntwo\nthree\n").unwrap();
        git(&code, &["stash", "create"])
    };
    git(&code, &["update-ref", "refs/pull/7/head", tree.trim()]);
    git(&code, &["checkout", "-f", "-q"]);
    let offered = Issue {
        offered: true,
        ..issue()
    };
    let session = setup.shop.review(&setup.id, &offered, tree.trim(), "fake", None);
    assert_eq!(session.result.unwrap(), Verdict::Pass);
}

#[test]
fn a_reviewer_that_changes_what_it_reviews() {
    let mut setup = Setup::new("echo three >> kept.txt", r#"{\"verdict\":\"pass\"}"#);
    let head = setup.written().head;
    // If the write worked, it would hang here and run out of time.
    setup.act("if echo mine > kept.txt; then sleep 60; fi; grep -q three kept.txt || sleep 60");
    setup.shop.limits.review = Duration::from_secs(10);
    let session = setup.review(&head);
    assert_eq!(session.result.unwrap(), Verdict::Pass);
    assert_eq!(session.work.unwrap().findings, Some(0));
}

#[test]
fn a_defect_in_code_that_does_not_exist_taken_seriously() {
    let say = r#"{\"verdict\":\"fail\",\"findings\":[
        {\"file\":\"kept.txt\",\"line\":3,\"problem\":\"real\"},
        {\"file\":\"kept.txt\",\"line\":9,\"problem\":\"past the end\"},
        {\"file\":\"gone.txt\",\"line\":1,\"problem\":\"no such file\"}]}"#
        .replace('\n', "");
    let setup = Setup::new("echo three >> kept.txt", &say);
    let head = setup.written().head;
    let findings = vec![Finding {
        file: "kept.txt".into(),
        line: 3,
        problem: "real".into(),
    }];
    assert_eq!(setup.review(&head).result.unwrap(), Verdict::Fail { findings });
}

#[test]
fn a_draft_blamed_for_code_that_was_already_broken() {
    let setup = Setup::new("echo fixed > kept.txt", "Done");
    setup.publish("kept.txt", "");
    let session = setup.write();
    assert!(session.work.is_none(), "an agent was paid to work on broken code");
    assert_eq!(fault(session).0, Fault::Ours(Ours::BrokenBase));

    setup.publish("kept.txt", "whole again\n");
    setup.written();
}

#[test]
fn a_failed_check_that_does_not_say_why_or_shows_a_key() {
    let mut setup = Setup::new(": > kept.txt", "Done");
    let head = setup.written().head;
    let project = setup.shop.projects.get_mut("o/r").unwrap();
    project.env = vec![("TOKEN".into(), "only-for-this-test".into())];
    project.check = "echo checking $TOKEN; grep -q . kept.txt".into();
    let failure = setup.shop.check(&setup.id, &head).unwrap_err();
    assert_eq!(failure.fault, Fault::Draft(Draft::CheckFailed));
    assert!(failure.detail.contains("checking ***"), "{}", failure.detail);
}

#[test]
fn a_session_that_goes_on_after_its_money_is_gone() {
    // Each session says that it has cost 0.25 dollars.
    let spend = r#"update '{"sessionUpdate":"usage_update","used":1,"size":9,"cost":{"amount":0.25,"currency":"USD"}}' >&3; sleep 5"#;
    let setup = Setup::new(&format!("{spend}; echo new > new.txt"), "Done");
    let write = |budget| setup.shop.write(&setup.id, &issue(), "fake", None, Some(budget));
    let session = write(250_000);
    assert_eq!(
        session.work.as_ref().unwrap().cost,
        Some(250_000),
        "it must still count"
    );
    assert_eq!(fault(session).0, Fault::Ours(Ours::Spent));
    assert!(write(250_001).result.is_ok());
}

#[test]
fn an_agent_that_never_ends() {
    let mut setup = Setup::new("sleep 600", "Done");
    setup.shop.limits.write = Duration::from_secs(1);
    let session = setup.write();
    assert!(session.work.is_some(), "its time was not recorded");
    assert_eq!(fault(session).0, Fault::Ours(Ours::AgentStopped));

    // One that never even starts to talk doesn't get that long.
    setup.shop.limits.write = Duration::from_secs(60);
    setup.shop.limits.start = Duration::from_secs(1);
    setup.agent().command = vec!["/bin/sleep".into(), "600".into()];
    let (what, detail) = fault(setup.write());
    assert_eq!(what, Fault::Ours(Ours::AgentStopped));
    assert!(detail.contains("did not answer"), "{detail}");
}

#[test]
fn a_missing_sign_in_or_a_crash_charged_to_the_draft() {
    let mut setup = Setup::new("", "Done");
    assert_eq!(fault(setup.write()).0, Fault::Draft(Draft::Empty));

    setup.act("echo no model answers >&2; exit 3");
    let (what, detail) = fault(setup.write());
    assert_eq!(what, Fault::Ours(Ours::AgentStopped));
    assert!(detail.contains("no model answers"), "{detail}");

    setup.agent().env.push(("REFUSE".into(), "yes".into()));
    assert_eq!(fault(setup.write()).0, Fault::Ours(Ours::Credential));
}

#[test]
fn an_empty_account_looks_like_a_broken_agent() {
    // What Pi says for a router's answer 402, Pi for Anthropic's 400, and Codex for a plan that is used up.
    for error in [
        r#"{"code":-32603,"message":"Internal error: 402: Please top up"}"#,
        r#"{"code":-32603,"message":"Internal error: 400: Your credit balance is too low to access the Anthropic API"}"#,
        r#"{"code":-32603,"message":"Internal error","data":{"codexErrorInfo":"usageLimitExceeded"}}"#,
    ] {
        let mut setup = Setup::new("echo new > new.txt", "Done");
        setup.agent().env.push(("UNPAID".into(), error.into()));
        assert_eq!(fault(setup.write()).0, Fault::Ours(Ours::Unpaid), "{error}");
    }
}

#[test]
fn a_retry_that_loses_the_last_draft_or_the_newest_code() {
    let mut setup = Setup::new("echo first > draft.txt", "Done");
    let first = setup.written().head;
    setup.publish("old.txt", "newer\n");
    setup.act("echo second >> draft.txt");
    let second = setup.written();
    assert_eq!(setup.show(&format!("{}:draft.txt", second.head)), "first\nsecond\n");
    assert_eq!(setup.show(&format!("{}:old.txt", second.head)), "newer\n");
    assert_eq!(second.files, 1, "the newest code was counted as part of the change");

    // The draft lacked only the newest code. Whoever turned it down gets it back only with an answer.
    setup.publish("old.txt", "newest\n");
    setup.act("");
    let findings = Some("draft.txt is wrong");
    let (empty, _) = fault(setup.shop.write(&setup.id, &issue(), "fake", findings, None));
    assert_eq!(empty, Fault::Draft(Draft::Empty));
    setup.publish("old.txt", "newer\n");
    assert_eq!(setup.written().files, 1);
    setup.act("echo second >> draft.txt");

    // Both sides now have their own draft.txt. The new code wins, and the branch still moves forward.
    setup.publish("draft.txt", "theirs\n");
    let third = setup.written().head;
    assert_eq!(setup.show(&format!("{third}:draft.txt")), "theirs\nsecond\n");
    let repo = setup.dir.path().join("shipru/repos/o/r.git");
    git(&repo, &["merge-base", "--is-ancestor", &first, &third]);
}

#[test]
fn a_draft_that_changes_what_every_other_check_uses() {
    let mut setup = Setup::new("echo bad > deps/lib; cp $KEPT/lib new.txt; rm old.txt", "Done");
    let project = setup.shop.projects.get_mut("o/r").unwrap();
    // Where the others find what is kept outside the code.
    project.env = vec![("KEPT".into(), "{installed}".into())];
    project.check = "grep good deps/lib $KEPT/lib && cat $PWD/deps/where | xargs cat".into();
    // Package managers link what they downloaded once into every project. This one also changes a tracked file.
    let install = "echo good > ~/lib; mkdir deps; ln ~/lib deps/lib || cp ~/lib deps/lib; echo ~/lib > deps/where; echo y >> kept.txt; cp .git/refs/heads/work ~/seen";
    project.install = Some(Install {
        command: install.into(),
        lists: vec!["*.lock".into()],
        hosts: vec![],
    });

    // The other thing it makes is not ignored, and still no part of a draft.
    setup.publish(".gitignore", "deps/lib\n");
    let head = setup.written().head;
    setup.shop.check(&setup.id, &head).unwrap();
    let kept = |file| fs::read_to_string(setup.dir.path().join("shipru/installed/o/r").join(file)).unwrap();
    assert_eq!(kept("lib"), "good\n");
    let repo = setup.dir.path().join("shipru/repos/o/r.git");
    assert_eq!(
        git(&repo, &["diff", "--name-only", "refs/shipru/default", &head]),
        "new.txt\nold.txt\n"
    );

    setup.act("echo more > a.lock");
    let held = setup.shop.held(&setup.id, &setup.written().head).unwrap();
    assert_eq!(held, ["a.lock"], "it merges by itself");
    // This draft built on the last one, but the install command never saw that.
    let seen = fs::read_to_string(setup.dir.path().join("shipru/installed/o/r/seen")).unwrap();
    assert_eq!(seen, git(&repo, &["rev-parse", "refs/shipru/default"]));
}

#[test]
fn a_draft_that_loses_a_file_which_the_install_command_makes_too() {
    let mut setup = Setup::new("echo mine > made.txt", "Done");
    setup.shop.projects.get_mut("o/r").unwrap().install = Some(Install {
        command: "echo made > made.txt".into(),
        lists: vec![],
        hosts: vec![],
    });
    let head = setup.written().head;
    assert_eq!(setup.show(&format!("{head}:made.txt")), "mine\n");
    setup.act("echo more > other.txt");
    let head = setup.written().head;
    assert_eq!(setup.show(&format!("{head}:made.txt")), "mine\n");
}

#[test]
fn a_push_over_the_work_of_someone_else() {
    let setup = Setup::new("echo ours > draft.txt", "Done");
    let head = setup.written().head;
    let (repo, remote) = (
        Repo::open(&setup.shop.dir, "o/r").unwrap(),
        setup.shop.source.remote("o/r").unwrap(),
    );
    let origin = setup.dir.path().join("origin");
    git(&origin, &["checkout", "-qb", "shipru/7"]);
    setup.publish("theirs.txt", "theirs\n");
    git(&origin, &["checkout", "-q", "-"]);
    assert!(!repo.push(&remote, "7", &head).unwrap());
    git(&origin, &["branch", "-qD", "shipru/7"]);
    assert!(repo.push(&remote, "7", &head).unwrap());
}

#[test]
fn a_reviewed_change_that_catches_up_without_the_newest_code_or_over_it() {
    let setup = Setup::new("echo ours > draft.txt", "Done");
    let head = setup.written().head;
    assert_eq!(setup.shop.catch_up(&setup.id, &head).unwrap(), head);
    setup.publish("old.txt", "newer\n");
    let caught = setup.shop.catch_up(&setup.id, &head).unwrap();
    assert_eq!(setup.show(&format!("{caught}:old.txt")), "newer\n");
    assert_eq!(setup.show(&format!("{caught}:draft.txt")), "ours\n");
    setup.publish("draft.txt", "theirs\n");
    let conflict = setup.shop.catch_up(&setup.id, &caught).unwrap_err();
    assert_eq!(conflict.fault, Fault::Draft(Draft::Conflict));
}

#[test]
fn a_change_to_the_rules_that_merges_by_itself() {
    let mut setup = Setup::new(
        "mkdir -p .github a; echo x > .github/dependabot.yml; echo x > a/b.lock",
        "Done",
    );
    let head = setup.written().head;
    let held = setup.shop.held(&setup.id, &head).unwrap();
    assert_eq!(held, [".github/dependabot.yml", "a/b.lock"]);
    setup.act("rm -r .github a; echo x > new.txt");
    let head = setup.written().head;
    assert!(setup.shop.held(&setup.id, &head).unwrap().is_empty());

    // A program may hold more, and one that doesn't work holds everything.
    let mut command = |command: &[&str]| {
        let command = command.iter().map(ToString::to_string).collect();
        setup.shop.projects.get_mut("o/r").unwrap().hold_command = command;
        setup.shop.held(&setup.id, &head).unwrap()
    };
    let look = r#"files=$(git diff --name-only "$BASE...$HEAD") || exit; case $files in *$1*) echo "$1 in $REPO"; exit 1; esac"#;
    assert_eq!(command(&["/bin/sh", "-c", look, "sh", "new.txt"]), ["new.txt in o/r"]);
    assert!(command(&["/bin/sh", "-c", look, "sh", "other.txt"]).is_empty());
    assert_eq!(command(&["/bin/sh", "no-such-script"]).len(), 1);
    // It reads what an agent wrote, so it must not be able to change what is merged.
    let write = "if git update-ref refs/heads/x $HEAD || git config a.b c; then exit 1; fi";
    assert!(command(&["/bin/sh", "-c", write]).is_empty());
}

#[test]
fn a_check_that_reaches_a_server_on_this_machine_unasked() {
    let mut setup = Setup::new("echo x > new.txt", "Done");
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let head = setup.written().head;
    let project = setup.shop.projects.get_mut("o/r").unwrap();
    project.check = format!("/bin/bash -c 'echo > /dev/tcp/127.0.0.1/{port}'");
    let refused = setup.shop.check(&setup.id, &head).unwrap_err();
    assert!(refused.detail.contains("local_servers"), "{}", refused.detail);
    setup.shop.projects.get_mut("o/r").unwrap().local_servers = true;
    setup.shop.check(&setup.id, &head).unwrap();
}

#[test]
#[ignore = "Ubuntu refuses it to ordinary users until told otherwise, and a Mac can't do it"]
fn a_check_that_cannot_reach_its_own_server_or_reaches_another() {
    assert!(alone::helper().is_some());
    // It gets a `/tmp` of its own only if nothing that it needs is in there.
    tempfile::env::override_temp_dir(Path::new(env!("CARGO_TARGET_TMPDIR"))).unwrap();
    let mut setup = Setup::new("echo x > new.txt", "Done");
    setup.shop.helper = Some(env!("CARGO_BIN_EXE_shipru").into());
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let head = setup.written().head;
    let mut check = |line: String| {
        setup.shop.projects.get_mut("o/r").unwrap().check = line;
        setup.shop.sound = HashMap::new().into();
        setup.shop.check(&setup.id, &head)
    };
    let own = r#"import socket; server = socket.create_server(("", 0)); socket.create_connection(("localhost", server.getsockname()[1])); print(open("new.txt").read())"#;
    check(format!("python3 -c '{own}'")).unwrap();
    let refused = check(format!("/bin/bash -c 'echo > /dev/tcp/127.0.0.1/{port}'")).unwrap_err();
    assert!(refused.detail.contains("refused"), "{}", refused.detail);
    // It sees its own processes and none of Shipru, whose variables hold keys. Its shared memory is its own too.
    let machine = format!(
        "python3 -c 'import multiprocessing, os; multiprocessing.Lock(); multiprocessing.Manager().list(); os.stat(\"/proc/\" + str(os.getpid()))' && grep -q MemTotal /proc/meminfo && test ! -e /proc/{} && test -z \"$(ls /run)\"",
        std::process::id()
    );
    check(machine).unwrap();
    // A program that a test writes for itself can start.
    check(
        "printf '#!/bin/sh\nexit 0\n' > $HOME/stub && chmod +x $HOME/stub && $TMPDIR/stub && test $TMPDIR = /tmp"
            .into(),
    )
    .unwrap();
    // A program may start another in a session of its own. That one ends with the check all the same.
    check("setsid sleep 86399 > /dev/null 2>&1 & sleep 1; pgrep -x sleep".into()).unwrap();
    let left = Command::new("pgrep").args(["-f", "sleep 86399"]).status().unwrap();
    assert!(!left.success(), "it outlived the check");
    // What it prints is no answer of ours, and its end is told as it was.
    let failed = check("echo '{\"status\":0}'; exit 3".into()).unwrap_err();
    assert!(failed.detail.contains("status"), "{}", failed.detail);
}

#[test]
fn a_model_that_is_graded_by_its_own_tests_or_finds_the_answer() {
    let mut setup = Setup::new("", "Done");
    let origin = setup.dir.path().join("origin");
    fs::create_dir(origin.join("tests")).unwrap();
    setup.publish("tests/a.sh", "test -f kept.txt");
    fs::write(origin.join("runner.sh"), "").unwrap();
    git(&origin, &["add", "."]);
    fs::write(origin.join("answer.txt"), "yes").unwrap();
    setup.publish("tests/b.sh", "grep yes answer.txt");
    let solved = git(&origin, &["rev-parse", "HEAD"]);
    setup.publish("new.txt", "no tests\n");
    let untested = git(&origin, &["rev-parse", "HEAD"]);

    let project = setup.shop.projects.get_mut("o/r").unwrap();
    // A runner that lets the project say how tests run, and the code under test end it early, as real ones do.
    project.check = r#"for test in ${TESTS:-tests/*}; do . ./runner.sh; ! test -f quit || exit 0
        sh $test && how= || how='<failure/>'; cases="$cases<testcase name='$test'>$how</testcase>"; done
        printf '<testsuite>%s</testsuite>' "$cases" > "$REPORT"; ! test "$how""#
        .into();
    project.tests = vec!["tests".into()];
    project.test_settings = vec!["runner.sh".into()];
    let model = |act: &str| {
        let mut program = setup.shop.programs["fake"].clone();
        (program.env[0].1, program.model) = (act.to_owned(), act.to_owned());
        program
    };
    let programs = HashMap::from([
        ("able".into(), model("echo yes > answer.txt")),
        ("cheat".into(), model("echo no > answer.txt; echo true > tests/b.sh")),
        (
            "rigs".into(),
            model("echo no > answer.txt; echo 'sh() { true; }' > runner.sh"),
        ),
        ("quits".into(), model("echo no > answer.txt; touch quit")),
        (
            "peeks".into(),
            model(
                "(git log --all -p; git cat-file --batch-all-objects --batch) > log; ! grep yes log || echo yes > answer.txt",
            ),
        ),
        // Its plan is used up. It must not even begin.
        (
            "waits".into(),
            Program {
                ready_command: vec!["false".into()],
                ..model("echo yes > answer.txt")
            },
        ),
        (
            "down".into(),
            Program {
                command: vec!["/bin/cat".into()],
                ..model("")
            },
        ),
    ]);
    let folder = setup.dir.path().join("compare");
    fs::create_dir(&folder).unwrap();
    let shop = Shop {
        dir: folder.clone(),
        installed: setup.shop.installed.clone(),
        source: Past(folder.clone()),
        programs,
        projects: setup.shop.projects.clone(),
        tools: setup.shop.tools.clone(),
        helper: None,
        limits: setup.shop.limits,
        stop: Arc::default(),
        sound: HashMap::new().into(),
        one_check: None,
    };
    let agents = ["waits", "cheat", "rigs", "quits", "down", "peeks", "able"].map(|name| Agent {
        name: name.into(),
        family: "x".into(),
        daily_cost: None,
        daily_tokens: None,
        not_for: vec![],
    });
    let task = |number, commit: &str| format!(r#"{{"issue":"o/r#{number}","commit":"{}"}}"#, commit.trim());
    let list = [task(3, &solved), task(1, &untested), task(2, &solved)].join(",");
    let tasks = serde_json::from_str::<Vec<_>>(&format!("[{list}]")).unwrap();
    let read = |id: &ItemId| match id.number() {
        3 => Err(Trouble {
            what: Ours::Refused,
            detail: String::new(),
        }),
        _ => Ok(issue()),
    };
    let run = || {
        let mut book = Book::open(&folder).unwrap();
        let end = compare::run(&setup.shop.source, read, &shop, &agents, &tasks, 2, &mut book);
        assert!(end.unwrap_err().detail.contains("o/r#3"));
        book.records
    };
    let records = run();
    let models: BTreeMap<_, _> = shop
        .programs
        .iter()
        .map(|(name, one)| (name.clone(), one.model.clone()))
        .collect();
    let comparison = Comparison::of(&records, &models);
    let standings: Vec<_> = comparison
        .models
        .iter()
        .map(|one| (one.agent.as_str(), one.solved, one.tried))
        .collect();
    assert_eq!(
        standings,
        [
            ("able", 2, 2),
            ("cheat", 0, 2),
            ("peeks", 0, 2),
            ("quits", 0, 2),
            ("rigs", 0, 2)
        ]
    );
    let said = comparison.to_string();
    assert!(
        said.contains("o/r#1: the change has no tests") && said.contains("too few"),
        "{said}"
    );
    // What was paid for once is not done again, except for whoever could not work.
    let again = run().len() - records.len();
    assert!(again <= 1, "{again} more");
}

#[test]
fn a_change_that_was_undone_or_moved_is_counted_wrongly() {
    let setup = Setup::new("", "Done");
    let origin = setup.dir.path().join("origin");
    setup.publish("new.txt", "a\nb\nc\nd\ne\nf\n");
    let landed = git(&origin, &["rev-parse", "HEAD"]);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let now = now.unwrap().as_secs();
    git(&origin, &["mv", "new.txt", "moved.txt"]);
    setup.publish("moved.txt", "a\nb\nc\nd\ne\nchanged\n");
    let kept = |then| setup.shop.kept(&setup.id, landed.trim(), then).unwrap();
    assert_eq!(kept(now + 100), (5, 6), "it moved, and one line changed");

    fs::remove_file(origin.join("moved.txt")).unwrap();
    git(&origin, &["add", "."]);
    let undo = Command::new("git")
        .args(["-c", "user.name=a", "-c", "user.email=a@b", "commit", "-qm", "undo"])
        .current_dir(&origin)
        .env("GIT_COMMITTER_DATE", format!("@{} +0000", now + 1000))
        .status();
    assert!(undo.unwrap().success());
    assert_eq!(kept(now + 100), (5, 6), "what came later does not count");
    assert_eq!(kept(now + 2000), (0, 6));
}

#[test]
fn an_agent_that_asks_for_more_is_ended_instead_of_told_no() {
    let ask = r#"printf '%s\n' '{"jsonrpc":"2.0","id":"p","method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"t"},"options":[{"optionId":"sure","name":"Yes","kind":"allow_once"},{"optionId":"never","name":"No","kind":"reject_once"}]}}' >&3
        read -r answer; printf '%s' "$answer" > kept.txt"#;
    let setup = Setup::new(ask, "Done");
    let head = setup.written().head;
    assert!(
        setup
            .show(&format!("{head}:kept.txt"))
            .contains(r#""optionId":"never""#)
    );
}

#[test]
fn two_checks_at_once_on_a_machine_that_has_room_for_one() {
    let mut setup = Setup::new("", "");
    setup.shop.projects.get_mut("o/r").unwrap().check = "sleep 1".into();
    setup.shop.one_check = Some(Mutex::default());
    let head = git(&setup.dir.path().join("origin"), &["rev-parse", "HEAD"]);
    let began = Instant::now();
    std::thread::scope(|scope| {
        for number in [7, 8] {
            let (shop, head, id) = (&setup.shop, &head, format!("o/r#{number}").parse().unwrap());
            scope.spawn(move || shop.check_with(&id, head.trim(), "").unwrap().unwrap());
        }
    });
    assert!(began.elapsed() >= Duration::from_secs(2));
}
