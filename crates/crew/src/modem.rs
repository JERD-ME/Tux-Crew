// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Mobile modems: the ones that are built into a laptop, and USB sticks. ModemManager looks after them, and mmcli is its tool. The connection to the
//! internet is NetworkManager's part.

use std::collections::HashMap;
use std::time::Duration;

use crew_base::secret::Secret;
use serde_json::Value;

use crate::links::told;
use crate::network::{self, Connection, commands, connections, known, unread};
use crate::pc::{Each, Pc, Stopper};
use crate::step::{Job, ended, job};
use crate::text::printable;
use crate::{odd, tr, word, words};

/// Messages that are read, the newest ones.
const MOST: usize = 200;
/// How long the tool waits, in seconds. The system can ask for the password first.
const PATIENCE: &str = "--timeout=120";
/// A page of the app, for what makes no sense.
const PAGES: &[&str] = &["MOBILE MODEM"];

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Modem {
    /// How ModemManager calls it.
    pub path: String,
    /// "Example LTE Stick"
    pub name: String,
    /// What NetworkManager calls it, such as "cdc-wdm0".
    pub port: String,
    /// One word of ModemManager, such as "registered".
    pub state: String,
    /// Why it doesn't work, if the state is "failed".
    pub why: String,
    /// "4G"
    pub kind: String,
    /// In percent.
    pub signal: Option<u32>,
    pub operator: String,
    pub roaming: bool,
    pub own_numbers: String,
    pub imei: String,
    pub sim: String,
    /// What is missing to use it: "sim-pin", "sim-puk", ... "": nothing.
    pub lock: String,
    /// How often a PIN, or the PUK if that is what it takes, can still be wrong.
    pub tries: Option<u32>,
    /// The SIM wants its PIN at each start.
    pub asks_pin: bool,
    /// What it can be told to use, such as "allowed: 3g, 4g; preferred: 4g", and what it uses now.
    pub modes: Vec<String>,
    pub mode: String,
    /// The newest one first.
    pub messages: Vec<Message>,
    /// The id of the connection that uses it, or "". None: NetworkManager doesn't have this modem.
    pub uses: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Message {
    pub path: String,
    pub number: String,
    pub text: String,
    /// "2026-12-01 10:11", or nothing.
    pub time: String,
    /// It came from somebody else.
    pub received: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Modems {
    NoTool,
    /// The service isn't running.
    Silent,
    There(Vec<Modem>),
}

fn mmcli(pc: &Pc, words: &[&str]) -> Option<Value> {
    let cmd: Vec<&str> = std::iter::once("mmcli").chain(words.iter().copied()).chain(["-J"]).collect();
    odd::ask(pc, PAGES, 30.0, &cmd, |out| serde_json::from_str(out).ok())
}

/// Without anything that would do something in a terminal.
fn plain(text: &str) -> String {
    printable(text, 2000)
}

/// A text of the answer. "--" stands for nothing.
fn say<'a>(value: &'a Value, path: &str) -> &'a str {
    value.pointer(path).and_then(Value::as_str).filter(|text| *text != "--").unwrap_or_default()
}

fn list(value: &Value, path: &str) -> Vec<String> {
    let all = value.pointer(path).and_then(Value::as_array).into_iter().flatten();
    all.filter_map(Value::as_str).filter(|text| *text != "--").map(plain).collect()
}

pub fn read(pc: &Pc) -> Modems {
    if !pc.have("mmcli") {
        return Modems::NoTool;
    }
    let Some(all) = mmcli(pc, &["-L"]) else { return Modems::Silent };
    let devices = if pc.have("nmcli") { network::devices(pc).unwrap_or_default() } else { vec![] };
    let mut found: Vec<Modem> = list(&all, "/modem-list").iter().filter_map(|path| modem(pc, path)).collect();
    for m in &mut found {
        m.uses = devices.iter().find(|d| d.kind == "gsm" && d.name == m.port).map(|d| d.uuid.clone());
    }
    Modems::There(found)
}

fn modem(pc: &Pc, path: &str) -> Option<Modem> {
    let said = mmcli(pc, &["-m", path])?;
    let said = said.get("modem")?;
    let text = |path: &str| plain(say(said, path));
    let name: Vec<String> = [text("/generic/manufacturer"), text("/generic/model")].into_iter().filter(|word| !word.is_empty()).collect();
    let state = text("/generic/state");
    // a PIN2 that is missing doesn't matter
    let lock = if state == "locked" { text("/generic/unlock-required") } else { String::new() };
    let left = |name: &str| {
        let line = list(said, "/generic/unlock-retries").into_iter().find(|line| line.split(' ').next() == Some(name))?;
        line.split_once('(')?.1.trim_end_matches(')').parse().ok()
    };
    let registered = text("/3gpp/registration-state");
    Some(Modem {
        path: path.into(),
        name: if name.is_empty() { text("/generic/primary-port") } else { name.join(" ") },
        port: text("/generic/primary-port"),
        why: text("/generic/state-failed-reason"),
        kind: generation(&list(said, "/generic/access-technologies")),
        signal: on_air(&state).then_some(say(said, "/generic/signal-quality/value")).and_then(|value| value.parse().ok()),
        operator: text("/3gpp/operator-name"),
        roaming: registered.starts_with("roaming"),
        own_numbers: list(said, "/generic/own-numbers").join(", "),
        imei: text("/3gpp/imei"),
        sim: text("/generic/sim"),
        tries: left(if lock.is_empty() { "sim-pin" } else { &lock }),
        asks_pin: list(said, "/3gpp/enabled-locks").iter().any(|lock| lock == "sim"),
        modes: list(said, "/generic/supported-modes"),
        mode: text("/generic/current-modes"),
        messages: if on_air(&state) || state == "enabled" { messages(pc, path) } else { vec![] },
        uses: None,
        lock,
        state,
    })
}

