// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Is there a newer release on GitHub? Asks when the button in Settings is pressed. If the user turned that on, also by itself, at most once a day
//! while the window is open. Downloads and installs nothing: that is up to `renew`.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value as Json;
use sha2::{Digest, Sha256};

use crate::names;
use crate::pc::Pc;
use crate::settings::Settings;
use crate::tr;
use crate::web::{self, utc};

/// Where a made-up PC asks, in tests.
pub const RELEASES: &str = "RELEASES";
/// Seconds for the whole question.
const PATIENCE: u64 = 15;
/// Bytes of an answer.
const LARGEST: u64 = 2_000_000;
const DAY: f64 = 86400.0;
/// The page with all releases.
pub fn page() -> String {
    format!("{}/releases", names::PROJECT)
}

fn is_ours(address: &str) -> bool {
    address.strip_prefix(&page()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// What to say, and the page to open when there is something newer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub text: String,
    pub page: Option<String>,
}

impl Answer {
    fn only(text: String) -> Answer {
        Answer { text, page: None }
    }
}

/// Why there is no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trouble {
    /// GitHub said no, with this number.
    Status(u16),
    Unreadable,
    Insecure,
    Offline,
    /// The one that the session names can't be used.
    Proxy,
}

impl From<ureq::Error> for Trouble {
    fn from(e: ureq::Error) -> Trouble {
        use ureq::Error as E;
        match e {
            E::StatusCode(code) => Trouble::Status(code),
            E::InvalidProxyUrl => Trouble::Proxy,
            // this is how a certificate that isn't right arrives, and an answer that isn't encrypted at all
            E::Io(e) if e.kind() == io::ErrorKind::InvalidData => Trouble::Insecure,
            E::Tls(_) | E::Rustls(_) | E::Pem(_) | E::TlsRequired | E::RequireHttpsOnly(_) => Trouble::Insecure,
            E::Protocol(_) | E::Http(_) | E::BadUri(_) | E::RedirectFailed | E::TooManyRedirects => Trouble::Unreadable,
            E::BodyExceedsLimit(_) | E::LargeResponseHeader(..) | E::Decompress(..) => Trouble::Unreadable,
            _ => Trouble::Offline,
        }
    }
}

impl Trouble {
    pub fn words(self) -> String {
        match self {
            Trouble::Status(404) => {
                tr!("No release was found. Either none has been published yet, or the project's page isn't public at the moment.")
            }
            Trouble::Status(403 | 429) => tr!("GitHub doesn't answer more questions from your network right now. Try again later."),
            Trouble::Status(code) => tr!("GitHub has a problem (error {code}). Try again later.", code),
            Trouble::Unreadable => tr!("The answer couldn't be read. If this network has a sign-in page, sign in first."),
            Trouble::Insecure => {
                tr!("A secure connection to GitHub couldn't be made. Check the PC's date and time, and whether this network has a sign-in page.")
            }
            Trouble::Offline => tr!("GitHub couldn't be reached. Is the PC online?"),
            Trouble::Proxy => web::bad_proxy(),
        }
    }
}

/// Is a file of the release the one that runs now?
#[derive(Clone, Copy, PartialEq, Eq)]
enum Same {
    Yes,
    No,
    /// Nobody can tell, because the app was unpacked or its file is gone.
    Unknown,
}

pub(crate) fn hash_of(path: &Path) -> io::Result<String> {
    let (mut file, mut hash, mut piece) = (File::open(path)?, Sha256::new(), vec![0; 1 << 16]);
    loop {
        match file.read(&mut piece)? {
            0 => return Ok(hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()),
            n => hash.update(&piece[..n]),
        }
    }
}

fn same_file(pc: &Pc, known: &BTreeSet<&str>) -> Same {
    if known.is_empty() {
        return Same::No;
    }
    match pc.env_path("APPIMAGE").map(|mine| hash_of(&mine)) {
        Some(Ok(hash)) if known.contains(format!("sha256:{hash}").as_str()) => Same::Yes,
        Some(Ok(_)) => Same::No,
        _ => Same::Unknown, // or moved since it was started
    }
}

/// The numbers of "1.2" or "v1.0.2-beta".
fn version(text: &str) -> Option<Vec<u32>> {
    static FORM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^v?([0-9]+(?:\.[0-9]+)+)(?:$|[-+ ])").expect("a good pattern"));
    FORM.captures(text)?[1].split('.').map(|part| part.parse().ok()).collect()
}

