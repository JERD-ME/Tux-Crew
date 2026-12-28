// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Flatpak apps for everyone, and Snap apps: installing them, older versions, holding updates, and for Snap its channel, what an app may reach and
//! when it looks for updates.

use std::cell::Cell;
use std::time::{Duration, Instant};

use crew_base::ended;
use crew_base::sandboxes::{self, PRESETS, Runs, Sort, USUAL, is_channel, is_commit, is_plug, is_ref, is_remote, is_revision, is_snap};
use nix::sys::signal::Signal;

use crate::goback;
use crate::helper::{Helper, Step, WRONG};
use crate::run::{How, end_group};

/// Seconds for an answer of the store.
const ONLINE: f64 = 60.0;
/// So long an installation that is stopped may clean up after itself.
const PATIENCE: Duration = Duration::from_secs(60);

impl Runs for &Helper {
    fn does(&mut self, cmd: &[&str]) -> bool {
        self.run(cmd)
    }
    fn asks(&mut self, cmd: &[&str]) -> String {
        self.ask(cmd).text()
    }
    fn says(&mut self, line: &str) {
        self.say(line);
    }
}

fn step(h: &Helper, cmd: &[String]) -> Step {
    h.step(&cmd.iter().map(String::as_str).collect::<Vec<_>>())
}

/// Installs an app. Most of that is a download, which can take long, so it can be stopped. how: the signal after which the program cleans up.
fn install(h: &mut Helper, cmd: &[String], how: Signal) -> Step {
    h.tell("PHASE", "load");
    let Some(mut child) = h.begin(&cmd.iter().map(String::as_str).collect::<Vec<_>>()) else { return Err(ended::FAILED) };
    let stopped_at: Cell<Option<Instant>> = Cell::new(None);
    let (code, stopped) = h.watch(
        &mut child,
        Duration::from_secs(1),
        &mut |_, child| {
            if stopped_at.get().is_some_and(|at| at.elapsed() > PATIENCE) {
                end_group(child, Signal::SIGKILL);
            }
        },
        // also when the app is gone or the PC shuts down
        &mut |_, child, _| {
            stopped_at.set(Some(Instant::now()));
            end_group(child, how);
            true
        },
    );
    match code {
        0 => Ok(()),
        _ if stopped => h.end(ended::STOPPED, "The installation was stopped, so the app isn't there. Something that it needs can be there already."),
        _ => Err(ended::FAILED),
    }
}

/// The store can have replaced the app since the user was asked.
fn still_there(h: &Helper, remote: &str, sort: Sort, one: &str) -> Step {
    let ask = sandboxes::ask_store("--system", remote, sort, one, None);
    let ask: Vec<&str> = ask.iter().map(String::as_str).collect();
    let said = h.ask_how(&ask, How { limit: ONLINE, ..How::default() });
    if said.code != 0 {
        return h.end(ended::FAILED, "Nothing was installed: the store doesn't say anything about it.");
    }
    match sandboxes::replaced_by(&said.text()) {
        Some(other) => h.end(ended::FAILED, format!("Nothing was installed: this store has {other} instead by now.")),
        None => Ok(()),
    }
}

fn worked(done: bool) -> Step {
    if done { Ok(()) } else { Err(ended::FAILED) }
}

