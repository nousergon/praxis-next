//! What Shipru asks GitHub and makes of the answers, against a stand-in server.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    process::Command,
    sync::{Arc, Mutex},
    thread::JoinHandle,
};

use serde_json::{Value, json};
use shipru::{
    engine::{Blocked, Hub, Pull, PullState, Told, Trouble},
    github::{App, Github, Labels, Linear, Registration, SignIn, VERDICT},
};
use shipru_core::{Draft, Issue, ItemId, Ours};
use tempfile::TempDir;
use tiny_http::{Header, Response, Server};

/// `POST /path {body}` for each request, newest last.
type Asked = Arc<Mutex<Vec<(String, Value)>>>;
type Answer = Box<dyn Fn(&str, &Value) -> (u16, Value) + Send>;

struct Setup {
    github: Github,
    asked: Asked,
    server: Arc<Server>,
    thread: Option<JoinHandle<()>>,
    _folder: TempDir,
}

impl Setup {
    fn new(sign_in: SignIn, answer: Answer) -> Self {
        let server = Arc::new(Server::http("127.0.0.1:0").unwrap());
        let asked = Asked::default();
        let thread = std::thread::spawn({
            let (server, asked) = (Arc::clone(&server), Arc::clone(&asked));
            move || {
                for mut request in server.incoming_requests() {
                    let body = serde_json::from_reader(request.as_reader()).unwrap_or_default();
                    let what = format!("{} {}", request.method(), request.url());
                    let (status, reply) = answer(&what, &body);
                    asked.lock().unwrap().push((what, body));
                    let mut response = Response::from_string(reply.to_string()).with_status_code(status);
                    if let Some(left) = reply.get("left").and_then(Value::as_str) {
                        response.add_header(Header::from_bytes("x-ratelimit-remaining", left).unwrap());
                    }
                    request.respond(response).unwrap();
                }
            }
        });
        let folder = TempDir::new().unwrap();
        let github = Github::new(
            &format!("http://{}", server.server_addr()),
            sign_in,
            &["o/r".into(), "o/other".into()],
            Some("o/r"),
            Labels {
                ready: "ready".into(),
                held: Some("for a person".into()),
                copied: vec!["easy".into(), "hard".into()],
                review: Some("review".into()),
                written_by: [("Co-Authored-By: Claude", "anthropic"), ("codex/", "openai")]
                    .map(|(text, family)| (text.to_owned(), family.to_owned()))
                    .into(),
            },
            vec!["sorter[bot]".into()],
            folder.path().into(),
        );
        Self {
            github,
            asked,
            server,
            thread: Some(thread),
            _folder: folder,
        }
    }

    /// GitHub in which `owner` may change the repository and nobody else may.
    fn with(issue: Value, pulls: Value) -> Self {
        Self::new(
            SignIn::Token("t".into()),
            Box::new(move |what, _| match what {
                "POST /graphql" => {
                    let repository = json!({
                        "squashMergeAllowed": true, "mergeCommitAllowed": true,
                        "defaultBranchRef": { "name": "main" }, "ref": null,
                        "pullRequests": { "nodes": pulls },
                    });
                    (
                        200,
                        json!({ "data": { "viewer": { "login": "shipru-for-o[bot]" }, "tracker": { "issue": issue }, "repository": repository } }),
                    )
                }
                "GET /repos/o/r/collaborators/owner/permission" => (200, json!({ "permission": "admin" })),
                _ => (200, json!({ "permission": "read" })),
            }),
        )
    }

    fn requests(&self, path: &str) -> Vec<Value> {
        let asked = self.asked.lock().unwrap();
        asked
            .iter()
            .filter(|(what, _)| what == path)
            .map(|(_, body)| body.clone())
            .collect()
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.server.unblock();
        let _ = self.thread.take().unwrap().join();
    }
}

fn id() -> ItemId {
    "o/r#7".parse().unwrap()
}

fn user(login: &str) -> Value {
    json!({ "login": login, "__typename": "User" })
}

/// An issue labelled on day 5.
fn issue(labelled_by: Value, edits: Value, renames: &[Value]) -> Value {
    let mut events = vec![json!({
        "__typename": "LabeledEvent", "id": "L1", "createdAt": "2026-01-05T00:00:00Z",
        "label": { "name": "Ready" }, "actor": labelled_by,
    })];
    events.extend_from_slice(renames);
    json!({
        "number": 7, "title": "t", "body": "## Acceptance\nit works", "state": "OPEN",
        "issueDependenciesSummary": { "blockedBy": 0 },
        "labels": { "nodes": [{ "name": "Ready" }] },
        "userContentEdits": { "nodes": edits },
        "timelineItems": { "nodes": events },
    })
}

