// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What Docker and Podman are asked and told: by the app for the containers of the user, and by the admin helper for those of the system. Nothing in
//! here forces anything, so both refuse by themselves what is still in use.

use std::path::PathBuf;

/// What the admin helper is asked to see the containers of the system.
pub const LOOK: &str = "look-containers";
/// And to delete one thing: this, then the words for the engine and the kind, and its name.
pub const REMOVE: &str = "container";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Engine {
    Docker,
    Podman,
}

impl Engine {
    pub const ALL: [Engine; 2] = [Engine::Docker, Engine::Podman];

    /// The name of its program.
    pub fn word(self) -> &'static str {
        match self {
            Engine::Docker => "docker",
            Engine::Podman => "podman",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Engine::Docker => "Docker",
            Engine::Podman => "Podman",
        }
    }
    pub fn of(word: &str) -> Option<Engine> {
        Engine::ALL.into_iter().find(|e| e.word() == word)
    }

    /// Where the one of the system keeps everything.
    pub fn storage(self) -> &'static str {
        match self {
            Engine::Docker => "/var/lib/docker",
            Engine::Podman => "/var/lib/containers",
        }
    }

    /// What it is asked to see all that it has, each with a name for the answer. The first one has to work, or nothing is known.
    pub fn questions(self) -> &'static [(&'static str, &'static [&'static str])] {
        match self {
            Engine::Docker => &[
                ("all", &["docker", "system", "df", "-v", "--format", "{{json .}}"]),
                ("names", &["docker", "image", "ls", "--no-trunc", "--digests", "--format", "{{json .}}"]),
            ],
            Engine::Podman => &[
                ("containers", &["podman", "ps", "--all", "--size", "--format", "json"]),
                ("images", &["podman", "images", "--format", "json"]),
                ("volumes", &["podman", "volume", "ls", "--format", "json"]),
                // which ones no container has. A volume that is missing here counts as used
                ("unused", &["podman", "volume", "ls", "--filter", "dangling=true", "--format", "json"]),
                ("sizes", &["podman", "system", "df", "-v"]),
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Container,
    Image,
    Volume,
    /// What Docker keeps of earlier builds. There is only one of it, called "all".
    Cache,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Container, Kind::Image, Kind::Volume, Kind::Cache];

    pub fn word(self) -> &'static str {
        match self {
            Kind::Container => "container",
            Kind::Image => "image",
            Kind::Volume => "volume",
            Kind::Cache => "cache",
        }
    }
    pub fn of(word: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.word() == word)
    }

    /// Can this be the name of one? A container and an image only go by their number, which always means the same one.
    pub fn fits(self, name: &str) -> bool {
        let is_number = |text: &str| text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        match self {
            Kind::Container => is_number(name),
            Kind::Image => is_number(name.strip_prefix("sha256:").unwrap_or(name)),
            Kind::Volume => {
                let begins = name.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric());
                begins && name.len() <= 255 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            }
            Kind::Cache => name == "all",
        }
    }
}

/// How something is right before it is deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Free,
    /// It runs, or a container has it.
    InUse,
    Gone,
    /// The engine didn't answer, so nothing may be deleted.
    Unknown,
}

/// Asks a program: whether that worked, and what it said.
pub type Ask<'a> = &'a dyn Fn(&[&str]) -> (bool, String);

/// Is it still there, and does nothing use it?
pub fn state(engine: Engine, kind: Kind, name: &str, ask: Ask) -> State {
    let me = engine.word();
    if kind == Kind::Cache {
        return State::Free;
    }
    if !ask(&[me, "ps", "--quiet"]).0 {
        return State::Unknown;
    }
    // never all of it: the settings of a volume or of an image can have passwords in them
    let form = match kind {
        Kind::Container => "{{.State.Status}}",
        Kind::Image => "{{.Architecture}}",
        Kind::Volume | Kind::Cache => "{{.Name}}",
    };
    let (there, said) = ask(&[me, kind.word(), "inspect", "--format", form, name]);
    if !there {
        // a question that failed isn't an answer
        let list: &[&str] = match kind {
            Kind::Container => &["ps", "--all", "--quiet", "--no-trunc"],
            Kind::Image => &["image", "ls", "--all", "--quiet", "--no-trunc"],
            Kind::Volume | Kind::Cache => &["volume", "ls", "--quiet"],
        };
        let bare = |id: &str| id.trim().trim_start_matches("sha256:").to_string();
        let name = bare(name);
        return match ask(&[&[me], list].concat()) {
            (true, all) if !all.lines().map(bare).any(|id| !id.is_empty() && (id.starts_with(&name) || name.starts_with(&id))) => State::Gone,
            _ => State::Unknown,
        };
    }
    let filter = match kind {
        Kind::Container => {
            let stopped = ["created", "exited", "dead", "stopped", "configured", "initialized"].contains(&said.trim());
            return if stopped { State::Free } else { State::InUse };
        }
        Kind::Image => format!("ancestor={name}"),
        Kind::Volume | Kind::Cache => format!("volume={name}"),
    };
    match ask(&[me, "ps", "--all", "--quiet", "--filter", &filter]) {
        (true, users) if users.trim().is_empty() => State::Free,
        (true, _) => State::InUse,
        _ => State::Unknown,
    }
}

