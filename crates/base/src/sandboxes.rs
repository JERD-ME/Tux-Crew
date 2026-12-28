// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the app and the admin helper have to agree on about Flatpak and Snap apps: what may stand in a command, what installs an app, and how one
//! goes back to an older version. The app does that itself for what is installed for one account, and the admin helper for the rest.

/// Actions of the admin helper. Behind the first two stand what to do and which app.
pub const FLATPAK: &str = "flatpak-app";
pub const SNAP: &str = "snap-app";
pub const TIMES: &str = "snap-times";

fn is_word(text: &str, more: &str, most: usize) -> bool {
    let fine = |b: u8| b.is_ascii_alphanumeric() || more.as_bytes().contains(&b);
    (1..=most).contains(&text.len()) && text.bytes().all(fine) && !text.starts_with('-') && !text.contains("..")
}

/// "org.example.App/x86_64/stable"
pub fn is_ref(text: &str) -> bool {
    let parts: Vec<&str> = text.split('/').collect();
    matches!(parts[..], [id, arch, branch] if is_word(id, "._-", 255) && id.contains('.') && is_word(arch, "_", 20) && is_word(branch, "._-+", 100))
}

/// The name of a source of Flatpak apps, such as "flathub".
pub fn is_remote(text: &str) -> bool {
    is_word(text, "._-", 100) && text.starts_with(|c: char| c.is_ascii_alphanumeric())
}

