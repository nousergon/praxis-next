use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use rusqlite::Connection;
use shipru::ledger::{Error, Ledger, Reader};
use shipru_core::{Action, Event, ItemId, Stage};
use tempfile::TempDir;

fn file() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shipru.db");
    (dir, path)
}

fn item(number: u64) -> ItemId {
    format!("acme/app#{number}").parse().unwrap()
}

fn admitted() -> Event {
    Event::Admitted {
        label: "1".into(),
        labels: vec!["ready".into()],
    }
}

fn started() -> Event {
    Event::Started { writer: "one".into() }
}

/// A ledger with one item that is being drafted, closed again.
fn drafting(path: &Path) {
    let mut ledger = Ledger::open(path).unwrap();
    ledger.record(&item(1), &admitted()).unwrap();
    ledger.record(&item(1), &started()).unwrap();
}

#[test]
fn a_restart_loses_where_an_item_was() {
    let (_dir, path) = file();
    drafting(&path);
    let ledger = Ledger::open(&path).unwrap();
    assert_eq!(ledger.item(&item(1)).unwrap().unwrap().stage, Stage::Drafting);
    assert_eq!(ledger.item(&item(2)).unwrap(), None);
    assert_eq!(ledger.verify().unwrap()[&Stage::Drafting], 1);
}

#[test]
fn half_of_two_events_is_kept() {
    let (_dir, path) = file();
    let mut ledger = Ledger::open(&path).unwrap();
    // An item can't start from nothing twice.
    ledger.record_both(&item(1), [&admitted(), &admitted()]).unwrap_err();
    assert_eq!(ledger.item(&item(1)).unwrap(), None);
    ledger.record_both(&item(1), [&admitted(), &started()]).unwrap();
    assert_eq!(ledger.item(&item(1)).unwrap().unwrap().stage, Stage::Drafting);
}

#[test]
fn a_dead_or_stuck_shipru_looks_healthy() {
    let (_dir, path) = file();
    assert_eq!(Reader::seen(&path).unwrap(), None);
    let ledger = Ledger::open(&path).unwrap();
    assert!(
        Reader::seen(&path).unwrap().unwrap().as_secs() > 1000,
        "it has not looked around yet"
    );
    ledger.alive().unwrap();
    assert!(Reader::seen(&path).unwrap().unwrap().as_secs() < 5);
    let lock = std::fs::File::options()
        .write(true)
        .open(path.with_extension("db.lock"))
        .unwrap();
    lock.set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();
    assert!(Reader::seen(&path).unwrap().unwrap().as_secs() > 1000);
    drop(ledger);
    assert_eq!(Reader::seen(&path).unwrap(), None);
}

#[test]
fn an_event_that_can_not_happen_is_written_anyway() {
    let (_dir, path) = file();
    drafting(&path);
    let mut ledger = Ledger::open(&path).unwrap();
    let approved = Event::Approved {
        head: "a".into(),
        by: "two".into(),
    };
    assert!(matches!(ledger.record(&item(1), &approved), Err(Error::Illegal { .. })));
    assert_eq!(ledger.item(&item(1)).unwrap().unwrap().stage, Stage::Drafting);
}

#[test]
fn history_is_rewritten_with_plain_sql() {
    let (_dir, path) = file();
    drafting(&path);
    let db = Connection::open(&path).unwrap();
    for sql in [
        "UPDATE entry SET to_stage = 'landed'",
        "DELETE FROM entry",
        "INSERT INTO entry (item, seq, at, from_stage, to_stage, event) VALUES ('acme/app#1', 3, 0, 'landing', 'landed', '{}')",
        "INSERT INTO entry (item, seq, at, from_stage, to_stage, event) VALUES ('acme/app#1', 4, 0, 'drafting', 'landed', '{}')",
        "INSERT INTO entry (item, seq, at, from_stage, to_stage, event) VALUES ('acme/app#2', 1, 0, 'ready', 'landed', '{}')",
    ] {
        assert!(db.execute(sql, []).is_err(), "{sql}");
    }
}

#[test]
fn a_damaged_ledger_is_used() {
    let not_ours = r#"INSERT INTO entry (item, seq, at, from_stage, to_stage, event)
        VALUES ('acme/app#1', 3, 0, 'drafting', 'landed', '{"kind":"started","writer":"one"}')"#;
    let gone = "DROP TRIGGER entry_is_never_deleted; DELETE FROM entry WHERE seq = 1";
    for sql in [not_ours, gone] {
        let (_dir, path) = file();
        drafting(&path);
        Connection::open(&path).unwrap().execute_batch(sql).unwrap();
        assert!(matches!(Ledger::open(&path), Err(Error::Unbalanced { .. })), "{sql}");
    }
}

#[test]
fn a_ledger_from_another_version_is_changed() {
    let (_dir, path) = file();
    drafting(&path);
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();
    assert!(matches!(Ledger::open(&path), Err(Error::OtherFormat { found: 99 })));
    assert!(matches!(Reader::open(&path), Err(Error::OtherFormat { found: 99 })));
}

#[test]
fn two_copies_of_shipru_work_on_one_ledger() {
    let (_dir, path) = file();
    let ledger = Ledger::open(&path).unwrap();
    assert!(matches!(Ledger::open(&path), Err(Error::InUse(_))));
    Reader::open(&path).unwrap().verify().unwrap();
    drop(ledger);
    Ledger::open(&path).unwrap();
}

/// Not a test of its own: the next one runs it as a second process and kills it.
#[test]
#[ignore = "run by a_kill_leaves_the_ledger_locked_or_broken"]
fn writes_until_killed() {
    let mut ledger = Ledger::open(Path::new(&std::env::var("SHIPRU_TEST_LEDGER").unwrap())).unwrap();
    ledger.record(&item(1), &admitted()).unwrap();
    loop {
        ledger
            .record(&item(1), &Event::Intended { action: Action::Push })
            .unwrap();
        ledger
            .record(
                &item(1),
                &Event::Settled {
                    action: Action::Push,
                    done: true,
                },
            )
            .unwrap();
    }
}

#[test]
fn a_kill_leaves_the_ledger_locked_or_broken() {
    let (_dir, path) = file();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "writes_until_killed"])
        .env("SHIPRU_TEST_LEDGER", &path)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    while !Reader::open(&path).is_ok_and(|reader| reader.item(&item(1)).is_ok_and(|item| item.is_some())) {
        assert!(child.try_wait().unwrap().is_none(), "the writer stopped by itself");
        std::thread::yield_now();
    }
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(Ledger::open(&path).unwrap().verify().unwrap()[&Stage::Ready], 1);
}
