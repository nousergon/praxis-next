use std::{
    error::Error,
    fs,
    io::{self, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use clap::{Parser, Subcommand};
use shipru::{
    alert::Alerts,
    alone,
    compare::{self, Book, Comparison, Past, Task},
    config::Config,
    dashboard::Dashboard,
    engine::{Engine, Hub, Next},
    git::{branch, free_number},
    github::{self, Registration},
    init,
    ledger::{Ledger, Reader, Waiting},
    local::Local,
    log,
    metrics::Metrics,
    offers::{Offer, Router},
    sandbox::{Net, Sandbox},
};
use shipru_core::{Event, Stage};
use signal_hook::consts::{SIGINT, SIGTERM};
use tracing::{error, info, info_span, warn};
use uuid::Uuid;

/// How many bytes of a project's downloads are kept.
const DOWNLOADS: u64 = 2 << 30;

/// Runs any coding agent on your GitHub issues.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// The settings file
    #[arg(long, global = true, default_value = "shipru.toml")]
    config: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Write the first settings for the repository you are in
    Init {
        /// Where to buy models: openrouter or deepinfra. Without `--model`, it lists them with their prices
        #[arg(long)]
        router: Option<String>,
        /// A model that the router offers. It can be given more than once
        #[arg(long = "model", requires = "router")]
        models: Vec<String>,
    },
    /// Check that everything Shipru needs is there and safe, and say how to fix what isn't
    Doctor,
    /// Run each repository's own check in the sandbox, on its newest code. An issue is worked on only where that passes
    Check {
        /// Repositories from the settings, instead of all
        repos: Vec<String>,
    },
    /// Make the GitHub App that Shipru works as, with one click in your browser
    App,
    /// List the labelled issues, and what is wrong with those that can't be worked on
    Scan,
    /// Work on labelled issues until stopped
    Run,
    /// Work on one issue from a file, in a folder of code, without GitHub
    Try {
        /// The issue. Its first line is the title
        issue: PathBuf,
        /// A git repository. The finished change becomes a branch there
        #[arg(long, default_value = ".")]
        code: PathBuf,
    },
    /// Say whether Shipru is running, and what it is doing. It fails if it is not running or stuck
    Status,
    /// Begin no new issue, but finish those that were begun. It works at once, also on a Shipru that is running
    Pause,
    /// Begin new issues again after a pause
    Resume,
    /// Show everything that happened to one issue
    Log {
        /// Such as owner/name#12
        issue: String,
    },
    /// Show what was done, how well and at what cost
    Metrics {
        /// Only issues taken in the last so many days
        #[arg(long)]
        days: Option<u64>,
        /// Everything, for another program to read
        #[arg(long)]
        json: bool,
        /// The sums in the text format of Prometheus. Its node exporter reads them from a file
        #[arg(long, conflicts_with_all = ["json", "days"])]
        prometheus: bool,
    },
    /// Show all of it on a page in your browser. Only who has the address it prints can open it, and it changes nothing
    Dashboard {
        #[arg(long, default_value_t = 4747)]
        port: u16,
    },
    /// Find out which model is best at your code, on issues that were solved before. GitHub sees nothing of it.
    /// What it costs is counted apart from `shipru run`, against the same daily limits
    Compare {
        /// What to try: a JSON list, each with the `issue` and the `commit` that solved it.
        /// Without it, only the results so far are shown
        tasks: Option<PathBuf>,
        /// Agents from the settings, instead of all that write
        #[arg(long, value_delimiter = ',')]
        agents: Vec<String>,
        /// How often each agent gets each task
        #[arg(long, default_value_t = 1)]
        times: usize,
        /// Everything, for another program to read
        #[arg(long)]
        json: bool,
    },
    /// Prove that no item was lost, and count the items in each stage
    Verify,
    /// How Shipru calls itself, to run a check in a network of its own
    #[command(hide = true)]
    Inside,
}

/// Its errors are in our own words, because `main` logs them.
fn run(cli: &Cli) -> Result<(), Box<dyn Error>> {
    if matches!(cli.command, Command::Inside) {
        return alone::inside().map_err(|trouble| trouble.detail.into());
    }
    if let Command::Init { router, models } = &cli.command {
        return init(&cli.config, router.as_deref(), models);
    }
    let text = fs::read_to_string(&cli.config)
        .map_err(|error| format!("the settings {} can't be read: {error}", cli.config.display()))?;
    let config = Config::read(&text)?;
    let ledger = config.folder.join("ledger.db");
    match &cli.command {
        Command::Try { issue, code } => attempt(&config, issue, code)?,
        Command::Doctor => doctor(&config)?,
        Command::Check { repos } => check(&config, repos)?,
        Command::App => app(&config)?,
        Command::Inside | Command::Init { .. } => {}
        Command::Scan => scan(&config)?,
        Command::Run => work(&config, &ledger)?,
        Command::Status => status(&ledger, &config.pause_file())?,
        Command::Pause => {
            fs::create_dir_all(&config.folder)?;
            fs::write(config.pause_file(), "")?;
            println!("Paused. What was begun is finished. `shipru resume` ends the pause.");
        }
        Command::Resume => {
            if config.pause_file().exists() {
                fs::remove_file(config.pause_file())?;
            }
            println!("Not paused.");
        }
        Command::Log { issue } => log(&ledger, issue)?,
        Command::Metrics { days, json, prometheus } => {
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            let since = days.map_or(0, |days| now.saturating_sub(days.saturating_mul(86_400)));
            let metrics = Metrics::of(&Reader::open(&ledger)?.entries()?, since * 1000, now * 1000);
            if *json {
                println!("{}", serde_json::to_string(&metrics)?);
            } else if *prometheus {
                print!("{}", metrics.prometheus());
            } else {
                print!("{metrics}");
            }
        }
        Command::Compare {
            tasks,
            agents,
            times,
            json,
        } => {
            let folder = config.comparisons();
            fs::create_dir_all(&folder)?;
            let mut book = Book::open(&folder)?;
            if let Some(tasks) = tasks {
                compare(&config, &folder, tasks, agents, *times, &mut book)?;
            }
            let models = config.models();
            let comparison = Comparison::of(&book.records, &models);
            if *json {
                println!("{}", serde_json::to_string(&comparison)?);
            } else {
                print!("{comparison}");
            }
        }
        Command::Dashboard { port } => {
            // One that never ran has nothing to show yet, but its page can wait for it.
            fs::create_dir_all(&config.folder)?;
            let listener = TcpListener::bind(("127.0.0.1", *port))?;
            let key = Uuid::new_v4().simple().to_string();
            println!(
                "Open http://{}/{key}/ in a browser on this machine.",
                listener.local_addr()?
            );
            let stuck = STUCK;
            Dashboard {
                key,
                config,
                ledger,
                stuck,
            }
            .serve(&listener);
        }
        Command::Verify => {
            let balance = Reader::open(&ledger)?.verify()?;
            for (stage, items) in &balance {
                println!("{:<10} {items}", stage.name());
            }
            println!("{:<10} {}", "total", balance.values().sum::<u64>());
            info!(items = balance.values().sum::<u64>(), "ledger balances");
        }
    }
    Ok(())
}

/// The loop looks around every minute, but a slow GitHub can take it a few.
const STUCK: Duration = Duration::from_secs(10 * 60);

fn log(ledger: &Path, issue: &str) -> Result<(), Box<dyn Error>> {
    let id = issue.parse()?;
    let entries = Reader::open(ledger)?.log(&id)?;
    if entries.is_empty() {
        return Err(format!("{id} was never taken").into());
    }
    for (at, stage, event) in entries {
        let mut event: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&event)?;
        let mut text = |name| event.remove(name).and_then(|value| value.as_str().map(str::to_owned));
        let (kind, detail) = (text("kind").unwrap_or_default(), text("detail").unwrap_or_default());
        println!("{at}  {stage:<12} {kind:<14} {}", serde_json::Value::Object(event));
        // What an agent or a check said has many lines.
        detail.lines().for_each(|line| println!("    {line}"));
    }
    Ok(())
}