pub fn is_commit(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// "gimp", or "gimp_two" for a second copy of an app.
pub fn is_snap(name: &str) -> bool {
    let small = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let (name, copy) = name.split_once('_').map_or((name, None), |(name, copy)| (name, Some(copy)));
    name.bytes().next().is_some_and(small)
        && name.bytes().all(|b| small(b) || b == b'-')
        && copy.is_none_or(|copy| !copy.is_empty() && copy.bytes().all(small))
}

/// "123", or "x4" for one that didn't come from the store.
pub fn is_revision(text: &str) -> bool {
    let digits = text.strip_prefix('x').unwrap_or(text);
    (1..=9).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
}

/// "latest/stable", "1.2/edge/fix-7"
pub fn is_channel(text: &str) -> bool {
    let parts: Vec<&str> = text.split('/').collect();
    (2..=3).contains(&parts.len())
        && parts.iter().all(|part| is_word(part, "._-+", 80))
        && ["stable", "candidate", "beta", "edge"].contains(&parts[1])
}

/// The name of something that a Snap app can be connected to, such as "audio-record".
pub fn is_plug(text: &str) -> bool {
    text.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && text.len() <= 100
        && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// When Snap looks for updates by itself. The word for it, and what Snap is told. Nothing: as it comes.
pub const PRESETS: [(&str, &str); 4] = [("usual", ""), ("night", "0:00-6:00"), ("evening", "18:00-23:00"), ("sunday", "sun,8:00-22:00")];

// ---------- installing ----------------------------------------------------------------

/// The largest source of Flatpak apps. What its key has signed is checked from then on, and the key comes with this file.
const FLATHUB: [&str; 2] = ["flathub", "https://dl.flathub.org/repo/flathub.flatpakrepo"];

/// place: "--user" or "--system".
pub fn add_flathub(place: &str) -> Vec<String> {
    ["flatpak", "remote-add", place, "--if-not-exists"].into_iter().chain(FLATHUB).map(String::from).collect()
}

/// What a Flatpak is: an app, or something that belongs to one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    App,
    /// Such as a tool that Steam can use inside its sandbox.
    AddOn,
}

impl Sort {
    /// All of its name. one: with its branch, as in `is_ref`.
    fn whole(self, one: &str) -> String {
        format!("{}/{one}", if self == Sort::App { "app" } else { "runtime" })
    }
}

/// one: with its branch, as in `is_ref`.
pub fn install_flatpak(place: &str, remote: &str, sort: Sort, one: &str) -> Vec<String> {
    ["flatpak", "install", place, "-y", "--noninteractive", remote, &sort.whole(one)].map(String::from).into()
}

/// What the store says about it. commit: about that version of it.
pub fn ask_store(place: &str, remote: &str, sort: Sort, one: &str, commit: Option<&str>) -> Vec<String> {
    let commit = commit.map(|commit| format!("--commit={commit}"));
    ["flatpak", "remote-info", place].map(String::from).into_iter().chain(commit).chain([remote.to_string(), sort.whole(one)]).collect()
}

/// said: the answer to that. The app that the store has instead of this one by now. Flatpak would install that one, and not even ask.
pub fn replaced_by(said: &str) -> Option<String> {
    let of = |line: &str| line.trim().split_once(':').filter(|(name, _)| *name == "End-of-life-rebase").map(|(_, value)| value.trim().to_string());
    let app = said.lines().find_map(of)?;
    let own = ["app/", "runtime/"].iter().find_map(|sort| app.strip_prefix(sort)?.split('/').next());
    Some(own.unwrap_or(&app).to_string())
}

/// channel: "usual" for the one that the store has for everybody.
pub fn install_snap(name: &str, channel: &str, classic: bool) -> Vec<String> {
    let channel = (channel != USUAL).then(|| format!("--channel={channel}"));
    let more = classic.then(|| "--classic".to_string()).into_iter().chain(channel);
    ["snap", "install"].map(String::from).into_iter().chain(more).chain([name.to_string()]).collect()
}

pub const USUAL: &str = "usual";

// ---------- holding updates of a Flatpak app ----------------------------------------

/// Does the name fit? "*" stands for any letters, also for "/".
fn fits(like: &str, name: &str) -> bool {
    let Some((start, rest)) = like.split_once('*') else { return like == name };
    let Some(mut name) = name.strip_prefix(start) else { return false };
    let (middle, end) = rest.rsplit_once('*').unwrap_or(("", rest));
    for part in middle.split('*') {
        let Some(at) = name.find(part) else { return false };
        name = &name[at + part.len()..];
    }
    name.ends_with(end)
}

/// The patterns in the answer of "flatpak mask".
pub fn masks(said: &str) -> Vec<String> {
    let fine = |text: &&str| is_word(text, "._*/-+", 300);
    said.lines().map(str::trim).filter(fine).map(str::to_string).collect()
}

/// Does this pattern hold the updates of this one? kind: "app" or "runtime".
pub fn holds(mask: &str, kind: &str, name: &str) -> bool {
    let mask = mask.strip_prefix(kind).and_then(|m| m.strip_prefix('/')).unwrap_or(mask);
    // nothing between two slashes means that it can be anything
    let mask = mask.split('/').map(|part| if part.is_empty() { "*" } else { part }).collect::<Vec<_>>().join("/");
    if mask.matches('/').count() == 2 { fits(&mask, name) } else { fits(&format!("{mask}/*"), name) }
}

/// Only for this app, so that it can go without letting others loose.
fn is_own(mask: &str) -> bool {
    !mask.contains('*')
}

/// How the commands are run: with their output in view, and without.
pub trait Runs {
    fn does(&mut self, cmd: &[&str]) -> bool;
    fn asks(&mut self, cmd: &[&str]) -> String;
    fn says(&mut self, line: &str);
}

/// place: "--user" or "--system".
pub fn held_by(runs: &mut dyn Runs, place: &str, name: &str) -> Vec<String> {
    let said = runs.asks(&["flatpak", "mask", place]);
    masks(&said).into_iter().filter(|mask| holds(mask, "app", name)).collect()
}

fn id_of(name: &str) -> &str {
    name.split('/').next().unwrap_or(name)
}

pub fn hold(runs: &mut dyn Runs, place: &str, name: &str) -> bool {
    !held_by(runs, place, name).is_empty() || runs.does(&["flatpak", "mask", place, id_of(name)])
}

/// Err: these patterns still hold it, and others with it. They stay.
pub fn let_go(runs: &mut dyn Runs, place: &str, name: &str) -> Result<bool, Vec<String>> {
    let (own, wide): (Vec<String>, Vec<String>) = held_by(runs, place, name).into_iter().partition(|mask| is_own(mask));
    let done = own.iter().filter(|mask| !runs.does(&["flatpak", "mask", place, "--remove", mask])).count() == 0;
    if wide.is_empty() { Ok(done) } else { Err(wide) }
}

/// Goes back to an older version. What is held isn't changed by flatpak at all, so that is lifted for as long as this takes.
pub fn back(runs: &mut dyn Runs, place: &str, name: &str, commit: &str, hold_it: bool) -> bool {
    let app = format!("app/{name}");
    let ask = |runs: &mut dyn Runs, cmd: &[&str]| runs.asks(cmd).trim().to_string();
    let origin = ask(runs, &["flatpak", "info", place, "--show-origin", &app]);
    if !is_remote(&origin) {
        runs.says("Nothing was changed: Flatpak doesn't say which store this app is from.");
        return false;
    }
    let about = ask_store(place, &origin, Sort::App, name, Some(commit));
    if let Some(other) = replaced_by(&ask(runs, &about.iter().map(String::as_str).collect::<Vec<_>>())) {
        runs.says(&format!("Nothing was changed: with that version, Flatpak would remove this app and install {other} instead."));
        return false;
    }
    let before = held_by(runs, place, name);
    for (n, mask) in before.iter().enumerate() {
        if !runs.does(&["flatpak", "mask", place, "--remove", mask]) {
            before[..n].iter().for_each(|mask| _ = runs.does(&["flatpak", "mask", place, mask]));
            return false;
        }
    }
    let mut done = runs.does(&["flatpak", "update", place, "-y", "--noninteractive", &format!("--commit={commit}"), &app]);
    if done && ask(runs, &["flatpak", "info", place, "--show-commit", &app]) != commit {
        runs.says("Flatpak has reported no mistake, but that version isn't installed now.");
        done = false;
    }
    let stay: Vec<&String> = before.iter().filter(|mask| !done || !is_own(mask)).collect();
    let lost: Vec<&&String> = stay.iter().filter(|mask| !runs.does(&["flatpak", "mask", place, mask])).collect();
    for mask in &lost {
        runs.says(&format!("This hold couldn't be put back, so what it fits gets updates again: {mask}. To set it: flatpak mask {place} '{mask}'"));
    }
    if !lost.is_empty() {
        return false;
    }
    if done && hold_it && stay.is_empty() {
        return runs.does(&["flatpak", "mask", place, id_of(name)]);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRAW: &str = "org.example.Draw/x86_64/stable";

    /// Keeps the patterns like flatpak does. fails: the update doesn't work. stuck: this one can't be taken away.
    #[derive(Default)]
    struct Flatpak {
        masks: Vec<String>,
        stuck: String,
        refuses: String,
        fails: bool,
        log: Vec<String>,
        /// What the store says about the older version, and which one is installed afterwards.
        about: String,
        now: String,
    }
    impl Runs for Flatpak {
        fn does(&mut self, cmd: &[&str]) -> bool {
            self.log.push(cmd[1..].join(" "));
            match cmd {
                ["flatpak", "mask", _, "--remove", mask] if *mask == self.stuck => return false,
                ["flatpak", "mask", _, mask] if *mask == self.refuses => return false,
                ["flatpak", "mask", _, "--remove", mask] => self.masks.retain(|m| m != mask),
                ["flatpak", "mask", _, mask] => self.masks.push(mask.to_string()),
                _ => {
                    assert!(self.masks.iter().all(|mask| !holds(mask, "app", DRAW)), "flatpak leaves out what is held");
                    return !self.fails;
                }
            }
            true
        }
        fn says(&mut self, line: &str) {
            self.log.push(line.into());
        }
        fn asks(&mut self, cmd: &[&str]) -> String {
            match cmd {
                ["flatpak", "info", _, "--show-origin", _] => return "flathub\n".into(),
                ["flatpak", "info", _, "--show-commit", _] => return format!("{}\n", self.now),
                ["flatpak", "remote-info", ..] => return self.about.clone(),
                _ => {}
            }
            if self.masks.is_empty() { "No masked patterns\n".into() } else { self.masks.iter().map(|m| format!("  {m}\n")).collect() }
        }
    }

    #[test]
    fn what_may_stand_in_a_command() {
        assert!(is_ref(DRAW) && is_ref("com.example.a-b_c/x86_64/24.08"));
        assert!(
            ["", "draw", "a.b/x86_64", "-a.b/x86_64/stable", "a.b/x86_64/st able", "a..b/x86_64/stable", "a.b/../stable"].iter().all(|t| !is_ref(t))
        );
        assert!(is_commit(&"0a".repeat(32)) && !is_commit(&"0A".repeat(32)) && !is_commit("0a"));
        assert!(is_snap("gimp") && is_snap("gimp_two") && !is_snap("-gimp") && !is_snap("Gimp") && !is_snap("gimp_") && !is_snap(""));
        assert!(is_revision("12") && is_revision("x3") && !is_revision("x") && !is_revision("-1") && !is_revision(""));
        assert!(is_channel("latest/stable") && is_channel("1.2/edge/fix-7"));
        assert!(["stable", "latest/new", "latest/stable/a/b", "--x/stable", "latest/stable;id"].iter().all(|t| !is_channel(t)));
        assert!(is_remote("flathub") && is_remote("my-shop_2.0"));
        assert!(["", "-x", ".x", "a b", "a/b", "../a"].iter().all(|t| !is_remote(t)));
        assert!(is_plug("audio-record") && !is_plug("-a") && !is_plug("a:b") && !is_plug(""));
    }

    #[test]
    fn installing() {
        assert_eq!(
            install_flatpak("--user", "flathub", Sort::App, DRAW).join(" "),
            format!("flatpak install --user -y --noninteractive flathub app/{DRAW}")
        );
        assert_eq!(install_snap("todo", USUAL, false), ["snap", "install", "todo"]);
        assert_eq!(install_snap("todo", "latest/beta", true), ["snap", "install", "--classic", "--channel=latest/beta", "todo"]);
        assert!(add_flathub("--system").join(" ").starts_with("flatpak remote-add --system --if-not-exists flathub https://dl.flathub.org/"));
    }

    #[test]
    fn patterns() {
        for mask in ["org.example.Draw", "app/org.example.Draw", "org.example.*", "org.example.Draw//stable", "org.example.Draw/x86_64/stable", "*"] {
            assert!(holds(mask, "app", DRAW), "{mask}");
        }
        for mask in ["org.example.Dra", "runtime/org.example.Draw", "org.example.Draw/aarch64", "org.example.Draw.Locale"] {
            assert!(!holds(mask, "app", DRAW), "{mask}");
        }
        assert_eq!(masks("No masked patterns\n  org.a.B\n  org.c.*\n"), ["org.a.B", "org.c.*"]);
    }

    #[test]
    fn flatpak_masks() {
        for (like, name, expected) in [
            ("a.b/*", "a.b/x86_64/stable", true),
            ("a.b/*", "a.bc/x86_64/stable", false),
            ("a.*/x86_64/stable", "a.b.c/x86_64/stable", true),
            ("*/stable", "a/x/beta", false),
            ("a*b*c", "a1b2b3c", true),
            ("a*b*c", "a1c", false),
            ("ab*b", "ab", false),
            ("a", "a", true),
        ] {
            assert_eq!(fits(like, name), expected, "{like} {name}");
        }
    }

    #[test]
    fn going_back() {
        let commit = "ab".repeat(32);
        let run = |masks: &[&str], fails: bool, hold_it: bool| {
            let mut f = Flatpak { masks: masks.iter().map(|m| m.to_string()).collect(), fails, now: commit.clone(), ..Flatpak::default() };
            let done = back(&mut f, "--system", DRAW, &commit, hold_it);
            (done, f.masks.join(" "), f.log)
        };
        let (done, masks, log) = run(&[], false, true);
        let update = format!("update --system -y --noninteractive --commit={commit} app/{DRAW}");
        assert_eq!((done, &masks[..], log), (true, "org.example.Draw", vec![update, "mask --system org.example.Draw".into()]));
        assert_eq!(run(&[], false, false).1, "");
        assert_eq!(run(&["org.example.Draw"], false, true).1, "org.example.Draw");
        assert_eq!(run(&["org.example.Draw"], false, false).1, "");
        assert_eq!(run(&["org.example.*", "org.example.Draw"], false, true).1, "org.example.*"); // that holds it as well
        let (done, masks, _) = run(&["org.example.Draw", "org.other.App"], true, false);
        assert_eq!((done, &masks[..]), (false, "org.other.App org.example.Draw")); // as it was
        let all = ["org.example.Draw", "org.example.*"].map(String::from);
        let mut f = Flatpak { masks: all.to_vec(), stuck: all[1].clone(), now: commit.clone(), ..Flatpak::default() };
        assert!(!back(&mut f, "--system", DRAW, &commit, false) && all.iter().all(|mask| f.masks.contains(mask)), "{:?}", f.masks);
        let mut f = Flatpak { masks: all.to_vec(), refuses: all[1].clone(), now: commit.clone(), ..Flatpak::default() };
        assert!(!back(&mut f, "--system", DRAW, &commit, false) && f.log.last().unwrap().contains("couldn't be put back"), "{:?}", f.log);
    }

    /// "End-of-life-rebase" makes Flatpak install another app and remove this one.
    #[test]
    fn an_app_that_its_store_has_replaced() {
        let about = "        ID: org.example.Draw\nEnd-of-life-rebase: app/org.example.New/x86_64/stable\n";
        assert_eq!(replaced_by(about).as_deref(), Some("org.example.New"));
        assert_eq!((replaced_by("  ID: x\nEnd-of-life: End-of-life-rebase\n"), replaced_by("")), (None, None));
        let commit = "ab".repeat(32);
        assert_eq!(
            ask_store("--user", "shop", Sort::App, DRAW, Some(&commit)).join(" "),
            format!("flatpak remote-info --user --commit={commit} shop app/{DRAW}")
        );
        let mut f = Flatpak { masks: vec!["org.example.Draw".into()], about: about.into(), now: commit.clone(), ..Flatpak::default() };
        assert!(!back(&mut f, "--system", DRAW, &commit, false));
        assert_eq!((f.masks.len(), f.log.len()), (1, 1), "nothing was tried: {:?}", f.log);
        assert!(f.log[0].contains("install org.example.New instead"), "{:?}", f.log);
        let mut f = Flatpak { now: "cd".repeat(32), ..Flatpak::default() };
        assert!(!back(&mut f, "--system", DRAW, &commit, true) && f.masks.is_empty(), "another version is there: {:?}", f.log);
    }

    #[test]
    fn holding_and_letting_go() {
        let mut f = Flatpak::default();
        assert!(hold(&mut f, "--user", DRAW) && hold(&mut f, "--user", DRAW));
        assert_eq!((f.masks.join(" "), f.log.len()), ("org.example.Draw".into(), 1));
        assert_eq!((let_go(&mut f, "--user", DRAW), f.masks.len()), (Ok(true), 0));
        f.masks = vec!["org.example.*".into(), "org.example.Draw".into()];
        assert_eq!((let_go(&mut f, "--user", DRAW), f.masks.join(" ")), (Err(vec!["org.example.*".into()]), "org.example.*".into()));
    }
}