/// The pull request that the engine looked at.
fn reviewed(number: u64) -> Pull {
    Pull {
        number,
        head: "c9".into(),
        state: PullState::Open,
    }
}

fn pull(number: u64, state: &str, ended: Option<&str>, fork: bool) -> Value {
    json!({
        "id": format!("P{number}"), "number": number, "state": state, "headRefOid": format!("c{number}"),
        "closedAt": ended, "isCrossRepository": fork,
        "mergeCommit": (state == "MERGED").then(|| json!({ "oid": "m" })),
        "mergedBy": (state == "MERGED").then(|| json!({ "login": "shipru-for-o" })),
        "autoMergeRequest": null, "mergeQueueEntry": null,
    })
}

#[test]
fn a_stranger_who_gets_their_words_to_an_agent() {
    let edit = |day: u32, by: Value| json!([{ "editedAt": format!("2026-01-0{day}T00:00:00Z"), "editor": by }]);
    let rename = json!({
        "__typename": "RenamedTitleEvent", "createdAt": "2026-01-06T00:00:00Z", "actor": user("stranger"),
    });
    let bot = |login: &str| json!({ "login": login, "__typename": "Bot" });
    for (issue, problem) in [
        (issue(user("owner"), json!([]), &[]), None),
        (issue(user("stranger"), json!([]), &[]), Some(Issue::LabelledByStranger)),
        (issue(Value::Null, json!([]), &[]), Some(Issue::LabelledByStranger)),
        (issue(bot("sorter"), json!([]), &[]), None),
        (issue(bot("other"), json!([]), &[]), Some(Issue::LabelledByStranger)),
        // Someone with the bot's name but not its kind.
        (issue(user("sorter"), json!([]), &[]), Some(Issue::LabelledByStranger)),
        (issue(user("owner"), edit(4, user("stranger")), &[]), None),
        (
            issue(user("owner"), edit(6, user("stranger")), &[]),
            Some(Issue::ChangedAfterLabel),
        ),
        (issue(user("owner"), edit(6, user("owner")), &[]), None),
        (
            issue(user("owner"), json!([]), &[rename]),
            Some(Issue::ChangedAfterLabel),
        ),
    ] {
        let setup = Setup::with(issue.clone(), json!([]));
        assert_eq!((&setup.github).issue(&id()).unwrap().problem, problem, "{issue}");
    }
}

#[test]
fn a_pull_request_that_is_not_ours_or_not_from_this_round() {
    let labelled = || issue(user("owner"), json!([]), &[]);
    let found = |pulls| (&Setup::with(labelled(), pulls).github).pull(&id()).unwrap();

    assert!(found(json!([pull(1, "OPEN", None, true)])).is_none(), "a fork's");
    let last_round = json!([
        pull(1, "CLOSED", Some("2026-01-04T00:00:00Z"), false),
        pull(2, "MERGED", Some("2026-01-04T00:00:00Z"), false),
    ]);
    assert!(found(last_round).is_none());

    let now = found(json!([
        pull(3, "MERGED", Some("2026-01-06T00:00:00Z"), false),
        pull(4, "OPEN", None, true)
    ]));
    let now = now.unwrap();
    assert_eq!(
        (now.head.as_str(), now.state),
        (
            "c3",
            PullState::Merged {
                commit: "m".into(),
                automatic: true
            }
        )
    );
}

#[test]
fn a_merge_of_something_other_than_the_checked_commit() {
    let setup = Setup::new(
        SignIn::Token("t".into()),
        Box::new(|what, body| match what {
            "POST /graphql" if body["query"].as_str().unwrap().contains("mutation") => (
                200,
                json!({ "errors": [{ "type": "UNPROCESSABLE", "message": "in clean status" }] }),
            ),
            "POST /graphql" => {
                let pulls = json!({ "nodes": [pull(9, "OPEN", None, false)] });
                (
                    200,
                    json!({ "data": { "repository": { "squashMergeAllowed": true, "pullRequests": pulls } } }),
                )
            }
            _ => (200, json!({})),
        }),
    );
    // Another pull request for the same commit took the place of the one that was looked at.
    assert!((&setup.github).request_merge(&id(), &reviewed(8)).is_err());
    assert!(setup.requests("PUT /repos/o/r/pulls/9/merge").is_empty());
    (&setup.github).request_merge(&id(), &reviewed(9)).unwrap();
    let asked = setup.requests("POST /graphql");
    assert_eq!(
        asked.last().unwrap()["variables"],
        json!({ "pull": "P9", "head": "c9", "method": "SQUASH" })
    );
    let merged = setup.requests("PUT /repos/o/r/pulls/9/merge");
    assert_eq!(merged, [json!({ "sha": "c9", "merge_method": "squash" })]);
}