/// flatpak-app <flathub | install SOURCE APP | add-on SOURCE ADD-ON | hold APP | free APP | back APP COMMIT hold|free>
pub fn flatpak(h: &mut Helper, words: &[&str]) -> Step {
    const PLACE: &str = "--system";
    if !h.have("flatpak") {
        return h.unsupported();
    }
    if matches!(words, ["flathub"] | ["install" | "add-on", ..]) {
        goback::settled(h, false)?;
    }
    if let [how @ ("install" | "add-on"), remote, one] = *words
        && is_remote(remote)
        && is_ref(one)
    {
        let sort = if how == "install" { Sort::App } else { Sort::AddOn };
        still_there(h, remote, sort, one)?;
        return install(h, &sandboxes::install_flatpak(PLACE, remote, sort, one), Signal::SIGTERM);
    }
    let mut runs: &Helper = h;
    match *words {
        ["flathub"] => step(h, &sandboxes::add_flathub(PLACE)),
        ["hold", app] if is_ref(app) => worked(sandboxes::hold(&mut runs, PLACE, app)),
        ["free", app] if is_ref(app) => match sandboxes::let_go(&mut runs, PLACE, app) {
            Ok(done) => worked(done),
            Err(wide) => {
                let mask = &wide[0];
                let how = format!("sudo flatpak mask {PLACE} --remove '{mask}'");
                h.end(
                    ended::FAILED,
                    format!("It is still held by a rule that also holds other apps: {mask}. To take that away for all of them: {how}"),
                )
            }
        },
        ["back", app, commit, hold @ ("hold" | "free")] if is_ref(app) && is_commit(commit) => {
            worked(sandboxes::back(&mut runs, PLACE, app, commit, hold == "hold"))
        }
        _ => h.end(WRONG, "Refused: that isn't a Flatpak app or a version of it."),
    }
}

/// Is it there? With this revision, if one is named.
fn has_snap(h: &Helper, name: &str, revision: Option<&str>) -> Step {
    let fits = |line: &String| {
        let row: Vec<&str> = line.split_whitespace().collect();
        row.first() == Some(&name) && revision.is_none_or(|r| row.get(2) == Some(&r))
    };
    if h.ask(&["snap", "list", "--all", name]).lines().iter().any(fits) {
        return Ok(());
    }
    h.end(ended::FAILED, if revision.is_some() { "That version isn't on this PC any more." } else { "That Snap app isn't installed." })
}

/// snap-app <install NAME usual|CHANNEL strict|classic | hold NAME | free NAME | back NAME REVISION hold|free | channel NAME CHANNEL | allow NAME WHAT | forbid NAME WHAT>
pub fn snap(h: &mut Helper, words: &[&str]) -> Step {
    if !h.have("snap") {
        return h.unsupported();
    }
    let wrong = "Refused: that isn't a Snap app, or nothing that can be done with it.";
    let [_, name, ..] = *words else { return h.end(WRONG, wrong) };
    if !is_snap(name) {
        return h.end(WRONG, wrong);
    }
    match *words {
        ["install", _, channel, how @ ("strict" | "classic")] if channel == USUAL || is_channel(channel) => {
            goback::settled(h, false)?;
            // snap has the service do the work, and calls that off when somebody presses Ctrl+C
            install(h, &sandboxes::install_snap(name, channel, how == "classic"), Signal::SIGINT)
        }
        ["hold", _] => h.step(&["snap", "refresh", "--hold", name]),
        ["free", _] => h.step(&["snap", "refresh", "--unhold", name]),
        ["back", _, revision, hold @ ("hold" | "free")] if is_revision(revision) => {
            has_snap(h, name, Some(revision))?;
            h.step(&["snap", "revert", name, "--revision", revision])?;
            if hold == "hold" { h.step(&["snap", "refresh", "--hold", name]) } else { Ok(()) }
        }
        ["channel", _, channel] if is_channel(channel) => {
            has_snap(h, name, None)?;
            h.step(&["snap", "refresh", &format!("--channel={channel}"), name])
        }
        ["allow", _, plug] if is_plug(plug) => h.step(&["snap", "connect", &format!("{name}:{plug}")]),
        ["forbid", _, plug] if is_plug(plug) => h.step(&["snap", "disconnect", &format!("{name}:{plug}")]),
        _ => h.end(WRONG, wrong),
    }
}

