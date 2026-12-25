//! The operating system's own sandbox, around everything an agent runs and
//! everything it wrote. If it can't start, nothing runs.

use std::{
    env,
    error::Error,
    ffi::OsString,
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    time::Duration,
};

use procage::{
    AsyncChild, Cage, CageOptions,
    policy::{
        Access, Allowlist, Construct, FsRule, FsTarget, HardDenyClass, Lifetime, LowerOptions, Network, Ports, Signals,
        explain::{Decision, Op},
        presets,
    },
    proxy::Flow,
};
use shipru_core::Ours;

use crate::engine::Trouble;

/// How much of a command's output is kept.
const OUTPUT: usize = 4 << 20;

/// The sandbox closes the service that macOS keeps its trusted certificates in. The same list is also a file.
const CERTIFICATES: Option<(&str, &str)> = if cfg!(target_os = "macos") {
    Some(("SSL_CERT_FILE", "/etc/ssl/cert.pem"))
} else {
    None
};

/// What Linux says of the machine. Programs and tests read these to learn how many processors and how much memory there
/// are, and when it started. The rest of `/proc` shows other processes, so it stays closed. `/proc/self` too: a rule on
/// it would open our own.
const MACHINE: [&str; 7] = [
    "/proc/cpuinfo",
    "/proc/meminfo",
    "/proc/stat",
    "/proc/uptime",
    "/proc/loadavg",
    "/proc/sys",
    "/sys/fs/cgroup",
];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Host {
    pub name: String,
    pub port: u16,
}

/// What one run may reach.
#[derive(Debug, Clone, Copy)]
pub enum Net<'a> {
    Nothing,
    Hosts(&'a [Host]),
    /// Servers on this machine: those it starts itself, but also every other one.
    Machine,
    /// Everything on a machine that `alone` made for this run: its network, its list of processes and its shared memory.
    Own,
}

/// What one run may touch. Everything else is refused.
#[derive(Debug, Clone)]
pub struct Sandbox<'a> {
    /// Where it starts.
    pub code: &'a Path,
    pub may_write: bool,
    /// Its own home folder, thrown away afterwards.
    pub home: &'a Path,
    /// Tools it may read and run.
    pub tools: &'a [PathBuf],
    pub net: Net<'a>,
    pub env: &'a [(String, String)],
}

pub struct Output {
    pub status: ExitStatus,
    pub text: String,
    pub timed_out: bool,
}