#[test]
fn a_change_that_waits_for_a_person_is_in_no_list() {
    let setup = Setup::with(Value::Null, json!([pull(9, "OPEN", None, false)]));
    (&setup.github).hand_over(&id()).unwrap();
    let labels = setup.requests("POST /repos/o/r/issues/9/labels");
    assert_eq!(labels, [json!({ "labels": ["for a person"] })]);
}

#[test]
fn a_rule_on_github_misses_a_label_that_only_the_issue_has() {
    let setup = Setup::with(Value::Null, json!([pull(9, "OPEN", None, false)]));
    let labels = ["ready", "easy"].map(str::to_owned);
    (&setup.github).write_verdict(&id(), "c9", "Good", &labels).unwrap();
    let copied = setup.requests("POST /repos/o/r/issues/9/labels");
    assert_eq!(copied, [json!({ "labels": ["easy"] })]);
}

#[test]
fn a_change_that_goes_around_the_merge_queue() {
    let setup = Setup::new(
        SignIn::Token("t".into()),
        Box::new(|what, body| match what {
            "POST /graphql" if body["query"].as_str().unwrap().contains("mutation") => {
                (200, json!({ "errors": [{ "type": "UNPROCESSABLE", "message": "no" }] }))
            }
            "POST /graphql" => {
                let pulls = json!({ "nodes": [pull(9, "OPEN", None, false)] });
                let about = json!({ "squashMergeAllowed": true, "pullRequests": pulls });
                (200, json!({ "data": { "repository": about } }))
            }
            "GET /repos/o/r/rules/branches/main?per_page=100" => (200, json!([{ "type": "merge_queue" }])),
            _ => (200, json!({})),
        }),
    );
    assert!((&setup.github).request_merge(&id(), &reviewed(9)).is_err());
    let asked = setup.requests("POST /graphql");
    assert_eq!(
        asked.last().unwrap()["variables"],
        json!({ "pull": "P9", "head": "c9" }),
        "the queue has its own method"
    );
    assert!(setup.requests("PUT /repos/o/r/pulls/9/merge").is_empty());
}

/// What Shipru makes of a pull request: its last event, and whether its failed check is a required one.
fn blocked(mergeable: &str, state: &str, required: bool, last: &Value) -> Option<Blocked> {
    blocked_on(mergeable, state, required, last, ["SUCCESS"; 2], json!([])).unwrap()
}

/// `base` is how the same check went without the change: on the code it was tried with, and on the newest.
fn blocked_on(
    mergeable: &str,
    state: &str,
    required: bool,
    last: &Value,
    base: [&str; 2],
    reviews: Value,
) -> Result<Option<Blocked>, Trouble> {
    let [then, now] = base.map(|conclusion| {
        let check = json!({ "name": "lint", "conclusion": conclusion });
        json!({ "statusCheckRollup": { "contexts": { "nodes": [check] } } })
    });
    let check = json!({ "name": "lint", "conclusion": "FAILURE", "databaseId": 3, "required": required });
    let checks = json!({ "contexts": { "nodes": [check] } });
    let commits = json!({ "nodes": [{ "commit": { "oid": "c9", "statusCheckRollup": checks } }] });
    let node = json!({
        "mergeable": mergeable, "mergeStateStatus": state, "commits": commits, "timelineItems": { "nodes": [last] },
        "latestOpinionatedReviews": { "nodes": reviews },
    });
    let setup = Setup::new(
        SignIn::Token("t".into()),
        Box::new(move |what, body| match what {
            "POST /graphql" if body["variables"]["pull"] == "P9" => (
                200,
                json!({ "data": { "viewer": { "login": "shipru[bot]" }, "node": node } }),
            ),
            "POST /graphql" => {
                let pulls = json!({ "nodes": [pull(9, "OPEN", None, false)] });
                let about = json!({ "pullRequests": pulls, "then": then, "now": { "target": now } });
                (200, json!({ "data": { "repository": about } }))
            }
            _ => (200, json!("unused import")),
        }),
    );
    (&setup.github).blocked(&id(), "c9")
}

#[test]
fn a_change_that_can_not_merge_looks_like_one_that_waits() {
    let blocked = |mergeable, state, required| blocked(mergeable, state, required, &Value::Null);
    let Some(Blocked::Draft(what, _)) = blocked("CONFLICTING", "DIRTY", false) else {
        panic!("a conflict was missed")
    };
    assert_eq!(what, Draft::Conflict);
    let Some(Blocked::Draft(what, detail)) = blocked("MERGEABLE", "BEHIND", true) else {
        panic!("a failed check was missed")
    };
    assert_eq!(what, Draft::CheckFailed);
    assert!(detail.contains("lint") && detail.contains("unused import"), "{detail}");
    assert_eq!(blocked("MERGEABLE", "BEHIND", false), Some(Blocked::Behind));
    assert_eq!(blocked("MERGEABLE", "BLOCKED", false), None);
}