/// snap-times <usual|night|evening|sunday> <keep|wait|go>
pub fn times(h: &mut Helper, words: &[&str]) -> Step {
    if !h.have("snap") {
        return h.unsupported();
    }
    let [preset, metered @ ("keep" | "wait" | "go")] = *words else { return h.end(WRONG, "Refused: that isn't a time.") };
    let Some((_, timer)) = PRESETS.iter().find(|(name, _)| *name == preset) else { return h.end(WRONG, "Refused: that isn't a time.") };
    if timer.is_empty() {
        h.step(&["snap", "unset", "system", "refresh.timer"])?;
    } else {
        h.step(&["snap", "set", "system", &format!("refresh.timer={timer}")])?;
    }
    match metered {
        "wait" => h.step(&["snap", "set", "system", "refresh.metered=hold"])?,
        "go" => h.step(&["snap", "set", "system", "refresh.metered=null"])?,
        _ => {}
    }
    h.step(&["snap", "refresh", "--time"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    const APP: &str = "org.example.Draw/x86_64/stable";

    #[test]
    fn flatpak_apps_of_everyone() {
        let commit = "0a".repeat(32);
        let b = Bench::new();
        assert_eq!(b.helper().act(&format!("flatpak-app hold {APP}")), Err(ended::MISSING));
        let script = format!(
            "case \"$*\" in 'mask --system') echo '  org.example.*' ;; *--show-origin*) echo flathub ;; *--show-commit*) echo {commit} ;; \
             remote-info*) echo 'ID: org.example.Draw' ;; *) echo \"RAN $*\" ;; esac"
        );
        b.program("flatpak", &script);
        let mut h = b.helper();
        b.said();
        assert_eq!(
            (h.act(&format!("flatpak-app back {APP} {commit} hold")), b.said()),
            (
                Ok(()),
                format!(
                    "RAN mask --system --remove org.example.*\nRAN update --system -y --noninteractive --commit={commit} app/{APP}\nRAN mask --system \
                 org.example.*\n"
                )
            )
        );
        assert_eq!((h.act(&format!("flatpak-app hold {APP}")), b.said()), (Ok(()), String::new()));
        let ran = format!("RAN install --system -y --noninteractive flathub app/{APP}\n");
        assert_eq!((h.act(&format!("flatpak-app install flathub {APP}")), b.said()), (Ok(()), ran));
        let ran = "RAN remote-add --system --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo\n";
        assert_eq!((h.act("flatpak-app flathub"), b.said()), (Ok(()), ran.into()));
        assert_eq!(h.act(&format!("flatpak-app free {APP}")), Err(ended::FAILED));
        assert!(b.said().contains("sudo flatpak mask --system --remove 'org.example.*'"));
        for wrong in [
            "",
            "hold",
            "hold draw",
            "hold --user",
            &format!("back {APP} main hold"),
            &format!("back {APP} {commit}"),
            &format!("remove {APP}"),
            "flathub https://example.org",
            &format!("install {APP}"),
            &format!("install --from {APP}"),
            &format!("install ../here {APP}"),
            "install flathub draw",
        ] {
            assert_eq!(h.act(&format!("flatpak-app {wrong}")), Err(WRONG), "{wrong}");
        }
    }

    /// The store has another app instead of it by now, or doesn't answer.
    #[test]
    fn what_isnt_in_the_store_any_more() {
        let b = Bench::new();
        let install = format!("flatpak-app install flathub {APP}");
        b.program(
            "flatpak",
            "case \"$1\" in remote-info) echo 'End-of-life-rebase: app/org.example.New/x86_64/stable' ;; *) echo \"RAN $*\" ;; esac",
        );
        let mut h = b.helper();
        b.said();
        let said = "Nothing was installed: this store has org.example.New instead by now.\n";
        assert_eq!((h.act(&install), b.said()), (Err(ended::FAILED), said.into()));
        b.program("flatpak", "case \"$1\" in remote-info) exit 1 ;; *) echo \"RAN $*\" ;; esac");
        assert_eq!(h.act(&install), Err(ended::FAILED));
        assert!(!b.said().contains("RAN"));
    }

    /// Something that belongs to an app has another kind of name.
    #[test]
    fn an_add_on() {
        let b = Bench::new();
        b.program("flatpak", "echo \"RAN $*\"");
        let mut h = b.helper();
        let part = "com.valvesoftware.Steam.CompatibilityTool.Boxtron/x86_64/stable";
        assert_eq!(h.act(&format!("flatpak-app add-on flathub {part}")), Ok(()));
        assert!(b.said().contains(&format!("RAN install --system -y --noninteractive flathub runtime/{part}")));
        assert!(h.act("flatpak-app add-on flathub runtime/x").is_err());
    }

    #[test]
    fn an_installation_can_be_stopped() {
        let b = Bench::new();
        b.program("flatpak", "case \"$1\" in install) exec /bin/sleep 20 ;; esac");
        b.program("snap", "exec /bin/sleep 20");
        for action in [&format!("flatpak-app install flathub {APP}"), "snap-app install todo usual strict"] {
            let mut h = b.helper();
            b.says("cancel");
            let begun = std::time::Instant::now();
            assert_eq!(h.act(action), Err(ended::STOPPED), "{action}");
            assert!(begun.elapsed().as_secs() < 10);
            assert_eq!(b.said(), "The installation was stopped, so the app isn't there. Something that it needs can be there already.\n");
        }
    }

    #[test]
    fn snap_apps() {
        let b = Bench::new();
        b.program("snap", "case \"$*\" in 'list --all todo') echo 'Name Version Rev'; echo 'todo 5.0 6 x y disabled' ;; list*) exit 1 ;; *) echo \"RAN $*\" ;; esac");
        let mut h = b.helper();
        for (asked, ran) in [
            ("hold todo", "RAN refresh --hold todo\n"),
            ("free todo", "RAN refresh --unhold todo\n"),
            ("back todo 6 hold", "RAN revert todo --revision 6\nRAN refresh --hold todo\n"),
            ("back todo 6 free", "RAN revert todo --revision 6\n"),
            ("channel todo latest/edge", "RAN refresh --channel=latest/edge todo\n"),
            ("allow todo camera", "RAN connect todo:camera\n"),
            ("forbid todo camera", "RAN disconnect todo:camera\n"),
            ("install other usual strict", "RAN install other\n"),
            ("install other usual classic", "RAN install --classic other\n"),
            ("install other latest/edge strict", "RAN install --channel=latest/edge other\n"),
        ] {
            assert_eq!((h.act(&format!("snap-app {asked}")), b.said()), (Ok(()), ran.to_string()), "{asked}");
        }
        assert_eq!((h.act("snap-app back todo 5 free"), b.said()), (Err(ended::FAILED), "That version isn't on this PC any more.\n".into()));
        assert_eq!((h.act("snap-app channel other latest/edge"), b.said()), (Err(ended::FAILED), "That Snap app isn't installed.\n".into()));
        for wrong in [
            "",
            "hold",
            "hold --all",
            "back todo --x free",
            "back todo 6",
            "channel todo edge",
            "allow todo --all",
            "allow todo a:b",
            "remove todo",
            "install other",
            "install other usual",
            "install other usual devmode",
            "install other --dangerous strict",
            "install --all usual strict",
        ] {
            assert_eq!(h.act(&format!("snap-app {wrong}")), Err(WRONG), "{wrong}");
        }
    }

    #[test]
    fn when_snap_looks() {
        let b = Bench::new();
        b.tells(&["snap"]);
        let mut h = b.helper();
        assert_eq!(h.act("snap-times night wait"), Ok(()));
        assert_eq!(b.said(), "RAN snap set system refresh.timer=0:00-6:00\nRAN snap set system refresh.metered=hold\nRAN snap refresh --time\n");
        assert_eq!(h.act("snap-times usual keep"), Ok(()));
        assert_eq!(b.said(), "RAN snap unset system refresh.timer\nRAN snap refresh --time\n");
        assert_eq!((h.act("snap-times noon keep"), h.act("snap-times night"), h.act("snap-times night x")), (Err(WRONG), Err(WRONG), Err(WRONG)));
    }
}
