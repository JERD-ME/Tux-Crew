// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What Docker, Podman and Distrobox take up: containers, images, volumes and what was kept from builds. What runs or is in use can't go, and what
//! can exist nowhere else is always apart.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;

use crew_base::containers::{self, REMOVE, State};
pub use crew_base::containers::{Engine, Kind, LOOK};
use serde_json::Value;

use crate::cleanup::Group;
use crate::keep;
use crate::odd;
use crate::pc::{Emit, Pc, Stopper, in_folder};
use crate::preview::size;
use crate::step::{Fix, ended, job};
use crate::text::{date, human, printable};
use crate::{tr, trn};

/// The groups of the page. The other one is `Group::Permanent`.
pub const AGAIN: &str = "again";
/// Seconds for one answer. Measuring many containers takes a while.
const LIMIT: f64 = 120.0;
/// Letters of a name.
const LONG: usize = 200;
/// So many names of what is in a volume are shown.
const NAMES: usize = 6;

/// Does this PC have anything of the kind?
pub fn any(pc: &Pc) -> bool {
    ["docker", "podman", "distrobox"].iter().any(|name| pc.have(name))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Thing {
    pub engine: Engine,
    /// It belongs to the system, so only the admin helper gets at it.
    pub root: bool,
    pub kind: Kind,
    /// What the engine knows it by.
    pub id: String,
    pub name: String,
    /// What deleting it gives back.
    pub size: u64,
    /// What it shares with other images.
    pub shared: u64,
    /// When it was made, such as "2026-12-25".
    pub day: String,
    /// Why it can't go now. "" if it can.
    pub busy: String,
    /// It exists nowhere else.
    pub only: bool,
    /// Whether it can be downloaded again can't be told, so it counts as if it exists nowhere else.
    pub doubt: bool,
    /// "Distrobox", "Toolbox", or what it belongs to in a larger set of containers.
    pub owner: String,
    /// Of a container: the image that it was made from.
    pub image: String,
}

#[derive(Debug, Default, PartialEq)]
pub struct Found {
    pub things: Vec<Thing>,
    /// What couldn't be seen, and why.
    pub notes: Vec<String>,
    /// The administrator could see more.
    pub locked: bool,
}

// ---------- the answers ---------------------------------------------------------

/// What an engine said to each of its questions. One that is missing wasn't answered.
type Answers = BTreeMap<String, String>;

fn text(row: &Value, key: &str) -> String {
    row.get(key).and_then(Value::as_str).unwrap_or_default().into()
}

fn rows(answer: Option<&String>) -> Vec<Value> {
    match answer.and_then(|text| serde_json::from_str(text).ok()) {
        Some(Value::Array(rows)) => rows,
        _ => vec![],
    }
}

/// Docker gives labels as one text, and Podman as a table.
fn label(row: &Value, wanted: &str) -> Option<String> {
    let found = match row.get("Labels")? {
        Value::Object(all) => all.get(wanted)?.as_str()?.to_string(),
        Value::String(all) => all.split(',').find_map(|one| one.strip_prefix(wanted)?.strip_prefix('='))?.to_string(),
        _ => return None,
    };
    Some(printable(&found, LONG)).filter(|text| !text.is_empty())
}

fn owner(row: &Value) -> String {
    if label(row, "manager").is_some_and(|by| by == "distrobox") {
        return "Distrobox".into();
    }
    if label(row, "com.github.containers.toolbox").is_some() {
        return "Toolbox".into();
    }
    label(row, "com.docker.compose.project").or_else(|| label(row, "io.podman.compose.project")).unwrap_or_default()
}

fn is_number(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

fn short(id: &str) -> String {
    id.strip_prefix("sha256:").unwrap_or(id).chars().take(12).collect()
}

fn volume_name(name: &str) -> String {
    if is_number(name) { tr!("without a name ({id})", id = short(name)) } else { name.into() }
}

fn image_name(tags: &[String], id: &str) -> String {
    if tags.is_empty() { tr!("without a name ({id})", id = short(id)) } else { printable(&tags.join(", "), LONG) }
}

/// "2024-11-12 10:11:12 +0100 CET", "2024-11-12T10:11:12Z"
fn day(text: &str) -> String {
    text.get(..10).filter(|day| day.bytes().all(|b| b.is_ascii_digit() || b == b'-')).unwrap_or_default().into()
}

fn day_of(row: &Value) -> String {
    let at = row.get("Created").and_then(Value::as_i64).filter(|at| *at > 0);
    at.map_or_else(|| day(&text(row, "CreatedAt")), |at| date(at as f64, "%Y-%m-%d"))
}

fn used_by(users: &[String], count: u64) -> String {
    match users {
        [] if count == 0 => String::new(),
        [] => trn!("{n} container uses it", "{n} containers use it", count),
        names => tr!("Used by {names}", names = printable(&names.join(", "), LONG)),
    }
}

fn runs(state: &str) -> String {
    match state {
        "created" | "exited" | "dead" | "stopped" | "configured" | "initialized" => String::new(),
        "paused" => tr!("Paused"),
        _ => tr!("Running"),
    }
}

fn docker(said: &Answers, root: bool) -> Vec<Thing> {
    let Some(all) = said.get("all").and_then(|text| serde_json::from_str::<Value>(text.trim()).ok()) else { return vec![] };
    let part = |name: &str| all.get(name).and_then(Value::as_array).cloned().unwrap_or_default();
    let of = |kind, id: String, name: String| Thing {
        engine: Engine::Docker,
        root,
        kind,
        id,
        name: printable(&name, LONG),
        size: 0,
        shared: 0,
        day: String::new(),
        busy: String::new(),
        only: false,
        doubt: false,
        owner: String::new(),
        image: String::new(),
    };
    let bytes = |row: &Value, key: &str| size(&text(row, key)).unwrap_or(0);
    let mut found = vec![];
    // the names of an image: the table with the sizes only has the first one
    let (mut tags, mut pulled, mut doubt) = (BTreeMap::<String, Vec<String>>::new(), BTreeSet::new(), BTreeSet::new());
    for row in said.get("names").map(String::as_str).unwrap_or_default().lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()) {
        let (id, tag) = (text(&row, "ID"), format!("{}:{}", text(&row, "Repository"), text(&row, "Tag")));
        let digest = text(&row, "Digest");
        if digest.starts_with("sha256:") {
            // with the newer kind of storage, both are the same, for what was built here, too
            if digest == id { &mut doubt } else { &mut pulled }.insert(id.clone());
        }
        let names = tags.entry(id).or_default();
        if !tag.contains("<none>") && !names.contains(&tag) {
            names.push(tag);
        }
    }
    let containers = part("Containers");
    let users = |fits: &dyn Fn(&Value) -> bool| -> Vec<String> { containers.iter().filter(|c| fits(c)).map(|c| text(c, "Names")).collect() };
    for row in &containers {
        let state = Some(text(row, "State")).filter(|s| !s.is_empty()).unwrap_or_else(|| {
            let status = text(row, "Status").to_lowercase();
            if status.starts_with("up") { "running".into() } else { status.split(' ').next().unwrap_or_default().into() }
        });
        found.push(Thing {
            size: size(text(row, "Size").split('(').next().unwrap_or_default()).unwrap_or(0),
            day: day_of(row),
            busy: runs(&state),
            only: true,
            owner: owner(row),
            image: printable(&text(row, "Image"), LONG),
            ..of(Kind::Container, text(row, "ID"), text(row, "Names"))
        });
    }
    // without their names, nobody can say which of them can be downloaded again
    let images = if said.contains_key("names") { part("Images") } else { vec![] };
    for row in images {
        let id = text(&row, "ID");
        let mine = tags.get(&id).cloned().unwrap_or_default();
        let users = users(&|c| {
            let from = text(c, "Image");
            mine.contains(&from) || mine.contains(&format!("{from}:latest")) || id.contains(&from) && from.len() >= 12
        });
        let count = text(&row, "Containers").parse().unwrap_or(0);
        found.push(Thing {
            size: bytes(&row, "UniqueSize"),
            shared: bytes(&row, "SharedSize"),
            day: day_of(&row),
            busy: used_by(&users, count),
            only: !mine.is_empty() && !pulled.contains(&id),
            doubt: !mine.is_empty() && doubt.contains(&id),
            ..of(Kind::Image, id.clone(), image_name(&mine, &id))
        });
    }
    for row in part("Volumes") {
        let id = text(&row, "Name");
        let users = users(&|c| text(c, "Mounts").split(',').any(|mount| mount == id));
        // a number that isn't there counts as used
        let count = text(&row, "Links").parse().unwrap_or(1);
        found.push(Thing {
            size: bytes(&row, "Size"),
            busy: used_by(&users, count),
            only: true,
            owner: owner(&row),
            ..of(Kind::Volume, id.clone(), volume_name(&id))
        });
    }
    let cache: Vec<Value> = part("BuildCache").into_iter().filter(|row| text(row, "InUse") != "true").collect();
    let total: u64 = cache.iter().filter(|row| text(row, "Shared") != "true").map(|row| bytes(row, "Size")).sum();
    if total > 0 {
        found.push(Thing { size: total, ..of(Kind::Cache, "all".into(), trn!("{n} part", "{n} parts", cache.len())) });
    }
    found
}

/// The table of `podman system df -v`: the sizes that an image has alone and shares, by the first letters of its number, and those of the volumes.
fn table(text: &str) -> (BTreeMap<String, (u64, u64)>, BTreeMap<String, u64>) {
    let (mut images, mut volumes) = (BTreeMap::new(), BTreeMap::new());
    let mut part = "";
    for line in text.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words[..] {
            ["REPOSITORY", ..] => part = "images",
            ["VOLUME", "NAME", ..] => part = "volumes",
            ["CONTAINER", "ID", ..] | [] => part = if words.is_empty() { part } else { "" },
            [_, _, id, .., _, shared, own, _] if part == "images" => {
                if let (Some(shared), Some(own)) = (size(shared), size(own)) {
                    images.insert(id.to_string(), (own, shared));
                }
            }
            [name, _, big, ..] if part == "volumes" => drop(size(big).map(|size| volumes.insert(name.to_string(), size))),
            _ => {}
        }
    }
    (images, volumes)
}