#[test]
fn a_person_who_asks_for_changes_is_not_heard() {
    let after = |state: &str, commit: &str| {
        let words = json!({ "nodes": [{ "path": "src/a.rs", "line": 3, "body": "Close the file" }] });
        let review = json!({
            "state": state, "body": "Not yet", "commit": { "oid": commit }, "author": { "login": "ada" }, "comments": words,
        });
        blocked_on(
            "MERGEABLE",
            "BLOCKED",
            false,
            &Value::Null,
            ["SUCCESS"; 2],
            json!([review]),
        )
        .unwrap()
    };
    let asked = "ada asked for changes. Not yet\n- `src/a.rs:3`: Close the file\n";
    let heard = Blocked::Draft(Draft::ReviewFindings, asked.into());
    assert_eq!(after("CHANGES_REQUESTED", "c9"), Some(heard));
    assert_eq!(after("CHANGES_REQUESTED", "c8"), None, "the last draft's");
    assert_eq!(after("APPROVED", "c9"), None);
}

#[test]
fn a_comment_shows_private_code_to_people_who_may_not_see_it() {
    let leaks = |code: Value, id: &str| {
        let setup = Setup::new(
            SignIn::Token("t".into()),
            Box::new(move |_, _| (200, json!({ "data": { "repository": { "visibility": code } } }))),
        );
        (&setup.github).leaks(&id.parse().unwrap()).unwrap()
    };
    for elsewhere in ["o/plans#7:o/r", "linear.app/eng#7:o/r"] {
        for hidden in ["PRIVATE".into(), "INTERNAL".into(), Value::Null] {
            assert!(leaks(hidden, elsewhere));
        }
        assert!(!leaks("PUBLIC".into(), elsewhere));
    }
    assert!(!leaks("PRIVATE".into(), "o/r#7"), "the same people read both");
}

#[test]
fn a_change_pays_for_a_check_that_fails_without_it() {
    let after = |base| blocked_on("MERGEABLE", "BLOCKED", true, &Value::Null, base, json!([]));
    for base in [["FAILURE"; 2], ["SUCCESS", "FAILURE"]] {
        assert_eq!(after(base).unwrap_err().what, Ours::BrokenBase);
    }
    // It was mended meanwhile, so the change only needs the newest code.
    assert_eq!(after(["FAILURE", "SUCCESS"]).unwrap(), Some(Blocked::Behind));
}

#[test]
fn a_person_who_stops_a_merge_is_overruled_or_a_merge_queue_that_refuses_is_asked_for_ever() {
    let after = |event: &str, by: &str| {
        let last = json!({ "__typename": event, "actor": { "login": by }, "reason": "failed_checks" });
        blocked("MERGEABLE", "BLOCKED", false, &last)
    };
    let Some(Blocked::Draft(Draft::CheckFailed, detail)) = after("RemovedFromMergeQueueEvent", "github-merge-queue")
    else {
        panic!("the queue's refusal was missed")
    };
    assert!(detail.contains("failed_checks"), "{detail}");
    assert_eq!(after("RemovedFromMergeQueueEvent", "owner"), Some(Blocked::TakenOver));
    assert_eq!(after("AutoMergeDisabledEvent", "owner"), Some(Blocked::TakenOver));
    assert_eq!(after("AutoMergeDisabledEvent", "shipru"), None);
    assert_eq!(after("AddedToMergeQueueEvent", "shipru"), None);
}

#[test]
fn a_new_draft_that_merges_because_the_last_one_was_allowed_to() {
    let setup = Setup::new(
        SignIn::Token("t".into()),
        Box::new(|_, body| {
            if body["query"].as_str().unwrap().contains("disablePullRequestAutoMerge") {
                return (502, json!({}));
            }
            let mut waiting = pull(9, "OPEN", None, false);
            waiting["autoMergeRequest"] = json!({ "enabledAt": "2026-01-01T00:00:00Z" });
            let pulls = json!({ "nodes": [waiting] });
            (200, json!({ "data": { "repository": { "pullRequests": pulls } } }))
        }),
    );
    // While GitHub would still merge whatever arrives, nothing is pushed.
    let refused = (&setup.github).push(&id(), "c10", false).unwrap_err();
    assert_eq!(refused.what, Ours::Unreachable);
    assert!(refused.detail.contains("graphql"), "{}", refused.detail);
}

