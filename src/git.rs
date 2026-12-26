//! The code itself: our own bare copy of each repository, and folders filled
//! from it for one step each. No setting or hook from such a folder is ever
//! used, because an agent may have written it.

use std::{
    collections::{BTreeMap, HashSet},
    ffi::OsStr,
    fmt::Write as _,
    fs::{self, File},
    io::{self, BufRead, BufReader},
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::PermissionsExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use sha2::{Digest, Sha256};
use shipru_core::Ours;
use uuid::Uuid;

use crate::engine::{Change, Trouble};

/// How much history an agent gets to read.
const HISTORY: &str = "50";

/// Where a repository comes from, and the sign-in for it if it needs one.
pub struct Remote {
    pub url: String,
    pub token: Option<String>,
}

/// Files that are in no commit, each with a print of what it holds.
pub type Extra = BTreeMap<PathBuf, Vec<u8>>;

/// Our copy of one repository.
#[derive(Debug, Clone)]
pub struct Repo {
    dir: PathBuf,
}

impl Repo {
    /// Creates our copy of a repository, or finds it.
    pub fn open(folder: &Path, name: &str) -> Result<Self, Trouble> {
        let repo = Self {
            dir: folder.join("repos").join(format!("{name}.git")),
        };
        if !repo.dir.join("HEAD").exists() {
            fs::create_dir_all(&repo.dir).map_err(broken)?;
            repo.git(["init", "--bare", "--quiet"])?;
        }
        Ok(repo)
    }

    /// A bare repository. It never holds a sign-in.
    pub fn folder(&self) -> &Path {
        &self.dir
    }

    /// Brings our copy up to date and returns the default branch's newest commit.
    pub fn fetch(&self, remote: &Remote) -> Result<String, Trouble> {
        let mut command = self.command([
            "fetch",
            "--prune",
            "--quiet",
            "--no-tags",
            &remote.url,
            "+HEAD:refs/shipru/default",
            "+refs/heads/shipru/*:refs/shipru/pushed/*",
        ]);
        sign_in(&mut command, remote);
        output(command).map_err(|error| Trouble {
            what: Ours::Unreachable,
            ..error
        })?;
        self.git(["rev-parse", "refs/shipru/default"])
    }

    /// Gets the newest commit of a pull request, which may come from a fork.
    pub fn fetch_pull(&self, remote: &Remote, number: u64) -> Result<(), Trouble> {
        let from = format!("+refs/pull/{number}/head:refs/shipru/offered/{number}");
        let mut command = self.command(["fetch", "--quiet", "--no-tags", &remote.url, &from]);
        sign_in(&mut command, remote);
        output(command).map(drop).map_err(|error| Trouble {
            what: Ours::Unreachable,
            ..error
        })
    }

    /// Pushes exactly this commit. `false` if someone else pushed first, which is never overwritten.
    pub fn push(&self, remote: &Remote, key: &str, commit: &str) -> Result<bool, Trouble> {
        let target = format!("{commit}:refs/heads/{}", branch(key));
        let mut command = self.command(["push", "--porcelain", &remote.url, &target]);
        sign_in(&mut command, remote);
        let pushed = command.output().map_err(broken)?;
        if pushed.status.success() {
            return Ok(true);
        }
        // The form that programs may rely on: a line that starts with "!" and ends with the reason.
        let said = String::from_utf8_lossy(&pushed.stdout);
        let mut refused = said.lines().filter(|line| line.starts_with('!'));
        if refused.any(|line| line.contains("(fetch first)") || line.contains("(non-fast-forward)")) {
            return Ok(false);
        }
        let detail = format!("{said}{}", String::from_utf8_lossy(&pushed.stderr));
        let what = if detail.contains("remote rejected") {
            Ours::Refused
        } else {
            Ours::Unreachable
        };
        Err(Trouble { what, detail })
    }

    /// Where the next draft of an issue starts: the last draft with the newest
    /// code merged in. If the two conflict, the new code wins and the draft is
    /// written again on top, so the branch only ever moves forward.
    pub fn start(&self, key: &str, default: &str) -> Result<String, Trouble> {
        let Some(last) = self.last(key)? else {
            return Ok(default.to_owned());
        };
        match self.catch_up(key, &last, default)? {
            Some(merged) => Ok(merged),
            None => self.drop_draft(&last, default),
        }
    }

    /// Starts an issue again from the default branch. Its branch still moves forward, so GitHub takes it, but nothing of
    /// the drafts so far is left in the code. `false` if a commit doesn't say who wrote it: that may be a person's.
    pub fn start_over(&self, key: &str, default: &str) -> Result<bool, Trouble> {
        let Some(last) = self.last(key)? else { return Ok(true) };
        if self.writers(key)?.iter().any(|name| name == "?") {
            return Ok(false);
        }
        let empty = self.drop_draft(&last, default)?;
        self.git(["update-ref", &draft_ref(key), &empty]).map(|_| true)
    }

    fn drop_draft(&self, last: &str, default: &str) -> Result<String, Trouble> {
        self.join(&format!("{default}^{{tree}}"), last, default)
    }

    /// Who wrote what an issue's branch holds, as each commit says in its message. The next draft builds on all of it.
    /// One that doesn't say it, such as one of a release before 0.1, gives "?".
    pub fn writers(&self, key: &str) -> Result<Vec<String>, Trouble> {
        let Some(last) = self.last(key)? else {
            return Ok(vec![]);
        };
        // What a new start left out of the code is nobody's any more.
        let mut besides = vec!["^refs/shipru/default".to_owned()];
        let merges = self.git([
            "log",
            "--first-parent",
            "--merges",
            "--format=%H %T %P",
            &last,
            &besides[0],
        ])?;
        for merge in merges.lines() {
            let [commit, tree, _, default] = merge.split(' ').collect::<Vec<_>>()[..] else {
                continue;
            };
            if self.git(["rev-parse", &format!("{default}^{{tree}}")])? == tree {
                besides.push(format!("^{commit}"));
                break;
            }
        }
        let format = "--format=by %(trailers:key=Written-by,valueonly,separator=%x20)";
        let mut ask = vec!["log", "--reverse", "--no-merges", format, &last];
        ask.extend(besides.iter().map(String::as_str));
        let names = self.git(ask)?;
        let mut writers: Vec<String> = Vec::new();
        for line in names.lines() {
            let name = Some(line.trim_start_matches("by").trim())
                .filter(|name| !name.is_empty())
                .unwrap_or("?");
            if !writers.iter().any(|known| known == name) {
                writers.push(name.to_owned());
            }
        }
        Ok(writers)
    }

    /// The last draft of an issue.
    pub fn last(&self, key: &str) -> Result<Option<String>, Trouble> {
        let pushed = self.find(&format!("refs/shipru/pushed/{key}"))?;
        let ours = self.find(&draft_ref(key))?;
        Ok(match (pushed, ours) {
            (Some(pushed), Some(ours)) if self.contains(&ours, &pushed)? => Some(ours),
            (Some(pushed), _) => Some(pushed),
            (None, ours) => ours,
        })
    }

    /// An issue's commit with the newest code merged in, or `None` if the two conflict.
    pub fn catch_up(&self, key: &str, commit: &str, default: &str) -> Result<Option<String>, Trouble> {
        if self.contains(commit, default)? {
            return Ok(Some(commit.to_owned()));
        }
        let Ok(tree) = self.git(["merge-tree", "--write-tree", "--name-only", commit, default]) else {
            return Ok(None);
        };
        let merged = self.join(&tree, commit, default)?;
        self.git(["update-ref", &draft_ref(key), &merged])?;
        Ok(Some(merged))
    }

    fn join(&self, tree: &str, commit: &str, default: &str) -> Result<String, Trouble> {
        let message = "Merge the latest code";
        self.git(["commit-tree", tree, "-p", commit, "-p", default, "-m", message])
    }

    /// Fills an empty folder with one commit and some history. The folder
    /// shares nothing with our copy, so whoever writes there can't change it.
    pub fn check_out(&self, commit: &str, into: &Path) -> Result<(), Trouble> {
        self.bring(None, commit, into)
    }

    /// Turns a folder that was checked out at `now` into `then`, and leaves what is in no commit.
    pub fn turn(&self, folder: &Path, now: &str, then: &str) -> Result<(), Trouble> {
        // Whatever ran in the folder may have changed its git settings, and git obeys those.
        fs::remove_dir_all(folder.join(".git")).map_err(broken)?;
        self.bring(Some(now), then, folder)
    }

    fn bring(&self, now: Option<&str>, then: &str, folder: &Path) -> Result<(), Trouble> {
        let here = |args: &[&str]| {
            let mut command = git();
            command.arg("-C").arg(folder).args(args);
            output(command)
        };
        let url = format!("file://{}", self.dir.display());
        here(&["init", "--quiet", "--initial-branch=work"])?;
        if let Some(now) = now {
            // Git removes only files it knows of.
            here(&["fetch", "--quiet", "--depth", "1", &url, now])?;
            here(&["read-tree", now])?;
        }
        here(&["fetch", "--quiet", "--depth", HISTORY, &url, then])?;
        here(&["reset", "--quiet", "--hard", then]).map(drop)
    }

    /// Every file in a folder that is not part of a commit, as it is now.
    pub fn extra(&self, folder: &Path, commit: &str) -> Result<Extra, Trouble> {
        let index = self.dir.join(format!("index-{}", Uuid::new_v4()));
        output(self.on(folder, &index, &["read-tree", commit]))?;
        let listed = self.on(folder, &index, &["ls-files", "-z", "--others"]).output();
        fs::remove_file(&index).map_err(broken)?;
        let listed = listed.map_err(broken)?;
        if !listed.status.success() {
            return Err(broken(io::Error::other("it could not list the files")));
        }
        let names = listed.stdout.split(|&byte| byte == 0).filter(|name| !name.is_empty());
        let files = names.map(|name| {
            let name = PathBuf::from(OsStr::from_bytes(name.strip_suffix(b"/").unwrap_or(name)));
            Ok((name.clone(), print(&folder.join(name))?))
        });
        files.collect::<io::Result<_>>().map_err(broken)
    }

    /// Commits what a folder holds now, on top of `parent`, without the files of `extra` that are still the same.
    /// `None` if nothing changed.
    pub fn commit(
        &self,
        key: &str,
        parent: &str,
        from: &Path,
        extra: &Extra,
        message: &str,
    ) -> Result<Option<String>, Trouble> {
        let index = self.dir.join(format!("index-{}", key.replace('/', "-")));
        let at = |args: &[&str]| output(self.on(from, &index, args));
        at(&["read-tree", parent])?;
        at(&["add", "--all", "."])?;
        let same = extra
            .iter()
            .filter(|(name, before)| print(&from.join(name)).is_ok_and(|now| now == **before));
        let names: Vec<_> = same
            .flat_map(|(name, _)| [name.as_os_str().as_bytes(), b"\0"])
            .collect();
        if !names.is_empty() {
            let list = index.with_extension("list");
            fs::write(&list, names.concat()).map_err(broken)?;
            let mut command = self.on(from, &index, &["update-index", "-z", "--force-remove", "--stdin"]);
            command.stdin(File::open(&list).map_err(broken)?);
            output(command)?;
            fs::remove_file(&list).map_err(broken)?;
        }
        let tree = at(&["write-tree"])?;
        fs::remove_file(&index).map_err(broken)?;
        if tree == self.git(["rev-parse", &format!("{parent}^{{tree}}")])? {
            return Ok(None);
        }
        let head = self.git(["commit-tree", &tree, "-p", parent, "-m", message])?;
        self.git(["update-ref", &draft_ref(key), &head])?;
        Ok(Some(head))
    }

    /// Drops the last draft, history and all. The next one starts at `base` again.
    pub fn forget(&self, key: &str, base: &str) -> Result<(), Trouble> {
        self.git(["update-ref", &draft_ref(key), base]).map(drop)
    }

    /// Whether any of these words is in what a commit adds or removes.
    pub fn mentions(&self, base: &str, head: &str, words: &[String]) -> Result<bool, Trouble> {
        let diff = self.git(["diff", "--no-ext-diff", "--no-textconv", "--text", base, head])?;
        Ok(words.iter().any(|word| diff.contains(word)))
    }

    /// All that the issue's branch changes, seen from where it left the default branch.
    pub fn diff(&self, default: &str, head: &str) -> Result<String, Trouble> {
        let range = format!("{default}...{head}");
        self.git(["diff", "--no-ext-diff", "--no-textconv", "--no-color", &range])
    }

    /// The size of that same change, for the record.
    pub fn change(&self, default: &str, head: String) -> Result<Change, Trouble> {
        let range = format!("{default}...{head}");
        let stat = self.git(["diff", "--no-ext-diff", "--no-textconv", "--numstat", &range])?;
        let mut change = Change {
            head,
            files: 0,
            added: 0,
            removed: 0,
        };
        for line in stat.lines() {
            // Binary files have "-" in place of the numbers.
            let mut counts = line.split('\t').map(|field| field.parse().unwrap_or(0));
            change.files += 1;
            change.added += counts.next().unwrap_or(0);
            change.removed += counts.next().unwrap_or(0);
        }
        Ok(change)
    }

    /// The changed files that match any of these. Git reads each as a folder, a file or a pattern.
    pub fn touched(&self, default: &str, head: &str, places: &[String]) -> Result<Vec<String>, Trouble> {
        let range = format!("{default}...{head}");
        // Without a place to look for, git would list every file.
        if places.is_empty() {
            return Ok(vec![]);
        }
        let args = ["diff", "--no-ext-diff", "--no-renames", "--name-only", &range, "--"];
        let names = self.git(args.into_iter().chain(places.iter().map(String::as_str)))?;
        Ok(names.lines().map(str::to_owned).collect())
    }

    /// The workflow files that any commit of a change touches, also one that a later merge undid: GitHub looks at each
    /// commit. A merge itself brings nothing new. What it takes from the default branch is on GitHub already, and that
    /// needs no permission.
    pub fn workflows(&self, base: &str, head: &str) -> Result<Vec<String>, Trouble> {
        let range = format!("{base}..{head}");
        let names = self.git([
            "log",
            "--no-merges",
            "--full-history",
            "--no-renames",
            "--format=",
            "--name-only",
            &range,
            "--",
            ".github/workflows",
        ])?;
        Ok(names
            .lines()
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// How many lines a landed change added, and how many of those the default branch still had at `then`, in
    /// seconds since 1970. A line that moved with its file counts as kept.
    pub fn kept(&self, commit: &str, then: u64) -> Result<(u32, u32), Trouble> {
        let default = "refs/shipru/default";
        let before = format!("--before=@{then}");
        let end = self.git(["rev-list", "-1", "--first-parent", &before, default])?;
        // A merge commit brings several, and each line names the one it came from.
        let range = format!("{commit}^1..{commit}");
        let ours = self.git(["rev-list", &range])?;
        let added = self.change(&format!("{commit}^1"), commit.to_owned())?.added;
        let renamed = self.git([
            "diff",
            "--no-ext-diff",
            "-z",
            "-M",
            "--name-status",
            "--diff-filter=R",
            commit,
            &end,
        ])?;
        let renamed: Vec<_> = renamed.split('\0').collect();
        let renamed: BTreeMap<_, _> = renamed.as_chunks().0.iter().map(|[_, old, new]| (*old, *new)).collect();
        let files = self.git(["diff", "--no-ext-diff", "-z", "--name-only", "--diff-filter=d", &range])?;
        let mut kept = 0;
        for file in files.split('\0').filter(|file| !file.is_empty()) {
            let file = renamed.get(file).unwrap_or(&file);
            if self.find(&format!("{end}:{file}"))?.is_some() {
                let lines = self.git(["blame", "-l", "-s", &end, "--", file])?;
                let from = lines.lines().filter_map(|line| line.split(' ').next());
                kept += from.filter(|name| ours.lines().any(|one| one == *name)).count();
            }
        }
        // A binary file has lines here, but none that were counted as added.
        Ok((u32::try_from(kept).unwrap_or(u32::MAX).min(added), added))
    }

    /// A commit of the default branch, in full, and the one before it.
    pub fn step(&self, commit: &str) -> Result<(String, String), Trouble> {
        if !self.contains("refs/shipru/default", commit)? {
            return Err(broken(io::Error::other(format!(
                "{commit} is not on the default branch"
            ))));
        }
        let of = |name: &str| self.git(["rev-parse", "--verify", name]);
        Ok((of(&format!("{commit}^1"))?, of(&format!("{commit}^{{commit}}"))?))
    }

    /// Makes `place` a repository whose newest commit is this one. Nothing later is in it.
    pub fn end_at(&self, commit: &str, place: &Path) -> Result<(), Trouble> {
        if place.exists() {
            fs::remove_dir_all(place).map_err(broken)?;
        }
        fs::create_dir_all(place).map_err(broken)?;
        let there = |args: &[&str]| {
            let mut command = git();
            command.env("GIT_DIR", place).args(args);
            output(command)
        };
        there(&["init", "--bare", "--quiet", "--initial-branch=main"])?;
        let from = format!("file://{}", self.dir.display());
        there(&[
            "fetch",
            "--quiet",
            "--no-tags",
            &from,
            &format!("{commit}:refs/heads/main"),
        ])
        .map(drop)
    }

    /// `head`, but with everything in `places` exactly as it is in another commit.
    pub fn overlay(&self, head: &str, other: &str, places: &[String]) -> Result<String, Trouble> {
        let index = self.dir.join(format!("index-{}", Uuid::new_v4()));
        let args = ["diff-tree", "-r", "-z", "--no-renames", head, other, "--"];
        let changed = self.command(args.into_iter().chain(places.iter().map(String::as_str)));
        let changed = output(changed)?;
        // From `:mode mode name name status` and a path, to `mode name` and a path. A file that is gone has mode 0.
        let mut parts = changed.split('\0').filter(|part| !part.is_empty());
        let mut list = String::new();
        while let (Some(about), Some(path)) = (parts.next(), parts.next()) {
            let fields: Vec<_> = about.split(' ').collect();
            let [_, mode, _, name, _] = fields[..] else {
                return Err(broken(io::Error::other("git described a change in a new way")));
            };
            let _ = write!(list, "{mode} {name}\t{path}\0");
        }
        let wanted = index.with_extension("list");
        fs::write(&wanted, list).map_err(broken)?;
        let at = |args: &[&str]| {
            let mut command = self.command(args.iter().copied());
            command.env("GIT_INDEX_FILE", &index);
            command.stdin(File::open(&wanted).map_err(broken)?);
            output(command)
        };
        at(&["read-tree", head])?;
        at(&["update-index", "-z", "--index-info"])?;
        let tree = at(&["write-tree"])?;
        fs::remove_file(&index)
            .and_then(|()| fs::remove_file(&wanted))
            .map_err(broken)?;
        self.git(["commit-tree", &tree, "-p", head, "-m", "Add the tests"])
    }

    /// The number of lines a file has in a commit. `None` if it isn't there.
    pub fn lines(&self, commit: &str, file: &str) -> Result<Option<usize>, Trouble> {
        let Some(blob) = self.find(&format!("{commit}:{file}"))? else {
            return Ok(None);
        };
        Ok(Some(self.git(["cat-file", "-p", &blob])?.lines().count()))
    }

    /// Whether a file has every word of this name in a commit. A test's name can hold more than one, as in `Kind/case`.
    pub fn holds(&self, commit: &str, file: &str, name: &str) -> Result<bool, Trouble> {
        let Some(blob) = self.find(&format!("{commit}:{file}"))? else {
            return Ok(false);
        };
        let text = self.git(["cat-file", "-p", &blob])?;
        let words = |text| str::split(text, |c: char| !c.is_alphanumeric() && c != '_');
        let there: HashSet<&str> = words(&text).collect();
        Ok(words(name).all(|word| word.is_empty() || there.contains(word)))
    }

    /// What a name in Git stands for, if anything.
    pub fn find(&self, name: &str) -> Result<Option<String>, Trouble> {
        let found = self.command(["rev-parse", "--verify", "--quiet", name]).output();
        let found = found.map_err(broken)?;
        let text = String::from_utf8_lossy(&found.stdout).trim().to_owned();
        Ok(found.status.success().then_some(text))
    }

    fn contains(&self, commit: &str, earlier: &str) -> Result<bool, Trouble> {
        let mut command = self.command(["merge-base", "--is-ancestor", earlier, commit]);
        Ok(command.status().map_err(broken)?.success())
    }

    fn git<'a>(&self, args: impl IntoIterator<Item = &'a str>) -> Result<String, Trouble> {
        output(self.command(args))
    }

    fn on(&self, folder: &Path, index: &Path, args: &[&str]) -> Command {
        let mut command = self.command(args.iter().copied());
        command.env("GIT_INDEX_FILE", index).env("GIT_WORK_TREE", folder);
        command.current_dir(folder);
        command
    }

    fn command<'a>(&self, args: impl IntoIterator<Item = &'a str>) -> Command {
        let mut command = git();
        command.env("GIT_DIR", &self.dir).args(args);
        command
    }
}

/// Tells one state of a file from another. What a folder holds is not looked at.
fn print(path: &Path) -> io::Result<Vec<u8>> {
    let about = fs::symlink_metadata(path)?;
    if about.is_symlink() {
        return Ok(fs::read_link(path)?.into_os_string().into_vec());
    }
    let mut hash = Sha256::new();
    if about.is_file() {
        hash.update(about.permissions().mode().to_le_bytes());
        let mut file = BufReader::with_capacity(1 << 16, File::open(path)?);
        while let part @ [_, ..] = file.fill_buf()? {
            hash.update(part);
            let read = part.len();
            file.consume(read);
        }
    }
    Ok(hash.finalize().to_vec())
}

/// The branch for an issue's pull request.
pub fn branch(key: &str) -> String {
    format!("shipru/{key}")
}

/// The first number whose branch is still free in somebody's repository.
pub fn free_number(code: &Path) -> Result<u64, Trouble> {
    let mut command = git();
    command
        .arg("-C")
        .arg(code)
        .args(["for-each-ref", "--format=%(refname:lstrip=3)", "refs/heads/shipru"]);
    let taken = output(command)?;
    let taken = taken.lines().filter_map(|number| number.parse::<u64>().ok());
    Ok(taken.max().unwrap_or(0) + 1)
}

fn draft_ref(key: &str) -> String {
    format!("refs/shipru/draft/{key}")
}

/// Git with none of the machine's settings, so it does the same everywhere.
fn git() -> Command {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        let name_text = name.to_string_lossy();
        // Certificates are the network's business, not ours.
        if name_text.starts_with("GIT_") && !name_text.starts_with("GIT_SSL_") {
            command.env_remove(name);
        }
    }
    command
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "Shipru")
        .env("GIT_AUTHOR_EMAIL", "shipru@localhost")
        .env("GIT_COMMITTER_NAME", "Shipru")
        .env("GIT_COMMITTER_EMAIL", "shipru@localhost")
        .stdin(Stdio::null());
    command
}

/// The token goes in the environment, because every program can read another's arguments.
fn sign_in(command: &mut Command, remote: &Remote) {
    if let Some(token) = &remote.token {
        command
            .env("SHIPRU_TOKEN", token)
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "credential.helper")
            .env(
                "GIT_CONFIG_VALUE_0",
                "!f() { echo username=x-access-token; echo \"password=$SHIPRU_TOKEN\"; }; f",
            );
    }
}

fn output(mut command: Command) -> Result<String, Trouble> {
    let output = command.output().map_err(broken)?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim_end().to_owned());
    }
    let step = command
        .get_args()
        .find(|arg| !arg.to_string_lossy().starts_with('-'))
        .unwrap_or_default();
    Err(Trouble {
        what: Ours::Git,
        detail: format!(
            "git {} failed: {}",
            step.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    })
}

fn broken(error: io::Error) -> Trouble {
    Trouble {
        what: Ours::Git,
        detail: format!("git could not run: {error}"),
    }
}
