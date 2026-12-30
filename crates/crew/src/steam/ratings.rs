// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! How well games for Windows run on Linux, as players say it on ProtonDB. The website is asked about one game after the other, by the number that
//! Steam gives it, and only once somebody has turned that on. The answers are kept, so that it isn't asked at every look.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use serde_json::{Value as Json, json};

use crate::files::keep_private;
use crate::gametools::ask::real;
use crate::names;
use crate::pc::{Pc, Stopper};
use crate::tr;
use crate::web;

/// The setting that turns it on.
pub const SHOWN: &str = "protondb-ratings";
const SITE: &str = "https://www.protondb.com";
/// Seconds for an answer, which has some 150 bytes.
const PATIENCE: u64 = 20;
const MOST: u64 = 1 << 16;
/// A game with hundreds of reports. If the website says that it has none, it has moved its answers.
const KNOWN: u32 = 620;
/// So many games are asked about before the page shows the answers.
pub const AT_ONCE: usize = 8;
/// So old an answer can get, in seconds, and so old once somebody wants new ones.
pub const WEEK: f64 = 7.0 * 86400.0;
pub const HOUR: f64 = 3600.0;
/// Then it is forgotten, for a game that isn't there any more.
const LONG: f64 = 90.0 * 86400.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Platinum,
    Gold,
    Silver,
    Bronze,
    Borked,
    /// There are reports, but too few.
    Pending,
    /// There are none.
    Silent,
}

impl Tier {
    pub const ALL: [Tier; 7] = [Tier::Platinum, Tier::Gold, Tier::Silver, Tier::Bronze, Tier::Borked, Tier::Pending, Tier::Silent];