/// The folders that it would go from: where the engine keeps everything, as it says itself, and the place of a volume, which can be somewhere else.
/// None: it didn't say.
pub fn places(engine: Engine, kind: Kind, name: &str, ask: Ask) -> Option<Vec<PathBuf>> {
    let me = engine.word();
    let root = match engine {
        Engine::Docker => "{{.DockerRootDir}}",
        Engine::Podman => "{{.Store.GraphRoot}}",
    };
    let one = |cmd: &[&str]| Some(ask(cmd)).filter(|(worked, _)| *worked).map(|(_, said)| said.trim().to_string());
    let mut found = vec![one(&[me, "info", "--format", root]).filter(|place| place.starts_with('/'))?];
    if kind == Kind::Volume {
        // empty: a plugin keeps it on another machine
        found.extend(Some(one(&[me, "volume", "inspect", "--format", "{{.Mountpoint}}", name])?).filter(|place| place.starts_with('/')));
    }
    Some(found.into_iter().map(PathBuf::from).collect())
}

/// The commands that delete it, one after the other.
pub fn removal(engine: Engine, kind: Kind, name: &str, ask: Ask) -> Vec<Vec<String>> {
    let line = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    let me = engine.word();
    match kind {
        Kind::Cache if engine == Engine::Docker => {
            // each context has a builder with its name. Another one can be chosen for builds, also one on another machine
            let context = ask(&[me, "context", "show"]).1;
            let context =
                Some(context.trim()).filter(|name| !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)));
            let builder = format!("BUILDX_BUILDER={}", context.unwrap_or("default"));
            vec![line(&["env", &builder, me, "builder", "prune", "--all", "--force"])]
        }
        Kind::Cache => vec![],
        Kind::Container | Kind::Volume => vec![line(&[me, kind.word(), "rm", name])],
        Kind::Image => {
            // by its number alone, one with several names would only go by force
            let said = ask(&[me, "image", "inspect", "--format", "{{range .RepoTags}}{{println .}}{{end}}", name]).1;
            let is_tag =
                |tag: &&str| !tag.starts_with('-') && !tag.is_empty() && tag.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-/:@".contains(&b));
            let tags: Vec<&str> = said.lines().map(str::trim).filter(is_tag).collect();
            if tags.is_empty() {
                vec![line(&[me, "image", "rm", name])]
            } else {
                tags.into_iter().map(|tag| line(&[me, "image", "rm", tag])).collect()
            }
        }
    }
}

/// Is `docker` really Docker? On some systems, this name only starts Podman.
pub fn is_docker(ask: Ask) -> bool {
    ask(&["docker", "--version"]).1.trim_start().starts_with("Docker")
}

/// What asking whether the service of Docker runs has to say. A question to Docker itself could start it, and with it old containers.
pub const SERVICE: [&str; 5] = ["systemctl", "show", "--property=LoadState,ActiveState", "--", "docker.service"];

