// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The containers of the system: what Docker and Podman keep for all accounts. A list first, then only what was on it goes, and only what nothing
//! uses.

use std::path::Path;

use crew_base::containers::{Engine, Kind, SERVICE, State, is_docker, is_off, places, removal, state};
use crew_base::ended;

use crate::helper::{CHANGED, Helper, List, Step, WRONG};
use crate::look::harmless_lines;
use crate::out::name_of;
use crate::run::How;

/// Names of what is in a volume, and their letters.
const NAMES: usize = 6;
const LONG: usize = 60;

fn asker(h: &Helper) -> impl Fn(&[&str]) -> (bool, String) + '_ {
    |cmd| {
        let said = h.ask(cmd);
        (said.worked(), said.text())
    }
}

/// Is it there, and can it be asked without starting it?
fn there(h: &Helper, engine: Engine) -> bool {
    if !h.have(engine.word()) {
        return false;
    }
    match engine {
        Engine::Docker => is_docker(&asker(h)) && !is_off(&h.ask(&SERVICE).text()),
        Engine::Podman => h.pc.exists(Path::new(engine.storage()).join("storage")),
    }
}

/// look-containers: what the app shows about them. Changes nothing.
pub fn look(h: &mut Helper, _: &[&str]) -> Step {
    for engine in Engine::ALL.into_iter().filter(|e| there(h, *e)) {
        for (question, cmd) in engine.questions() {
            let said = h.ask_how(cmd, How { ends_with_pc: true, ..How::default() });
            if said.worked() {
                h.say(format!("@@ {} {question}", engine.word()));
                h.out.bytes(&harmless_lines(&said.out));
            } else {
                h.say(format!("@@ {}", engine.word())); // it is there, but doesn't say
            }
        }
    }
    Ok(())
}

fn one<'a>(h: &Helper, words: &[&'a str]) -> Result<(Engine, Kind, &'a str), i32> {
    if let [engine, kind, name] = words
        && let (Some(engine), Some(kind)) = (Engine::of(engine), Kind::of(kind))
        && kind.fits(name)
    {
        return if there(h, engine) { Ok((engine, kind, *name)) } else { h.unsupported() };
    }
    h.end(WRONG, "Refused: that isn't a container, an image or a volume.")
}

fn is_free(h: &Helper, engine: Engine, kind: Kind, name: &str) -> Result<bool, i32> {
    h.spare(&[Path::new(engine.storage())])?;
    let silent = || h.end(ended::FAILED, format!("{} doesn't answer, so nothing is deleted.", engine.name()));
    match state(engine, kind, name, &asker(h)) {
        State::Free => {}
        State::Gone => return Ok(false),
        State::InUse => return h.end(ended::BLOCKED, "In use now, so it stays"),
        State::Unknown => return silent(),
    }
    let Some(places) = places(engine, kind, name, &asker(h)) else { return silent() };
    h.spare(&places.iter().map(|place| place.as_path()).collect::<Vec<_>>())?;
    Ok(true)
}

fn key(words: &[&str]) -> String {
    format!("container {}", words.join(" "))
}

/// preview-container <docker|podman> <container|image|volume|cache> <number or name>
pub fn preview(h: &mut Helper, words: &[&str]) -> Step {
    h.shown.take(&key(words));
    let (engine, kind, name) = one(h, words)?;
    let mut list = vec![];
    if is_free(h, engine, kind, name)? {
        let short = name.strip_prefix("sha256:").unwrap_or(name);
        let known = short.len() == 64 && short.bytes().all(|b| b.is_ascii_hexdigit());
        let ask = |form: &str| h.ask(&[engine.word(), kind.word(), "inspect", "--format", form, name]).word();
        let words = match kind {
            Kind::Container => ask("{{.Name}}").trim_start_matches('/').to_string(),
            Kind::Image => ask("{{join .RepoTags \", \"}}"),
            Kind::Volume if !known => name.to_string(),
            Kind::Volume => String::new(),
            Kind::Cache => format!("{} build cache", engine.name()),
        };
        h.say(name_of(Path::new(if words.is_empty() { &short[..12] } else { &words })));
        if kind == Kind::Volume {
            let place = ask("{{.Mountpoint}}");
            let inside: Vec<String> = if place.starts_with('/') { h.pc.list(&place) } else { vec![] }
                .iter()
                .filter_map(|path| path.file_name())
                .map(|name| name_of(Path::new(name)).chars().take(LONG).collect())
                .collect();
            if !inside.is_empty() {
                let more = if inside.len() > NAMES { format!(" … ({})", inside.len()) } else { String::new() };
                h.say(format!("  In it: {}{more}", inside[..inside.len().min(NAMES)].join(", ")));
            }
        }
        list.push(Path::new(name).to_path_buf());
    }
    h.shown.put(&key(words), List::Paths(list));
    Ok(())
}

