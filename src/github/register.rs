//! Makes the GitHub App on this machine with one click, with GitHub's own way to do so:
//! <https://docs.github.com/en/apps/sharing-github-apps/registering-a-github-app-from-a-manifest>.
//! The private key comes straight from GitHub into a file here.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    net::TcpListener,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use serde_json::json;
use shipru_core::Ours;
use uuid::Uuid;

use super::{
    http::{Http, trouble},
    sign_in::Purpose,
};
use crate::{engine::Trouble, web};

/// A page on this machine that sends whoever opens it to GitHub, and waits for the app that comes back.
pub struct Registration {
    listener: TcpListener,
    http: Http,
    page: String,
    key_file: PathBuf,
    /// Shows that an answer belongs to this page and not to another site's link.
    state: String,
}

pub struct Registered {
    pub id: u64,
    pub key_file: PathBuf,
    /// Where to choose the repositories it may work on.
    pub install: String,
}

impl Registration {
    /// `api` is GitHub's address for programs and `site` the one for people.
    pub fn open(api: &str, site: &str, repos: &[&str], folder: &Path) -> Result<Self, Trouble> {
        fs::create_dir_all(folder).map_err(here)?;
        let key_file = folder.canonicalize().map_err(here)?.join("github-app.pem");
        // GitHub gives a key once, so an old one is never written over.
        if key_file.exists() {
            let text = format!("{} holds the key of an app already", key_file.display());
            return Err(trouble(Ours::Credential, text));
        }
        let mut registration = Self {
            listener: TcpListener::bind("127.0.0.1:0").map_err(here)?,
            http: Http::new(api),
            page: String::new(),
            key_file,
            state: Uuid::new_v4().to_string(),
        };
        registration.page = registration.write_page(site, repos)?;
        Ok(registration)
    }

    pub fn address(&self) -> Result<String, Trouble> {
        let address = self.listener.local_addr().map_err(here)?;
        Ok(format!("http://{address}/"))
    }

    /// Answers the browser until GitHub sent it back with a new app.
    pub fn wait(&self) -> Result<Registered, Trouble> {
        for stream in self.listener.incoming() {
            // A browser may open a connection that it never uses.
            let Ok(stream) = stream else { continue };
            let Some(web::Asked { path, .. }) = web::asked(&stream) else {
                continue;
            };
            let answer = |status: &str, body: &str| {
                let page = format!("<!doctype html><meta charset=\"utf-8\"><title>Shipru</title>{body}");
                web::answer(&stream, status, "text/html", &page);
            };
            if path == "/" {
                answer("200 OK", &self.page);
                continue;
            }
            let Some(code) = self.code(&path) else {
                answer("404 Not Found", "This is not from the page Shipru showed.");
                continue;
            };
            let made = self.receive(code);
            let words = match &made {
                Ok(_) => "The app is ready. Go back to Shipru for the last step.",
                Err(_) => "It did not work. Shipru says why.",
            };
            answer("200 OK", words);
            return made;
        }
        Err(trouble(Ours::Unreachable, "the page on this machine closed".into()))
    }

    fn write_page(&self, site: &str, repos: &[&str]) -> Result<String, Trouble> {
        let owners: Vec<_> = repos.iter().filter_map(|repo| repo.split('/').next()).collect();
        let owner = owners.first().copied().unwrap_or_default();
        let account = self.http.get("", &format!("/users/{owner}"))?;
        let place = match account["type"].as_str() {
            Some("Organization") => format!("organizations/{owner}/settings"),
            _ => "settings".into(),
        };
        let manifest = json!({
            "name": format!("Shipru for {owner}"),
            "url": "https://github.com/nousergon/shipru",
            "redirect_url": format!("{}made", self.address()?),
            // A private app can only work on its owner's repositories.
            "public": owners.iter().any(|other| !other.eq_ignore_ascii_case(owner)),
            "default_permissions": Purpose::all(),
        });
        let manifest = manifest.to_string().replace('&', "&amp;").replace('"', "&quot;");
        Ok(format!(
            r#"<form method="post" action="{site}/{place}/apps/new?state={}"><input type="hidden" name="manifest" value="{manifest}"><button>Make the GitHub App for {owner}</button></form>"#,
            self.state
        ))
    }

    /// The one-time code in GitHub's answer, if the answer is for us.
    fn code<'a>(&self, path: &'a str) -> Option<&'a str> {
        let fields = path.strip_prefix("/made?")?;
        let field = |name| {
            fields
                .split('&')
                .find_map(|field| field.split_once('=').filter(|(key, _)| *key == name))
        };
        let (_, code) = field("code")?;
        let plain = !code.is_empty()
            && code
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        (plain && field("state")?.1 == self.state).then_some(code)
    }

    fn receive(&self, code: &str) -> Result<Registered, Trouble> {
        let app = self
            .http
            .post("", &format!("/app-manifests/{code}/conversions"), &json!({}))?;
        let (Some(id), Some(key), Some(page)) = (app["id"].as_u64(), app["pem"].as_str(), app["html_url"].as_str())
        else {
            return Err(trouble(Ours::Refused, "GitHub's answer holds no app".into()));
        };
        let mut options = OpenOptions::new();
        let file = options.write(true).create_new(true).mode(0o600).open(&self.key_file);
        file.and_then(|mut file| file.write_all(key.as_bytes())).map_err(here)?;
        Ok(Registered {
            id,
            key_file: self.key_file.clone(),
            install: format!("{page}/installations/new"),
        })
    }
}

#[expect(clippy::needless_pass_by_value, reason = "it is given to map_err")]
fn here(error: io::Error) -> Trouble {
    trouble(Ours::Credential, format!("the app can't be set up here: {error}"))
}
