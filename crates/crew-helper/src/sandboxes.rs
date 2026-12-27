// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Flatpak apps that are installed for everyone, and Snap apps: older versions, holding updates, and for Snap its channel, what it may reach and when
//! it looks for updates.

use crew_base::ended;
use crew_base::sandboxes::{self, PRESETS, Runs, is_channel, is_commit, is_plug, is_ref, is_revision, is_snap};

use crate::helper::{Helper, Step, WRONG};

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

fn worked(done: bool) -> Step {
    if done { Ok(()) } else { Err(ended::FAILED) }
}

/// flatpak-app <hold APP | free APP | back APP COMMIT hold|free>
pub fn flatpak(h: &mut Helper, words: &[&str]) -> Step {
    const PLACE: &str = "--system";
    if !h.have("flatpak") {
        return h.unsupported();
    }
    let mut runs: &Helper = h;
    match *words {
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

/// Is it there? With this revision, if one is named, and turned off, so that it can be gone back to.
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

/// snap-app <hold NAME | free NAME | back NAME REVISION hold|free | channel NAME CHANNEL | allow NAME WHAT | forbid NAME WHAT>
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
        b.program("flatpak", "case \"$*\" in 'mask --system') echo '  org.example.*' ;; *) echo \"RAN $*\" ;; esac");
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
        assert_eq!(h.act(&format!("flatpak-app free {APP}")), Err(ended::FAILED));
        assert!(b.said().contains("sudo flatpak mask --system --remove 'org.example.*'"));
        for wrong in
            ["", "hold", "hold draw", "hold --user", &format!("back {APP} main hold"), &format!("back {APP} {commit}"), &format!("remove {APP}")]
        {
            assert_eq!(h.act(&format!("flatpak-app {wrong}")), Err(WRONG), "{wrong}");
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
        ] {
            assert_eq!((h.act(&format!("snap-app {asked}")), b.said()), (Ok(()), ran.to_string()), "{asked}");
        }
        assert_eq!((h.act("snap-app back todo 5 free"), b.said()), (Err(ended::FAILED), "That version isn't on this PC any more.\n".into()));
        assert_eq!((h.act("snap-app channel other latest/edge"), b.said()), (Err(ended::FAILED), "That Snap app isn't installed.\n".into()));
        for wrong in
            ["", "hold", "hold --all", "back todo --x free", "back todo 6", "channel todo edge", "allow todo --all", "allow todo a:b", "remove todo"]
        {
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