fn status(ledger: &Path, pause_file: &Path) -> Result<(), Box<dyn Error>> {
    let reader = Reader::open(ledger)?;
    for Waiting { id, .. } in reader.unfinished()? {
        let Some(item) = reader.item(&id)? else { continue };
        let writer = item
            .writer
            .map(|writer| format!(", written by {writer}"))
            .unwrap_or_default();
        println!(
            "{id}  {}{writer}, {} failed drafts",
            item.stage.name(),
            item.failed_drafts
        );
    }
    if pause_file.exists() {
        println!("Paused. No new issue is begun until `shipru resume`.");
    }
    match Reader::seen(ledger)? {
        None => Err("Shipru is not running".into()),
        Some(ago) if ago > STUCK => Err(format!(
            "Shipru is stuck: it has not listed its issues in the last {} minutes. Its log says why",
            STUCK.as_secs() / 60
        )
        .into()),
        Some(ago) => {
            println!("Running. It last looked around {} seconds ago.", ago.as_secs());
            Ok(())
        }
    }
}

fn init(file: &Path, router: Option<&str>, models: &[String]) -> Result<(), Box<dyn Error>> {
    let router = router.map(Router::named).transpose()?;
    let mut offers = router.map(Router::offers).transpose()?.unwrap_or_default();
    if router.is_some() && models.is_empty() {
        println!(
            "{:<60} {:>9} {:>9}",
            "US dollars for a million tokens", "read", "written"
        );
        for Offer {
            model, input, output, ..
        } in offers
        {
            println!("{model:<60} {input:>9.3} {output:>9.3}");
        }
        return Ok(());
    }
    if let Some(model) = models
        .iter()
        .find(|model| !offers.iter().any(|offer| offer.model == **model))
    {
        return Err(format!("the router offers no {model}. Without `--model`, this lists what it offers").into());
    }
    offers.retain(|offer| models.contains(&offer.model));
    let text = init::settings(Path::new("."), variable, router.map(|router| (router, &offers[..])))?;
    let mut new =
        fs::File::create_new(file).map_err(|error| format!("{} can't be written: {error}", file.display()))?;
    new.write_all(text.as_bytes())?;
    println!("{text}");
    println!(
        "This is in {}. Correct what is wrong, then run `shipru doctor` and `shipru check`.",
        file.display()
    );
    Ok(())
}

