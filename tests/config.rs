use std::sync::Arc;

use praxis::{
    config::{Config, Error},
    sandbox::Host,
    workshop::{Program, Shop},
};

const WHOLE: &str = r#"
level = "propose"

[[repo]]
name = "Owner/Name"
check = "make check"

[router]
url = "http://localhost:4000/v1"
key_env = "ROUTER_KEY"

[agents.codex]
family = "openai"

[agents.deepseek]
model = "deepseek-v4"
family = "deepseek"

[roles]
write = ["deepseek", "codex"]
review = ["codex", "deepseek"]
"#;

fn shop(text: &str) -> Result<Shop<()>, Error> {
    let variable = |name: &str| (name != "MISSING").then(|| format!("the {name}"));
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
        ("[router]", "[agents.x]\nfamily = \"x\"\n[router]", "x runs \"x\""),
        ("ROUTER_KEY", "MISSING", "needs the variable MISSING"),
        ("review = [\"codex\", \"deepseek\"]", "", "roles.review names no agent"),
    ] {
        let text = WHOLE.replace(from, to);
        assert!(refusal(&text).contains(says), "{}", refusal(&text));
    }
}

#[test]
fn a_model_that_can_reach_more_than_its_router() {
    let shop = shop(WHOLE).unwrap();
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