/// Is it in a network?
fn on_air(state: &str) -> bool {
    matches!(state, "registered" | "connecting" | "connected" | "disconnecting")
}

fn messages(pc: &Pc, modem: &str) -> Vec<Message> {
    let Some(said) = mmcli(pc, &["-m", modem, "--messaging-list-sms"]) else { return vec![] };
    // the later it came, the higher is its number
    let number = |path: &String| path.rsplit('/').next().and_then(|n| n.parse::<u32>().ok()).unwrap_or_default();
    let mut paths = list(&said, "/modem.messaging.sms");
    paths.sort_by_key(|path| std::cmp::Reverse(number(path)));
    paths.truncate(MOST);
    let mut all: Vec<Message> = paths.iter().filter_map(|path| message(pc, path)).collect();
    all.sort_by(|a, b| b.time.cmp(&a.time));
    all
}

fn message(pc: &Pc, path: &str) -> Option<Message> {
    let said = mmcli(pc, &["-s", path])?;
    let said = said.get("sms")?;
    // "2026-12-01T10:11:12+01"
    let time = say(said, "/properties/timestamp").get(..16).unwrap_or_default().replace('T', " ");
    let text = say(said, "/content/text").lines().map(plain).collect::<Vec<_>>().join("\n");
    let received = matches!(say(said, "/properties/pdu-type"), "deliver" | "cdma-deliver");
    Some(Message { path: path.into(), number: plain(say(said, "/content/number")), text, time: plain(&time), received })
}

/// "4G" for "lte": the best one of them.
fn generation(all: &[String]) -> String {
    let of = |word: &String| match word.as_str() {
        "5gnr" => 5,
        "lte" | "lte-cat-m" | "lte-nb-iot" => 4,
        "umts" | "hsdpa" | "hsupa" | "hspa" | "hspa-plus" | "evdo0" | "evdoa" | "evdob" => 3,
        "gsm" | "gsm-compact" | "gprs" | "edge" | "1xrtt" => 2,
        _ => 0,
    };
    all.iter().map(of).max().filter(|n| *n > 0).map_or(String::new(), |n| format!("{n}G"))
}

const STATES: [(&str, &str); 13] = [
    ("unknown", word!("Not known")),
    ("initializing", word!("Getting ready")),
    ("locked", word!("Locked")),
    ("disabled", word!("Off")),
    ("disabling", word!("Turning off")),
    ("enabling", word!("Turning on")),
    ("enabled", word!("On, without a network")),
    ("searching", word!("Looking for a network")),
    ("registered", word!("In a network")),
    ("disconnecting", word!("Disconnecting")),
    ("connecting", word!("Connecting")),
    ("connected", word!("Connected with the internet")),
    ("failed", word!("Doesn't work")),
];

impl Modem {
    /// How it is, in words.
    pub fn how(&self) -> String {
        let state = STATES.iter().find(|(word, _)| *word == self.state).map_or_else(|| self.state.clone(), |(_, name)| words::tr(name, &[]));
        let more = match () {
            () if self.why == "sim-missing" => tr!("no SIM in it"),
            () if self.lock == "sim-pin" => tr!("the SIM wants its PIN"),
            () if self.lock == "sim-puk" => tr!("the SIM wants its PUK"),
            () if !self.lock.is_empty() => self.lock.clone(),
            () => self.why.clone(),
        };
        let signal = self.signal.map(|n| format!("{n} %")).unwrap_or_default();
        [state, more, self.kind.clone(), signal].into_iter().filter(|word| !word.is_empty()).collect::<Vec<_>>().join(", ")
    }

    pub fn works(&self) -> bool {
        self.lock.is_empty() && !matches!(self.state.as_str(), "failed" | "unknown" | "initializing" | "locked")
    }

    /// The connection to the internet that it uses, or could use.
    pub fn internet<'a>(&self, all: &'a [Connection]) -> Option<&'a Connection> {
        // one that is on for another modem isn't free for this one
        let fits = |c: &&Connection| self.has(c) && (!c.on || self.uses.is_none());
        all.iter().find(|c| self.is_on(c)).or_else(|| all.iter().find(fits))
    }

    fn has(&self, c: &Connection) -> bool {
        c.kind == "gsm" && (c.device().is_empty() || c.device() == self.port)
    }

    /// Is it connected with this one?
    pub fn is_on(&self, c: &Connection) -> bool {
        self.uses.as_ref().map_or(self.has(c) && c.on, |uses| *uses == c.uuid)
    }

    /// The words for nmcli that connect it, and not another modem.
    pub fn up<'a>(&'a self, uuid: &'a str) -> Vec<&'a str> {
        let mut words = vec!["--wait", "90", "connection", "up", "uuid", uuid];
        if self.uses.is_some() {
            words.extend(["ifname", &self.port]);
        }
        words
    }
}

