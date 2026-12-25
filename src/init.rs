//! The first settings, written from what is in a repository and on this machine. Each one is a guess that
//! `shipru doctor` and `shipru check` then prove, so none has to be right.

use std::{fs, path::Path, process::Command};

use crate::{
    installed,
    offers::{Offer, Router},
};

/// How projects of one kind are checked.
struct Kind {
    /// The project has this file.
    file: &'static str,
    check: String,
    /// The command that gets what it depends on, the files that list that, and where it comes from.
    install: Option<(&'static str, &'static [&'static str], &'static [&'static str])>,
    /// Folders in somebody's home that its tools need.
    tools: &'static [&'static str],
    env: &'static [(&'static str, &'static str)],
}

/// The settings for the project in `folder`, or what is missing. `routed` are models that a router offers.
pub fn settings(
    folder: &Path,
    variable: impl Fn(&str) -> Option<String>,
    routed: Option<(&Router, &[Offer])>,
) -> Result<String, String> {
    let path = variable("PATH").unwrap_or_default();
    let home = variable("HOME").unwrap_or_default();
    let name =
        remote(folder).ok_or("this folder is no clone of a GitHub repository. Its remote `origin` has to be one")?;

    let there = |program: &str| installed::places(program, &path).is_some();
    let agents: Vec<_> = [
        ("codex", "codex-acp", "openai"),
        ("claude", "claude-agent-acp", "anthropic"),
    ]
    .into_iter()
    .filter(|(program, adapter, _)| there(program) || there(adapter))
    .collect();
    let (router, offers) = routed.map_or((None, &[][..]), |(router, offers)| (Some(router), offers));
    if agents.is_empty() && offers.is_empty() {
        return Err(
            "no coding agent was found. Install Claude Code or Codex and sign in, or name a model, as in \
             `shipru init --router openrouter --model deepseek/deepseek-v4`"
                .into(),
        );
    }
    let own: Vec<_> = agents.iter().map(|(name, ..)| (*name).to_owned()).collect();
    let bought: Vec<_> = offers.iter().map(Offer::agent).collect();
    let mut families: Vec<_> = agents.iter().map(|(.., family)| (*family).to_owned()).collect();
    families.extend(offers.iter().map(Offer::family));
    families.sort();
    families.dedup();

    let mut kinds = kinds(folder);
    // What `make` starts isn't known, so it gets what all kinds of code here need.
    let make = make(folder);
    if make.is_none() {
        kinds.truncate(1);
    }
    let check = make
        .or_else(|| kinds.first().map(|kind| kind.check.clone()))
        .unwrap_or_else(|| "echo 'Name the command that tests your code here' && false".into());

    let mut lines = vec![];
    let mut line = |words: String| lines.push(words);
    line("# Every setting is explained in https://github.com/nousergon/shipru/blob/main/shipru.example.toml".into());
    line(
        "# observe lists the issues. propose opens reviewed pull requests. land also asks GitHub to merge them.".into(),
    );
    line("level = \"propose\"".into());
    line("# Outside the code, because it holds the record of everything Shipru did.".into());
    line(format!("folder = {:?}\n", format!("{home}/.shipru/{name}")));
    line(format!("[[repo]]\nname = {name:?}"));
    line("# One command. Its exit code decides whether a change is good.".into());
    line(format!("check = {check:?}"));
    let env: Vec<_> = kinds.iter().flat_map(|kind| kind.env).collect();
    if !env.is_empty() {
        let env = env
            .iter()
            .map(|(name, value)| format!("{name} = {:?}", value.replace('~', &home)));
        line(format!("env = {{ {} }}", env.collect::<Vec<_>>().join(", ")));
    }
    let installs: Vec<_> = kinds.iter().filter_map(|kind| kind.install).collect();
    if !installs.is_empty() {
        let commands: Vec<_> = installs.iter().map(|(command, ..)| *command).collect();
        let lists: Vec<_> = installs.iter().flat_map(|(_, lists, _)| *lists).collect();
        let hosts: Vec<_> = installs.iter().flat_map(|(.., hosts)| *hosts).collect();
        line("# Gets what the code depends on. Nothing else that runs for it has a network.".into());
        line(format!("[repo.install]\ncommand = {:?}", commands.join(" && ")));
        line(format!("lists = {lists:?}\nhosts = {hosts:?}"));
    }
    let tools = kinds.iter().flat_map(|kind| kind.tools);
    let tools: Vec<_> = tools.map(|tool| tool.replace('~', &home)).collect();
    let tools: Vec<_> = tools.into_iter().filter(|tool| Path::new(tool).exists()).collect();
    if !tools.is_empty() {
        line(format!(
            "\n# What agents and checks may read and run.\n[sandbox]\ntools = {tools:?}"
        ));
    }
    if let Some(Router { url, key_env, .. }) = router {
        line(format!("\n# Its key is in the variable {key_env}."));
        line(format!("[router]\nurl = {url:?}\nkey_env = {key_env:?}"));
    }
    for offer in offers {
        let Offer {
            model,
            input,
            output,
            cached,
        } = offer;
        line(format!(
            "\n[agents.{}]\nmodel = {model:?}\nfamily = {:?}",
            offer.agent(),
            offer.family()
        ));
        line("# In US dollars for a million tokens, as the router said when this was written.".into());
        line(format!(
            "price = {{ input = {input:?}, output = {output:?}, cached = {cached:?} }}"
        ));
        line("# In 24 hours. Shipru then rests this agent.".into());
        line("daily_usd = 25.0".into());
    }
    for (name, _, family) in &agents {
        line(format!("\n[agents.{name}]\nfamily = {family:?}"));
    }
    // What costs by the token writes, and the best that is there reviews.
    let [write, review] = [[&bought[..], &own].concat(), [&own[..], &bought].concat()];
    line(format!("\n[roles]\nwrite = {write:?}\nreview = {review:?}"));
    if families.len() == 1 {
        line("# With an agent of another family, take this out. Then each change is reviewed by a family that didn't write it.".into());
        line("review_by = \"any\"".into());
    }
    Ok(lines.join("\n") + "\n")
}

/// `owner/name` of the GitHub repository a folder was cloned from.
fn remote(folder: &Path) -> Option<String> {
    let mut git = Command::new("git");
    let output = git.arg("-C").arg(folder).args(["remote", "get-url", "origin"]).output();
    let url = String::from_utf8(output.ok()?.stdout).ok()?;
    let (_, name) = url.trim().split_once("github.com")?;
    let name = name.trim_start_matches([':', '/']).trim_end_matches('/');
    let name = name.strip_suffix(".git").unwrap_or(name);
    (name.split('/').filter(|part| !part.is_empty()).count() == 2).then(|| name.to_owned())
}

/// `make check` or `make test`, if there is one.
fn make(folder: &Path) -> Option<String> {
    let text = fs::read_to_string(folder.join("Makefile")).ok()?;
    let mut targets = ["check", "test"].into_iter();
    let target = targets.find(|target| text.lines().any(|line| line.starts_with(&format!("{target}:"))))?;
    Some(format!("make {target}"))
}

/// Every kind of code that lies at the top of a folder.
fn kinds(folder: &Path) -> Vec<Kind> {
    const NPM: &[&str] = &["registry.npmjs.org"];
    const PYPI: &[&str] = &["pypi.org", "files.pythonhosted.org"];
    let kind = |file, check: &str| Kind {
        file,
        check: check.into(),
        install: None,
        tools: &[],
        env: &[],
    };
    let mut kinds = vec![
        Kind {
            install: Some((
                "cargo fetch --locked",
                &["Cargo.toml", "Cargo.lock"],
                &["index.crates.io", "static.crates.io"],
            )),
            tools: &["~/.cargo/bin", "~/.rustup"],
            env: &[("RUSTUP_HOME", "~/.rustup"), ("CARGO_HOME", "{installed}/cargo")],
            ..kind("Cargo.lock", "cargo test --locked")
        },
        Kind {
            install: Some((
                "go mod download",
                &["go.mod", "go.sum"],
                &["proxy.golang.org", "sum.golang.org"],
            )),
            env: &[("GOMODCACHE", "{installed}/go")],
            ..kind("go.mod", "go test ./...")
        },
        Kind {
            install: Some(("uv sync --frozen", &["pyproject.toml", "uv.lock"], PYPI)),
            ..kind("uv.lock", ".venv/bin/python -m pytest")
        },
        Kind {
            install: Some((
                "python3 -m venv .venv && .venv/bin/pip install -r requirements.txt",
                &["requirements.txt"],
                PYPI,
            )),
            ..kind("requirements.txt", ".venv/bin/python -m pytest")
        },
    ];
    let managers: [(_, _, _, &'static [_]); 3] = [
        (
            "package-lock.json",
            "npm",
            "npm ci",
            &["package.json", "package-lock.json"],
        ),
        (
            "pnpm-lock.yaml",
            "pnpm",
            "pnpm install --frozen-lockfile",
            &["package.json", "pnpm-lock.yaml"],
        ),
        (
            "yarn.lock",
            "yarn",
            "yarn install --frozen-lockfile",
            &["package.json", "yarn.lock"],
        ),
    ];
    let scripts = scripts(folder);
    for (file, manager, install, lists) in managers {
        let runs = scripts.iter().map(|script| format!("{manager} run {script}"));
        let check = runs.collect::<Vec<_>>().join(" && ");
        if !check.is_empty() {
            kinds.push(Kind {
                install: Some((install, lists, NPM)),
                ..kind(file, &check)
            });
        }
    }
    kinds.retain(|kind| folder.join(kind.file).exists());
    kinds
}

/// Those scripts of a JavaScript project that say whether its code is good.
fn scripts(folder: &Path) -> Vec<&'static str> {
    let text = fs::read_to_string(folder.join("package.json")).unwrap_or_default();
    let package: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    let mut scripts = vec!["typecheck", "lint", "test"];
    scripts.retain(|script| {
        let script = package["scripts"][script].as_str();
        // What `npm init` writes always fails.
        script.is_some_and(|script| !script.contains("no test specified"))
    });
    scripts
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::config::Config;

    /// The settings for a clone with these files, on a machine with these programs.
    fn found(files: &[(&str, &str)], programs: &[&str], models: &[&str]) -> Result<String, String> {
        let dir = tempfile::tempdir().unwrap();
        let (code, bin) = (dir.path().join("code"), dir.path().join("bin"));
        fs::create_dir_all(&code).unwrap();
        fs::create_dir_all(&bin).unwrap();
        for (file, text) in files {
            fs::write(code.join(file), text).unwrap();
        }
        for program in programs {
            fs::write(bin.join(program), "").unwrap();
            fs::set_permissions(bin.join(program), fs::Permissions::from_mode(0o755)).unwrap();
        }
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(&code)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            )
        };
        git(&["init", "-q"]);
        git(&["remote", "add", "origin", "git@github.com:acme/app.git"]);
        let variable = |name: &str| match name {
            "PATH" => Some(bin.display().to_string()),
            _ => Some("/home/me".into()),
        };
        let offer = |model: &str| Offer {
            model: model.into(),
            input: 1.0,
            output: 2.5,
            cached: 0.1,
        };
        let offers: Vec<_> = models.iter().map(|model| offer(model)).collect();
        let router = Router::named("openrouter").unwrap();
        settings(&code, variable, (!offers.is_empty()).then_some((router, &offers)))
    }