#[test]
fn trouble_that_is_blamed_on_the_wrong_thing() {
    for (status, reply, what) in [
        (401, json!({ "message": "Bad credentials" }), Ours::Credential),
        (403, json!({ "message": "Resource not accessible" }), Ours::Credential),
        (403, json!({ "message": "rate limit", "left": "0" }), Ours::Unreachable),
        (502, json!({}), Ours::Unreachable),
        (422, json!({ "message": "Validation Failed" }), Ours::Refused),
        (
            200,
            json!({ "errors": [{ "type": "RATE_LIMITED", "message": "wait" }] }),
            Ours::Unreachable,
        ),
        (
            200,
            json!({ "errors": [{ "type": "NOT_FOUND", "path": ["tracker"], "message": "no" }] }),
            Ours::Refused,
        ),
        (
            200,
            json!({ "errors": [{ "type": "NOT_FOUND", "path": ["repository"], "message": "no" }] }),
            Ours::Refused,
        ),
    ] {
        let setup = Setup::new(
            SignIn::Token("t".into()),
            Box::new({
                let reply = reply.clone();
                move |_, _| (status, reply.clone())
            }),
        );
        assert_eq!(
            (&setup.github).pushed(&id()).unwrap_err().what,
            what,
            "{status} {reply}"
        );
    }
}

#[test]
fn a_deleted_issue_that_stops_everything() {
    let setup = Setup::new(
        SignIn::Token("t".into()),
        Box::new(|_, _| {
            let error = json!([{ "type": "NOT_FOUND", "path": ["tracker", "issue"], "message": "no" }]);
            (
                200,
                json!({ "data": { "tracker": { "issue": null }, "repository": {} }, "errors": error }),
            )
        }),
    );
    assert!(!(&setup.github).issue(&id()).unwrap().open);
}

fn app() -> App {
    let key = Command::new("openssl")
        .args(["genrsa", "-traditional", "2048"])
        .output()
        .unwrap();
    App::new("42".into(), &String::from_utf8(key.stdout).unwrap()).unwrap()
}

#[test]
fn a_repository_where_github_would_not_stop_a_bad_merge() {
    let problems = |rules: Value, older: Value| {
        let setup = Setup::new(
            SignIn::App(app()),
            Box::new(move |what, _| match what {
                "GET /app" => (200, json!({ "id": 42 })),
                "GET /repos/o/r/installation" => (200, json!({ "id": 5 })),
                "POST /app/installations/5/access_tokens" => (201, json!({ "token": "short" })),
                "GET /repos/o/r" => (200, json!({ "default_branch": "trunk" })),
                "GET /repos/o/r/rules/branches/trunk?per_page=100" => (200, rules.clone()),
                "GET /repos/o/r/branches/trunk" => (200, older.clone()),
                other => panic!("{other}"),
            }),
        );
        setup.github.unsafe_to_land("o/r", true).unwrap()
    };
    let rules = |checks: Value| json!([{ "type": "required_status_checks", "parameters": { "required_status_checks": checks } }]);
    let test = json!({ "context": "test" });
    let review = |app: u64| json!({ "context": VERDICT, "integration_id": app });

    assert!(problems(rules(json!([test, review(42)])), json!({})).is_empty());
    assert_eq!(problems(json!([]), json!({})).len(), 2);
    assert!(problems(rules(json!([review(42)])), json!({}))[0].contains("no check of your own"));
    // Anyone's check of that name would do, or another app's.
    assert!(problems(rules(json!([test, { "context": VERDICT }])), json!({}))[0].contains("app only"));
    let how = &problems(rules(json!([test, review(41)])), json!({}))[0];
    assert!(how.contains("app only"));
    let rule = how.split('\'').nth(1).unwrap();
    let rule: Value = serde_json::from_str(rule).unwrap();
    assert_eq!(
        rule["rules"][0]["parameters"]["required_status_checks"],
        json!([review(42)])
    );
    assert_eq!(
        rule["bypass_actors"].as_array().unwrap().len(),
        3,
        "people can still merge"
    );

    let older = json!({ "context": "test", "app_id": null });
    let older = json!({ "protection": { "required_status_checks": { "checks": [older] } } });
    let queue = json!({ "type": "merge_queue" });
    let queued = |checks| {
        let mut rules = rules(checks);
        rules.as_array_mut().unwrap().push(queue.clone());
        problems(rules, older.clone())
    };
    assert!(queued(json!([])).is_empty());
    assert!(queued(json!([review(42)]))[0].contains("nothing passes its merge queue"));
}