/// "3G, 4G, 4G preferred" for "allowed: 3g, 4g; preferred: 4g".
pub fn mode_name(mode: &str) -> String {
    let (allowed, first) = parts(mode);
    let all = allowed.iter().map(|one| one.to_uppercase()).collect::<Vec<_>>().join(", ");
    if first.is_empty() { all } else { tr!("{all}, {one} preferred", all, one = first.to_uppercase()) }
}

fn parts(mode: &str) -> (Vec<&str>, &str) {
    let mut allowed = vec![];
    let mut first = "";
    for part in mode.split(';') {
        match part.split_once(':') {
            Some((name, all)) if name.trim() == "allowed" => allowed = all.split(',').map(str::trim).filter(|one| !one.is_empty()).collect(),
            Some((name, one)) if name.trim() == "preferred" && one.trim() != "none" => first = one.trim(),
            _ => {}
        }
    }
    (allowed, first)
}

// ---------- the internet ----------------------------------------------------------

/// How to get into the internet with it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Internet {
    /// The access point of the provider. "": NetworkManager looks it up.
    pub apn: String,
    pub user: String,
    pub password: Secret,
    /// "" if the SIM doesn't want it.
    pub pin: Secret,
    /// Also in networks of other providers.
    pub roaming: bool,
    pub at_start: bool,
}

/// Letters that a line for nmcli can have.
fn one_line(text: &str) -> bool {
    text.len() <= 200 && !text.contains(char::is_control)
}

pub fn is_pin(pin: &Secret) -> bool {
    (4..=8).contains(&pin.bare().len()) && pin.bare().bytes().all(|b| b.is_ascii_digit())
}

pub fn is_puk(puk: &Secret) -> bool {
    puk.bare().len() == 8 && puk.bare().bytes().all(|b| b.is_ascii_digit())
}

pub fn pin_wanted() -> String {
    tr!("A PIN has 4 to 8 digits.")
}

/// Saves how to get into the internet, and connects. was: the connection that is there already. It stays as it is until the new one works.
pub fn connect(modem: Modem, was: Option<Connection>, new: Internet, stopper: Stopper) -> Result<Job, String> {
    if ![&new.apn, &new.user, new.password.bare()].into_iter().all(one_line) || new.apn.contains(' ') {
        return Err(tr!("The access point is one word, such as {example}.", example = "internet.example"));
    }
    if new.apn.is_empty() && !(new.user.is_empty() && new.password.is_empty()) {
        return Err(tr!("With a name or a password, the access point (APN) is needed, too."));
    }
    if !new.pin.is_empty() && !is_pin(&new.pin) {
        return Err(pin_wanted());
    }
    if was.as_ref().is_some_and(|c| c.settings.is_empty()) {
        return Err(unread());
    }
    let yes = |on: bool| if on { "yes" } else { "no" };
    let mut set = vec![
        ("connection.autoconnect", "no"), // not before it is known to work
        ("gsm.apn", new.apn.as_str()),
        ("gsm.auto-config", yes(new.apn.is_empty())),
        ("gsm.username", new.user.as_str()),
        ("gsm.home-only", yes(!new.roaming)),
    ];
    // without a new one, the password that is saved stays
    if !new.password.is_empty() || was.as_ref().is_none_or(|c| c.get("gsm.username") != new.user) {
        // 4: it isn't asked for
        set.push(("gsm.password-flags", if !new.user.is_empty() && new.password.is_empty() { "4" } else { "0" }));
        set.push(("gsm.password", ""));
    }
    let set: Vec<[String; 2]> = set.into_iter().map(|(key, value)| [key.to_string(), value.to_string()]).collect();
    Ok(job(move |pc, emit| {
        let calm = Stopper::default(); // what tidies up isn't stopped halfway
        let Some(before) = known(pc) else {
            emit.line(&tr!("NetworkManager doesn't answer right now, so nothing was changed."));
            return ended::FAILED;
        };
        if !new.pin.is_empty() {
            // once, and not by NetworkManager: that one would try a wrong PIN again
            if let Err(why) = call(pc, &modem.sim, "Sim", "SendPin", &(new.pin.bare(),)) {
                emit.line(&why);
                return ended::FAILED;
            }
            emit.line(&tr!("The SIM is unlocked."));
            until_ready(pc, &modem, &stopper);
        }
        // Ubuntu's NetworkManager can't forget a name or a password in a connection, and ends over one without an access point then
        let forgets = new.apn.is_empty() || was.as_ref().is_some_and(|c| new.user.is_empty() && !c.get("gsm.username").is_empty());
        let copy = was.as_ref().filter(|_| !(forgets && pc.path("/etc/netplan").is_dir()));
        let name = was.as_ref().map_or_else(|| tr!("Mobile internet"), |c| c.name.clone());
        let added = match copy {
            Some(c) => commands(pc, emit, &calm, &["connection", "clone", "uuid", &c.uuid, &c.name]),
            None => told(pc, emit, &calm, &["connection", "add", "type", "gsm", "con-name", &name, "ifname", "*"], &set),
        };
        let uuid = connections(pc).into_iter().flatten().find(|c| c.kind == "gsm" && !before.contains(&c.uuid)).map(|c| c.uuid);
        if let (0, Some(uuid)) = (added, &uuid)
            && (copy.is_none() || told(pc, emit, &calm, &["connection", "modify", "uuid", uuid], &set) == 0)
        {
            // what is secret goes in over a pipe, because everybody can see the words of a command
            let secret = (!new.password.is_empty()).then(|| format!("gsm.password:{}\n", new.password.bare()));
            let mut cmd = vec!["nmcli"];
            cmd.extend(modem.up(uuid));
            cmd.extend(if secret.is_some() { &["passwd-file", "/dev/stdin"][..] } else { &[] });
            if pc.stream_with(&cmd, emit, secret.as_deref(), &stopper) == 0 {
                let mut done = true;
                if new.at_start {
                    done &= commands(pc, emit, &calm, &["connection", "modify", "uuid", uuid, "connection.autoconnect", "yes"]) == 0;
                }
                if let Some(old) = &was {
                    done &= commands(pc, emit, &calm, &["connection", "delete", "uuid", &old.uuid]) == 0;
                }
                if !done {
                    emit.line(&tr!("It is connected, but the old connection is still in the list, too, or the new one doesn't connect by itself."));
                }
                return if done { ended::DONE } else { ended::PARTLY };
            }
        }
        let stays = match &uuid {
            Some(uuid) => commands(pc, emit, &calm, &["connection", "delete", "uuid", uuid]) != 0,
            None => added == 0,
        };
        if stays {
            emit.line(&tr!("The new connection couldn't be taken away again. Look at the list on the page “Connections”."));
        }
        if let Some(old) = was.as_ref().filter(|old| modem.is_on(old)) {
            let works = commands(pc, emit, &calm, &modem.up(&old.uuid)) == 0;
            emit.line(&if works {
                tr!("The connection from before is there again.")
            } else {
                tr!("The connection from before didn't connect again, either.")
            });
        }
        if stopper.stopped() {
            return ended::STOPPED;
        }
        emit.line(&tr!("It didn't connect. Look at the access point (APN) that your provider names, and whether there is a signal."));
        ended::FAILED
    }))
}

