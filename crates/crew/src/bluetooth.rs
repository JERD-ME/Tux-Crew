// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Bluetooth, through bluetoothctl, the tool of the service itself.

use std::io::Write;
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::odd;
use crate::pc::{Each, Emit, Pc, Silence, Stopper, Types};
use crate::step::{Job, ended, job};
use crate::system::has_systemd;
use crate::{text, tr};

/// How long the tool may take to answer. Without the service it waits forever.
const SOON: f64 = 6.0;
/// Newly found devices are forgotten again after half a minute, so they are looked for again before pairing.
const LOOK: &str = "10";

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Device {
    pub address: String,
    pub name: String,
    /// Such as "audio-headset".
    pub icon: String,
    pub paired: bool,
    pub connected: bool,
    pub trusted: bool,
    pub blocked: bool,
    /// How full its battery is, in percent.
    pub battery: Option<u32>,
    /// How strong it is, in dBm. Only right after a search.
    pub signal: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Radio {
    /// The name that others see.
    pub name: String,
    pub on: bool,
    /// Can others find this PC right now?
    pub visible: bool,
    pub devices: Vec<Device>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Bluetooth {
    /// bluetoothctl isn't there.
    Missing,
    /// This PC has no Bluetooth.
    None,
    /// It has, but the service for it is off.
    Off,
    /// The service runs, but there was no answer, or none that makes sense.
    Silent,
    Here(Radio),
}

fn ask(pc: &Pc, words: &[&str]) -> Option<String> {
    let cmd: Vec<&str> = std::iter::once("bluetoothctl").chain(words.iter().copied()).collect();
    let fits = |out: &str| words != ["show"] || ["Powered: ", "No default controller"].iter().any(|word| out.contains(word));
    odd::ask(pc, &["BLUETOOTH"], SOON, &cmd, |out| fits(out).then(|| text::without_colours(out)))
}

pub fn read(pc: &Pc) -> Bluetooth {
    if !pc.have("bluetoothctl") {
        return Bluetooth::Missing;
    }
    if pc.list("/sys/class/bluetooth").is_empty() {
        return Bluetooth::None;
    }
    let runs = has_systemd(pc);
    if runs && pc.run_for(10.0, ["systemctl", "is-active", "bluetooth.service"]).0 != 0 {
        return Bluetooth::Off;
    }
    radio(pc).map_or(if runs { Bluetooth::Silent } else { Bluetooth::Off }, Bluetooth::Here)
}

pub fn radio(pc: &Pc) -> Option<Radio> {
    let out = ask(pc, &["show"])?;
    let get = |key: &str| value(&out, key);
    let devices = ask(pc, &["devices"])?;
    let mut devices: Vec<Device> = devices.lines().filter_map(|line| device(pc, line)).collect();
    // what has no name is somebody's watch or a light next door
    devices.retain(|d| d.paired || d.connected || d.name != d.address.replace(':', "-"));
    devices.sort_by_key(|d| (!d.connected, !d.paired, -d.signal.unwrap_or(-999), d.name.to_lowercase()));
    Some(Radio { name: get("Alias"), on: get("Powered") == "yes", visible: get("Discoverable") == "yes", devices })
}

fn value(out: &str, key: &str) -> String {
    out.lines().find_map(|line| line.trim().strip_prefix(key)?.strip_prefix(": ")).unwrap_or_default().trim().to_string()
}

pub fn is_address(text: &str) -> bool {
    text.len() == 17 && text.split(':').count() == 6 && text.split(':').all(|two| two.len() == 2 && two.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// "Device AA:BB:CC:00:00:01 Headphones"
fn device(pc: &Pc, line: &str) -> Option<Device> {
    let (address, name) = line.trim().strip_prefix("Device ")?.split_once(' ')?;
    if !is_address(address) {
        return None;
    }
    let out = ask(pc, &["info", address]).unwrap_or_default();
    let yes = |key: &str| value(&out, key) == "yes";
    // "0x50 (80)"
    let number = |key: &str| value(&out, key).split_once('(').and_then(|(_, n)| n.trim_end_matches(')').parse::<i32>().ok());
    Some(Device {
        address: address.into(),
        name: name.trim().into(),
        icon: value(&out, "Icon"),
        paired: yes("Paired"),
        connected: yes("Connected"),
        trusted: yes("Trusted"),
        blocked: yes("Blocked"),
        battery: number("Battery Percentage").and_then(|n| n.try_into().ok()),
        signal: number("RSSI"),
    })
}

/// What a device is, in words.
pub fn kind(d: &Device) -> String {
    match d.icon.as_str() {
        "audio-headset" | "audio-headphones" => tr!("Headphones"),
        "audio-card" => tr!("Speaker"),
        "input-keyboard" => tr!("Keyboard"),
        "input-mouse" => tr!("Mouse"),
        "input-gaming" => tr!("Controller"),
        "input-tablet" => tr!("Drawing tablet"),
        "phone" => tr!("Phone"),
        "computer" => tr!("Computer"),
        "printer" => tr!("Printer"),
        "camera-photo" | "camera-video" => tr!("Camera"),
        _ => tr!("Device"),
    }
}

// ---------- doing something -------------------------------------------------------

/// One command of the tool. Its colours and what it says about each change stay out.
fn tell(pc: &Pc, emit: &mut dyn Emit, stopper: &Stopper, words: &[&str]) -> i32 {
    let cmd: Vec<&str> = std::iter::once("bluetoothctl").chain(words.iter().copied()).collect();
    let mut each = Each(|line: &str| {
        if let Some(line) = worth_saying(line) {
            emit.line(&line);
        }
    });
    match pc.stream_with(&cmd, &mut each, None, stopper) {
        0 => ended::DONE,
        _ if stopper.stopped() => ended::STOPPED,
        _ => ended::FAILED,
    }
}

fn worth_saying(line: &str) -> Option<String> {
    let line = text::without_colours(line).trim().to_string();
    let noise = ["[CHG]", "[NEW]", "[DEL]", "Unable to open mgmt_socket", "SetDiscoveryFilter", "Changing ", "Waiting to connect", "Agent "];
    (!line.is_empty() && !noise.iter().any(|start| line.starts_with(start))).then_some(line)
}

/// Looks for devices for a while. They stand in the list afterwards.
pub fn search(stopper: Stopper) -> Job {
    job(move |pc, emit| {
        emit.line(&tr!("Looking for {n} seconds. Switch the other device to pairing now.", n = LOOK));
        let code = tell(pc, &mut Silence, &stopper, &["--timeout", LOOK, "scan", "on"]);
        if stopper.stopped() {
            return ended::STOPPED;
        }
        code
    })
}

pub fn connect(address: String, stopper: Stopper) -> Job {
    job(move |pc, emit| tell(pc, emit, &stopper, &["connect", &address]))
}
pub fn disconnect(address: String) -> Job {
    job(move |pc, emit| tell(pc, emit, &Stopper::default(), &["disconnect", &address]))
}
/// May it connect by itself, without a question?
pub fn trust(address: String, on: bool) -> Job {
    job(move |pc, emit| tell(pc, emit, &Stopper::default(), &[if on { "trust" } else { "untrust" }, &address]))
}
pub fn forget(address: String) -> Job {
    job(move |pc, emit| tell(pc, emit, &Stopper::default(), &["remove", &address]))
}

pub fn switch(on: bool) -> Job {
    job(move |pc, emit| {
        if on && pc.have("rfkill") {
            pc.run_for(SOON, ["rfkill", "unblock", "bluetooth"]);
        }
        tell(pc, emit, &Stopper::default(), &["power", if on { "on" } else { "off" }])
    })
}

/// Only while it is asked questions can the tool show the code that has to be typed on a keyboard. `quit` would also end a pairing that is still
/// going on, so its input stays open until it is ended, when it has said how it went, or after a minute.
fn asks_to_pair(address: &str, over: &Stopper, stopper: &Stopper) -> Types {
    let (pair, over, stopper) = (format!("pair {address}\n"), over.clone(), stopper.clone());
    Box::new(move |mut to| {
        sleep(Duration::from_secs(2));
        to.write_all(b"default-agent\n")?;
        sleep(Duration::from_secs(1));
        to.write_all(pair.as_bytes())?;
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(60) && !over.stopped() {
            if stopper.stopped() {
                over.stop(); // a device that doesn't answer makes no lines either
            }
            sleep(Duration::from_millis(200));
        }
        Ok(())
    })
}

/// Pairs with a device, and connects it.
pub fn pair(d: Device, stopper: Stopper) -> Job {
    job(move |pc, emit| {
        let known = |pc: &Pc| ask(pc, &["devices"]).is_some_and(|out| out.contains(&d.address));
        if !known(pc) {
            emit.line(&tr!("Looking for it…"));
            tell(pc, &mut Silence, &stopper, &["--timeout", LOOK, "scan", "on"]);
        }
        if stopper.stopped() {
            return ended::STOPPED;
        }
        let over = Stopper::default();
        let mut problem = None;
        let mut paired = false;
        let mut each = Each(|line: &str| {
            let line = text::without_colours(line);
            let after = |what: &str| line.split_once(what).map(|(_, rest)| rest.trim().to_string());
            if let Some(code) = after("Passkey: ").or_else(|| after("PIN code: ")) {
                emit.line(&tr!("Type this code on the device, and press Enter there: {code}", code));
            } else if line.contains("Pairing successful") {
                paired = true;
                over.stop();
            } else if let Some(why) = after("Failed to pair: ") {
                problem = Some(why);
                over.stop();
            } else if line.contains(" not available") {
                problem = Some(tr!("It isn't in reach any more."));
                over.stop();
            }
            if stopper.stopped() {
                over.stop();
            }
        });
        pc.stream_typed(&["bluetoothctl", "--agent", "DisplayOnly"], &mut each, Some(asks_to_pair(&d.address, &over, &stopper)), &over);
        if stopper.stopped() {
            return ended::STOPPED;
        }
        if !paired {
            emit.line(&match problem.as_deref() {
                Some(why) if why.contains("AlreadyExists") => tr!("It is paired already."),
                Some(why) if why.contains("Authentication") || why.contains("Connection") => {
                    tr!("The device refused or didn't answer. Switch it to pairing again, and try once more.")
                }
                Some(why) => why.into(),
                None => tr!("The device didn't answer in time."),
            });
            return ended::FAILED;
        }
        let trusted = tell(pc, emit, &stopper, &["trust", &d.address]) == 0;
        // most of them connect while they are paired
        if value(&ask(pc, &["info", &d.address]).unwrap_or_default(), "Connected") != "yes" {
            tell(pc, emit, &stopper, &["connect", &d.address]);
        }
        if !trusted {
            emit.line(&tr!("{name} is paired, but this PC may ask each time before it connects.", name = d.name));
            return ended::PARTLY;
        }
        emit.line(&tr!("{name} is paired. From now on it connects by itself when it is on.", name = d.name));
        ended::DONE
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::made_up::Home;

    const SHOW: &str =
        "Unable to open mgmt_socket\nController 00:11:22:33:44:55 (public)\n\tName: pc\n\tAlias: my pc\n\tPowered: yes\n\tDiscoverable: no\n";

    #[test]
    fn what_bluetoothctl_says() {
        let home = Home::new();
        assert_eq!(read(&home.pc.clone().programs(&[])), Bluetooth::Missing);
        let list = "Device AA:BB:CC:00:00:02 Example Keyboard\nDevice AA:BB:CC:00:00:04 AA-BB-CC-00-00-04\nDevice AA:BB:CC:00:00:01 Head: phones\nDevice x y\n";
        let pc = home.pc.clone().programs(&[
            ("bluetoothctl", 0, ""),
            ("bluetoothctl show", 0, SHOW),
            ("bluetoothctl devices", 0, list),
            (
                "bluetoothctl info AA:BB:CC:00:00:01",
                0,
                "\tIcon: audio-headset\n\tPaired: yes\n\tTrusted: yes\n\tConnected: yes\n\tBattery Percentage: 0x50 (80)\n",
            ),
            ("bluetoothctl info", 0, "\tIcon: input-keyboard\n\tPaired: no\n\tRSSI: 0xffffffce (-50)\n"),
        ]);
        assert_eq!(read(&pc), Bluetooth::None);
        pc.put("/sys/class/bluetooth/hci0/x", "");
        let Bluetooth::Here(radio) = read(&pc) else { panic!() };
        assert_eq!((radio.name.as_str(), radio.on, radio.visible), ("my pc", true, false));
        let [phones, keyboard] = &radio.devices[..] else { panic!("{:?}", radio.devices) };
        assert_eq!((phones.name.as_str(), kind(phones), phones.battery, phones.trusted), ("Head: phones", "Headphones".into(), Some(80), true));
        assert_eq!((keyboard.name.as_str(), keyboard.paired, keyboard.signal), ("Example Keyboard", false, Some(-50)));
        pc.put("/run/systemd/system/x", "");
        assert_eq!(read(&pc), Bluetooth::Off);
        // the service runs, and bluetoothctl says nothing that makes sense
        let pc = home.pc.clone().programs(&[("bluetoothctl", 0, ""), ("systemctl is-active bluetooth.service", 0, "active")]);
        assert_eq!(read(&pc), Bluetooth::Silent);
    }

    fn pairing(said: &'static str, trust: i32) -> (i32, Vec<String>) {
        let home = Home::new();
        let pc = home.pc.clone().programs(&[
            ("bluetoothctl --agent DisplayOnly", 137, said),
            ("bluetoothctl devices", 0, "Device AA:BB:CC:00:00:02 Keys"),
            ("bluetoothctl info", 0, "Connected: yes"),
            ("bluetoothctl trust", trust, "[CHG] Device x Trusted: yes\nChanging x trust succeeded"),
        ]);
        let mut out = vec![];
        let d = Device { address: "AA:BB:CC:00:00:02".into(), name: "Keys".into(), ..Device::default() };
        (pair(d, Stopper::default())(&pc, &mut out).code, out)
    }

    #[test]
    fn pairs_with_a_code() {
        let (code, out) = pairing("[bluetooth]# [agent] Passkey: 004711\n[bluetooth]# Pairing successful\n", 0);
        assert_eq!(code, 0);
        assert_eq!(
            out,
            ["Type this code on the device, and press Enter there: 004711", "Keys is paired. From now on it connects by itself when it is on."]
        );
        let (code, out) = pairing("Attempting to pair\nFailed to pair: org.bluez.Error.AuthenticationFailed\n", 0);
        assert_eq!((code, out.len()), (ended::FAILED, 1));
        assert!(out[0].starts_with("The device refused"));
        assert_eq!(pairing("", 0).1, ["The device didn't answer in time."]);
        // without this, the PC asks before each connection
        let (code, out) = pairing("Pairing successful\n", 1);
        assert_eq!(code, ended::PARTLY);
        assert_eq!(out.last().unwrap(), "Keys is paired, but this PC may ask each time before it connects.");
    }
}