#[test]
fn a_verdict_that_someone_else_can_write_or_a_token_that_can_do_too_much() {
    let setup = Setup::new(
        SignIn::App(app()),
        Box::new(|what, _| match what {
            "GET /repos/o/r/installation" => (200, json!({ "id": 5 })),
            "POST /app/installations/5/access_tokens" => (201, json!({ "token": "short" })),
            _ if what.contains("/commits/fake/") => {
                let run = json!({ "name": VERDICT, "conclusion": "success", "app": { "id": 41, "client_id": "x" } });
                (200, json!({ "check_runs": [run] }))
            }
            _ => {
                let run = json!({ "name": VERDICT, "conclusion": "success", "app": { "id": 42, "client_id": "y" } });
                (200, json!({ "check_runs": [run] }))
            }
        }),
    );
    assert!(!(&setup.github).has_verdict(&id(), "fake").unwrap());
    assert!((&setup.github).has_verdict(&id(), "real").unwrap());
    (&setup.github).write_verdict(&id(), "real", "Good", &[]).unwrap();
    let written = &setup.requests("POST /repos/o/r/check-runs")[0];
    assert_eq!(
        (&written["name"], &written["head_sha"]),
        (&json!(VERDICT), &json!("real"))
    );

    let tokens = setup.requests("POST /app/installations/5/access_tokens");
    assert_eq!(tokens.len(), 2, "tokens are made again for every request");
    assert_eq!(
        tokens[1],
        json!({ "repositories": ["r"], "permissions": { "checks": "write" } })
    );
}

#[test]
fn a_verdict_for_the_wrong_repository_or_one_that_was_refused_and_counts_as_told() {
    let told = Told {
        pull: 9,
        head: "c9".into(),
        passed: false,
        text: "a:3: wrong\0".into(),
        reviewer: "openai".into(),
        writers: vec!["anthropic".into(), "deepseek".into()],
    };
    let mut setup = Setup::with(
        issue(user("owner"), json!([]), &[]),
        json!([pull(9, "OPEN", None, false)]),
    );
    assert!(!(&setup.github).tells(), "there is no such program");
    let folder = TempDir::new().unwrap();
    let got = folder.path().join("got");
    let say = format!(
        r#"echo "$REPO $PULL $HEAD $VERDICT $REVIEWER $WRITERS $TEXT" >> {}"#,
        got.display()
    );
    let run = |script: &str| ["/bin/sh", "-c", script].map(str::to_owned).to_vec();
    setup.github.tell_verdicts_to(run(&say));
    (&setup.github).tell(&id(), &told).unwrap();
    // The issue may be in another place.
    let elsewhere: ItemId = "o/tracker#7:o/r".parse().unwrap();
    let passed = Told {
        passed: true,
        ..told.clone()
    };
    (&setup.github).tell(&elsewhere, &passed).unwrap();
    let got = std::fs::read_to_string(got).unwrap();
    let [failed, passed] = ["FAIL", "PASS"].map(|said| format!("o/r 9 c9 {said} openai anthropic deepseek a:3: wrong"));
    assert_eq!(got.lines().collect::<Vec<_>>(), [failed, passed]);
    setup.github.tell_verdicts_to(run("echo no such head >&2; exit 1"));
    let refused = (&setup.github).tell(&id(), &told).unwrap_err();
    assert!(refused.detail.contains("no such head"), "{}", refused.detail);
}

#[test]
fn an_issue_that_changes_the_wrong_repository() {
    let from = |body: &'static str| {
        let setup = Setup::new(
            SignIn::Token("t".into()),
            Box::new(move |_, asked| {
                let mut nodes = vec![];
                if asked["variables"]["name"] == "r" {
                    let mut issue = issue(user("owner"), json!([]), &[]);
                    issue["body"] = body.into();
                    nodes.push(issue);
                }
                let issues = json!({ "nodes": nodes, "pageInfo": { "hasNextPage": false, "endCursor": null } });
                (200, json!({ "data": { "repository": { "issues": issues } } }))
            }),
        );
        let ready = (&setup.github).ready("o/r").unwrap();
        ready.into_iter().map(|(id, _)| id.to_string()).collect::<Vec<_>>()
    };
    assert_eq!(from("Fix it"), ["o/r#7"]);
    assert_eq!(from("Repo: O/Other\n\nFix it"), ["o/r#7:o/other"]);
    assert!(from("Repo: o/unknown").is_empty());
}