fn podman(said: &Answers, root: bool) -> Vec<Thing> {
    let of = |kind, id: String, name: String| Thing {
        engine: Engine::Podman,
        root,
        kind,
        id,
        name: printable(&name, LONG),
        size: 0,
        shared: 0,
        day: String::new(),
        busy: String::new(),
        only: false,
        doubt: false,
        owner: String::new(),
        image: String::new(),
    };
    let names = |row: &Value, key: &str| -> Vec<String> {
        row.get(key).and_then(Value::as_array).map(|all| all.iter().filter_map(Value::as_str).map(String::from).collect()).unwrap_or_default()
    };
    let (own, volumes) = table(said.get("sizes").map(String::as_str).unwrap_or_default());
    let containers: Vec<Value> =
        rows(said.get("containers")).into_iter().filter(|row| row.get("IsInfra").and_then(Value::as_bool) != Some(true)).collect();
    let mut found = vec![];
    for row in &containers {
        let id = text(row, "Id");
        found.push(Thing {
            size: row.get("Size").and_then(|size| size.get("rwSize")).and_then(Value::as_u64).unwrap_or(0),
            day: day_of(row),
            busy: runs(&text(row, "State")),
            only: true,
            owner: owner(row),
            image: printable(&text(row, "Image"), LONG),
            ..of(Kind::Container, id.clone(), names(row, "Names").first().cloned().unwrap_or_else(|| short(&id)))
        });
    }
    for row in rows(said.get("images")) {
        let id = text(&row, "Id");
        let mine = Some(names(&row, "Names")).filter(|all| !all.is_empty()).unwrap_or_else(|| names(&row, "RepoTags"));
        let users: Vec<String> = containers.iter().filter(|c| text(c, "ImageID") == id).flat_map(|c| names(c, "Names")).collect();
        let whole = row.get("Size").and_then(Value::as_u64).unwrap_or(0);
        let here = mine.iter().all(|name| name.starts_with("localhost/"));
        // Podman leaves this mark on what it builds. Some that are downloaded were built with it, too
        let built = row.get("Labels").and_then(|labels| labels.get("io.buildah.version")).is_some();
        let (size, shared) = own.get(&short(&id)).copied().unwrap_or((whole, 0));
        found.push(Thing {
            size,
            shared,
            day: day_of(&row),
            busy: used_by(&users, row.get("Containers").and_then(Value::as_u64).unwrap_or(0)),
            only: !mine.is_empty() && (here || built),
            doubt: !mine.is_empty() && !here && built,
            ..of(Kind::Image, id.clone(), image_name(&mine, &id))
        });
    }
    let unused = said.contains_key("unused").then(|| rows(said.get("unused")).iter().map(|row| text(row, "Name")).collect::<BTreeSet<_>>());
    for row in rows(said.get("volumes")) {
        let id = text(&row, "Name");
        found.push(Thing {
            size: volumes.get(&id).copied().unwrap_or(0),
            day: day_of(&row),
            busy: match &unused {
                Some(free) if free.contains(&id) => String::new(),
                Some(_) => tr!("A container uses it"),
                None => tr!("It isn't known whether a container uses it"),
            },
            only: true,
            owner: owner(&row),
            ..of(Kind::Volume, id.clone(), volume_name(&id))
        });
    }
    found
}

/// Only what can be named later. The rest would have no way to go.
fn things(engine: Engine, said: &Answers, root: bool) -> Vec<Thing> {
    let mut all = if engine == Engine::Docker { docker(said, root) } else { podman(said, root) };
    all.retain(|thing| thing.kind.fits(&thing.id));
    all
}

/// What the admin helper said about the containers of the system.
fn of_system(lines: &[String]) -> BTreeMap<&'static str, Answers> {
    let mut found: BTreeMap<&'static str, Answers> = BTreeMap::new();
    let mut now = None;
    for line in lines {
        if let Some(words) = line.strip_prefix("@@ ") {
            let (engine, question) = words.split_once(' ').unwrap_or((words, ""));
            now = Engine::of(engine).map(|engine| (engine.word(), question.to_string()));
            if let Some((engine, question)) = &now {
                found.entry(engine).or_default().entry(question.clone()).or_default();
            }
        } else if let Some((engine, question)) = &now {
            let answer = found.entry(engine).or_default().entry(question.clone()).or_default();
            *answer += line;
            answer.push('\n');
        }
    }
    found
}

// ---------- asking ----------------------------------------------------------------

/// Why an engine said nothing.
enum Why {
    Off,
    /// It is reached by the network, at this address.
    Far(String),
    /// It is only there for the administrator.
    Denied,
    Trouble(String),
}

fn asker(pc: &Pc) -> impl Fn(&[&str]) -> (bool, String) + '_ {
    |cmd| {
        let said = pc.ask(LIMIT, &[], cmd);
        (said.code == 0, said.out)
    }
}

