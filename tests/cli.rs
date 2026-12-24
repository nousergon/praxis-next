//! The program as a person runs it.

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) -> String {
    let who = ["-c", "user.name=t", "-c", "user.email=t@localhost"];
    let output = Command::new("git").arg("-C").arg(dir).args(who).args(args).output();
    String::from_utf8(output.unwrap().stdout).unwrap()
}

/// Runs `shipru try` on a small repository, with a made-up agent that does as told.
fn attempt(agent: &str) -> (TempDir, Output) {
    let dir = TempDir::new().unwrap();
    let code = dir.path().join("code");
    fs::create_dir(&code).unwrap();
    git(&code, &["init", "-q", "-b", "main"]);
    fs::write(code.join("a.txt"), "a\n").unwrap();
    git(&code, &["add", "."]);
    git(&code, &["commit", "-qm", "a"]);

    let tools = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/agent");
    let settings = format!(
        r#"
        folder = {:?}
        [[repo]]
        name = "o/r"
        check = "test -f a.txt"
        [agents.fake]
        family = "x"
        command = [{:?}]
        env = ["ACT", "SAY"]
        [roles]
        write = ["fake"]
        review = ["fake"]
        review_by = "any"
        [sandbox]
        tools = [{:?}]
        "#,
        dir.path().join("data"),
        tools.join(agent),
        tools,
    );
    fs::write(dir.path().join("shipru.toml"), settings).unwrap();
    fs::write(
        dir.path().join("issue.md"),
        "# Say more\n\n## Acceptance\nIt says more.",
    )
    .unwrap();

    // Another issue was tried before. This one must not build on it.
    git(&code, &["branch", "shipru/1"]);
    let output = Command::new(env!("CARGO_BIN_EXE_shipru"))
        .current_dir(dir.path())
        .args(["try", "issue.md", "--code", "code"])
        .env("ACT", "echo more >> a.txt")
        .env("SAY", r#"{\"verdict\":\"pass\"}"#)
        .output()
        .unwrap();
    (dir, output)
}

#[test]
fn a_new_user_whose_first_try_shows_nothing() {
    let (dir, output) = attempt("fake.sh");
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{said}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(said.contains("Reviewed and passed by fake"), "{said}");
    assert!(said.contains("on the branch shipru/2"), "{said}");
    assert_eq!(git(&dir.path().join("code"), &["show", "shipru/2:a.txt"]), "a\nmore\n");
}

#[test]
fn a_try_that_waits_for_ever_for_a_broken_agent() {
    let (_dir, output) = attempt("/bin/cat");
    assert!(!output.status.success());
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(said.contains("the agent"), "{said}");
}