fn doctor(config: &Config) -> Result<(), Box<dyn Error>> {
    let mut healthy = true;
    let mut say = |what: &str, problems: &[String]| {
        healthy &= problems.is_empty();
        println!("{} {what}", if problems.is_empty() { "ok " } else { "BAD" });
        problems.iter().for_each(|problem| println!("      {problem}"));
    };
    let shop = config
        .shop((), Arc::default(), variable)
        .map_err(|error| error.to_string());
    say("agents", shop.as_ref().err().map_or(&[], std::slice::from_ref));
    let tools = shop.map(|shop| shop.tools).unwrap_or_default();

    let room = config.folder.join("doctor");
    fs::create_dir_all(&room)?;
    let room = room.canonicalize()?;
    let sandbox = Sandbox {
        code: &room,
        may_write: false,
        home: &room,
        tools: &tools,
        net: Net::Nothing,
        env: &[],
    };
    let ran = sandbox.run(std::process::Command::new("true"), Duration::from_secs(10));
    say("sandbox", ran.map_err(|trouble| trouble.detail).err().as_slice());

    // Nothing is wrong without it, so it is only told. Where it is there, checks run in it, so it has to work.
    if let Some(helper) = alone::helper() {
        let ran = alone::run(&helper, &sandbox, "true", Duration::from_secs(10));
        say(
            "servers in checks",
            ran.map_err(|trouble| trouble.detail).err().as_slice(),
        );
    } else {
        println!("no  servers in checks: see `local_servers` in shipru.example.toml");
    }

    match config.github(variable) {
        Err(error) => say("GitHub", &[error.to_string()]),
        Ok(github) => {
            for repo in config.repos() {
                // The rules for merging matter only if Shipru may ask for one.
                let problems = if config.lands().any(|lands| lands == repo) {
                    github.unsafe_to_land(repo, config.reviews())
                } else {
                    github.default_branch(repo).map(|_| vec![])
                };
                say(repo, &problems.unwrap_or_else(|trouble| vec![trouble.detail]));
            }
            if let Some(problems) = github.linear_problems() {
                say("Linear", &problems.unwrap_or_else(|trouble| vec![trouble.detail]));
            }
        }
    }
    if config.lands().next().is_some() {
        println!(
            "Check by hand that your Shipru app is on no bypass list of GitHub's rules. Only an administrator can see that."
        );
    }
    if healthy {
        Ok(())
    } else {
        Err("not ready, for the reasons above".into())
    }
}