/// The first one has to answer.
fn answers(pc: &Pc, engine: Engine) -> Result<Answers, Why> {
    let mut found = Answers::new();
    for (n, (name, cmd)) in engine.questions().iter().enumerate() {
        let said = pc.ask(LIMIT, &[], *cmd);
        if said.code == 0 {
            found.insert(name.to_string(), said.out);
        } else if n == 0 {
            let errors = said.errors.to_lowercase();
            return Err(match () {
                () if errors.contains("permission denied") => Why::Denied,
                () if errors.contains("cannot connect to the docker daemon") => Why::Off,
                () => Why::Trouble(
                    said.errors.lines().rfind(|line| !line.trim().is_empty()).map_or_else(|| tr!("no answer"), |line| printable(line.trim(), LONG)),
                ),
            });
        }
    }
    understood(pc, engine, &found);
    Ok(found)
}

/// Can these be read? The administrator's answers are the same as those that this account gets.
fn understood(pc: &Pc, engine: Engine, said: &Answers) {
    let fits = |name: &str, text: &str| -> bool {
        let said: Option<Value> = serde_json::from_str(text.trim()).ok();
        match name {
            "all" => said.is_some_and(|all| all.get("Images").is_some_and(Value::is_array) && all.get("Containers").is_some_and(Value::is_array)),
            "containers" | "images" => said.is_some_and(|rows| rows.is_null() || odd::rows_with(&rows, "Id")),
            "volumes" | "unused" => said.is_some_and(|rows| rows.is_null() || odd::rows_with(&rows, "Name")),
            _ => true,
        }
    };
    for (name, cmd) in engine.questions() {
        if let Some(text) = said.get(*name) {
            odd::note(pc, &["CONTAINERS"], cmd, text, fits(name, text));
        }
    }
}

/// Where the engine runs that the commands of this account talk to.
enum Place {
    /// On this PC, and how it is reached.
    Here(String),
    Far(String),
    Unknown,
}

/// What is somewhere else must not look as if it was here.
fn place(pc: &Pc, engine: Engine) -> Place {
    let set = |name: &str| pc.env(name).map(|value| value.trim().to_string()).filter(|value| !value.is_empty());
    let of = |host: &str| {
        let here = host.is_empty() || ["unix:", "fd:", "/"].iter().any(|begin| host.starts_with(begin));
        if here { Place::Here(host.into()) } else { Place::Far(printable(host, LONG)) }
    };
    let ask = |cmd: &[&str]| {
        let (code, said) = pc.run(cmd);
        (code == 0).then(|| said.trim().to_string())
    };
    if engine == Engine::Docker {
        let host = set("DOCKER_HOST").or_else(|| ask(&["docker", "context", "inspect", "--format", "{{.Endpoints.docker.Host}}"]));
        return host.map_or(Place::Unknown, |host| of(&host));
    }
    if let Some(host) = set("CONTAINER_HOST") {
        return of(&host);
    }
    if let Some(name) = set("CONTAINER_CONNECTION") {
        return Place::Far(printable(&name, LONG));
    }
    let said = pc.ask(30.0, &[], ["podman", "info", "--format", "{{.Host.ServiceIsRemote}}"]);
    match said.out.trim() {
        "false" if said.code == 0 => Place::Here(String::new()),
        "true" if said.code == 0 => Place::Far(tr!("a connection of its own")),
        // an old one doesn't know the question. Without such a setting it is always here
        _ if said.errors.contains("can't evaluate field ServiceIsRemote") && !can_be_far(pc) => Place::Here(String::new()),
        _ => Place::Unknown,
    }
}

/// Do Podman's settings name another place to work in?
fn can_be_far(pc: &Pc) -> bool {
    let is_so = |line: &str| {
        let (key, value) = line.split_once('=').map(|(key, value)| (key.trim(), value.trim())).unwrap_or_default();
        key == "remote" && value.starts_with("true") || key == "active_service"
    };
    let folders = [pc.path("/usr/share/containers"), pc.path("/etc/containers"), pc.config_home().join("containers")];
    let mut files = folders.iter().flat_map(|folder| [vec![folder.join("containers.conf")], in_folder(&folder.join("containers.conf.d"))].concat());
    files.any(|file| crate::files::content(&file, 1 << 20).is_some_and(|text| String::from_utf8_lossy(&text).lines().any(is_so)))
}

fn is_far(engine: Engine, host: &str) -> String {
    tr!("{name} is set to be reached at {host}, which can be another PC, so nothing of it is listed or deleted here.", name = engine.name(), host)
}

/// What an engine on this PC says. Docker itself isn't asked before it is known to run, because the question could start it, and with it
/// containers that were off.
fn ask_here(pc: &Pc, engine: Engine) -> Result<Answers, Why> {
    match place(pc, engine) {
        Place::Far(host) => return Err(Why::Far(host)),
        Place::Unknown => return Err(Why::Trouble(tr!("it isn't known whether it runs on this PC"))),
        Place::Here(host) => {
            let usual = ["", "unix:///var/run/docker.sock", "unix:///run/docker.sock"].contains(&&host[..]);
            if engine == Engine::Docker && usual && containers::is_off(&pc.run(containers::SERVICE).1) {
                return Err(Why::Off);
            }
        }
    }
    answers(pc, engine)
}

/// secret: what the admin helper said to `LOOK`.
pub fn look(pc: &Pc, secret: Option<&[String]>) -> Found {
    let mut found = Found::default();
    let system = secret.map(of_system);
    for (engine, said) in system.iter().flatten().filter_map(|(word, said)| Some((Engine::of(word)?, said))) {
        understood(pc, engine, said);
    }
    let trouble = |found: &mut Found, name: &str, why: &str| {
        found.notes.push(tr!("{name} couldn't be asked, so nothing of it is listed: {why}", name, why));
    };
    let of_docker = |found: &mut Found, said: &Answers, root: bool| {
        found.things.extend(things(Engine::Docker, said, root));
        if !said.contains_key("names") {
            found.notes.push(tr!("Docker didn't say what its images are called, so they aren't listed."));
        }
    };
    if pc.have("docker") && containers::is_docker(&asker(pc)) {
        match ask_here(pc, Engine::Docker) {
            Err(Why::Far(host)) => found.notes.push(is_far(Engine::Docker, &host)),
            Ok(said) => of_docker(&mut found, &said, false),
            Err(Why::Off) => found.notes.push(tr!(
                "Docker isn't running, so what it holds can't be seen. If you start the service \"docker\" on the page Task Manager, under Services, containers that are set to start with it start, too."
            )),
            Err(Why::Denied) => match system.as_ref().and_then(|all| all.get("docker")) {
                Some(said) if said.contains_key("all") => of_docker(&mut found, said, true),
                Some(_) => trouble(&mut found, "Docker", &tr!("no answer")),
                None => {
                    found.locked = system.is_none();
                    found.notes.push(tr!("Your account may not talk to Docker, so only the administrator can see what it holds."));
                }
            },
            Err(Why::Trouble(why)) => trouble(&mut found, "Docker", &why),
        }
    }
    if pc.have("podman") {
        // asking for the first time would make all of its folders
        let begun = pc.data_home().join("containers/storage").is_dir() || pc.config_home().join("containers/storage.conf").exists();
        if begun {
            match ask_here(pc, Engine::Podman) {
                Err(Why::Far(host)) => found.notes.push(is_far(Engine::Podman, &host)),
                Ok(said) => found.things.extend(things(Engine::Podman, &said, false)),
                Err(Why::Off | Why::Denied) => trouble(&mut found, "Podman", &tr!("no answer")),
                Err(Why::Trouble(why)) => trouble(&mut found, "Podman", &why),
            }
        }
        match system.as_ref().map(|all| all.get("podman")) {
            Some(Some(said)) if said.contains_key("containers") => found.things.extend(things(Engine::Podman, said, true)),
            Some(Some(_)) => trouble(&mut found, &label_of(Engine::Podman, true), &tr!("no answer")),
            Some(None) => {}
            None => found.locked |= pc.exists(format!("{}/storage", Engine::Podman.storage())),
        }
    }
    found
}

// ---------- deleting --------------------------------------------------------------