/// The answer to `SERVICE`: it is there and doesn't run.
pub fn is_off(answer: &str) -> bool {
    let has = |wanted: &[&str]| answer.lines().any(|line| wanted.contains(&line.trim()));
    has(&["LoadState=loaded", "LoadState=masked"]) && !has(&["ActiveState=active", "ActiveState=reloading"])
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "3f2a91c0ffee3f2a91c0ffee3f2a91c0ffee3f2a91c0ffee3f2a91c0ffee3f2a";

    #[test]
    fn names_from_outside() {
        for (kind, fits, not) in [
            (Kind::Container, vec![ID], vec!["web", "", "-f", &ID[1..], "sha256:"]),
            (
                Kind::Image,
                vec![ID, "sha256:3f2a91c0ffee3f2a91c0ffee3f2a91c0ffee3f2a91c0ffee3f2a91c0ffee3f2a"],
                vec!["alpine", "alpine:latest", "sha256:3f"],
            ),
            (Kind::Volume, vec!["db_data", "a", ID, "x.y-z"], vec!["", "-f", ".x", "a b", "a/b", "../a", "a;b", "é"]),
            (Kind::Cache, vec!["all"], vec!["", "al", "all "]),
        ] {
            assert!(fits.iter().all(|name| kind.fits(name)), "{kind:?}");
            assert!(!not.iter().any(|name| kind.fits(name)), "{kind:?}");
        }
        assert_eq!(Kind::ALL.map(|k| Kind::of(k.word())), Kind::ALL.map(Some));
        assert_eq!(Engine::ALL.map(|e| Engine::of(e.word())), Engine::ALL.map(Some));
    }

    fn answers<'a>(list: &'a [(&'a str, bool, &'a str)]) -> impl Fn(&[&str]) -> (bool, String) + 'a {
        move |cmd| {
            let whole = cmd.join(" ");
            let found = list.iter().find(|(words, ..)| whole.starts_with(words));
            found.map_or((false, String::new()), |(_, code, out)| (*code, out.to_string()))
        }
    }

    #[test]
    fn whether_something_is_in_use() {
        let of = |kind, list: &[(&str, bool, &str)]| state(Engine::Podman, kind, "it", &answers(list));
        let alive = ("podman ps --quiet", true, "");
        assert_eq!(of(Kind::Volume, &[]), State::Unknown); // it doesn't answer, which isn't the same as gone
        assert_eq!(of(Kind::Volume, &[alive]), State::Unknown);
        assert_eq!(of(Kind::Volume, &[alive, ("podman volume ls --quiet", true, "other\n")]), State::Gone);
        assert_eq!(of(Kind::Volume, &[alive, ("podman volume ls --quiet", true, "other\nit\n")]), State::Unknown); // it is there, and can't be read
        assert_eq!(of(Kind::Image, &[alive, ("podman image ls --all --quiet", true, "sha256:it00\n")]), State::Unknown);
        assert_eq!(of(Kind::Container, &[alive, ("podman ps --all --quiet --no-trunc", true, "")]), State::Gone);
        let there = ("podman volume inspect", true, "{}\n");
        assert_eq!(of(Kind::Volume, &[alive, there]), State::Unknown);
        assert_eq!(of(Kind::Volume, &[alive, there, ("podman ps --all --quiet --filter volume=it", true, "\n")]), State::Free);
        assert_eq!(of(Kind::Volume, &[alive, there, ("podman ps --all --quiet --filter volume=it", true, "3f2a\n")]), State::InUse);
        let image = ("podman image inspect", true, "{}\n");
        assert_eq!(of(Kind::Image, &[alive, image, ("podman ps --all --quiet --filter ancestor=it", true, "3f2a\n")]), State::InUse);
        for (word, wanted) in
            [("exited", State::Free), ("created", State::Free), ("running", State::InUse), ("paused", State::InUse), ("", State::InUse)]
        {
            assert_eq!(of(Kind::Container, &[alive, ("podman container inspect", true, word)]), wanted, "{word}");
        }
    }

    #[test]
    fn nothing_is_forced() {
        let of = |engine, kind, tags: &str| {
            let list = [("docker image inspect", true, tags), ("podman image inspect", true, tags)];
            removal(engine, kind, ID, &answers(&list)).iter().map(|cmd| cmd.join(" ")).collect::<Vec<_>>()
        };
        assert_eq!(of(Engine::Docker, Kind::Container, ""), [format!("docker container rm {ID}")]);
        assert_eq!(of(Engine::Podman, Kind::Volume, ""), [format!("podman volume rm {ID}")]);
        assert_eq!(of(Engine::Podman, Kind::Image, "\n"), [format!("podman image rm {ID}")]);
        assert_eq!(
            of(Engine::Docker, Kind::Image, "alpine:latest\nmy/app:1\n--force\n\n"),
            ["docker image rm alpine:latest", "docker image rm my/app:1"]
        );
        // that one only answers its question. Another builder can be chosen, also one on another machine
        assert_eq!(of(Engine::Docker, Kind::Cache, ""), ["env BUILDX_BUILDER=default docker builder prune --all --force"]);
        let own = removal(Engine::Docker, Kind::Cache, "", &answers(&[("docker context show", true, "rootless\n")]));
        assert_eq!(own.concat()[1], "BUILDX_BUILDER=rootless");
        assert!(of(Engine::Podman, Kind::Cache, "").is_empty());
    }

    #[test]
    fn a_service_that_does_not_run() {
        assert!(is_off("LoadState=loaded\nActiveState=inactive\n") && is_off("ActiveState=failed\nLoadState=loaded"));
        for text in ["LoadState=loaded\nActiveState=active\n", "LoadState=not-found\nActiveState=inactive\n", ""] {
            assert!(!is_off(text), "{text}");
        }
    }
}