fn check(config: &Config, named: &[String]) -> Result<(), Box<dyn Error>> {
    let github = &config.github(variable)?;
    let mut shop = config.shop(github, stopped_by_signals()?, variable)?;
    // A Shipru that runs uses the folder itself.
    shop.dir = config.folder.join("check");
    fs::create_dir_all(&shop.dir)?;
    shop.dir = shop.dir.canonicalize()?;
    shop.drop_rooms()?;
    let known: Vec<_> = config.repos().collect();
    if let Some(name) = named.iter().find(|name| !known.contains(&name.as_str())) {
        return Err(format!("{name} is not in the settings").into());
    }
    let mut healthy = true;
    for repo in known
        .into_iter()
        .filter(|repo| named.is_empty() || named.iter().any(|name| name == repo))
    {
        let began = Instant::now();
        let failure = shop.sound_base(&format!("{repo}#1").parse()?).err();
        healthy &= failure.is_none();
        let seconds = began.elapsed().as_secs();
        println!(
            "{} {repo}  ({seconds} s)",
            if failure.is_none() { "ok " } else { "BAD" }
        );
        for line in failure.iter().flat_map(|failure| failure.detail.lines()) {
            println!("      {line}");
        }
    }
    if healthy {
        Ok(())
    } else {
        Err("not every repository passes its own check here".into())
    }
}

fn app(config: &Config) -> Result<(), Box<dyn Error>> {
    let repos: Vec<_> = config.repos().collect();
    let registration = Registration::open(github::API, "https://github.com", &repos, &config.folder)
        .map_err(|trouble| trouble.detail)?;
    let address = registration.address().map_err(|trouble| trouble.detail)?;
    println!("Open this in a browser on this machine, and press the button:\n\n  {address}\n");
    let app = registration.wait().map_err(|trouble| trouble.detail)?;
    println!("Put this in your settings:\n");
    println!(
        "  [github]\n  app_id = \"{}\"\n  key_file = {:?}\n",
        app.id, app.key_file
    );
    println!(
        "Then choose its repositories here, and run `shipru doctor`:\n\n  {}",
        app.install
    );
    Ok(())
}

fn scan(config: &Config) -> Result<(), Box<dyn Error>> {
    let github = &config.github(variable)?;
    let mut ready = vec![];
    for place in github.places() {
        ready.extend(github.ready(&place).map_err(|trouble| trouble.detail)?);
    }
    for (id, _) in ready {
        let issue = github.issue(&id).map_err(|trouble| trouble.detail)?;
        let ready = if issue.blocked {
            "waits for another issue"
        } else {
            "ready"
        };
        let state = issue.problem.map_or(ready, shipru_core::Issue::words);
        println!("{id}  {}  ({state})", issue.title);
    }
    Ok(())
}

fn work(config: &Config, ledger: &Path) -> Result<(), Box<dyn Error>> {
    if config.works_on().next().is_none() {
        return Err("level = \"observe\" changes nothing. Use `shipru scan`, or set another level".into());
    }
    let stop = stopped_by_signals()?;
    let github = &config.github(variable)?;
    for repo in config.lands() {
        let problems = github
            .unsafe_to_land(repo, config.reviews())
            .map_err(|trouble| trouble.detail)?;
        if let Some(problem) = problems.first().and_then(|problem| problem.lines().next()) {
            return Err(format!("{repo} is not safe to merge into: {problem}. `shipru doctor` says more").into());
        }
    }
    let shop = config.shop(github, Arc::clone(&stop), variable)?;
    fs::create_dir_all(&config.folder)?;
    // Opening it shows that no other Shipru works here.
    let ledger = Ledger::open(ledger)?;
    if let Err(error) = shop.drop_rooms().and_then(|()| shop.drop_downloads(DOWNLOADS)) {
        warn!(%error, "old files can't be deleted");
    }
    let engine = Engine::new(ledger, github, shop, config.settings()?, config.alerts(variable)?);
    info!("working");
    engine.run(&stop)?;
    info!("stopped");
    Ok(())
}