fn label_of(engine: Engine, root: bool) -> String {
    if root && engine == Engine::Podman { tr!("Podman (system)") } else { engine.name().into() }
}

/// Where Distrobox puts the commands and menu entries of what is in its boxes.
fn made_by_distrobox(pc: &Pc) -> [std::path::PathBuf; 2] {
    [pc.home.join(".local/bin"), pc.data_home().join("applications")]
}

impl Thing {
    fn is_box(&self) -> bool {
        self.kind == Kind::Container && ["Distrobox", "Toolbox"].contains(&self.owner.as_str())
    }

    /// Things with the same words here are folded into one line.
    pub fn head(&self) -> String {
        let engine = if self.is_box() { self.owner.clone() } else { label_of(self.engine, self.root) };
        match self.kind {
            Kind::Container => tr!("{engine} containers", engine),
            Kind::Image => tr!("{engine} images", engine),
            Kind::Volume => tr!("{engine} volumes", engine),
            Kind::Cache => tr!("{engine} build cache", engine),
        }
    }

    pub fn title(&self) -> String {
        format!("{}: {}", self.head(), self.name)
    }

    /// What there is to know about it before it goes.
    pub fn about(&self) -> String {
        let mut words = vec![];
        match self.kind {
            Kind::Container if self.is_box() => words.push(tr!("What you installed in it. Your home folder stays")),
            Kind::Container => words.push(tr!("What was changed or saved inside it. Its volumes stay")),
            Kind::Volume => words.push(tr!("The data of a container, such as a database or its settings")),
            Kind::Image if self.doubt => {
                words.push(tr!("Downloaded, or built on this PC: that can't be told. One that was built here can't be downloaded again"))
            }
            Kind::Image if self.only => words.push(tr!("Built or loaded on this PC, so it can't be downloaded again")),
            Kind::Image if self.name.starts_with(&image_name(&[], &self.id)) => {
                words.push(tr!("Left over from a build or from an older version of an image. One that you built here without giving it a name can't be downloaded again"));
            }
            Kind::Image => {}
            Kind::Cache => words.push(tr!("Makes the next build faster, and is made again by it")),
        }
        if !self.image.is_empty() {
            words.push(tr!("Made from {image}", image = self.image));
        }
        if !self.owner.is_empty() && !self.is_box() {
            words.push(tr!("Belongs to {name}", name = self.owner));
        }
        if self.shared > 0 {
            words.push(tr!("{size} more is shared with other images", size = human(self.shared)));
        }
        if !self.day.is_empty() {
            words.push(tr!("From {day}", day = self.day));
        }
        words.join(". ")
    }

    /// What the admin helper is told.
    fn action(&self) -> String {
        format!("{REMOVE} {} {} {}", self.engine.word(), self.kind.word(), self.id)
    }

    /// How to delete it. None: something uses it.
    pub fn fix(&self) -> Option<Fix> {
        if !self.busy.is_empty() {
            return None;
        }
        let group = if self.only { Group::Permanent.word() } else { AGAIN };
        let common = Fix {
            group: group.into(),
            app: self.head(),
            size: self.size,
            deletes: true,
            has_preview: true,
            record: String::new(),
            ..Fix::admin(self.action(), self.title(), self.about())
        };
        if self.root {
            return Some(common);
        }
        let (one, two) = (self.clone(), self.clone());
        let preview = job(move |pc, emit| one.preview(pc, emit));
        let id = format!("mine-{}", common.id);
        Some(Fix { root: false, id, job: Some(job(move |pc, emit| two.remove(pc, emit))), preview: Some(preview), ..common })
    }

    /// Its own command for that takes away the menu entries that it made, too.
    fn is_distrobox(&self) -> bool {
        let named = self.name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)) && !self.name.starts_with('-');
        self.owner == "Distrobox" && self.is_box() && named
    }

    /// Asked before the list is shown, and again right before it goes.
    fn may_go(&self, pc: &Pc, emit: &mut dyn Emit) -> Result<(), i32> {
        let mut stop = |code: i32, why: String| {
            emit.line(&why);
            Err(code)
        };
        let silent = || tr!("{name} doesn't answer, so nothing is deleted.", name = self.engine.name());
        match place(pc, self.engine) {
            Place::Here(_) => {}
            Place::Far(host) => return stop(ended::BLOCKED, is_far(self.engine, &host)),
            Place::Unknown => return stop(ended::FAILED, silent()),
        }
        match containers::state(self.engine, self.kind, &self.id, &asker(pc)) {
            State::Free => {}
            State::Gone => return Err(ended::DONE),
            State::InUse => return stop(ended::BLOCKED, tr!("In use now, so it stays")),
            State::Unknown => return stop(ended::FAILED, silent()),
        }
        let Some(places) = containers::places(self.engine, self.kind, &self.id, &asker(pc)) else { return stop(ended::FAILED, silent()) };
        match keep::guard(pc) {
            Err(why) => stop(ended::KEPT, why.to_string()),
            Ok(never) if places.iter().any(|place| never.near(place)) => {
                stop(ended::KEPT, tr!("Your never-touch list has the folder that this is in."))
            }
            Ok(never) if self.is_distrobox() && made_by_distrobox(pc).iter().any(|folder| never.near(folder)) => {
                let why = tr!(
                    "With it, Distrobox deletes the menu entries and commands that it has made for it, and your never-touch list has their folder."
                );
                stop(ended::KEPT, why)
            }
            Ok(_) => Ok(()),
        }
    }

    fn preview(&self, pc: &Pc, emit: &mut dyn Emit) -> i32 {
        if let Err(code) = self.may_go(pc, emit) {
            return code;
        }
        let big = if self.size > 0 { format!("  {}", human(self.size)) } else { String::new() };
        emit.line(&format!("{}{big}", self.name));
        if self.kind == Kind::Volume {
            let place = pc.run([self.engine.word(), "volume", "inspect", "--format", "{{.Mountpoint}}", &self.id]).1;
            let names: Vec<String> = Some(place.trim())
                .filter(|place| place.starts_with('/'))
                .map(|place| pc.list(place))
                .unwrap_or_default()
                .iter()
                .filter_map(|path| path.file_name().map(OsStr::to_string_lossy).map(|name| printable(&name, 60)))
                .collect();
            if !names.is_empty() {
                let more = if names.len() > NAMES { format!(" … ({})", names.len()) } else { String::new() };
                emit.line(&tr!("  In it: {names}", names = names[..names.len().min(NAMES)].join(", ") + &more));
            }
        }
        ended::DONE
    }

    fn remove(&self, pc: &Pc, emit: &mut dyn Emit) -> i32 {
        if let Err(code) = self.may_go(pc, emit) {
            return code;
        }
        if self.is_distrobox() && pc.have("distrobox") {
            let manager = format!("DBX_CONTAINER_MANAGER={}", self.engine.word());
            pc.stream_with(
                &["env", "DBX_NON_INTERACTIVE=1", "DBX_CONTAINER_RM_CUSTOM_HOME=0", &manager, "distrobox", "rm", &self.name],
                emit,
                None,
                &Stopper::default(),
            );
            let gone = containers::state(self.engine, self.kind, &self.id, &asker(pc)) == State::Gone;
            return if gone { ended::DONE } else { ended::FAILED };
        }
        for cmd in containers::removal(self.engine, self.kind, &self.id, &asker(pc)) {
            if pc.stream(&cmd, emit) != 0 {
                return ended::FAILED;
            }
        }
        ended::DONE
    }
}

