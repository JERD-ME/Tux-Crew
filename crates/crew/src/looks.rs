// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Checks that run one after the other, for every page that shows what came out of them as a list.

use crate::checks::Check;
use crate::pc::Pc;
use crate::report::Report;
use crate::step::Mark;
use crate::system::System;
use crate::{tr, trn};

/// One of them. It can find several things, or nothing that is worth a line.
pub struct Look {
    /// What the window says meanwhile.
    pub name: String,
    pub run: Box<dyn FnOnce(&Pc, &System) -> Vec<Report> + Send>,
}

impl Look {
    pub fn new(name: impl Into<String>, run: impl FnOnce(&Pc, &System) -> Vec<Report> + Send + 'static) -> Look {
        Look { name: name.into(), run: Box::new(run) }
    }

    pub fn check((name, check): (String, Check)) -> Look {
        Look::new(name, move |pc, system| check(pc, system).into_iter().collect())
    }
}

/// What all of it comes down to, from everything that was found. It stands above the rest.
pub type Verdict = Box<dyn FnOnce(&[Report]) -> Option<Report> + Send>;

/// Does it need a look?
pub fn is_problem(report: &Report) -> bool {
    matches!(report.status, Mark::Warn | Mark::Fail)
}

/// How many of them need a look.
pub fn problems(found: &[Report]) -> usize {
    found.iter().filter(|r| is_problem(r)).count()
}

/// "3 things to look at", or that there is nothing.
pub fn count(found: &[Report]) -> String {
    match problems(found) {
        0 => tr!("nothing needs your attention"),
        n => trn!("{n} thing to look at", "{n} things to look at", n),
    }
}

/// What needs a look comes first. Otherwise the order stays.
pub fn worst_first(found: &mut [Report]) {
    found.sort_by_key(|r| (r.status != Mark::Fail, r.status != Mark::Warn));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_needs_a_look_comes_first() {
        let mut found =
            [("a", Mark::Ok), ("b", Mark::Warn), ("c", Mark::Info), ("d", Mark::Warn)].map(|(name, mark)| Report::new(name, mark, "")).to_vec();
        assert_eq!((problems(&found), count(&found)), (2, "2 things to look at".into()));
        worst_first(&mut found);
        assert_eq!(found.iter().map(|r| r.title.as_str()).collect::<String>(), "bdac");
        assert_eq!(count(&found[2..]), "nothing needs your attention");
        // a system without security updates is worse than a warning
        found[3].status = Mark::Fail;
        assert_eq!((problems(&found), count(&found[2..])), (3, "1 thing to look at".into()));
        worst_first(&mut found);
        assert_eq!(found.iter().map(|r| r.title.as_str()).collect::<String>(), "cbda");
    }
}
