// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What a check found.

use std::collections::BTreeSet;

use crate::power::Power;
use crate::step::{Fix, Mark};
use crate::tr;

#[derive(Debug, Clone)]
pub struct Report {
    pub title: String,
    pub status: Mark,
    pub summary: String,
    pub details: String,
    /// The ids of the fixes this check found a reason for.
    pub suggest: BTreeSet<String>,
    pub facts: Facts,
    /// The check got no answer, so nobody knows.
    pub unknown: bool,
    pub cover: Cover,
    /// What the log gets instead, when the details can hold secrets.
    pub for_log: Option<String>,
    /// What its button does.
    pub fix: Option<Fix>,
    /// Where in the app there is more about it.
    pub go: Option<Go>,
}

/// Does anything look after what a report is about?
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Cover {
    #[default]
    Looked,
    /// It takes long, so somebody has to ask for it.
    Later,
    /// What it has to say can only be read with the password.
    Locked,
    /// No, and that must never look as if all were fine.
    Nothing,
}

/// A part of a page of the window, such as "LOGS", and which view in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Go {
    pub part: &'static str,
    pub view: Option<usize>,
    /// What the button says, if not the name of the part.
    pub name: Option<String>,
}

/// What the list of fixes needs to know. Each check only fills in what it looked at.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub boot_full: bool,
    /// Bytes.
    pub trash: u64,
    pub downloads: u64,
    pub logs: u64,
    pub firmware: bool,
    /// The power profiles to choose from.
    pub power: Option<Power>,
}

impl Facts {
    pub fn add(&mut self, other: &Facts) {
        self.boot_full |= other.boot_full;
        self.firmware |= other.firmware;
        self.trash = self.trash.max(other.trash);
        self.downloads = self.downloads.max(other.downloads);
        self.logs = self.logs.max(other.logs);
        if other.power.is_some() {
            self.power.clone_from(&other.power);
        }
    }
}

impl Report {
    pub fn new(title: impl Into<String>, status: Mark, summary: impl Into<String>) -> Report {
        Report {
            title: title.into(),
            status,
            summary: summary.into(),
            details: String::new(),
            suggest: BTreeSet::new(),
            facts: Facts::default(),
            unknown: false,
            cover: Cover::Looked,
            for_log: None,
            fix: None,
            go: None,
        }
    }

    /// Nothing may look fine because it couldn't be read.
    pub fn unknown(title: impl Into<String>, why: impl Into<String>) -> Report {
        Report { unknown: true, ..Report::new(title, Mark::Info, why) }
    }

    /// Nothing on this PC looks after that. what: who would, and how.
    pub fn gap(title: impl Into<String>, what: impl Into<String>) -> Report {
        Report { cover: Cover::Nothing, ..Report::new(title, Mark::Info, tr!("Not covered. {what}", what = what.into())) }
    }

    pub fn go(mut self, part: &'static str) -> Report {
        self.go = Some(Go { part, view: None, name: None });
        self
    }

    /// To one of the views in a part.
    pub fn go_view(mut self, part: &'static str, view: usize, name: String) -> Report {
        self.go = Some(Go { part, view: Some(view), name: Some(name) });
        self
    }

    pub fn fix(mut self, fix: Option<Fix>) -> Report {
        self.fix = fix;
        self
    }

    pub fn details(mut self, details: impl Into<String>) -> Report {
        self.details = details.into();
        self
    }

    pub fn suggest<S: Into<String>>(mut self, fixes: impl IntoIterator<Item = S>) -> Report {
        self.suggest.extend(fixes.into_iter().map(Into::into));
        self
    }

    /// For the log.
    pub fn record(&self) -> String {
        format!("[{}] {}: {}\n{}\n", self.status.word(), self.title, self.summary, self.for_log.as_ref().unwrap_or(&self.details))
    }
}