/// How many there are of each kind, and what they take up.
pub fn sum(things: &[Thing]) -> String {
    let count = |kind| things.iter().filter(|t| t.kind == kind).count();
    let mut words = vec![
        trn!("{n} container", "{n} containers", count(Kind::Container)),
        trn!("{n} image", "{n} images", count(Kind::Image)),
        trn!("{n} volume", "{n} volumes", count(Kind::Volume)),
    ];
    // what several images share is there once. It isn't known which of them share it, so the largest part counts
    let shared = things.iter().map(|t| t.shared).max().unwrap_or(0);
    words.push(human(things.iter().map(|t| t.size).sum::<u64>() + shared));
    words.join(", ")
}

/// The steps for all that can go, the largest first.
pub fn fixes(things: &[Thing]) -> Vec<Fix> {
    let mut sorted: Vec<&Thing> = things.iter().collect();
    sorted.sort_by_key(|t| (t.kind == Kind::Cache, t.kind, std::cmp::Reverse(t.size)));
    sorted.into_iter().filter_map(Thing::fix).collect()
}

/// Made for the tests of the page, too.
#[cfg(any(test, feature = "testing"))]
pub mod samples {
    pub const WEB: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    pub const OLD: &str = "2222222222222222222222222222222222222222222222222222222222222222";
    pub const BOX: &str = "3333333333333333333333333333333333333333333333333333333333333333";
    pub const NGINX: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    pub const ALPINE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    pub const MINE: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
    pub const NONE: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";