fn stopped_by_signals() -> io::Result<Arc<AtomicBool>> {
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGTERM] {
        // The first one lets every step end cleanly. The second ends Shipru at once, which is safe too.
        signal_hook::flag::register_conditional_shutdown(signal, 1, Arc::clone(&stop))?;
        signal_hook::flag::register(signal, Arc::clone(&stop))?;
    }
    Ok(stop)
}

fn compare(
    config: &Config,
    folder: &Path,
    tasks: &Path,
    agents: &[String],
    times: usize,
    book: &mut Book,
) -> Result<(), Box<dyn Error>> {
    let text = fs::read_to_string(tasks).map_err(|error| format!("{} can't be read: {error}", tasks.display()))?;
    let tasks: Vec<Task> = serde_json::from_str(&text).map_err(|error| format!("{}: {error}", tasks.display()))?;
    let folder = folder.canonicalize()?;
    let mut shop = config.shop(Past(folder.clone()), stopped_by_signals()?, variable)?;
    shop.dir = folder;
    shop.drop_rooms()?;
    let agents = config.writers(agents)?;
    let github = &config.github(variable)?;
    compare::run(&github, |id| github.issue(id), &shop, &agents, &tasks, times, book)
        .map_err(|failure| failure.detail.into())
}

fn attempt(config: &Config, issue: &Path, code: &Path) -> Result<(), Box<dyn Error>> {
    let text = fs::read_to_string(issue).map_err(|error| format!("{} can't be read: {error}", issue.display()))?;
    let stop = Arc::new(AtomicBool::new(false));
    let folder = config.folder.join("try");
    // Every try starts from nothing, whatever the last one left.
    if folder.exists() {
        fs::remove_dir_all(&folder)?;
    }
    fs::create_dir_all(&folder)?;
    let local = &Local::new(code.canonicalize()?, folder.clone(), &text);
    let mut shop = config.shop(local, Arc::clone(&stop), variable)?;
    shop.dir.clone_from(&folder);
    // Nobody has reviewed the code here, so nothing else may run what it installs.
    shop.installed = folder.join("installed");
    let records = folder.join("ledger.db");
    let mut ledger = Ledger::open(&records)?;
    let id = config.first(free_number(code).map_err(|trouble| trouble.detail)?)?;
    let label = local.issue.label.clone().unwrap_or_default();
    ledger.record(&id, &Event::Admitted { label, labels: vec![] })?;
    let engine = Engine::new(ledger, local, shop, config.settings()?, Alerts::default());
    loop {
        match engine.step(&id)? {
            Next::Again => {}
            Next::Finished => break,
            // Whoever tries it is watching: end now, instead of waiting for an agent to recover.
            Next::Later => break,
        }
    }
    let reader = Reader::open(&records)?;
    if reader.item(&id)?.is_some_and(|item| item.stage == Stage::AlreadyDone) {
        return Ok(());
    }
    if !engine.waits_to_land(&id)? {
        if let Some(why) = reader.last_failure(&id)? {
            println!("{why}");
        }
        return Err("there is no finished change".into());
    }
    println!(
        "The change is on the branch {} in {}.",
        branch(&id.key()),
        code.display()
    );
    Ok(())
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn start(cli: &Cli) -> ExitCode {
    let _run = info_span!("run", id = %Uuid::new_v4()).entered();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            error!(%error, "failed");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // Answers go to standard output, so the log goes to standard error.
    if let Err(error) = tracing::subscriber::set_global_default(log::json(io::stderr)) {
        eprintln!("there is no log: {error}");
        return ExitCode::FAILURE;
    }
    start(&cli)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn a_log_line_that_cannot_be_traced_to_its_run() {
        let (reader, writer) = io::pipe().unwrap();
        let cli = Cli::parse_from(["shipru", "verify", "--config", "/nowhere/shipru.toml"]);
        let _ = tracing::subscriber::with_default(log::json(Arc::new(writer)), || start(&cli));

        let lines = io::read_to_string(reader).unwrap();
        assert!(
            lines.contains(r#""error":"the settings /nowhere/shipru.toml can't be read"#),
            "{lines}"
        );
        assert!(lines.contains(r#""spans":[{"id":""#), "{lines}");
    }
}
