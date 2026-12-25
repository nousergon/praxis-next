//! Whether GitHub's own rules hold back a change that Shipru asks it to merge.
//! Shipru could have a fault too, so it may only ask where GitHub checks as well.

use serde_json::{Value, json};

use super::{Github, SignIn, VERDICT, sign_in::Purpose};
use crate::engine::Trouble;

/// What a branch requires before a merge.
pub(super) struct Rules {
    /// Each required check, and the app it has to come from, if that is set.
    checks: Vec<(String, Option<u64>)>,
    /// A required workflow is a check too.
    workflows: bool,
    pub(super) queue: bool,
}

impl Github {
    /// The branch that changes go into. Asking for it also shows that we can see the repository.
    pub fn default_branch(&self, repo: &str) -> Result<String, Trouble> {
        let about = self
            .http
            .get(&self.token(repo, Purpose::Read)?, &format!("/repos/{repo}"))?;
        Ok(about["default_branch"].as_str().unwrap_or("main").to_owned())
    }

    /// The branch that changes go into, and what it requires.
    pub(super) fn rules(&self, repo: &str) -> Result<(String, Rules), Trouble> {
        let token = self.token(repo, Purpose::Read)?;
        let branch = self.default_branch(repo)?;
        // Rulesets are in one place and the older branch protection in another.
        let rules = self
            .http
            .get(&token, &format!("/repos/{repo}/rules/branches/{branch}?per_page=100"))?;
        let older = self.http.get(&token, &format!("/repos/{repo}/branches/{branch}"))?;
        Ok((branch, Rules::read(&rules, &older)))
    }

    /// What has to change on GitHub before Shipru may merge here. Nothing means it may.
    pub fn unsafe_to_land(&self, repo: &str, reviewed: bool) -> Result<Vec<String>, Trouble> {
        let (branch, rules) = self.rules(repo)?;
        let mut problems = vec![];
        if !rules.workflows && !rules.checks.iter().any(|(name, _)| name != VERDICT) {
            problems.push(format!(
                "GitHub requires no check of your own on {branch}. Require at least one"
            ));
        }
        let app = match &self.sign_in {
            SignIn::App(app) => Some(app.number(&self.http)?),
            SignIn::Token(_) => None,
        };
        let ours = |(name, from): &(String, Option<u64>)| name == VERDICT && from.is_some() && *from == app;
        if rules.queue {
            // A queue tests a commit of its own, which carries no verdict. So every change of anyone would wait there.
            if rules.checks.iter().any(|(name, _)| name == VERDICT) {
                problems.push(format!(
                    "GitHub requires the check \"{VERDICT}\" on {branch}, and nothing passes its merge queue that way. \
                     Remove that rule. Shipru puts only what it reviewed into the queue"
                ));
            }
        } else if reviewed && !rules.checks.iter().any(ours) {
            problems.push(format!(
                "GitHub does not require the check \"{VERDICT}\" on {branch} from your Shipru app only.{}",
                app.map(|app| own_rule(repo, app)).unwrap_or_default()
            ));
        }
        Ok(problems)
    }
}

/// How an administrator adds the rule for Shipru's review. Nobody else's change has one, so it binds Shipru alone.
fn own_rule(repo: &str, app: u64) -> String {
    let role = |id: u8| json!({ "actor_type": "RepositoryRole", "actor_id": id, "bypass_mode": "always" });
    let rule = json!({
        "name": VERDICT,
        "target": "branch",
        "enforcement": "active",
        "conditions": { "ref_name": { "include": ["~DEFAULT_BRANCH"], "exclude": [] } },
        // GitHub's numbers for whoever may write, maintain and administer.
        "bypass_actors": [role(4), role(2), role(5)],
        "rules": [{ "type": "required_status_checks", "parameters": {
            "strict_required_status_checks_policy": false,
            "required_status_checks": [{ "context": VERDICT, "integration_id": app }],
        } }],
    });
    format!(
        " An administrator adds it with this command. It holds back Shipru and no person. Any other app that merges here \
         has to be added to its bypass list:\n\
         echo '{rule}' | gh api repos/{repo}/rulesets --input -"
    )
}

impl Rules {
    fn read(rules: &Value, older: &Value) -> Self {
        let rules = rules.as_array().map(Vec::as_slice).unwrap_or_default();
        let has = |kind: &str| rules.iter().any(|rule| rule["type"] == kind);
        let newer = rules.iter().filter(|rule| rule["type"] == "required_status_checks");
        let newer = newer.map(|rule| (&rule["parameters"]["required_status_checks"], "integration_id"));
        let older = (&older["protection"]["required_status_checks"]["checks"], "app_id");
        let mut checks = vec![];
        for (list, app) in newer.chain([older]) {
            for check in list.as_array().map(Vec::as_slice).unwrap_or_default() {
                checks.push((
                    check["context"].as_str().unwrap_or_default().to_owned(),
                    check[app].as_u64(),
                ));
            }
        }
        Self {
            checks,
            workflows: has("workflows"),
            queue: has("merge_queue"),
        }
    }
}