fn version_of(release: &Json) -> Option<Vec<u32>> {
    version(release.get("tag_name")?.as_str()?)
}

/// A question to GitHub.
pub(crate) struct Question<'a> {
    pub pc: &'a Pc,
    pub address: String,
    /// When this app was built, such as "2026-05-01 10:00 UTC".
    pub built: Option<&'a str>,
    /// This is a pre-release, so later ones count too.
    pub pre: bool,
}

fn address() -> String {
    format!("{}/releases?per_page=30", names::PROJECT.replacen("://github.com/", "://api.github.com/repos/", 1))
}

impl Question<'_> {
    pub fn new(pc: &Pc) -> Question<'_> {
        // a made-up PC never goes online
        let address = if pc.made_up() { pc.env(RELEASES).unwrap_or_default() } else { address() };
        Question { pc, address, built: names::built(), pre: names::PRE_RELEASE }
    }

    /// Says nothing about the PC or the user.
    fn releases(&self) -> Result<Json, Trouble> {
        let host = self.address.split("://").nth(1).and_then(|rest| rest.split(['/', ':']).next()).unwrap_or_default();
        let safe = self.address.starts_with("https:");
        let agent = web::agent(self.pc, host, PATIENCE, |config| config.accept("application/vnd.github+json").https_only(safe))?;
        let bytes = agent.get(&self.address).call()?.body_mut().with_config().limit(LARGEST).read_to_vec()?;
        serde_json::from_slice(&bytes).map_err(|_| Trouble::Unreadable)
    }

    /// The newest release that counts, as GitHub describes it.
    pub fn newest(&self) -> Result<Json, Trouble> {
        let all = self.releases()?;
        let is = |release: &Json, what: &str| release.get(what).and_then(Json::as_bool).unwrap_or(false);
        let counts = |release: &&Json| !is(release, "draft") && (self.pre || !is(release, "prerelease"));
        // a correction of an older version can come out after a newer one
        let rank = |release: &&Json| (version_of(release), release.get("published_at").and_then(Json::as_str).unwrap_or_default().to_string());
        let newest = all.as_array().ok_or(Trouble::Unreadable)?.iter().filter(counts).max_by_key(rank).ok_or(Trouble::Status(404))?;
        Ok(newest.clone())
    }

    fn answer(&self) -> Result<Answer, Trouble> {
        self.compare(&self.newest()?).ok_or(Trouble::Unreadable)
    }

    /// None: this is no release.
    pub fn compare(&self, release: &Json) -> Option<Answer> {
        let published = release.get("published_at")?.as_str()?;
        let (at, day) = (utc(published)?, published.get(..10)?);
        let mut known = BTreeSet::new();
        for file in release.get("assets")?.as_array()? {
            if file.get("name")?.as_str()?.ends_with(".AppImage") {
                known.extend(file.get("digest").and_then(Json::as_str));
            }
        }
        let same = same_file(self.pc, &known);
        if same == Same::Yes {
            return Some(Answer::only(tr!("You have the newest release, from {day}.", day)));
        }
        if version_of(release).is_some_and(|theirs| Some(theirs) < version(names::VERSION)) {
            return Some(Answer::only(tr!("Your version {mine} is newer than the newest release, which is from {day}.", mine = names::VERSION, day)));
        }
        let made = self.built.and_then(utc);
        if made.is_some_and(|made| at < made) {
            return Some(Answer::only(tr!("Your build is newer than the newest release, which is from {day}.", day)));
        }
        let page = release.get("html_url").and_then(Json::as_str).filter(|address| is_ours(address)).map_or_else(page, String::from);
        let yours = self.built.filter(|_| made.is_some()).map(|mine| tr!("Yours was built {mine}.", mine)).unwrap_or_default();
        let (text, page) = match same {
            // a release is always published some time after it was built
            Same::Unknown => (tr!("The newest release is from {day}. ", day), made.is_none_or(|made| at - made >= 2 * DAY as i64).then_some(page)),
            _ => (tr!("There is a newer release, from {day}. ", day), Some(page)),
        };
        Some(Answer { text: (text + &yours).trim_end().into(), page })
    }

    fn check(&self) -> Result<Answer, String> {
        self.answer().map_err(Trouble::words)
    }

    fn ask_quietly(&self) -> Heard {
        match self.answer() {
            Ok(answer) => Heard::Release(Some(answer).filter(|a| a.page.is_some())),
            Err(Trouble::Status(404)) => Heard::Release(None),
            Err(Trouble::Status(_) | Trouble::Unreadable) => Heard::NoAnswer,
            Err(Trouble::Insecure | Trouble::Offline | Trouble::Proxy) => Heard::Unreached,
        }
    }
}