    #[test]
    fn a_first_settings_file_that_shipru_can_not_read_or_that_checks_nothing() {
        let package = r#"{"scripts":{"lint":"eslint .","test":"vitest"}}"#;
        let empty = r#"{"scripts":{"test":"echo \"Error: no test specified\" && exit 1"}}"#;
        let cases: [(&[(&str, &str)], &str); 6] = [
            (
                &[("package.json", package), ("package-lock.json", "")],
                "npm run lint && npm run test",
            ),
            (&[("package.json", empty), ("package-lock.json", "")], "&& false"),
            (&[("Cargo.lock", "")], "cargo test --locked"),
            (
                &[("uv.lock", ""), ("requirements.txt", "")],
                ".venv/bin/python -m pytest",
            ),
            (
                &[("Makefile", "check:\n\ttrue\n"), ("Cargo.lock", ""), ("go.mod", "")],
                "make check",
            ),
            (&[], "&& false"),
        ];
        for (files, check) in cases {
            let text = found(files, &["codex", "claude"], &[]).unwrap();
            Config::read(&text).unwrap_or_else(|error| panic!("{error}\n{text}"));
            assert!(text.contains(check), "{files:?}:\n{text}");
            assert!(!text.contains("review_by"), "two families can review each other");
        }
        let alone = found(&[], &["codex-acp"], &[]).unwrap();
        assert!(alone.contains("review_by = \"any\""));
        assert!(found(&[], &[], &[]).unwrap_err().contains("no coding agent"));
        for (programs, models, any) in [
            (&["codex"][..], &["deepseek/deepseek-v4.1"][..], false),
            (&["codex"], &["openai/gpt-9"], true),
            (&[], &["deepseek/deepseek-v4.1", "z-ai/glm-9"], false),
        ] {
            let text = found(&[], programs, models).unwrap();
            Config::read(&text).unwrap_or_else(|error| panic!("{error}\n{text}"));
            assert_eq!(text.contains("review_by"), any, "{text}");
        }
    }

    #[test]
    fn a_clone_whose_repository_is_not_recognised() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(dir.path())
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            )
        };
        git(&["init", "-q"]);
        git(&["remote", "add", "origin", "x"]);
        for (url, name) in [
            ("https://github.com/acme/app", Some("acme/app")),
            ("https://github.com/acme/app.git", Some("acme/app")),
            ("ssh://git@github.com/acme/app.git", Some("acme/app")),
            ("https://gitlab.com/acme/app", None),
        ] {
            git(&["remote", "set-url", "origin", url]);
            assert_eq!(remote(dir.path()).as_deref(), name, "{url}");
        }
    }
}
