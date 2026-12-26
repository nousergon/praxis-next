//! One issue from a file, worked on in a folder of code instead of GitHub.
//! It takes the same road through the loop, so it shows what a real issue would get.

use std::{
    path::PathBuf,
    sync::{Mutex, PoisonError},
};

use shipru_core::ItemId;

use crate::{
    engine::{Blocked, Hub, Issue, Offer, Pull, PullState, Told, Trouble},
    git::{Remote, Repo},
    workshop::Source,
};

pub struct Local {
    /// Where the code is, and where the finished branch goes.
    pub code: PathBuf,
    /// Where our own copy of it is.
    pub folder: PathBuf,
    pub issue: Issue,
    head: Mutex<Option<String>>,
}

impl Local {
    /// The first line of `text` is the title.
    pub fn new(code: PathBuf, folder: PathBuf, text: &str) -> Self {
        let (title, body) = text.trim_start().split_once('\n').unwrap_or((text, ""));
        let issue = Issue {
            title: title.trim_start_matches('#').trim().to_owned(),
            body: body.to_owned(),
            open: true,
            label: Some("try".into()),
            ..Issue::default()
        };
        Self {
            code,
            folder,
            issue,
            head: Mutex::default(),
        }
    }

    fn head(&self) -> Option<String> {
        self.head.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Source for &Local {
    fn remote(&self, _: &str) -> Result<Remote, Trouble> {
        Ok(Remote {
            url: format!("file://{}", self.code.display()),
            token: None,
        })
    }
}

impl Hub for &Local {
    fn places(&self) -> Vec<String> {
        vec![]
    }
    fn ready(&self, _: &str) -> Result<Vec<(ItemId, Issue)>, Trouble> {
        Ok(vec![])
    }
    fn issue(&self, _: &ItemId) -> Result<Issue, Trouble> {
        Ok(self.issue.clone())
    }
    fn offers(&self, _: &str) -> Result<Vec<(ItemId, Offer)>, Trouble> {
        Ok(vec![])
    }
    fn offer(&self, _: &ItemId) -> Result<Option<Offer>, Trouble> {
        Ok(None)
    }
    fn pushed(&self, _: &ItemId) -> Result<Option<String>, Trouble> {
        Ok(self.head())
    }
    fn push(&self, id: &ItemId, head: &str, _: bool) -> Result<bool, Trouble> {
        let pushed = Repo::open(&self.folder, id.repo())?.push(&self.remote(id.repo())?, &id.key(), head)?;
        *self.head.lock().unwrap_or_else(PoisonError::into_inner) = Some(head.to_owned());
        Ok(pushed)
    }
    fn pull(&self, _: &ItemId) -> Result<Option<Pull>, Trouble> {
        Ok(self.head().map(|head| Pull {
            number: 1,
            head,
            state: PullState::Open,
        }))
    }
    fn open_pull(&self, _: &ItemId, _: &str, _: &str) -> Result<(), Trouble> {
        Ok(())
    }
    fn has_verdict(&self, _: &ItemId, _: &str) -> Result<bool, Trouble> {
        Ok(false)
    }
    fn write_verdict(&self, _: &ItemId, _: &str, text: &str, _: &[String]) -> Result<(), Trouble> {
        println!("{text}");
        Ok(())
    }
    fn merge_requested(&self, _: &ItemId, _: &str) -> Result<bool, Trouble> {
        Ok(true)
    }
    fn request_merge(&self, _: &ItemId, _: &Pull) -> Result<(), Trouble> {
        Ok(())
    }
    fn call_off(&self, _: &ItemId) -> Result<(), Trouble> {
        Ok(())
    }
    fn hand_over(&self, _: &ItemId) -> Result<(), Trouble> {
        Ok(())
    }
    fn blocked(&self, _: &ItemId, _: &str) -> Result<Option<Blocked>, Trouble> {
        Ok(None)
    }
    fn leaks(&self, _: &ItemId) -> Result<bool, Trouble> {
        Ok(false)
    }
    fn has_comment(&self, _: &ItemId, _: &str) -> Result<bool, Trouble> {
        Ok(false)
    }
    fn tells(&self) -> bool {
        false
    }
    fn tell(&self, _: &ItemId, _: &Told) -> Result<(), Trouble> {
        Ok(())
    }
    fn comment(&self, _: &ItemId, _: &str, text: &str) -> Result<(), Trouble> {
        println!("{text}");
        Ok(())
    }
}