/// For the button. It takes up to 15 seconds. The error says why there is no answer.
pub fn check(pc: &Pc) -> Result<Answer, String> {
    Question::new(pc).check()
}

// ---------- by itself -----------------------------------------------------------

/// Names of settings: whether it is on, when it was asked the last time, and what was found.
pub const AUTO: &str = "updates-auto";
const ASKED: &str = "updates-asked";
const FOUND: &str = "updates-found";

pub fn due(settings: &Settings, now: f64) -> bool {
    due_since(settings, ASKED, now)
}

/// The setting with this name says when it was asked the last time.
pub fn due_since(settings: &Settings, name: &str, now: f64) -> bool {
    let asked: f64 = settings.get(name).and_then(|at| at.parse().ok()).unwrap_or(0.0);
    settings.on(AUTO, false) && !(now - DAY < asked && asked <= now)
}

/// What came of a question that the user didn't ask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    /// To be tried again at the next start.
    Unreached,
    /// GitHub, or somebody in its place, gave no real answer.
    NoAnswer,
    /// None: nothing newer.
    Release(Option<Answer>),
}

/// Like `check`, but without a word about problems.
pub fn ask_quietly(pc: &Pc) -> Heard {
    Question::new(pc).ask_quietly()
}

pub fn remember(settings: &Settings, heard: &Heard, now: f64) {
    remember_as(names::built(), settings, heard, now);
}

fn remember_as(built: Option<&str>, settings: &Settings, heard: &Heard, now: f64) {
    if *heard != Heard::Unreached {
        settings.set(ASKED, &(now as i64).to_string());
    }
    if let Heard::Release(found) = heard {
        let text = found.as_ref().and_then(|a| Some([built.unwrap_or_default(), &a.text, a.page.as_ref()?].join("|")));
        settings.set(FOUND, &text.unwrap_or_default());
    }
}

/// A newer release that was found before, as long as this is still the same build.
pub fn known(settings: &Settings) -> Option<Answer> {
    known_as(names::built(), settings)
}