/// ENG-7 of Linear, whose code is in `o/r`, and Linear itself. It was made on day 2, with its label.
/// Its history comes in two parts, and only the second tells what `history` says.
fn in_linear(history: Value, state: &'static str, blocker: &'static str) -> (Setup, Setup) {
    let page = |nodes: Value| json!({ "nodes": nodes, "pageInfo": { "hasNextPage": false, "endCursor": null } });
    let rest = json!({ "history": page(history) });
    let issues = page(json!([{
        "id": "I7", "number": 7, "title": "t", "description": "## Acceptance\nit works",
        "createdAt": "2026-01-02T00:00:00.000Z", "state": { "type": state },
        "creator": { "email": "Owner@example.com" }, "labels": { "nodes": [{ "name": "Ready" }] },
        "inverseRelations": { "nodes": [
            { "type": "related", "issue": { "state": { "type": "started" } } },
            { "type": "blocks", "issue": { "state": { "type": blocker } } },
        ] },
        "history": { "nodes": [], "pageInfo": { "hasNextPage": true, "endCursor": "h" } },
    }]));
    let linear = Setup::new(
        SignIn::Token(String::new()),
        Box::new(move |_, _| {
            let data = json!({ "issues": issues, "issue": rest, "comments": { "nodes": [] }, "teams": { "nodes": [{ "key": "ENG" }] } });
            (200, json!({ "data": data }))
        }),
    );
    let ended = |number, day: u32| pull(number, "CLOSED", Some(&format!("2026-01-0{day}T00:00:00Z")), false);
    let mut github = Setup::with(Value::Null, json!([ended(1, 1), ended(2, 9)]));
    let address = format!("http://{}", linear.server.server_addr());
    let teams = [("ENG", "o/r"), ("OPS", "o/r")].map(|(team, repo)| (team.to_owned(), repo.to_owned()));
    let source = Linear::new(&address, "lin_api_k".into(), &teams.into());
    github.github.listen_to(source, vec!["owner@example.com".into()]);
    (github, linear)
}

#[test]
fn an_issue_in_linear_by_a_stranger_or_that_waits_or_is_told_twice() {
    let id: ItemId = "linear.app/eng#7:o/r".parse().unwrap();
    let by = |who: Value, change: Value| {
        // Linear puts a later edit into the entry of an earlier one.
        let mut entry = json!({
            "id": "H1", "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-06T00:00:00.000Z", "actor": who,
            "fromTitle": null, "updatedDescription": null, "descriptionUpdatedBy": null, "addedLabels": null,
        });
        entry
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        json!([entry])
    };
    let owner = || json!({ "email": "owner@example.com" });
    let other = || json!({ "email": "stranger@example.com" });
    let label = || json!({ "addedLabels": [{ "name": "ready" }] });
    let text = |who: Value| json!({ "updatedDescription": true, "descriptionUpdatedBy": who });
    for (history, problem) in [
        (json!([]), None),
        (by(owner(), label()), None),
        (by(other(), label()), Some(Issue::LabelledByStranger)),
        (by(Value::Null, label()), Some(Issue::LabelledByStranger)),
        (by(owner(), text(json!([owner()]))), None),
        (
            by(owner(), text(json!([owner(), other()]))),
            Some(Issue::ChangedAfterLabel),
        ),
        (by(Value::Null, text(Value::Null)), Some(Issue::ChangedAfterLabel)),
        (
            by(other(), json!({ "fromTitle": "old" })),
            Some(Issue::ChangedAfterLabel),
        ),
    ] {
        let (github, _linear) = in_linear(history.clone(), "started", "completed");
        let issue = (&github.github).issue(&id).unwrap();
        assert_eq!(
            (issue.problem, issue.open, issue.blocked),
            (problem, true, false),
            "{history}"
        );
    }

    let (setup, _linear) = in_linear(json!([]), "canceled", "started");
    let issue = (&setup.github).issue(&id).unwrap();
    assert_eq!((issue.open, issue.blocked), (false, true));

    let (setup, linear) = in_linear(json!([]), "started", "completed");
    let github = &setup.github;
    assert_eq!(github.places(), ["o/r", "o/other", "linear.app/eng", "linear.app/ops"]);
    assert_eq!(github.ready("linear.app/eng").unwrap()[0].0, id);
    let elsewhere = "linear.app/eng#7:o/other".parse().unwrap();
    assert!(
        !github.issue(&elsewhere).unwrap().open,
        "it changes a repository that it no longer names"
    );
    // Which round a pull request belongs to is told by the label in Linear.
    assert_eq!(github.pull(&id).unwrap().unwrap().head, "c2");
    assert_eq!(github.linear_problems().unwrap().unwrap().len(), 1, "OPS isn't there");

    assert!(!github.has_comment(&id, "stopped").unwrap());
    github.comment(&id, "stopped", "Why").unwrap();
    github.comment(&id, "other", "Why").unwrap();
    let asked = linear.requests("POST /graphql");
    let names: Vec<_> = asked.iter().map(|asked| &asked["variables"]).collect();
    let [.., looked, first, second] = names.as_slice() else {
        panic!()
    };
    assert_eq!(first["comment"]["issueId"], "ENG-7");
    assert_eq!(looked["filter"]["id"]["eq"], first["comment"]["id"]);
    assert_ne!(first["comment"]["id"], second["comment"]["id"]);
}