impl Sandbox<'_> {
    /// Runs a command to its end and keeps what it printed.
    pub fn run(&self, mut command: Command, limit: Duration) -> Result<Output, Trouble> {
        let cage = self.cage()?;
        self.prepare(&mut command, &cage)?;
        let output = cage
            .spawn(&mut command)
            .map_err(refused)?
            .output_timeout(limit)
            .map_err(refused)?;
        let text = [output.stdout, output.stderr].map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
        Ok(Output {
            status: output.status,
            text: text.join(""),
            timed_out: output.timed_out,
        })
    }

    /// Starts a command to talk to. Dropping it ends every process it started.
    pub(crate) fn start(&self, mut command: Command) -> Result<AsyncChild, Trouble> {
        let cage = self.cage()?;
        self.prepare(&mut command, &cage)?;
        cage.spawn_async(&mut command.into()).map_err(refused)
    }

    /// The sandbox passes on only a few harmless variables, and those set here.
    fn prepare(&self, command: &mut Command, cage: &Cage) -> Result<(), Trouble> {
        if cfg!(target_os = "macos") {
            command.env("PATH", self.path(cage).map_err(refused)?);
        }
        command
            .current_dir(self.code)
            .env("HOME", self.home)
            // The shared one is closed, so what an agent leaves there is its own. Claude Code has another name for it.
            .env("TMPDIR", self.home)
            .env("CLAUDE_CODE_TMPDIR", self.home)
            // Git stops where it may not read the machine's own settings, as with Homebrew's.
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .envs(CERTIFICATES)
            .envs(self.env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Ok(())
    }

    /// Where programs are looked for, without the folders that the sandbox closes. macOS refuses even to say that a
    /// program is not in one of those, and then many programs stop looking. A tool that lies alone in a closed folder is
    /// found through a link.
    fn path(&self, cage: &Cage) -> Result<OsString, Box<dyn Error>> {
        // Homes of install commands are used again, also by two at once. The same name always means the same links.
        let mut name = DefaultHasher::new();
        self.tools.hash(&mut name);
        let links = self.home.join(format!(".tools-{:x}", name.finish()));
        match fs::create_dir(&links) {
            // What ran here before may have put a link there, to have us write elsewhere.
            Err(_) if fs::symlink_metadata(&links).is_ok_and(|links| links.is_dir()) => {}
            made => made?,
        }
        for tool in self.tools.iter().filter(|tool| tool.is_file()) {
            let link = links.join(tool.file_name().unwrap_or_default());
            match symlink(tool, link) {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error.into()),
                _ => {}
            }
        }
        let path = env::var_os("PATH").unwrap_or_default();
        let open = |folder: &PathBuf| {
            let answer = cage.explain(Op::Exec, folder.join("any"));
            answer.is_ok_and(|answer| answer.decision == Decision::Allowed)
        };
        let folders = env::split_paths(&path).filter(open);
        Ok(env::join_paths([links].into_iter().chain(folders))?)
    }

    fn cage(&self) -> Result<Cage, Trouble> {
        let code = self.code.try_into().map_err(refused)?;
        let mut policy = if self.may_write {
            presets::agent_workspace(&code)
        } else {
            presets::agent_readonly(&code)
        };
        let mut allow = |path: &Path, access: &[Access]| -> Result<(), Trouble> {
            let path = FsTarget::Subpath(path.try_into().map_err(refused)?);
            policy
                .fs
                .extend(access.iter().map(|access| FsRule::new(*access, path.clone())));
            Ok(())
        };
        // Tests often write a small program there and start it.
        allow(self.home, &[Access::Write, Access::Exec])?;
        for tool in self.tools {
            allow(tool, &[Access::Read, Access::Exec])?;
        }
        if matches!(self.net, Net::Own) {
            allow(Path::new("/proc"), &[Access::Read])?;
            allow(Path::new("/dev/shm"), &[Access::Write])?;
        }
        for path in MACHINE.map(Path::new).into_iter().filter(|path| path.exists()) {
            allow(path, &[Access::Read])?;
        }
        // Its word for any rule on `/proc`. Ours show no other process, or only those of this run.
        policy.accept.insert(Construct::ProcOtherProcesses);

        // The sandbox would also guard files that other tools trust, such as git hooks. Plain Ubuntu can't do
        // that inside a folder that may be written, and we don't need it: nothing in there is ever trusted.
        policy.waive.insert(HardDenyClass::TrustHandoff);
        let mut options = CageOptions::default().with_output_limit(OUTPUT);
        match self.net {
            Net::Nothing | Net::Hosts([]) => {}
            Net::Machine => policy.net = Network::Loopback(Ports::Any),
            Net::Own => {
                policy.ipc.sysv = true;
                if tells_sockets_apart() {
                    policy.net = Network::Ip;
                    policy.ipc.unix_sockets = vec![code, self.home.try_into().map_err(refused)?];
                    // Before Linux 7.0 it can't refuse the sockets of others by their place, and hides those that are
                    // there when the run starts.
                    policy.accept.insert(Construct::IpcUnixSockets);
                } else {
                    // `alone` hides those in `/run`, where services have them, and those without a file. The sandbox hides
                    // those of services and container engines elsewhere that are there when the run starts.
                    policy.net = Network::All;
                    options = options.with_lower(LowerOptions::default().accept_spawn_snapshot());
                }
                // Only its own are there. Any less, and it would get a second list of processes, which `/proc` doesn't match.
                policy.process.signals = Signals::SameUser;
                // Tests start programs in sessions of their own. `alone` ends them all with the run.
                policy.process.lifetime = Lifetime::Tree;
            }
            Net::Hosts(hosts) => {
                policy.net = Network::Proxy(Allowlist::new([""; 0]).map_err(refused)?);
                let hosts = hosts.to_vec();
                options = options.with_local_decisions().with_proxy_decider(move |flow: &Flow| {
                    hosts
                        .iter()
                        .any(|host| host.name == flow.host && host.port == flow.port)
                });
            }
        }
        Cage::with_options(&policy, &options).map_err(refused)
    }
}

/// Whether the sandbox can keep a run from the socket files of others, which it can from Linux 6.12.
#[cfg(target_os = "linux")]
fn tells_sockets_apart() -> bool {
    procage::linux::probe().landlock_abi >= 6
}

#[cfg(not(target_os = "linux"))]
fn tells_sockets_apart() -> bool {
    true
}

pub(crate) fn refused(error: impl std::fmt::Display) -> Trouble {
    Trouble {
        what: Ours::Sandbox,
        detail: format!("the sandbox could not start: {error}"),
    }
}