fn known_as(built: Option<&str>, settings: &Settings) -> Option<Answer> {
    let found = settings.get(FOUND)?;
    match found.split('|').collect::<Vec<_>>()[..] {
        [build, text, page] if build == built.unwrap_or_default() && is_ours(page) => Some(Answer { text: text.into(), page: Some(page.into()) }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use serde_json::json;

    use super::*;

    const BUILT: &str = "2026-05-01 10:00 UTC";
    const FILE: &str = if cfg!(target_arch = "aarch64") { "Tux_Crew-aarch64.AppImage" } else { "Tux_Crew-x86_64.AppImage" };

    #[derive(Default)]
    struct State {
        status: u16,
        answer: Vec<u8>,
        asked: Vec<String>,
    }

    /// A made-up GitHub on this PC, and an app that asks it. Nothing goes online.
    struct Bench {
        pc: Pc,
        app: PathBuf,
        port: u16,
        state: Arc<Mutex<State>>,
        _folder: tempfile::TempDir,
    }

    fn bench() -> Bench {
        let folder = tempfile::tempdir().unwrap();
        let app = folder.path().join(FILE);
        std::fs::write(&app, "this build").unwrap();
        let (door, state) = (TcpListener::bind("127.0.0.1:0").unwrap(), Arc::new(Mutex::new(State { status: 200, ..State::default() })));
        let (port, own) = (door.local_addr().unwrap().port(), state.clone());
        std::thread::spawn(move || {
            for link in door.incoming() {
                let (mut link, mut asked, mut piece) = (link.unwrap(), Vec::new(), [0; 4096]);
                // the first byte of an encrypted connection is 22
                while !asked.ends_with(b"\r\n\r\n") && asked.first() != Some(&22) {
                    match link.read(&mut piece) {
                        Ok(n @ 1..) => asked.extend(&piece[..n]),
                        _ => break,
                    }
                }
                let mut state = own.lock().unwrap();
                state.asked.push(String::from_utf8_lossy(&asked).into_owned());
                let head = format!("HTTP/1.1 {} Made up\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", state.status, state.answer.len());
                let _ = link.write_all(&[head.as_bytes(), &state.answer].concat());
            }
        });
        let pc = Pc::pretend(folder.path()).with_env("APPIMAGE", &app);
        Bench { pc, app, port, state, _folder: folder }
    }

    impl Bench {
        fn question(&self) -> Question<'_> {
            Question { pc: &self.pc, address: format!("http://127.0.0.1:{}/latest", self.port), built: Some(BUILT), pre: false }
        }

        fn check(&self) -> (String, String) {
            let Answer { text, page } = self.question().check().unwrap_or_else(Answer::only);
            (text, page.unwrap_or_default())
        }

        fn says(&self, answer: impl Into<Vec<u8>>) {
            self.state.lock().unwrap().answer = answer.into();
        }

        fn status(&self, status: u16) {
            self.state.lock().unwrap().status = status;
        }

        fn release(&self, published: &str, content: &str) {
            self.release_at(published, content, &tag());
        }

        fn release_at(&self, published: &str, content: &str, page: &str) {
            let digest: String = Sha256::digest(content).iter().map(|b| format!("{b:02x}")).collect();
            let files = json!([{"name": "SHA256SUMS", "digest": "sha256:0"}, {"name": FILE, "digest": format!("sha256:{digest}")}]);
            self.says(json!([{"html_url": page, "published_at": published, "assets": files}]).to_string());
        }

        fn newer(&self) {
            self.release("2026-06-01T10:00:00Z", "another build");
        }

        fn settings(&self, values: &[(&str, &str)]) -> Settings {
            let settings = Settings::of(&self.pc);
            values.iter().for_each(|(name, value)| settings.set(name, value));
            settings
        }
    }

    fn tag() -> String {
        page() + "/tag/one"
    }

    #[test]
    fn newer() {
        let bench = bench();
        bench.newer();
        assert_eq!(bench.check(), ("There is a newer release, from 2026-06-01. Yours was built 2026-05-01 10:00 UTC.".into(), tag()));
    }

    /// Published after it was built, as always.
    #[test]
    fn the_same_file_is_up_to_date() {
        let bench = bench();
        bench.release("2026-06-01T10:00:00Z", "this build");
        assert_eq!(bench.check(), ("You have the newest release, from 2026-06-01.".into(), String::new()));
    }

    /// Unpacked, or moved since the start: nobody can tell whether it is this release. A release is always published after it was built.
    #[test]
    fn when_the_file_is_not_known() {
        let mut bench = bench();
        for gone in ["", "/not/there.AppImage"] {
            bench.pc = bench.pc.clone().with_env("APPIMAGE", gone);
            bench.release("2026-05-01T23:59:00Z", "this build");
            assert_eq!(bench.check(), ("The newest release is from 2026-05-01. Yours was built 2026-05-01 10:00 UTC.".into(), String::new()));
            assert_eq!(bench.question().ask_quietly(), Heard::Release(None));
            bench.newer(); // weeks later
            assert_eq!(bench.check(), ("The newest release is from 2026-06-01. Yours was built 2026-05-01 10:00 UTC.".into(), tag()));
            bench.release("2026-04-01T10:00:00Z", "another build");
            assert!(bench.check().0.contains("newer than"));
        }
    }

    #[test]
    fn a_test_build_after_the_release_is_newer() {
        let bench = bench();
        bench.release("2026-04-01T10:00:00Z", "another build");
        assert_eq!(bench.check(), ("Your build is newer than the newest release, which is from 2026-04-01.".into(), String::new()));
    }

    /// A correction of an older version can come out after a newer one.
    #[test]
    fn an_older_version_is_never_offered() {
        assert_eq!(version("v1.0.2-beta"), Some(vec![1, 0, 2]));
        assert_eq!((version("2026-06-01"), version("one"), version("1.x")), (None, None, None));
        assert!(version("1.10") > version("1.9.9") && version("1.0") > version("0.9"));
        let bench = bench();
        let one = |tag: &str, day: &str| json!({"html_url": page() + "/tag/" + tag, "tag_name": tag, "published_at": format!("{day}T10:00:00Z"), "assets": []});
        bench.says(json!([one("0.1", "2026-08-01"), one("9.2", "2026-06-01"), one("9.1.3", "2026-07-01")]).to_string());
        assert_eq!(bench.check().1, page() + "/tag/9.2");
        bench.says(json!([one("0.1", "2026-08-01")]).to_string());
        let (text, link) = bench.check();
        assert!(text.contains("is newer than the newest release") && link.is_empty(), "{text}");
    }

    /// Who tries out a pre-release hears of the next one. Others only hear of what is ready.
    #[test]
    fn pre_releases_only_for_pre_releases() {
        let bench = bench();
        let one = |day: &str, pre: bool, draft: bool| json!({"html_url": page() + "/tag/" + day, "published_at": format!("{day}T10:00:00Z"), "prerelease": pre, "draft": draft, "assets": []});
        bench.says(
            json!([one("2026-06-01", false, false), one("2026-08-01", true, false), one("2026-09-01", false, true), one("2026-07-01", true, false)])
                .to_string(),
        );
        assert_eq!(bench.check().1, page() + "/tag/2026-06-01");
        let trying = Question { pre: true, ..bench.question() };
        assert_eq!(trying.check().unwrap().page, Some(page() + "/tag/2026-08-01"));
        bench.says(json!([one("2026-08-01", true, false)]).to_string());
        assert!(bench.check().0.contains("No release was found"));
        bench.says("[]");
        assert_eq!(trying.ask_quietly(), Heard::Release(None));
    }

    #[test]
    fn without_a_fingerprint_the_dates_count() {
        let bench = bench();
        bench.says(json!([{"html_url": tag(), "published_at": "2026-06-01T10:00:00Z", "assets": [{"name": FILE}]}]).to_string());
        assert_eq!(bench.check().1, tag());
    }

    #[test]
    fn what_github_can_say_instead() {
        let bench = bench();
        for (status, words) in [(404, "No release"), (403, "right now"), (429, "right now"), (502, "error 502")] {
            bench.status(status);
            let (text, page) = bench.check();
            assert!(text.contains(words) && page.is_empty(), "{text}");
        }
    }

    #[test]
    fn offline() {
        let bench = bench();
        let question = Question { address: "http://127.0.0.1:1/latest".into(), ..bench.question() };
        assert!(question.check().unwrap_err().contains("online"));
        assert_eq!(question.ask_quietly(), Heard::Unreached);
        let settings = bench.settings(&[(AUTO, "yes")]);
        remember(&settings, &Heard::Unreached, 1e9);
        assert!(due(&settings, 1e9 + 60.0)); // tried again at the next start
    }

    /// Something else answers, without any encryption.
    #[test]
    fn no_secure_connection() {
        let bench = bench();
        let question = Question { address: format!("https://127.0.0.1:{}/latest", bench.port), ..bench.question() };
        assert!(question.check().unwrap_err().contains("secure"), "{:?}", question.answer());
        assert_eq!(question.ask_quietly(), Heard::Unreached);
    }

    #[test]
    fn through_the_proxy_of_the_session() {
        let mut bench = bench();
        bench.status(403);
        bench.pc = bench.pc.clone().with_env("HTTPS_PROXY", format!("http://127.0.0.1:{}", bench.port));
        let question = Question { address: "https://api.example.invalid/latest".into(), ..bench.question() };
        let _ = question.check();
        let asked = bench.state.lock().unwrap().asked.clone();
        assert!(asked.len() == 1 && asked[0].starts_with("CONNECT api.example.invalid:443 "), "{asked:?}");
    }

    // ---- by itself, when the user turned that on ----

    #[test]
    fn off_until_it_is_turned_on() {
        let bench = bench();
        assert!(!due(&bench.settings(&[]), 1e9));
        assert!(due(&bench.settings(&[(AUTO, "yes")]), 1e9));
    }

    #[test]
    fn once_a_day() {
        let bench = bench();
        bench.newer();
        let settings = bench.settings(&[(AUTO, "yes")]);
        let heard = bench.question().ask_quietly();
        remember_as(Some(BUILT), &settings, &heard, 1e9);
        assert!(!due(&settings, 1e9 + 3600.0));
        assert!(due(&settings, 1e9 + 86400.0));
        assert!(due(&settings, 1e9 - 9e5)); // the clock was wrong before
        let found = known_as(Some(BUILT), &settings);
        assert!(found.is_some());
        assert_eq!(Heard::Release(found), heard); // still told after a restart
        assert_eq!(known_as(Some("2026-07-07 10:00 UTC"), &settings), None); // not after the update
    }

    /// Also as long as the project isn't public.
    #[test]
    fn quiet_when_there_is_nothing() {
        let bench = bench();
        let settings = bench.settings(&[(AUTO, "yes")]);
        bench.status(404);
        let heard = bench.question().ask_quietly();
        assert_eq!(heard, Heard::Release(None));
        remember(&settings, &heard, 1e9);
        assert_eq!(known(&settings), None);
        assert!(!due(&settings, 1e9 + 60.0));
    }

    #[test]
    fn trouble_at_github_does_not_forget_what_was_found() {
        let bench = bench();
        let settings = bench.settings(&[(AUTO, "yes")]);
        let found = Answer { text: "There is a newer release".into(), page: Some(page() + "/1") };
        remember(&settings, &Heard::Release(Some(found.clone())), 1e9);
        for status in [403, 429, 502] {
            bench.status(status);
            remember(&settings, &bench.question().ask_quietly(), 2e9);
            assert_eq!(known(&settings), Some(found.clone()));
            assert!(!due(&settings, 2e9 + 60.0)); // and it isn't asked over and over
        }
        bench.status(200);
        bench.says("<html>Sign in");
        remember(&settings, &bench.question().ask_quietly(), 3e9);
        assert_eq!(known(&settings), Some(found));
    }

    #[test]
    fn a_strange_note_does_no_harm() {
        let bench = bench();
        for bad in ["", "x", "a|b", "nan", "||https://example.org/"] {
            let settings = bench.settings(&[(AUTO, "yes"), (FOUND, bad), (ASKED, bad)]);
            assert_eq!(known(&settings), None);
            assert!(due(&settings, 1e9));
        }
    }

    #[test]
    fn the_file_was_moved_away() {
        let bench = bench();
        bench.newer();
        std::fs::remove_file(&bench.app).unwrap();
        assert_eq!(bench.check().1, tag());
    }

    #[test]
    fn nonsense() {
        let bench = bench();
        let large = format!("\"{}\"", "x".repeat(LARGEST as usize));
        for answer in [
            &b"<html>sign in to this network</html>"[..],
            b"{}",
            b"[3]",
            br#"[{"assets": 3}]"#,
            br#"[{"published_at": "soon", "assets": []}]"#,
            br#"[{"published_at": "2026-06-01T10:00:00Z", "assets": 3}]"#,
            b"\xff",
            large.as_bytes(),
        ] {
            bench.says(answer);
            let (text, page) = bench.check();
            assert!(text.contains("couldn't be read") && page.is_empty(), "{text}");
        }
    }

    #[test]
    fn only_opens_its_own_page() {
        let bench = bench();
        for other in ["https://example.org/", &(page() + ".example.org/"), "file:///etc/passwd"] {
            bench.release_at("2026-06-01T10:00:00Z", "another build", other);
            assert_eq!(bench.check().1, page());
        }
    }

    #[test]
    fn says_nothing_about_the_pc() {
        let bench = bench();
        bench.newer();
        bench.check();
        let asked = bench.state.lock().unwrap().asked[0].to_lowercase();
        let mut lines = asked.trim_end().lines();
        assert_eq!(lines.next(), Some("get /latest http/1.1"));
        let known = ["accept", "accept-encoding", "connection", "host", "user-agent"];
        for line in lines {
            let (name, value) = line.split_once(": ").unwrap();
            assert!(known.contains(&name), "{line}");
            assert!(name != "user-agent" || value == "tux-crew", "{line}");
        }
    }

    /// An address of an account that was renamed only works until somebody else takes the old name.
    #[test]
    fn everything_points_to_the_same_place() {
        let _bench = bench();
        assert_eq!(address(), "https://api.github.com/repos/JERD-ME/Tux-Crew/releases?per_page=30");
        assert_eq!(page(), "https://github.com/JERD-ME/Tux-Crew/releases");
        assert!([names::VERSION.to_string(), format!("{}.0", names::VERSION)].contains(&env!("CARGO_PKG_VERSION").to_string()));
        let top = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        assert!(std::fs::read_to_string(top.join("README.md")).unwrap().contains(names::PROJECT));
        let address = Regex::new(r"github\.com/(?:repos/)?[A-Za-z0-9-]+/Tux-Crew\b").unwrap();
        let own = ["github.com/JERD-ME/Tux-Crew", "github.com/repos/JERD-ME/Tux-Crew"];
        for folder in ["", "docs", "crates/base/src", "crates/crew/src", "crates/crew/languages"] {
            for file in crate::pc::in_folder(&top.join(folder)).iter().filter(|f| f.extension().is_some_and(|e| e == "md" || e == "rs" || e == "po"))
            {
                for found in address.find_iter(&std::fs::read_to_string(file).unwrap()) {
                    assert!(own.contains(&found.as_str()), "{} in {}", found.as_str(), file.display());
                }
            }
        }
    }
}