#[test]
fn a_review_by_the_family_that_wrote_it_or_for_a_stranger() {
    let edited = |by: &str| json!({ "nodes": [{ "editedAt": "2026-01-02T00:00:00Z", "editor": user(by) }] });
    let from = |branch: &'static str, message: &'static str, base: &'static str, who: &'static str| {
        let [labelled, wrote, closes] = {
            let mut who = who.split(' ');
            [
                who.next().unwrap(),
                who.next().unwrap_or("owner"),
                who.next().unwrap_or("owner"),
            ]
        };
        let (edits, closed) = (edited(wrote), edited(closes));
        let setup = Setup::new(
            SignIn::Token("t".into()),
            Box::new(move |what, _| {
                if what.contains("/permission") {
                    let may = if what.contains("/owner/") { "write" } else { "read" };
                    return (200, json!({ "permission": may }));
                }
                let pull = json!({
                    "number": 9, "title": "Mend it", "body": "As asked", "headRefName": branch, "headRefOid": "c1",
                    "baseRefName": base, "labels": { "nodes": [{ "name": "review" }] },
                    "timelineItems": { "nodes": [{
                        "__typename": "LabeledEvent", "id": "L1", "createdAt": "2026-01-01T00:00:00Z",
                        "label": { "name": "review" }, "actor": user(labelled),
                    }] },
                    "userContentEdits": edits,
                    "commits": { "nodes": [{ "commit": { "message": message } }] },
                    "closingIssuesReferences": { "nodes": [{
                        "title": "It is broken", "body": "Badly", "userContentEdits": closed,
                        "timelineItems": { "nodes": [] },
                    }] },
                });
                let repository = json!({ "defaultBranchRef": { "name": "main" }, "offers": { "nodes": [pull] } });
                (200, json!({ "data": { "repository": repository } }))
            }),
        );
        (&setup.github).offer(&"o/r#9".parse().unwrap()).unwrap()
    };
    let both = from("codex/9", "Mend\n\nco-authored-by: claude <a@b>", "main", "owner").unwrap();
    assert_eq!(both.families, ["anthropic", "openai"]);
    assert!(both.issue.body.contains("Badly"), "{}", both.issue.body);
    assert_eq!(both.issue.problem, None);
    let stranger = from("fix", "Mend", "main", "passer-by").unwrap();
    assert!(stranger.families.is_empty());
    assert_eq!(stranger.issue.problem, Some(Issue::LabelledByStranger));
    let changed = from("fix", "Mend", "main", "owner passer-by").unwrap();
    assert_eq!(changed.issue.problem, Some(Issue::ChangedAfterLabel));
    let elsewhere = from("fix", "Mend", "main", "owner owner passer-by").unwrap();
    assert_eq!(elsewhere.issue.problem, None);
    assert!(!elsewhere.issue.body.contains("Badly"), "{}", elsewhere.issue.body);
    assert!(from("fix", "Mend", "old-release", "owner").is_none());
    assert!(from("shipru/7", "Mend", "main", "owner").is_none(), "it had its review");
}

/// What a browser gets for a path on the page that makes the app.
fn browse(address: &str, path: &str) -> (u16, String) {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .proxy(None)
        .build()
        .into();
    let mut answer = agent.get(format!("{address}{path}")).call().unwrap();
    (answer.status().as_u16(), answer.body_mut().read_to_string().unwrap())
}

#[test]
fn an_app_made_by_another_site_or_a_key_that_others_can_read() {
    let made = json!({ "id": 7, "pem": "the key", "html_url": "https://github.com/apps/shipru-for-o" });
    let setup = Setup::new(
        SignIn::Token(String::new()),
        Box::new(move |what, _| match what {
            "GET /users/o" => (200, json!({ "type": "Organization" })),
            "POST /app-manifests/good/conversions" => (201, made.clone()),
            _ => (500, json!({})),
        }),
    );
    let folder = TempDir::new().unwrap();
    let api = format!("http://{}", setup.server.server_addr());
    let open = || Registration::open(&api, "https://github.com", &["o/r", "o/s"], folder.path());
    let registration = open().unwrap();
    let address = registration.address().unwrap();

    let waiting = std::thread::spawn(move || registration.wait().map_err(|trouble| trouble.detail));
    let (_, page) = browse(&address, "");
    assert!(
        page.contains("https://github.com/organizations/o/settings/apps/new?state="),
        "{page}"
    );
    assert!(
        page.contains("&quot;contents&quot;:&quot;write&quot;") && page.contains("&quot;public&quot;:false"),
        "{page}"
    );
    assert_eq!(browse(&address, "made?code=good&state=guessed").0, 404);
    let state = page.split("state=").nth(1).unwrap().split('"').next().unwrap();
    assert_eq!(browse(&address, &format!("made?code=good&state={state}")).0, 200);

    let app = waiting.join().unwrap().unwrap();
    assert_eq!(
        (app.id, fs::read_to_string(&app.key_file).unwrap().as_str()),
        (7, "the key")
    );
    assert_eq!(fs::metadata(&app.key_file).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(
        open().is_err(),
        "a second app would take the place of the first one's key"
    );
}