    /// What the website calls it, and the file with the answers.
    fn id(self) -> &'static str {
        match self {
            Tier::Platinum => "platinum",
            Tier::Gold => "gold",
            Tier::Silver => "silver",
            Tier::Bronze => "bronze",
            Tier::Borked => "borked",
            Tier::Pending => "pending",
            Tier::Silent => "silent",
        }
    }

    pub fn word(self) -> String {
        match self {
            Tier::Platinum => tr!("Platinum"),
            Tier::Gold => tr!("Gold"),
            Tier::Silver => tr!("Silver"),
            Tier::Bronze => tr!("Bronze"),
            Tier::Borked => tr!("Borked"),
            Tier::Pending => tr!("Not rated yet"),
            Tier::Silent => tr!("No reports"),
        }
    }

    pub fn about(self) -> String {
        match self {
            Tier::Platinum => tr!("Runs well without any changes."),
            Tier::Gold => tr!("Runs well after some changes."),
            Tier::Silver => tr!("Runs, but with small faults."),
            Tier::Bronze => tr!("Runs, but often crashes or has faults that disturb."),
            Tier::Borked => tr!("Doesn't start, or can't be played."),
            Tier::Pending => tr!("There are too few reports for a rating."),
            Tier::Silent => tr!("Nobody has written about this game yet."),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rating {
    /// None: the website has a word for it that the app doesn't know.
    pub tier: Option<Tier>,
    pub reports: u64,
    /// When it was asked, in seconds since 1970.
    pub at: f64,
}

/// By the numbers of the games.
pub type Ratings = BTreeMap<u32, Rating>;

/// The page about a game.
pub fn page(number: u32) -> String {
    format!("{SITE}/app/{number}")
}

fn file(pc: &Pc) -> PathBuf {
    names::data(pc).join("protondb.json")
}

/// The answers from before. What can't be read is asked for again.
pub fn kept(pc: &Pc) -> Ratings {
    let all: Json = fs::read(file(pc)).ok().and_then(|data| serde_json::from_slice(&data).ok()).unwrap_or_default();
    let one = |(number, one): (&String, &Json)| {
        let tier = one["tier"].as_str()?;
        let tier = Tier::ALL.into_iter().find(|known| known.id() == tier);
        Some((number.parse().ok()?, Rating { tier, reports: one["reports"].as_u64()?, at: one["at"].as_f64()? }))
    };
    all.as_object().into_iter().flatten().filter_map(one).collect()
}

pub fn keep(pc: &Pc, all: &Ratings) {
    let now = pc.now();
    let one = |one: &Rating| json!({"tier": one.tier.map_or("", Tier::id), "reports": one.reports, "at": one.at});
    let all: Json = all.iter().filter(|(_, rating)| now - rating.at < LONG).map(|(number, rating)| (number.to_string(), one(rating))).collect();
    let _ = keep_private(&file(pc), format!("{all}\n")); // without it, the website is asked again the next time
}

pub fn forget(pc: &Pc) {
    let _ = fs::remove_file(file(pc));
}

/// The games that it has to be asked about. age: how old an answer can be, in seconds.
pub fn due(all: &Ratings, numbers: impl Iterator<Item = u32>, now: f64, age: f64) -> Vec<u32> {
    numbers.filter(|number| all.get(number).is_none_or(|one| !(0.0..age).contains(&(now - one.at)))).collect()
}

/// Asks about these games, until something goes wrong or somebody turns that off.
pub fn ask(pc: &Pc, numbers: &[u32], stopper: &Stopper) -> (Ratings, Result<(), String>) {
    let mut all = Ratings::new();
    let site = real(pc, &format!("{SITE}/"));
    let Ok(agent) = web::agent(pc, web::host_of(&site), PATIENCE, |config| config.https_only(site.starts_with("https:"))) else {
        return (all, Err(web::bad_proxy()));
    };
    let one = |number: u32| {
        let answer = agent.get(format!("{site}api/v1/reports/summaries/{number}.json")).call();
        let said = match answer.and_then(|mut answer| answer.body_mut().with_config().limit(MOST).read_to_string()) {
            Err(ureq::Error::StatusCode(404)) => return Ok(Rating { tier: Some(Tier::Silent), reports: 0, at: pc.now().floor() }),
            said => said.map_err(|error| web::trouble(&error))?,
        };
        let said: Json = serde_json::from_str(&said).unwrap_or_default();
        let (Some(tier), Some(reports)) = (said["tier"].as_str(), said["total"].as_u64()) else { return Err(web::nonsense()) };
        let tier = Tier::ALL.into_iter().find(|known| known.id() == tier);
        Ok(Rating { tier, reports, at: pc.now().floor() })
    };
    let silent = |rating: &Rating| rating.tier == Some(Tier::Silent);
    let mut end = Ok(());
    for number in numbers {
        if stopper.stopped() {
            return (Ratings::new(), Ok(()));
        }
        match one(*number) {
            Ok(rating) => all.insert(*number, rating),
            Err(why) => {
                end = Err(why);
                break;
            }
        };
    }
    if !all.is_empty() && all.values().all(silent) && !stopper.stopped() {
        match one(KNOWN) {
            Ok(known) if silent(&known) => return (Ratings::new(), end.and(Err(web::nonsense()))),
            Ok(_) => {}
            Err(why) => return (Ratings::new(), end.and(Err(why))),
        }
    }
    (all, end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::steam::samples::{BUSY, GitHub};
    use tempfile::TempDir;

    fn bench() -> (GitHub, Pc, TempDir) {
        let (web, folder) = (GitHub::default(), tempfile::tempdir().unwrap());
        let pc = web.asked_by(Pc::pretend(folder.path()));
        (web, pc, folder)
    }

    fn short(all: &Ratings) -> Vec<(u32, Option<Tier>, u64)> {
        all.iter().map(|(number, one)| (*number, one.tier, one.reports)).collect()
    }

    #[test]
    fn what_players_say_about_games() {
        let (web, pc, _folder) = bench();
        web.rate(440, "gold", 123);
        web.rate(570, "pending", 2);
        web.rate(730, "adamantium", 9);
        let (all, end) = ask(&pc, &[440, 570, 730, 999], &Stopper::default());
        assert_eq!(end, Ok(()));
        assert_eq!(short(&all), [(440, Some(Tier::Gold), 123), (570, Some(Tier::Pending), 2), (730, None, 9), (999, Some(Tier::Silent), 0)]);
        assert!(all.values().all(|one| (0.0..60.0).contains(&(pc.now() - one.at))));
        // it hears the number of the game, and nothing about the user
        let asked = web.asked.lock().unwrap().clone();
        assert!(asked[0].starts_with("GET /api/v1/reports/summaries/440.json HTTP/1.1\r\n"), "{}", asked[0]);
        assert_eq!(asked.len(), 4);
        for word in ["alex", "cookie", "referer", "linux"] {
            assert!(!asked.concat().to_lowercase().contains(word), "{word}");
        }
    }

    #[test]
    fn turned_off_while_it_asks() {
        let (web, pc, _folder) = bench();
        web.rate(1, "gold", 5);
        let stopper = Stopper::default();
        stopper.stop();
        assert_eq!(ask(&pc, &[1, 2], &stopper), (Ratings::new(), Ok(())));
        assert!(web.asked.lock().unwrap().is_empty());
    }

    /// "No reports" for every game would be wrong if the website only had moved its answers.
    #[test]
    fn a_website_that_has_moved() {
        let (web, pc, _folder) = bench();
        let (all, end) = ask(&pc, &[440, 570], &Stopper::default());
        assert_eq!((all.len(), end.unwrap_err().contains("makes no sense")), (0, true));
        // but when the website can't be asked any more, that is the reason
        web.put(&format!("/api/v1/reports/summaries/{KNOWN}.json"), BUSY);
        let (all, end) = ask(&pc, &[440, 570], &Stopper::default());
        assert!(all.is_empty() && !end.clone().unwrap_err().contains("makes no sense"), "{end:?}");
        web.rate(KNOWN, "platinum", 300);
        let (all, end) = ask(&pc, &[440, 570], &Stopper::default());
        assert_eq!((short(&all), end), (vec![(440, Some(Tier::Silent), 0), (570, Some(Tier::Silent), 0)], Ok(())));
    }

    #[test]
    fn it_stops_when_something_goes_wrong() {
        let (web, pc, _folder) = bench();
        web.rate(1, "gold", 5);
        for (says, words) in [("<html>Sign in</html>", "makes no sense"), ("{\"tier\": 5}", "makes no sense"), ("[]", "makes no sense")] {
            web.put("/api/v1/reports/summaries/2.json", says);
            let (all, end) = ask(&pc, &[1, 2, 3], &Stopper::default());
            assert_eq!(short(&all), [(1, Some(Tier::Gold), 5)], "{says}");
            assert!(end.unwrap_err().contains(words), "{says}");
        }
        assert!(!web.asked.lock().unwrap().concat().contains("/3.json"));
        let nobody = pc.with_env(crate::gametools::ask::PAGES, "http://127.0.0.1:1");
        assert_eq!(ask(&nobody, &[1], &Stopper::default()), (Ratings::new(), Err("The service couldn't be reached. Is this PC online?".into())));
    }

    #[test]
    fn answers_are_kept() {
        let (_web, pc, _folder) = bench();
        assert_eq!(kept(&pc), Ratings::new());
        let now = pc.now().floor();
        let one = |tier, reports, at| Rating { tier, reports, at };
        let mut all: Ratings =
            [(440, one(Some(Tier::Borked), 7, now)), (570, one(None, 3, now - 2.0 * HOUR)), (1, one(Some(Tier::Silent), 0, now - WEEK - 1.0))].into();
        keep(&pc, &all);
        assert_eq!(kept(&pc), all);
        assert_eq!(std::os::unix::fs::MetadataExt::mode(&file(&pc).metadata().unwrap()) & 0o777, 0o600);
        let games = || [440, 570, 1, 2].into_iter();
        assert_eq!((due(&all, games(), now, WEEK), due(&all, games(), now, HOUR)), (vec![1, 2], vec![570, 1, 2]));
        assert_eq!(due(&all, games(), now - 10.0, WEEK), [440, 2]); // the clock was wrong when it was asked
        all.insert(5, one(Some(Tier::Gold), 7, now - LONG - 1.0));
        keep(&pc, &all);
        assert_eq!(kept(&pc).keys().copied().collect::<Vec<_>>(), [1, 440, 570]);
        for bad in ["", "[]", "{\"x\": {}}", "{\"440\": {\"tier\": \"gold\"}}"] {
            fs::write(file(&pc), bad).unwrap();
            assert_eq!(kept(&pc), Ratings::new(), "{bad}");
        }
        forget(&pc);
        assert!(!file(&pc).exists());
        assert_eq!(page(440), "https://www.protondb.com/app/440");
    }
}