/// container: the same words. Without force, so the program itself refuses what something has begun to use meanwhile.
pub fn remove(h: &mut Helper, words: &[&str]) -> Step {
    let List::Paths(shown) = h.approved(&key(words))? else { return Err(CHANGED) };
    let (engine, kind, name) = one(h, words)?;
    if shown.is_empty() || !is_free(h, engine, kind, name)? {
        return Ok(());
    }
    let commands = removal(engine, kind, name, &asker(h));
    if commands.is_empty() {
        return h.unsupported();
    }
    for cmd in &commands {
        h.step(&cmd.iter().map(String::as_str).collect::<Vec<_>>())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helper::Helper;
    use crate::testing::{Bench, words};

    const ID: &str = "3f2a91c0ffee3f2a91c0ffee3f2a91c0ffee3f2a91c0ffee3f2a91c0ffee3f2a";

    /// Podman with one volume that nothing uses, and one that a container has. What it is told to delete, it writes down.
    fn bench() -> (Bench, Helper) {
        let b = Bench::new();
        b.program(
            "podman",
            "case \"$*\" in\n\
             'ps --quiet') ;;\n\
             'ps --all --quiet --filter volume=used') echo 3f2a ;;\n\
             'ps --all --quiet --filter '*) ;;\n\
             'info --format {{.Store.GraphRoot}}') echo /data/podman ;;\n\
             'volume inspect --format {{.Mountpoint}} '*) echo /volumes/it ;;\n\
             'container inspect --format {{.State.Status}} '*) echo exited ;;\n\
             'container inspect --format {{.Name}} '*) echo old-db ;;\n\
             *' inspect '*gone) exit 125 ;;\n\
             *' inspect '*) echo ;;\n\
             'ps --all --size --format json') echo '[]' ;;\n\
             'system df -v') exit 125 ;;\n\
             *) echo \"RAN $*\" ;;\n\
             esac",
        );
        b.pc.put("/var/lib/containers/storage/db.sql", "");
        (0..8).for_each(|n| drop(b.pc.put(&format!("/volumes/it/{n}"), "")));
        let h = b.helper();
        (b, h)
    }

    #[test]
    fn a_list_first() {
        let (b, mut h) = bench();
        assert_eq!(h.act("container podman volume db"), Err(CHANGED));
        assert_eq!(b.said(), "Refused: this list was not shown first.\n");
        assert_eq!(h.act("preview-container podman volume db"), Ok(()));
        assert_eq!(b.said(), "db\n  In it: 0, 1, 2, 3, 4, 5 … (8)\n");
        assert_eq!(h.act("container podman volume other"), Err(CHANGED)); // that wasn't shown
        b.said();
        assert_eq!(h.act("container podman volume db"), Ok(()));
        assert_eq!(b.said(), "RAN volume rm db\n");
        assert_eq!(h.act("container podman volume db"), Err(CHANGED)); // the yes was for one time
        b.said();
        assert_eq!((h.act(&format!("preview-container podman container {ID}")), b.said()), (Ok(()), "old-db\n".into()));
        assert_eq!((h.act(&format!("container podman container {ID}")), b.said()), (Ok(()), format!("RAN container rm {ID}\n")));
        assert_eq!((h.act(&format!("preview-container podman image {ID}")), b.said()), (Ok(()), "3f2a91c0ffee\n".into()));
    }

    #[test]
    fn what_stays() {
        let (b, mut h) = bench();
        assert_eq!((h.act("preview-container podman volume used"), b.said()), (Err(ended::BLOCKED), "In use now, so it stays\n".into()));
        assert_eq!((h.act("preview-container podman volume gone"), b.said()), (Ok(()), String::new()));
        assert_eq!((h.act("container podman volume gone"), b.said()), (Ok(()), String::new()));
        h.act(&format!("keep {}", words(&["f/var/lib/containers"]))).unwrap();
        assert_eq!(h.act("preview-container podman volume db"), Err(ended::KEPT));
        assert!(b.said().starts_with("/var/lib/containers stays: "));
        // moved away from its usual place, as the engine says itself
        for (kept, stays) in [("/data", "/data/podman"), ("/volumes/it/3", "/volumes/it")] {
            h.act(&format!("keep {}", words(&[&format!("f{kept}")]))).unwrap();
            b.said();
            assert_eq!(h.act("preview-container podman volume db"), Err(ended::KEPT));
            assert!(b.said().starts_with(&format!("{stays} stays: ")));
        }
        h.never = None;
        assert_eq!(h.act("preview-container podman volume db"), Err(ended::KEPT));
    }

    #[test]
    fn words_that_mean_nothing() {
        let (b, mut h) = bench();
        for words in [
            "",
            "podman",
            "podman volume",
            "podman volume -f",
            "podman volume ../x",
            "podman volume a b",
            "podman image alpine",
            "lxc volume a",
            "podman pod a",
        ] {
            let end = h.act(&format!("preview-container {words}"));
            assert_eq!((end, b.said().as_str()), (Err(WRONG), "Refused: that isn't a container, an image or a volume.\n"), "{words}");
        }
        assert_eq!(h.act("preview-container docker volume a"), Err(ended::MISSING));
    }

    #[test]
    fn what_the_app_hears() {
        let (b, mut h) = bench();
        assert_eq!(h.act("look-containers"), Ok(()));
        let said = b.said();
        assert!(said.starts_with("@@ podman containers\n[]\n@@ podman images\nRAN images --format json\n@@ podman volumes\n"), "{said}");
        assert!(said.ends_with("@@ podman\n"), "{said}"); // the sizes failed
        // Docker isn't started only to be asked
        b.program("docker", "[ \"$1\" = --version ] && echo 'Docker version 29' || echo STARTED");
        b.program("systemctl", "printf 'LoadState=loaded\\nActiveState=inactive\\n'");
        h.act("look-containers").unwrap();
        assert!(!b.said().contains("docker"));
        b.program("systemctl", "printf 'LoadState=loaded\\nActiveState=active\\n'");
        h.act("look-containers").unwrap();
        assert!(b.said().starts_with("@@ docker all\nSTARTED\n@@ docker names\nSTARTED\n@@ podman containers\n"));
    }
}