    /// What Podman says about: a running web server, a stopped container, a box of Distrobox, four images and three volumes.
    pub fn podman() -> Vec<(String, i32, String)> {
        let row = |id: &str, name: &str, image: &str, from: &str, state: &str, size: u64, labels: &str| {
            format!(
                r#"{{"Id":"{id}","Names":["{name}"],"Image":"{image}","ImageID":"{from}","State":"{state}","IsInfra":false,"Created":1764590400,"Labels":{labels},"Mounts":["/data"],"Size":{{"rootFsSize":7,"rwSize":{size}}}}}"#
            )
        };
        let compose = r#"{"com.docker.compose.project":"shop"}"#;
        let containers = format!(
            "[{},{},{}]\n",
            row(WEB, "web", "docker.io/library/nginx:latest", NGINX, "running", 1200, compose),
            row(OLD, "old-db", "docker.io/library/nginx:latest", NGINX, "exited", 52_000_000, "null"),
            row(BOX, "ubuntu-box", "quay.io/toolbx/ubuntu-toolbox:24.04", NGINX, "exited", 3_400_000_000, r#"{"manager":"distrobox"}"#),
        );
        let image = |id: &str, names: &str, size: u64, users: u32| {
            format!(r#"{{"Id":"{id}","Names":{names},"RepoTags":null,"Size":{size},"Containers":{users},"Created":1762000000}}"#)
        };
        let images = format!(
            "[{},{},{},{}]\n",
            image(NGINX, r#"["docker.io/library/nginx:latest"]"#, 192_000_000, 3),
            image(ALPINE, r#"["docker.io/library/alpine:latest","docker.io/library/alpine:3.23"]"#, 8_000_000, 0),
            image(MINE, r#"["localhost/shop:1"]"#, 610_000_000, 0),
            image(NONE, "null", 440_000_000, 0),
        );
        let volume =
            |name: &str, labels: &str| format!(r#"{{"Name":"{name}","Driver":"local","CreatedAt":"2025-11-03T10:11:12+01:00","Labels":{labels}}}"#);
        let (data, loose, own) = (volume("shop_data", compose), volume(&"4".repeat(64), "{}"), volume("wiki_db", "{}"));
        let sizes = "Images space usage:\n\nREPOSITORY                TAG         IMAGE ID      CREATED     SIZE        SHARED SIZE  UNIQUE SIZE  CONTAINERS\n\
            docker.io/library/nginx   latest      aaaaaaaaaaaa  5 weeks     192MB       0B           192MB        3\n\
            docker.io/library/alpine  latest      bbbbbbbbbbbb  5 weeks     8MB         8MB          0B           0\n\
            localhost/shop          1           cccccccccccc  5 weeks     610MB       200MB        410MB        0\n\
            <none>                    <none>      dddddddddddd  5 weeks     440MB       200MB        240MB        0\n\n\
            Containers space usage:\n\nCONTAINER ID  IMAGE  COMMAND  LOCAL VOLUMES  SIZE  CREATED  STATUS  NAMES\n111111111111  aaaaaaaaaaaa  nginx  1  1.2kB  5 weeks  running  web\n\n\
            Local Volumes space usage:\n\nVOLUME NAME  LINKS  SIZE\nshop_data  1  75MB\nwiki_db  0  1.3GB\n"
            .replace("            ", "");
        [
            ("podman ps --all --size --format json", containers),
            ("podman images --format json", images),
            ("podman volume ls --format json", format!("[{data},{loose},{own}]\n")),
            ("podman volume ls --filter dangling=true --format json", format!("[{loose},{own}]\n")),
            ("podman system df -v", sizes),
            ("podman info --format {{.Host.ServiceIsRemote}}", "false\n".into()),
        ]
        .map(|(cmd, out)| (cmd.to_string(), 0, out))
        .into()
    }

    /// What Docker says about: a stopped container with a volume, an unused image and what is left of builds.
    pub fn docker() -> Vec<(String, i32, String)> {
        let all = format!(
            r#"{{"Images":[{{"Containers":"1","CreatedAt":"2025-10-01 10:00:00 +0200 CEST","ID":"sha256:{NGINX}","Repository":"nginx","SharedSize":"0B","Size":"192MB","Tag":"latest","UniqueSize":"192MB"}},{{"Containers":"0","CreatedAt":"2025-10-01 10:00:00 +0200 CEST","ID":"sha256:{MINE}","Repository":"mine","SharedSize":"100MB","Size":"110MB","Tag":"1","UniqueSize":"10MB"}}],"Containers":[{{"CreatedAt":"2025-11-01 10:00:00 +0100 CET","ID":"{OLD}","Image":"nginx","Labels":"com.docker.compose.project=blog,x=y","Mounts":"blog_db","Names":"blog","Size":"2.5MB (virtual 0B)","State":"exited","Status":"Exited (0) 3 weeks ago"}}],"Volumes":[{{"Driver":"local","Labels":"","Links":"1","Name":"blog_db","Size":"48.2MB"}},{{"Driver":"local","Labels":"","Links":"0","Name":"stray","Size":"1.024kB"}}],"BuildCache":[{{"ID":"x","InUse":"false","Shared":"false","Size":"1.5GB"}},{{"ID":"y","InUse":"true","Shared":"false","Size":"9GB"}}]}}"#
        );
        let name = |id: &str, name: &str, tag: &str, digest: &str| {
            format!(r#"{{"Digest":"{digest}","ID":"sha256:{id}","Repository":"{name}","Tag":"{tag}"}}"#)
        };
        let names =
            [name(NGINX, "nginx", "latest", "sha256:77"), name(NGINX, "nginx", "1.29", "sha256:77"), name(MINE, "mine", "1", "<none>")].join("\n");
        [
            ("docker --version", "Docker version 29.1.3, build x\n".to_string()),
            ("docker context inspect --format {{.Endpoints.docker.Host}}", "unix:///var/run/docker.sock\n".into()),
            ("systemctl show --property=LoadState,ActiveState -- docker.service", "LoadState=loaded\nActiveState=active\n".into()),
            ("docker system df -v --format {{json .}}", all + "\n"),
            ("docker image ls --no-trunc --digests --format {{json .}}", names + "\n"),
        ]
        .map(|(cmd, out)| (cmd.to_string(), 0, out))
        .into()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use std::path::Path;

    use super::samples::{BOX, MINE, NGINX, OLD, docker, podman};
    use super::*;
    use crate::step::{Ended, Job, Mark};

    type Said = Vec<(String, i32, String)>;

    /// Says these things, and writes down what else it was told.
    struct Bench {
        pc: Pc,
        told: Arc<Mutex<Vec<String>>>,
        _top: tempfile::TempDir,
    }

    fn bench(said: Said) -> Bench {
        let top = tempfile::tempdir().unwrap();
        let told = Arc::new(Mutex::new(vec![]));
        let heard = told.clone();
        let pc = Pc::pretend(top.path()).answers(move |cmd| {
            let whole = cmd.join(" ");
            let found = said.iter().filter(|(words, ..)| whole.starts_with(words.as_str())).max_by_key(|(words, ..)| words.len());
            if found.is_none() && cmd.len() > 2 {
                heard.lock().unwrap().push(whole);
            }
            found.map(|(_, code, out)| (*code, out.clone()))
        });
        std::fs::create_dir_all(pc.data_home().join("containers/storage")).unwrap();
        Bench { pc, told, _top: top }
    }

    /// `Pc::have` looks for a file.
    fn installed(bench: Bench, names: &[&str]) -> Bench {
        use std::os::unix::fs::PermissionsExt;
        for name in names {
            let file = bench.pc.put(&format!("/usr/bin/{name}"), "#!/bin/sh\nexit 1\n");
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let pc = bench.pc.clone().with_env("PATH", bench.pc.path("/usr/bin"));
        Bench { pc, ..bench }
    }

    fn told(all: &[Thing]) -> Vec<(String, u64, String, bool)> {
        all.iter().map(|t| (t.title(), t.size, t.busy.clone(), t.only)).collect()
    }

    #[test]
    fn engines_that_say_it_differently() {
        let noted = |said: Said, name: &str| {
            let bench = installed(bench(said), &[name]);
            look(&bench.pc, None);
            odd::all(&bench.pc).len()
        };
        assert_eq!((noted(podman(), "podman"), noted(docker(), "docker")), (0, 0));
        let changed = |said: Said, from: &str, to: &str| said.into_iter().map(|(cmd, code, out)| (cmd, code, out.replace(from, to))).collect();
        assert_eq!(noted(changed(podman(), "\"Id\"", "\"Key\""), "podman"), 2);
        assert_eq!(noted(changed(docker(), "\"Images\"", "\"Pictures\""), "docker"), 1);
    }

    #[test]
    fn what_podman_has() {
        let b = installed(bench(podman()), &["podman"]);
        let found = look(&b.pc, None);
        let row = |title: &str, size, busy: &str, only| (title.to_string(), size, busy.to_string(), only);
        assert_eq!(
            told(&found.things),
            [
                row("Podman containers: web", 1200, "Running", true),
                row("Podman containers: old-db", 52_000_000, "", true),
                row("Distrobox containers: ubuntu-box", 3_400_000_000, "", true),
                row("Podman images: docker.io/library/nginx:latest", 192_000_000, "Used by web, old-db, ubuntu-box", false),
                row("Podman images: docker.io/library/alpine:latest, docker.io/library/alpine:3.23", 0, "", false),
                row("Podman images: localhost/shop:1", 410_000_000, "", true),
                row("Podman images: without a name (dddddddddddd)", 240_000_000, "", false),
                row("Podman volumes: shop_data", 75_000_000, "A container uses it", true),
                row("Podman volumes: without a name (444444444444)", 0, "", true),
                row("Podman volumes: wiki_db", 1_300_000_000, "", true),
            ]
        );
        assert_eq!((found.notes, found.locked), (vec![], false));
        assert!(sum(&found.things).starts_with("3 containers, 4 images, 3 volumes, "), "{}", sum(&found.things));
        let about = |n: usize| found.things[n].about();
        assert_eq!(
            about(0),
            "What was changed or saved inside it. Its volumes stay. Made from docker.io/library/nginx:latest. Belongs to shop. From 2025-12-01"
        );
        assert!(about(2).starts_with("What you installed in it. Your home folder stays. Made from quay.io"), "{}", about(2));
        assert!(about(5).starts_with("Built or loaded on this PC") && about(6).starts_with("Left over from a build"));
        assert!(b.told.lock().unwrap().is_empty(), "{:?}", b.told.lock().unwrap());
    }

    /// Only what nothing uses can go, the largest first, and what exists nowhere else is in the group for that.
    #[test]
    fn what_can_go() {
        let b = installed(bench(podman()), &["podman"]);
        let all = fixes(&look(&b.pc, None).things);
        let rows: Vec<(&str, &str, bool)> = all.iter().map(|f| (f.title.as_str(), f.group.as_str(), f.root)).collect();
        assert_eq!(
            rows,
            [
                ("Distrobox containers: ubuntu-box", "permanent", false),
                ("Podman containers: old-db", "permanent", false),
                ("Podman images: localhost/shop:1", "permanent", false),
                ("Podman images: without a name (dddddddddddd)", "again", false),
                ("Podman images: docker.io/library/alpine:latest, docker.io/library/alpine:3.23", "again", false),
                ("Podman volumes: wiki_db", "permanent", false),
                ("Podman volumes: without a name (444444444444)", "permanent", false),
            ]
        );
        assert!(all.iter().all(|f| f.deletes && f.has_preview && f.preview.is_some() && !f.free));
    }

    /// Without the list of unused ones, every volume counts as used. Without the first answer, there is nothing at all.
    #[test]
    fn answers_that_are_missing() {
        let without = |gone: &str| -> Found {
            let said = podman().into_iter().map(|(cmd, code, out)| if cmd == gone { (cmd, 125, String::new()) } else { (cmd, code, out) }).collect();
            look(&installed(bench(said), &["podman"]).pc, None)
        };
        let found = without("podman volume ls --filter dangling=true --format json");
        let volumes: Vec<&Thing> = found.things.iter().filter(|t| t.kind == Kind::Volume).collect();
        assert!(volumes.len() == 3 && volumes.iter().all(|v| v.busy == "It isn't known whether a container uses it" && v.fix().is_none()));
        let found = without("podman ps --all --size --format json");
        assert_eq!((found.things.len(), found.notes.len()), (0, 1));
        assert_eq!(found.notes[0], "Podman couldn't be asked, so nothing of it is listed: no answer");
        // an image without the table still has its whole size
        let found = without("podman system df -v");
        assert_eq!(found.things.iter().find(|t| t.id == MINE).map(|t| (t.size, t.shared)), Some((610_000_000, 0)));
    }

    /// Without their names, images that were only built here would look like those that can be downloaded again.
    #[test]
    fn docker_does_not_say_the_names_of_its_images() {
        let said =
            docker().into_iter().map(|(cmd, code, out)| if cmd.starts_with("docker image ls") { (cmd, 1, String::new()) } else { (cmd, code, out) });
        let found = look(&installed(bench(said.collect()), &["docker"]).pc, None);
        assert!(!found.things.iter().any(|t| t.kind == Kind::Image) && found.things.iter().any(|t| t.kind == Kind::Volume));
        assert_eq!(found.notes, ["Docker didn't say what its images are called, so they aren't listed."]);
    }

    #[test]
    fn what_docker_has() {
        let b = installed(bench(docker()), &["docker"]);
        let found = look(&b.pc, None);
        let row = |title: &str, size, busy: &str, only| (title.to_string(), size, busy.to_string(), only);
        assert_eq!(
            told(&found.things),
            [
                row("Docker containers: blog", 2_500_000, "", true),
                row("Docker images: nginx:latest, nginx:1.29", 192_000_000, "Used by blog", false),
                row("Docker images: mine:1", 10_000_000, "", true),
                row("Docker volumes: blog_db", 48_200_000, "Used by blog", true),
                row("Docker volumes: stray", 1024, "", true),
                row("Docker build cache: 2 parts", 1_500_000_000, "", false),
            ]
            .map(|mut row| {
                row.0 = row.0.replace("2 parts", "1 part"); // the one in use doesn't count
                row
            })
        );
        assert_eq!(
            found.things[0].about(),
            "What was changed or saved inside it. Its volumes stay. Made from nginx. Belongs to blog. From 2025-11-01"
        );
    }

    fn swapped(mut said: Said, cmd: &str, code: i32, out: &str) -> Said {
        let row = said.iter_mut().find(|(words, ..)| words == cmd).unwrap();
        (row.1, row.2) = (code, out.into());
        said
    }

    /// A question could start it, and with it containers that were off.
    #[test]
    fn docker_that_does_not_run() {
        let off = "LoadState=loaded\nActiveState=inactive\n";
        let said = swapped(docker(), "systemctl show --property=LoadState,ActiveState -- docker.service", 0, off);
        let b = installed(bench(said.into_iter().filter(|(cmd, ..)| !cmd.contains("df")).collect()), &["docker"]);
        let found = look(&b.pc, None);
        assert!(found.things.is_empty() && !found.locked && found.notes[0].starts_with("Docker isn't running"), "{found:?}");
        assert!(b.told.lock().unwrap().is_empty(), "it was asked: {:?}", b.told.lock().unwrap());
    }

    #[test]
    fn podman_by_the_name_of_docker() {
        let said = swapped(docker(), "docker --version", 0, "podman version 5.7.0\n");
        let found = look(&installed(bench(said), &["docker"]).pc, None);
        assert_eq!(found, Found::default());
    }

    /// Docker says no, and the helper reads it instead.
    #[test]
    fn what_belongs_to_the_system() {
        let said = swapped(docker(), "docker system df -v --format {{json .}}", 1, "");
        let b = installed(bench(said), &["docker", "podman"]);
        let pc =
            b.pc.clone()
                .errors(|cmd| if cmd.contains(&"df") { "permission denied while trying to connect to the docker API".into() } else { String::new() });
        std::fs::remove_dir_all(pc.data_home()).unwrap();
        std::fs::create_dir_all(pc.path("/var/lib/containers/storage")).unwrap();
        let found = look(&pc, None);
        assert!(found.things.is_empty() && found.locked && found.notes.len() == 1, "{found:?}");
        let mut lines = vec![];
        for (engine, said) in [(Engine::Docker, docker()), (Engine::Podman, podman())] {
            for (name, cmd) in engine.questions() {
                lines.push(format!("@@ {} {name}", engine.word()));
                let answer = &said.iter().find(|(words, ..)| *words == cmd.join(" ")).unwrap().2;
                lines.extend(answer.lines().map(String::from));
            }
        }
        let found = look(&pc, Some(&lines));
        assert_eq!((found.things.len(), found.locked, found.notes.len()), (16, false, 0));
        assert!(found.things.iter().all(|t| t.root));
        let all = fixes(&found.things);
        assert!(all.iter().all(|f| f.root && f.job.is_none()));
        let ids: Vec<&str> = all.iter().map(|f| f.id.as_str()).collect();
        assert!(ids.contains(&"container docker volume stray") && ids.contains(&"container docker cache all"));
        assert!(ids.contains(&format!("container docker image sha256:{MINE}").as_str()));
        assert_eq!(all.iter().filter(|f| f.app == "Podman (system) volumes").count(), 2);
        // it said that there is nothing to see
        let found = look(&pc, Some(&["@@ docker".to_string()]));
        assert_eq!((found.things.len(), found.locked, found.notes.len()), (0, false, 1));
    }

    fn run(pc: &Pc, job: Option<&Job>) -> (Ended, Vec<String>) {
        let mut said: Vec<String> = vec![];
        (job.unwrap()(pc, &mut said), said)
    }

    #[test]
    fn deleting_a_volume() {
        let mut said = podman();
        said.extend(
            [
                ("podman ps --quiet", ""),
                ("podman info --format {{.Store.GraphRoot}}", "/home/alex/.local/share/containers/storage\n"),
                ("podman volume inspect --format {{.Name}} wiki_db", "wiki_db\n"),
                ("podman ps --all --quiet --filter volume=wiki_db", ""),
            ]
            .map(|(cmd, out)| (cmd.to_string(), 0, out.to_string())),
        );
        said.push(("podman volume rm wiki_db".into(), 0, "wiki_db\n".into()));
        let b = installed(bench(said.clone()), &["podman"]);
        for n in 0..8 {
            b.pc.put(&format!("/volumes/wiki_db/{n}"), "x");
        }
        said.push(("podman volume inspect --format {{.Mountpoint}} wiki_db".into(), 0, "/volumes/wiki_db\n".into()));
        let pc = b.pc.clone().answers(move |cmd| {
            let whole = cmd.join(" ");
            said.iter()
                .filter(|(words, ..)| whole.starts_with(words.as_str()))
                .max_by_key(|(words, ..)| words.len())
                .map(|(_, code, out)| (*code, out.clone()))
        });
        let fix = fixes(&look(&b.pc, None).things).into_iter().find(|f| f.title.ends_with("wiki_db")).unwrap();
        let (end, lines) = run(&pc, fix.preview.as_ref());
        assert_eq!((end.code, lines.len(), lines[0].as_str()), (ended::DONE, 2, "wiki_db  1.2 GB"));
        assert_eq!(lines[1], "  In it: 0, 1, 2, 3, 4, 5 … (8)");
        assert_eq!(run(&pc, fix.job.as_ref()), (ended::DONE.into(), vec!["wiki_db".into()]));
        assert_eq!(fix.outcome(&ended::DONE.into()).0, Mark::Ok);
    }

    /// Between the list and the yes, something can have started.
    #[test]
    fn used_meanwhile() {
        let mut said = podman();
        said.extend([
            ("podman ps --quiet".to_string(), 0, format!("{OLD}\n")),
            (format!("podman container inspect --format {{{{.State.Status}}}} {OLD}"), 0, "running\n".into()),
            ("podman volume ls --quiet".into(), 0, "another\n".into()),
        ]);
        let b = installed(bench(said), &["podman"]);
        let all = fixes(&look(&b.pc, None).things);
        let of = |name: &str| all.iter().find(|f| f.title.ends_with(name)).unwrap();
        for job in [&of("old-db").preview, &of("old-db").job] {
            assert_eq!(run(&b.pc, job.as_ref()), (ended::BLOCKED.into(), vec!["In use now, so it stays".to_string()]));
        }
        // that one is gone already
        assert_eq!(run(&b.pc, of("wiki_db").preview.as_ref()), (ended::DONE.into(), vec![]));
        assert_eq!(b.told.lock().unwrap().iter().filter(|cmd| cmd.contains(" rm")).count(), 0);
        // and nothing goes when it doesn't answer
        let b = installed(bench(podman()), &["podman"]);
        assert_eq!(run(&b.pc, of("wiki_db").job.as_ref()).0.code, ended::FAILED);
        assert_eq!(b.told.lock().unwrap().iter().filter(|cmd| cmd.contains(" rm")).count(), 0);
    }

    #[test]
    fn a_box_of_distrobox() {
        let mut said = podman();
        said.extend([
            ("podman ps --quiet".to_string(), 0, String::new()),
            (format!("podman container inspect --format {{{{.State.Status}}}} {BOX}"), 0, "exited\n".into()),
            ("podman info --format {{.Store.GraphRoot}}".into(), 0, "/data/containers\n".into()),
        ]);
        let b = installed(bench(said), &["podman", "distrobox"]);
        let fix = fixes(&look(&b.pc, None).things).into_iter().find(|f| f.app == "Distrobox containers").unwrap();
        // it said that it worked, but the box is still there
        assert_eq!(run(&b.pc, fix.job.as_ref()).0.code, ended::FAILED);
        assert_eq!(
            *b.told.lock().unwrap(),
            ["env DBX_NON_INTERACTIVE=1 DBX_CONTAINER_RM_CUSTOM_HOME=0 DBX_CONTAINER_MANAGER=podman distrobox rm ubuntu-box"]
        );
        // it also deletes what it has made in these folders
        b.told.lock().unwrap().clear();
        keep::save(&b.pc, &[keep::folder(&b.pc.home.join(".local/bin/my-tool"))]).unwrap();
        assert_eq!((run(&b.pc, fix.job.as_ref()).0.code, b.told.lock().unwrap().len()), (ended::KEPT, 0));
    }

    #[test]
    fn on_the_never_touch_list() {
        let mut said = docker();
        said.extend(
            [
                ("docker ps --quiet", ""),
                ("docker volume inspect --format {{.Name}} stray", "stray\n"),
                ("docker ps --all --quiet --filter volume=stray", ""),
                ("docker info --format {{.DockerRootDir}}", "/srv/docker\n"),
                ("docker volume inspect --format {{.Mountpoint}} stray", "/big/stray\n"),
                ("docker volume rm stray", "stray\n"),
            ]
            .map(|(cmd, out)| (cmd.to_string(), 0, out.to_string())),
        );
        let b = installed(bench(said.clone()), &["docker"]);
        let fix = fixes(&look(&b.pc, None).things).into_iter().find(|f| f.title.ends_with("stray")).unwrap();
        let both = |pc: &Pc| [&fix.preview, &fix.job].map(|job| run(pc, job.as_ref()).0.code);
        assert_eq!(both(&b.pc), [ended::DONE; 2]);
        // where Docker keeps everything, a folder above it, and the place of this volume
        for kept in ["/srv/docker", "/srv", "/big/stray/customers.sql"] {
            keep::save(&b.pc, &[keep::folder(Path::new(kept))]).unwrap();
            assert_eq!(both(&b.pc), [ended::KEPT; 2], "{kept}");
        }
        keep::save(&b.pc, &[]).unwrap();
        // it doesn't say where that is
        let said = said.into_iter().filter(|(cmd, ..)| !cmd.contains(" info ")).collect();
        assert_eq!(both(&installed(bench(said), &["docker"]).pc), [ended::FAILED; 2]);
    }

    /// What is on another machine must never look as if it was on this PC.
    #[test]
    fn docker_of_another_machine() {
        let b = installed(bench(docker()), &["docker"]);
        let fix = fixes(&look(&b.pc, None).things).remove(0);
        let context = swapped_or_new(docker(), "docker context inspect --format {{.Endpoints.docker.Host}}", "ssh://nas\n");
        let by_context = installed(bench(context), &["docker"]);
        for pc in [&b.pc.clone().with_env("DOCKER_HOST", "tcp://192.0.2.7:2375"), &by_context.pc] {
            let found = look(pc, None);
            assert!(found.things.is_empty() && found.notes.len() == 1 && found.notes[0].starts_with("Docker is set to be reached at "), "{found:?}");
            assert_eq!(run(pc, fix.job.as_ref()).0.code, ended::BLOCKED);
        }
        // a socket of this account
        let own = b.pc.clone().with_env("DOCKER_HOST", "unix:///run/user/1000/docker.sock");
        assert_eq!(look(&own, None).things.len(), 6);
        // the one of the system isn't woken up, also when it is named
        let off = swapped_or_new(docker(), &containers::SERVICE.join(" "), "LoadState=loaded\nActiveState=inactive\n");
        let off = installed(bench(off), &["docker"]);
        for pc in [&off.pc, &off.pc.clone().with_env("DOCKER_HOST", "unix:///var/run/docker.sock")] {
            let found = look(pc, None);
            assert!(found.things.is_empty() && found.notes[0].starts_with("Docker isn't running"), "{found:?}");
        }
        // it doesn't say where that is
        let silent = docker().into_iter().filter(|(cmd, ..)| !cmd.contains(" context ")).collect();
        let silent = installed(bench(silent), &["docker"]);
        let found = look(&silent.pc, None);
        assert!(found.things.is_empty() && found.notes.len() == 1 && found.notes[0].contains("isn't known whether"), "{found:?}");
        assert_eq!(run(&silent.pc, fix.job.as_ref()).0.code, ended::FAILED);
    }

    #[test]
    fn podman_of_another_machine() {
        const QUESTION: &str = "podman info --format {{.Host.ServiceIsRemote}}";
        let b = installed(bench(podman()), &["podman"]);
        let fix = fixes(&look(&b.pc, None).things).remove(0);
        let remote = installed(bench(swapped_or_new(podman(), QUESTION, "true\n")), &["podman"]);
        for pc in
            [&b.pc.clone().with_env("CONTAINER_HOST", "ssh://nas/run/podman.sock"), &b.pc.clone().with_env("CONTAINER_CONNECTION", "nas"), &remote.pc]
        {
            let found = look(pc, None);
            assert!(found.things.is_empty() && found.notes.len() == 1 && found.notes[0].starts_with("Podman is set to be reached at "), "{found:?}");
            assert_eq!(run(pc, fix.job.as_ref()).0.code, ended::BLOCKED);
        }
        let silent = installed(bench(swapped_or_new(podman(), QUESTION, "")), &["podman"]);
        assert!(look(&silent.pc, None).things.is_empty());
        assert_eq!(run(&silent.pc, fix.job.as_ref()).0.code, ended::FAILED);
        // Podman 3.0 doesn't know that question, and only its settings can lead elsewhere
        let mut said = podman();
        said.retain(|(words, ..)| words != QUESTION);
        said.push((QUESTION.into(), 125, String::new()));
        let old = installed(bench(said), &["podman"]);
        let error = "Error: template: info:1:7: executing \"info\" at <.Host.ServiceIsRemote>: can't evaluate field ServiceIsRemote in type *define.HostInfo\n";
        let pc = old.pc.clone().errors(move |cmd| if cmd.contains(&"{{.Host.ServiceIsRemote}}") { error.into() } else { String::new() });
        assert!(!look(&pc, None).things.is_empty());
        for text in ["[engine]\nremote = true\n", "[engine]\n  active_service=\"nas\"\n"] {
            pc.put("/etc/containers/containers.conf", text);
            assert!(look(&pc, None).things.is_empty(), "{text}");
        }
    }

    /// What may have been built here counts as if it can't be downloaded again.
    #[test]
    fn images_of_unknown_origin() {
        let same = docker().into_iter().map(|(cmd, code, out)| (cmd, code, out.replace("sha256:77", &format!("sha256:{NGINX}")))).collect();
        let found = look(&installed(bench(same), &["docker"]).pc, None).things;
        let image = |name: &str| found.iter().find(|t| t.kind == Kind::Image && t.name.contains(name)).unwrap();
        assert!(image("nginx").only && image("nginx").about().starts_with("Downloaded, or built on this PC"));
        assert!(image("mine").about().starts_with("Built or loaded on this PC"));
        let mark = r#""Labels":{"io.buildah.version":"1.41"},"RepoTags""#;
        let built = podman().into_iter().map(|(cmd, code, out)| (cmd, code, out.replace("\"RepoTags\"", mark))).collect();
        let found = look(&installed(bench(built), &["podman"]).pc, None).things;
        let of = |name: &str| found.iter().find(|t| t.kind == Kind::Image && t.name.contains(name)).map(|t| (t.only, t.doubt));
        assert_eq!((of("alpine"), of("localhost/"), of("without a name")), (Some((true, true)), Some((true, false)), Some((false, false))));
    }

    fn swapped_or_new(mut said: Said, cmd: &str, out: &str) -> Said {
        said.retain(|(words, ..)| words != cmd);
        said.push((cmd.into(), 0, out.into()));
        said
    }
}
