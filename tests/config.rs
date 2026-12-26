use std::sync::Arc;

use shipru::{
    config::{Config, Error},
    sandbox::Host,
    workshop::{Program, Shop},
};
use tempfile::TempDir;

const WHOLE: &str = include_str!("../shipru.example.toml");

fn shop(text: &str) -> Result<Shop<()>, Error> {
    let bin = TempDir::new().unwrap();
    for program in ["codex-acp", "pi", "pi-acp"] {
        std::fs::write(bin.path().join(program), "").unwrap();
    }
    let variable = |name: &str| match name {
        "MISSING" => None,
        "PATH" => Some(bin.path().display().to_string()),
        _ => Some(format!("the {name}")),
    };
    Config::read(text)?.shop((), Arc::default(), variable)
}

fn refusal(text: &str) -> String {
    shop(text).err().expect("it was accepted").to_string()
}

#[test]
fn a_setting_that_is_misspelled_or_can_not_work() {
    shop(WHOLE).unwrap();
    for (from, to, says) in [
        ("level =", "levle =", "unknown field `levle`"),
        ("[roles]", "[roles]\nreview_bye = \"any\"", "unknown field `review_bye`"),
        ("write = [\"deepseek\"", "write = [\"deepsek\"", "no [agents.deepsek]"),
        ("\"Owner/Name\"", "\"Name\"", "not owner/name"),
        ("\"Owner/Name\"", "\"/tmp/..\"", "not owner/name"),
        (
            "[repo.install]",
            "[[repo]]\nname = \"owner/name\"\nlevel = \"land\"\ncheck = \"true\"\n[repo.install]",
            "more than one [[repo]]",
        ),
        ("[router]", "[agents.x]\nfamily = \"x\"\n[router]", "x runs \"x\""),
        (
            "[agents.codex]",
            "[agents.claude]\nfamily = \"x\"\n[agents.codex]",
            "npm install -g",
        ),
        ("price = {", "# price = {", "its cost can't be counted"),
        ("ROUTER_KEY", "MISSING", "needs the variable MISSING"),
        ("review = [\"codex\", \"deepseek\"]", "", "roles.review names no agent"),
        (
            "[router]",
            "[linear]\nkey_env = \"K\"\npeople = []\nteams = { ENG = \"o/r\" }\n[router]",
            "linear.teams.ENG: o/r has no [[repo]]",
        ),
    ] {
        let text = WHOLE.replace(from, to);
        assert!(refusal(&text).contains(says), "{}", refusal(&text));
    }
    let unasked = WHOLE.replace("# review_label", "review_label");
    let unasked = unasked.replace("[roles]", "[roles]\nreview_by = \"off\"");
    assert!(refusal(&unasked).contains("review_label needs a review"));
}

#[test]
fn a_model_that_can_reach_more_than_its_router() {
    let unpriced = WHOLE
        .replace("price = {", "# price = {")
        .replace("daily_usd", "# daily_usd");
    let shop = shop(&unpriced).unwrap();
    let Program {
        hosts,
        env,
        files,
        knows_cost,
        ..
    } = &shop.programs["deepseek"];
    let router = Host {
        name: "localhost".into(),
        port: 4000,
    };
    assert_eq!(*hosts, [router]);
    assert_eq!(*env, [("ROUTER_KEY".into(), "the ROUTER_KEY".into())]);
    assert!(files.iter().all(|(_, text)| !text.contains("the ROUTER_KEY")));
    assert!(!knows_cost, "a cost of zero was believed");
    assert!(shop.projects.contains_key("owner/name"));
}

#[test]
fn a_check_that_can_not_run_its_program_because_of_where_it_is_installed() {
    let text = WHOLE.replace("\"make check\"", "\"cd src && pi test\"");
    let tools = &shop(&text).unwrap().projects["owner/name"].tools;
    assert!(tools.iter().any(|tool| tool.ends_with("pi")), "{tools:?}");
}

#[test]
fn shipru_merges_in_a_repository_that_is_only_to_be_watched() {
    let more = "[[repo]]\nname = \"Owner/Lands\"\nlevel = \"land\"\ncheck = \"true\"\n[[repo]]\nname = \"Owner/Default\"\ncheck = \"true\"\n";
    let watched = WHOLE.replace("# level = \"land\"", "level = \"observe\"");
    let config = Config::read(&format!("{watched}\n{more}")).unwrap();
    let settings = config.settings().unwrap();
    assert_eq!(settings.repos, ["owner/lands", "owner/default"]);
    assert_eq!(settings.land, ["owner/lands"]);
    let refusal = config.github(|_| Some("token".into())).err().unwrap();
    assert!(refusal.to_string().contains("needs a GitHub app"));
}

#[test]
fn an_update_that_starts_an_empty_record_because_it_looks_in_another_folder() {
    let example = include_str!("../shipru.example.toml").replace("folder = ", "# ");
    let refused = Config::read(&example).unwrap_err().to_string();
    assert!(refused.contains("missing field `folder`"), "{refused}");
}