/// With its PIN, a modem starts to look for a network, and NetworkManager only takes it after that.
fn until_ready(pc: &Pc, modem: &Modem, stopper: &Stopper) {
    let is_ready = || {
        let here = network::devices(pc).unwrap_or_default().into_iter().find(|d| d.name == modem.port);
        self::modem(pc, &modem.path).is_some_and(|m| m.works()) && here.is_none_or(|d| !matches!(d.state.as_str(), "unavailable" | "unmanaged"))
    };
    for _ in 0..30 {
        if pc.made_up() || stopper.stopped() || is_ready() {
            return;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

// ---------- the SIM ---------------------------------------------------------------

/// What is done with the PIN of a SIM.
#[derive(Debug, Clone, PartialEq)]
pub enum Pin {
    Unlock(Secret),
    /// With the PUK, and a new PIN.
    Puk(Secret, Secret),
    /// Whether it is asked for at each start.
    Ask(Secret, bool),
    Change(Secret, Secret),
}

/// ModemManager is asked without its tool: that one takes the PIN as a word of its command, which everybody on this PC can see.
pub fn pin(modem: Modem, what: Pin) -> Job {
    job(move |pc, emit| {
        let sim = &modem.sim;
        let said = match &what {
            Pin::Unlock(pin) => call(pc, sim, "Sim", "SendPin", &(pin.bare(),)),
            Pin::Puk(puk, pin) => call(pc, sim, "Sim", "SendPuk", &(puk.bare(), pin.bare())),
            Pin::Ask(pin, on) => call(pc, sim, "Sim", "EnablePin", &(pin.bare(), on)),
            Pin::Change(old, new) => call(pc, sim, "Sim", "ChangePin", &(old.bare(), new.bare())),
        };
        match said {
            Ok(_) => {
                let mut code = ended::DONE;
                emit.line(&match what {
                    Pin::Unlock(_) => tr!("The SIM is unlocked."),
                    Pin::Puk(..) => tr!("The SIM is unlocked, and has the new PIN."),
                    Pin::Ask(_, true) => tr!("The SIM wants its PIN at each start now."),
                    Pin::Ask(_, false) => tr!("The SIM doesn't want its PIN any more."),
                    Pin::Change(..) => tr!("The SIM has the new PIN."),
                });
                // an old one that is saved there would be tried at each start, until the SIM locks itself
                let saved = if matches!(what, Pin::Puk(..) | Pin::Change(..)) { network::saved(pc) } else { vec![] };
                for c in saved.iter().filter(|c| modem.has(c)) {
                    if commands(pc, emit, &Stopper::default(), &["connection", "modify", "uuid", &c.uuid, "gsm.pin", ""]) != 0 {
                        emit.line(&tr!(
                            "If an old PIN is saved in the connection {name}, take it out by hand. Otherwise the SIM can lock itself.",
                            name = c.name
                        ));
                        code = ended::PARTLY;
                    }
                }
                code
            }
            Err(why) => {
                emit.line(&why);
                ended::FAILED
            }
        }
    })
}

/// part: such as "Sim". Says the path of what was made by it, if there is one.
fn call<B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType>(
    pc: &Pc,
    path: &str,
    part: &str,
    method: &str,
    body: &B,
) -> Result<String, String> {
    const SERVICE: &str = "org.freedesktop.ModemManager1";
    let wrong = |name: &str, said: &str| match () {
        () if name.ends_with(".IncorrectPassword") => {
            tr!("That was wrong. The SIM locks itself after a few wrong tries, so look it up before the next one.")
        }
        () if name.ends_with(".SimPuk") => tr!("The SIM has locked itself, and wants its PUK now. Your provider has it."),
        () if name.ends_with(".Unauthorized") || name.ends_with(".AccessDenied") => tr!("The system didn't allow it."),
        () => plain(said),
    };
    if pc.made_up() {
        let (code, said) = pc.run_for(5.0, [SERVICE, path, method]);
        return if code == 0 { Ok(said.trim().into()) } else { Err(wrong(said.trim(), &said)) };
    }
    let ask = || {
        let bus = zbus::blocking::connection::Builder::system()?.method_timeout(Duration::from_secs(120)).build()?;
        bus.call_method(Some(SERVICE), path, Some(format!("{SERVICE}.{part}").as_str()), method, body)
    };
    match ask() {
        Ok(said) => Ok(said.body().deserialize::<zbus::zvariant::OwnedObjectPath>().map(|path| path.to_string()).unwrap_or_default()),
        Err(zbus::Error::MethodError(name, said, _)) => Err(wrong(&name, said.as_deref().unwrap_or(&name))),
        Err(e) => Err(plain(&e.to_string())),
    }
}

// ---------- networks and messages -------------------------------------------------

/// mode: one of those that it knows.
pub fn set_mode(modem: String, mode: String) -> Job {
    job(move |pc, emit| {
        let (allowed, first) = parts(&mode);
        let allowed = format!("--set-allowed-modes={}", allowed.join("|"));
        let first = format!("--set-preferred-mode={}", if first.is_empty() { "none" } else { first });
        pc.stream(&["mmcli", PATIENCE, "-m", &modem, &allowed, &first], emit)
    })
}

pub fn is_number(text: &str) -> bool {
    let digits = text.strip_prefix('+').unwrap_or(text);
    (2..=20).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
}

/// The text isn't a word of a command, because everybody on this PC can see those.
pub fn send(modem: String, number: String, message: String, stopper: Stopper) -> Job {
    job(move |pc, emit| {
        let what: HashMap<&str, zbus::zvariant::Value> = [("number", number.as_str().into()), ("text", message.as_str().into())].into();
        let path = match call(pc, &modem, "Modem.Messaging", "Create", &(what,)) {
            Ok(path) => path,
            Err(why) => {
                emit.line(&why);
                return ended::FAILED;
            }
        };
        let mut late = false;
        let code = {
            let mut each = Each(|line: &str| {
                late |= line.contains("Timeout") || line.contains("timed out");
                emit.line(line);
            });
            pc.stream_with(&["mmcli", PATIENCE, "-s", &path, "--send"], &mut each, None, &stopper)
        };
        if code == 0 {
            return ended::DONE;
        }
        if late || stopper.stopped() {
            emit.line(&tr!("It isn't known whether the message was sent. Ask before you send it again."));
            return if late { ended::FAILED } else { ended::STOPPED };
        }
        pc.stream(&["mmcli", PATIENCE, "-m", &modem, &format!("--messaging-delete-sms={path}")], emit);
        emit.line(&tr!("The message wasn't sent."));
        ended::FAILED
    })
}

/// The numbers of the messages begin again when the modem was plugged in anew, so it is looked at once more.
pub fn delete(modem: String, message: Message) -> Job {
    job(move |pc, emit| {
        if self::message(pc, &message.path).is_none_or(|now| now != message) {
            emit.line(&tr!("This message isn't at its place any more. Read the list again."));
            return ended::FAILED;
        }
        pc.stream(&["mmcli", PATIENCE, "-m", &modem, &format!("--messaging-delete-sms={}", message.path)], emit)
    })
}

/// A made-up modem for tests: what mmcli says.
#[cfg(any(test, feature = "testing"))]
pub mod made_up {
    /// state: such as "registered". lock: "sim-pin2" when nothing is locked.
    pub fn modem(state: &str, lock: &str) -> String {
        r#"{"modem":{"3gpp":{"enabled-locks":["sim"],"imei":"490154203237518","operator-code":"00101","operator-name":"Test: Net","registration-state":"roaming"},"cdma":{"esn":"--"},"dbus-path":"/org/freedesktop/ModemManager1/Modem/0","generic":{"access-technologies":["umts","lte"],"bearers":[],"current-modes":"allowed: 2g, 3g, 4g; preferred: 4g","equipment-identifier":"490154203237518","manufacturer":"Example","model":"LTE Stick","own-numbers":["+15550100"],"primary-port":"cdc-wdm0","signal-quality":{"recent":"yes","value":"55"},"sim":"/org/freedesktop/ModemManager1/SIM/0","sim-slots":[],"state":"STATE","state-failed-reason":"--","supported-modes":["allowed: 2g; preferred: none","allowed: 4g; preferred: none","allowed: 2g, 3g, 4g; preferred: 4g"],"unlock-required":"LOCK","unlock-retries":["sim-pin (3)","sim-puk (10)","sim-pin2 (2)"]}}}"#
            .replace("STATE", state)
            .replace("LOCK", lock)
    }

    /// kind: "deliver" for one that came, "submit" for one's own.
    pub fn message(number: &str, text: &str, time: &str, kind: &str) -> String {
        r#"{"sms":{"content":{"data":"--","number":"NUMBER","text":"TEXT"},"dbus-path":"x","properties":{"pdu-type":"KIND","smsc":"+15550199","state":"received","storage":"me","timestamp":"TIME"}}}"#
            .replace("NUMBER", number)
            .replace("TEXT", text)
            .replace("TIME", time)
            .replace("KIND", kind)
    }

    pub const LIST: &str = r#"{"modem-list":["/org/freedesktop/ModemManager1/Modem/0"]}"#;
    pub const MESSAGES: &str = r#"{"modem.messaging.sms":["/org/freedesktop/ModemManager1/SMS/1","/org/freedesktop/ModemManager1/SMS/2"]}"#;
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::cleanup::made_up::Home;

    type Did = Arc<Mutex<Vec<String>>>;

    fn a_pc(home: &Home, state: &'static str, lock: &'static str, more: impl Fn(&str) -> Option<(i32, String)> + Send + Sync + 'static) -> (Pc, Did) {
        let did = Did::default();
        let log = did.clone();
        let pc = home.pc.clone().answers(move |cmd| {
            let out = match cmd {
                ["mmcli"] | ["nmcli"] => String::new(),
                ["mmcli", "-L", "-J"] => made_up::LIST.into(),
                ["mmcli", "-m", _, "-J"] => made_up::modem(state, lock),
                ["mmcli", "-m", _, "--messaging-list-sms", "-J"] => made_up::MESSAGES.into(),
                ["mmcli", "-s", path, "-J"] if path.ends_with("/1") => {
                    made_up::message("+15550111", r#"Hello: you\nsecond line \"x\""#, "2026-12-01T10:11:12+01", "deliver")
                }
                ["mmcli", "-s", _, "-J"] => made_up::message("+15550122", "mine", "--", "submit"),
                ["mmcli" | "nmcli" | "org.freedesktop.ModemManager1", ..] => {
                    let whole = cmd.join(" ");
                    let said = more(&whole);
                    if !whole.starts_with("nmcli -t") {
                        log.lock().unwrap().push(whole);
                    }
                    return Some(said.unwrap_or_default());
                }
                _ => return None,
            };
            Some((0, out))
        });
        (pc, did)
    }

    fn the_one(pc: &Pc) -> Modem {
        let Modems::There(mut all) = read(pc) else { panic!() };
        all.remove(0)
    }

    fn done(pc: &Pc, did: &Did, job: Job) -> (i32, Vec<String>, Vec<String>) {
        did.lock().unwrap().clear();
        let mut out = vec![];
        let code = job(pc, &mut out).code;
        (code, std::mem::take(&mut *did.lock().unwrap()), out)
    }

    #[test]
    fn what_there_is() {
        let home = Home::new();
        assert_eq!(read(&home.pc.clone().programs(&[])), Modems::NoTool);
        assert_eq!(read(&home.pc.clone().programs(&[("mmcli", 1, "")])), Modems::Silent);
        let (pc, _) = a_pc(&home, "registered", "sim-pin2", |_| None);
        let m = the_one(&pc);
        assert_eq!((&*m.name, &*m.port, &*m.operator, m.roaming), ("Example LTE Stick", "cdc-wdm0", "Test: Net", true));
        assert_eq!((m.how(), m.works(), &*m.lock, m.tries, m.asks_pin), ("In a network, 4G, 55 %".into(), true, "", Some(3), true));
        let [one, two] = &m.messages[..] else { panic!("{:?}", m.messages) };
        assert_eq!((&*one.number, &*one.text, &*one.time, one.received), ("+15550111", "Hello: you\nsecond line \"x\"", "2026-12-01 10:11", true));
        assert_eq!((&*two.text, &*two.time, two.received), ("mine", "", false));
        let (pc, _) = a_pc(&home, "locked", "sim-puk", |_| None);
        let m = the_one(&pc);
        assert_eq!((m.how(), m.works(), m.tries, m.messages.len()), ("Locked, the SIM wants its PUK, 4G".into(), false, Some(10), 0));
    }

    #[test]
    fn names_of_networks() {
        assert_eq!(mode_name("allowed: 2g, 3g, 4g; preferred: 4g"), "2G, 3G, 4G, 4G preferred");
        assert_eq!(mode_name("allowed: 5g; preferred: none"), "5G");
        let home = Home::new();
        let (pc, did) = a_pc(&home, "registered", "", |_| None);
        let (_, did_it, _) = done(&pc, &did, set_mode("M".into(), "allowed: 3g, 4g; preferred: 4g".into()));
        assert_eq!(did_it, ["mmcli --timeout=120 -m M --set-allowed-modes=3g|4g --set-preferred-mode=4g"]);
        let (_, did_it, _) = done(&pc, &did, set_mode("M".into(), "allowed: 4g; preferred: none".into()));
        assert_eq!(did_it, ["mmcli --timeout=120 -m M --set-allowed-modes=4g --set-preferred-mode=none"]);
    }

    #[test]
    fn the_internet() {
        let home = Home::new();
        let there = Arc::new(Mutex::new((false, 4)));
        let now = there.clone();
        let (pc, did) = a_pc(&home, "registered", "", move |cmd| {
            let mut now = now.lock().unwrap();
            Some(match cmd {
                _ if cmd.contains("connection add") || cmd.contains("connection clone") => {
                    now.0 = true;
                    (0, String::new())
                }
                _ if cmd.contains("connection up") => (now.1, String::new()),
                _ if cmd.starts_with("nmcli -t") && cmd.ends_with("connection show") => {
                    (0, if now.0 { "u1:gsm:no:Mobile internet\n" } else { "" }.into())
                }
                _ => (0, String::new()),
            })
        });
        let modem = Modem { sim: "SIM".into(), port: "cdc-wdm0".into(), uses: Some("u1".into()), ..Modem::default() };
        let new = Internet {
            apn: "web.example".into(),
            user: "alex".into(),
            password: Secret::new("secret words"),
            pin: Secret::new("4711"),
            ..Internet::default()
        };
        let (code, did_it, _) = done(&pc, &did, connect(modem.clone(), None, new.clone(), Stopper::default()).unwrap());
        assert_eq!(code, ended::FAILED);
        assert_eq!(
            did_it,
            [
                "org.freedesktop.ModemManager1 SIM SendPin",
                "nmcli connection add type gsm con-name Mobile internet ifname * connection.autoconnect no gsm.apn web.example gsm.auto-config no gsm.username alex gsm.home-only yes gsm.password-flags 0 gsm.password ",
                "nmcli --wait 90 connection up uuid u1 ifname cdc-wdm0 passwd-file /dev/stdin",
                "nmcli connection delete uuid u1",
            ]
        );
        *there.lock().unwrap() = (false, 0);
        let open = Internet { roaming: true, at_start: true, ..Internet::default() };
        let (code, did_it, _) = done(&pc, &did, connect(modem.clone(), None, open, Stopper::default()).unwrap());
        assert_eq!((code, did_it.len()), (ended::DONE, 3));
        assert!(
            did_it[0].ends_with(
                "connection.autoconnect no gsm.apn  gsm.auto-config yes gsm.username  gsm.home-only no gsm.password-flags 0 gsm.password "
            ),
            "{did_it:#?}"
        );
        assert_eq!(
            did_it[1..],
            ["nmcli --wait 90 connection up uuid u1 ifname cdc-wdm0", "nmcli connection modify uuid u1 connection.autoconnect yes"]
        );
        // the one that was there stays until the new one works, and connects again
        *there.lock().unwrap() = (false, 4);
        let settings = [("gsm.apn", "old.example"), ("gsm.username", "alex")];
        let was = Connection {
            uuid: "old".into(),
            name: "Mine".into(),
            kind: "gsm".into(),
            on: true,
            settings: settings.map(|(a, b)| (a.into(), b.into())).into(),
        };
        let on = Modem { uses: Some("old".into()), ..modem.clone() };
        let same = Internet { password: Secret::default(), pin: Secret::default(), ..new.clone() };
        let (code, did_it, out) = done(&pc, &did, connect(on.clone(), Some(was.clone()), same.clone(), Stopper::default()).unwrap());
        assert_eq!(code, ended::FAILED);
        assert_eq!(
            did_it,
            [
                "nmcli connection clone uuid old Mine",
                "nmcli connection modify uuid u1 connection.autoconnect no gsm.apn web.example gsm.auto-config no gsm.username alex gsm.home-only yes",
                "nmcli --wait 90 connection up uuid u1 ifname cdc-wdm0",
                "nmcli connection delete uuid u1",
                "nmcli --wait 90 connection up uuid old ifname cdc-wdm0",
            ],
            "nothing is said about the password, so the saved one stays"
        );
        assert_eq!(out[0], "The connection from before didn't connect again, either.");
        *there.lock().unwrap() = (false, 0);
        let (code, did_it, _) =
            done(&pc, &did, connect(on, Some(was.clone()), Internet { pin: Secret::default(), ..new.clone() }, Stopper::default()).unwrap());
        assert_eq!(code, ended::DONE);
        assert!(did_it[1].ends_with(" gsm.password-flags 0 gsm.password ") && did_it[2].ends_with(" passwd-file /dev/stdin"), "{did_it:#?}");
        assert_eq!(did_it[3..], ["nmcli connection delete uuid old"]);
        // with netplan, one that loses its name is written anew
        std::fs::create_dir_all(pc.path("/etc/netplan")).unwrap();
        *there.lock().unwrap() = (false, 0);
        let open = || connect(modem.clone(), Some(was.clone()), Internet::default(), Stopper::default()).unwrap();
        let (code, did_it, _) = done(&pc, &did, open());
        assert_eq!(code, ended::DONE);
        assert!(did_it[0].starts_with("nmcli connection add type gsm con-name Mine ifname * "), "{did_it:#?}");
        assert_eq!(did_it[1..], ["nmcli --wait 90 connection up uuid u1 ifname cdc-wdm0", "nmcli connection delete uuid old"]);
        // a wrong PIN is tried once, and nothing else happens
        let (pc, did) = a_pc(&home, "locked", "sim-pin", |cmd| cmd.ends_with(" SendPin").then(|| (1, "x.IncorrectPassword".into())));
        let (code, did_it, _) = done(&pc, &did, connect(modem.clone(), Some(was.clone()), new.clone(), Stopper::default()).unwrap());
        assert_eq!((code, did_it), (ended::FAILED, vec!["org.freedesktop.ModemManager1 SIM SendPin".to_string()]));
        let wrong = |was: Option<Connection>, new: Internet| connect(modem.clone(), was, new, Stopper::default()).is_err();
        assert!(wrong(Some(Connection { settings: Default::default(), ..was }), new.clone()));
        assert!(wrong(None, Internet { apn: "two words".into(), ..new.clone() }));
        assert!(wrong(None, Internet { apn: String::new(), ..new.clone() }));
        assert!(wrong(None, Internet { password: Secret::new("a\nb"), ..new.clone() }));
        assert!(wrong(None, Internet { pin: Secret::new("12"), ..new }));
    }

    #[test]
    fn two_modems() {
        let gsm = |uuid: &str, device: &str, on: bool| Connection {
            uuid: uuid.into(),
            kind: "gsm".into(),
            on,
            settings: [("connection.interface-name".to_string(), device.to_string())].into(),
            ..Connection::default()
        };
        let modem = |port: &str, uses: Option<&str>| Modem { port: port.into(), uses: uses.map(String::from), ..Modem::default() };
        let all = [gsm("u1", "", true), gsm("u2", "wdm1", false), gsm("u3", "", false)];
        let of = |m: &Modem| m.internet(&all).map(|c| c.uuid.clone());
        assert_eq!(of(&modem("wdm0", Some("u1"))).as_deref(), Some("u1"));
        assert_eq!(of(&modem("wdm1", Some(""))).as_deref(), Some("u2"), "the first one is on for the other modem");
        assert_eq!(of(&modem("wdm2", Some(""))).as_deref(), Some("u3"));
        assert_eq!(modem("wdm1", None).up("u2").join(" "), "--wait 90 connection up uuid u2");
    }

    /// Nobody can see it in the list of what runs, nor in the live output.
    #[test]
    fn what_is_secret_is_never_printed() {
        let new = Internet { apn: "web.example".into(), password: Secret::new("secret words"), pin: Secret::new("4711"), ..Internet::default() };
        let shown = format!("{new:?}");
        assert!(shown.contains("web.example") && !shown.contains("secret words") && !shown.contains("4711"), "it can be printed");
    }

    #[test]
    fn the_pin_is_in_no_command() {
        let home = Home::new();
        let (pc, did) = a_pc(&home, "locked", "sim-pin", |cmd| match cmd {
            _ if cmd.ends_with(" SendPin") => Some((1, "org.freedesktop.ModemManager1.Error.MobileEquipment.IncorrectPassword".into())),
            _ if cmd.ends_with("connection show") => Some((0, "u1:gsm:no:Mine\n".into())),
            _ => None,
        });
        let modem = Modem { sim: "SIM".into(), ..Modem::default() };
        let (code, did_it, out) = done(&pc, &did, pin(modem.clone(), Pin::Unlock(Secret::new("4711"))));
        assert_eq!((code, did_it), (ended::FAILED, vec!["org.freedesktop.ModemManager1 SIM SendPin".to_string()]));
        assert!(out[0].starts_with("That was wrong.") && !out[0].contains("4711"));
        let (code, did_it, out) = done(&pc, &did, pin(modem, Pin::Change(Secret::new("4711"), Secret::new("1234"))));
        assert_eq!((code, &*did_it[0], &*out[0]), (ended::DONE, "org.freedesktop.ModemManager1 SIM ChangePin", "The SIM has the new PIN."));
        assert_eq!(did_it[1], "nmcli connection modify uuid u1 gsm.pin ", "an old PIN that is saved there would lock the SIM");
        let good = |pin: &str| is_pin(&Secret::new(pin));
        assert!(good("4711") && !good("471") && !good("47a1") && !good("123456789"));
        let good = |puk: &str| is_puk(&Secret::new(puk));
        assert!(good("12345678") && !good("1234567") && !good("1234567x"));
    }

    #[test]
    fn a_message() {
        let home = Home::new();
        let sent = Arc::new(Mutex::new(1));
        let works = sent.clone();
        let late = Arc::new(Mutex::new(false));
        let is_late = late.clone();
        let (pc, did) = a_pc(&home, "registered", "", move |cmd| {
            Some(match cmd {
                _ if cmd.ends_with("M Create") => (0, "/org/freedesktop/ModemManager1/SMS/7".into()),
                _ if cmd.ends_with("--send") && *is_late.lock().unwrap() => (1, "error: couldn't send the SMS: 'Timeout was reached'".into()),
                _ if cmd.ends_with("--send") => (*works.lock().unwrap(), String::new()),
                _ => (0, String::new()),
            })
        });
        let go = || send("M".into(), "+15550122".into(), "Hi, it's me".into(), Stopper::default());
        let (code, did_it, _) = done(&pc, &did, go());
        assert_eq!(code, ended::FAILED);
        assert_eq!(
            did_it,
            [
                "org.freedesktop.ModemManager1 M Create",
                "mmcli --timeout=120 -s /org/freedesktop/ModemManager1/SMS/7 --send",
                "mmcli --timeout=120 -m M --messaging-delete-sms=/org/freedesktop/ModemManager1/SMS/7",
            ]
        );
        *sent.lock().unwrap() = 0;
        assert_eq!(done(&pc, &did, go()).0, ended::DONE);
        *late.lock().unwrap() = true;
        let (code, did_it, out) = done(&pc, &did, go());
        assert_eq!((code, did_it.len()), (ended::FAILED, 2));
        assert!(out.last().unwrap().starts_with("It isn't known whether the message was sent."), "{out:?}");
        for (number, good) in [("+15550122", true), ("22", true), ("", false), ("+", false), ("12,text=x", false), ("1 2", false)] {
            assert_eq!(is_number(number), good, "{number}");
        }
    }
}
