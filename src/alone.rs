//! A small machine of its own for one check, on Linux: its network, its processes and its shared memory. A test can start
//! a server and reach it, and nothing else that runs here. The sandbox can't make one, so `unshare` does, and our own
//! program starts the sandbox in there.

use std::{
    io::{self, BufRead, Read, Write},
    os::unix::process::{CommandExt, ExitStatusExt},
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio, exit},
    thread,
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{
    engine::Trouble,
    sandbox::{Net, Output, Sandbox, refused},
};

/// The word that tells our own program to do this.
pub const INSIDE: &str = "inside";

/// `/run` is where the services of the machine have their sockets, so it is emptied.
///
/// Its first argument is the folder to show as `/tmp`, which many tests name outright, or nothing. Only `ip` and `mount`
/// need the rights that `unshare` leaves, so they are gone before our program starts.
const START: &str = r#"set -e
PATH=$PATH:/usr/sbin:/sbin
ip link set lo up
mount -t tmpfs -o nosuid,nodev,noexec own /dev/shm
mount -t tmpfs -o nosuid,nodev,noexec own /run
if test -n "$1"; then mount --bind "$1" /tmp; fi
shift
exec setpriv --inh-caps=-all "$@""#;

/// What the program inside is told.
#[derive(Serialize, Deserialize)]
struct Job {
    line: String,
    limit: Duration,
    code: PathBuf,
    may_write: bool,
    home: PathBuf,
    tools: Vec<PathBuf>,
    env: Vec<(String, String)>,
}

/// What it answers.
#[derive(Serialize, Deserialize)]
struct Answer {
    status: i32,
    text: String,
    timed_out: bool,
}

/// Our own program, if this machine can do it. Not on macOS, and not where a Linux refuses it to ordinary users, as
/// Ubuntu does.
pub fn helper() -> Option<PathBuf> {
    let ready = alone(None, Path::new("true")).output().ok()?.status.success();
    std::env::current_exe().ok().filter(|_| ready)
}

fn alone(tmp: Option<&Path>, program: &Path) -> Command {
    let mut command = Command::new("unshare");
    // The run can read the variables of every process it sees, and Shipru has keys in its own.
    let kept = ["PATH", "HOME"].map(|name| (name, std::env::var_os(name).unwrap_or_default()));
    command
        .env_clear()
        .envs(kept)
        .args(["--user", "--map-current-user", "--keep-caps", "--net", "--ipc"])
        .args(["--pid", "--fork", "--kill-child", "--mount-proc"])
        .args(["sh", "-c", START, "sh"])
        .arg(tmp.unwrap_or(Path::new("")))
        .arg(program);
    command
}

/// Runs a shell line in the sandbox, on a machine of its own.
pub fn run(helper: &Path, sandbox: &Sandbox, line: &str, limit: Duration) -> Result<Output, Trouble> {
    // Not if that would hide what the run needs.
    let needed = [sandbox.code, sandbox.home, helper].into_iter();
    let mut needed = needed.chain(sandbox.tools.iter().map(PathBuf::as_path));
    let tmp = (!needed.any(|path| path.starts_with("/tmp"))).then_some(sandbox.home);
    let mut env = sandbox.env.to_owned();
    if tmp.is_some() {
        // The same folder by its shorter name. The path of a socket has to fit in about 100 characters.
        env.insert(0, ("TMPDIR".into(), "/tmp".into()));
    }
    let job = Job {
        line: line.to_owned(),
        limit,
        code: sandbox.code.to_owned(),
        may_write: sandbox.may_write,
        home: sandbox.home.to_owned(),
        tools: sandbox.tools.to_owned(),
        env,
    };
    let ask = || -> io::Result<_> {
        let mut child = alone(tmp, helper)
            .arg(INSIDE)
            // Ctrl-C lets a step end, so it is ours to answer.
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        // Held open until the end, because the program inside stops when it closes.
        let mut input = child.stdin.take();
        if let Some(input) = &mut input {
            writeln!(input, "{}", serde_json::to_string(&job)?)?;
        }
        child.wait_with_output()
    };
    let output = ask().map_err(refused)?;
    if !output.status.success() {
        return Err(refused(String::from_utf8_lossy(&output.stderr).trim()));
    }
    let answer: Answer = serde_json::from_slice(&output.stdout).map_err(refused)?;
    Ok(Output {
        status: ExitStatus::from_raw(answer.status),
        text: answer.text,
        timed_out: answer.timed_out,
    })
}

/// The program inside. It reads its job, and answers on standard output.
pub fn inside() -> Result<(), Trouble> {
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line).map_err(refused)?;
    let job: Job = serde_json::from_str(&line).map_err(refused)?;
    // If Shipru is gone, so is this, and the sandbox ends with it.
    thread::spawn(|| {
        let _ = io::stdin().lock().read(&mut [0]);
        exit(1)
    });
    let sandbox = Sandbox {
        code: &job.code,
        may_write: job.may_write,
        home: &job.home,
        tools: &job.tools,
        net: Net::Own,
        env: &job.env,
    };
    let mut command = Command::new("/bin/sh");
    command.args(["-c", &job.line]);
    let output = sandbox.run(command, job.limit)?;
    let answer = Answer {
        status: output.status.into_raw(),
        text: output.text,
        timed_out: output.timed_out,
    };
    println!("{}", serde_json::to_string(&answer).map_err(refused)?);
    Ok(())
}
