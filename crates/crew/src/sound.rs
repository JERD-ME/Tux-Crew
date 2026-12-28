// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What plays and records now: the device, how loud, in which format and with how much delay. From PipeWire or PulseAudio, and from the sound card
//! itself. And what can be wrong when nothing is heard.

use crate::odd;
use crate::pc::Pc;
use crate::report::Report;
use crate::step::{Fix, Mark, command};
use crate::system::System;
use crate::{fixes, tr};

/// A way out or in, as the sound system knows it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Device {
    pub name: String,
    pub title: String,
    /// "Headphones", and whether something is plugged in there, if that is known.
    pub port: String,
    pub plugged: Option<bool>,
    pub muted: bool,
    /// Percent.
    pub volume: Option<u32>,
    /// "s32le", channels, and samples per second.
    pub format: String,
    pub channels: u32,
    pub rate: u32,
    /// How Bluetooth sends it, such as "aac", and whether that is the way for calls, which sounds like a phone.
    pub codec: String,
    pub calls: bool,
}

impl Device {
    /// Plays what comes out, so that it can be recorded: no microphone.
    fn is_monitor(&self) -> bool {
        self.name.ends_with(".monitor")
    }
    /// There because there is nothing real.
    fn is_dummy(&self) -> bool {
        self.name == "auto_null" || self.name.is_empty()
    }
    pub fn words(&self) -> String {
        if self.port.is_empty() { self.title.clone() } else { format!("{} ({})", self.title, self.port) }
    }
    pub fn format_words(&self) -> String {
        let mut all = vec![];
        if self.rate > 0 {
            all.push(tr!("{rate} Hz", rate = self.rate));
        }
        if self.channels > 0 {
            all.push(crate::trn!("{n} channel", "{n} channels", self.channels as usize));
        }
        if !self.format.is_empty() {
            all.push(self.format.clone());
        }
        all.join(", ")
    }
    pub fn volume_words(&self) -> Option<String> {
        let percent = self.volume.map(|v| format!("{v} %"));
        if self.muted { Some(tr!("muted")) } else { percent }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sound {
    /// "PulseAudio (on PipeWire 1.4.2)"
    pub server: String,
    pub outputs: Vec<Device>,
    pub inputs: Vec<Device>,
    /// The names of those in use.
    pub output: String,
    pub input: String,
    /// How many samples go through at once, how fast, and how often they came too late. Only PipeWire tells that.
    pub block: Option<u32>,
    pub rate: Option<u32>,
    pub late: Option<u32>,
    /// Milliseconds that PulseAudio needs.
    pub latency: Option<f64>,
    /// It answers, but the list of what it plays on couldn't be read.
    pub unread: bool,
    /// The same for the list of what it records with.
    pub unheard: bool,
}

impl Sound {
    pub fn plays(&self) -> Option<&Device> {
        self.outputs.iter().find(|d| d.name == self.output)
    }
    pub fn records(&self) -> Option<&Device> {
        self.inputs.iter().find(|d| d.name == self.input)
    }
    /// How long it takes from an app to the sound card.
    pub fn delay(&self) -> Option<String> {
        match (self.block, self.rate) {
            (Some(block), Some(rate)) if rate > 0 => {
                let time = f64::from(block) * 1000.0 / f64::from(rate);
                Some(tr!("{time} ms ({block} samples at a time)", time = format!("{time:.1}"), block))
            }
            _ => self.latency.map(|ms| format!("{ms:.1} ms")),
        }
    }
}

/// Values of "Name: value" lines that stand this far in.
fn value<'a>(block: &'a str, name: &str) -> Option<&'a str> {
    block.lines().find_map(|line| line.trim_start().strip_prefix(name)?.strip_prefix(": ")).map(str::trim)
}

/// The value of `node.nick = "…"`.
fn property<'a>(block: &'a str, name: &str) -> Option<&'a str> {
    block.lines().find_map(|line| line.trim_start().strip_prefix(name)?.strip_prefix(" = \"")?.strip_suffix('"'))
}

/// From `pactl list sinks` or `pactl list sources`.
fn devices(out: &str) -> Vec<Device> {
    let one = |block: &str| {
        let name = value(block, "Name")?.to_string();
        let spec: Vec<&str> = value(block, "Sample Specification").unwrap_or_default().split_whitespace().collect();
        let active = value(block, "Active Port").unwrap_or_default();
        // "analog-output-headphones: Headphones (type: Headphones, priority: 9900, availability group: Legacy 2, available)"
        let port = block.lines().map(str::trim_start).find_map(|line| line.strip_prefix(active)?.strip_prefix(": ")).unwrap_or_default();
        let port = if active.is_empty() { "" } else { port };
        let plugged = if port.contains("not available") { Some(false) } else { port.contains("available)").then_some(true) };
        let volume = value(block, "Volume")
            .and_then(|v| v.split_once('%'))
            .and_then(|(before, _)| before.rsplit(|c: char| !c.is_ascii_digit()).next()?.parse().ok());
        let codec = property(block, "api.bluez5.codec").unwrap_or_default().to_string();
        let calls = property(block, "api.bluez5.profile").is_some_and(|p| p.starts_with("headset") || p.starts_with("handsfree"));
        Some(Device {
            name,
            title: value(block, "Description").unwrap_or_default().to_string(),
            port: port.split(" (").next().unwrap_or_default().to_string(),
            plugged,
            muted: value(block, "Mute") == Some("yes"),
            volume,
            format: spec.first().unwrap_or(&"").to_string(),
            channels: spec.get(1).and_then(|s| s.strip_suffix("ch")).and_then(|n| n.parse().ok()).unwrap_or(0),
            rate: spec.get(2).and_then(|s| s.strip_suffix("Hz")).and_then(|n| n.parse().ok()).unwrap_or(0),
            codec,
            calls,
        })
    };
    out.split("\n\n").filter(|block| value(block, "Name").is_some()).filter_map(one).collect()
}

/// The row of a device in `pw-top -b`: samples at a time, rate, and how often it was late. The last look counts, because the first one is empty.
fn row_of(out: &str, name: &str) -> Option<(u32, u32, u32)> {
    let mut found = None;
    for line in out.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        // S ID QUANT RATE WAIT BUSY W/Q B/Q ERR FORMAT… NAME
        if words.len() > 9 && words.last() == Some(&name) {
            let number = |n: usize| words[n].parse::<u32>().ok();
            found = number(2).zip(number(3)).zip(number(8)).map(|((block, rate), late)| (block, rate, late)).or(found);
        }
    }
    found.filter(|(block, rate, _)| *block > 0 && *rate > 0)
}

/// A setting that PipeWire has now, from `pw-metadata -n settings`.
fn setting(out: &str, key: &str) -> Option<u32> {
    let start = format!("key:'{key}' value:'");
    out.lines().find_map(|line| line.split_once(&start)?.1.split('\'').next()?.parse().ok())
}

/// None: no sound system answers.
pub fn read(pc: &Pc) -> Option<Sound> {
    let ask = |words: &[&str]| {
        let wanted = if words[1] == "info" { "Server Name" } else { "Name" };
        let fits = |out: &str| words[1] == "list" && out.is_empty() || value(out, wanted).is_some();
        odd::ask(pc, &["WHAT IS WRONG", "SYSTEM INFO"], 6.0, words, |out| fits(out).then(|| out.to_string()))
    };
    let info = ask(&["pactl", "info"]).unwrap_or_default();
    let mut sound = Sound {
        server: value(&info, "Server Name").unwrap_or_default().to_string(),
        output: value(&info, "Default Sink").unwrap_or_default().to_string(),
        input: value(&info, "Default Source").unwrap_or_default().to_string(),
        ..Sound::default()
    };
    if sound.server.is_empty() {
        return with_wireplumber(pc);
    }
    let outputs = ask(&["pactl", "list", "sinks"]);
    sound.unread = outputs.is_none();
    let outputs = outputs.unwrap_or_default();
    sound.outputs = devices(&outputs).into_iter().filter(|d| !d.is_dummy()).collect();
    let inputs = ask(&["pactl", "list", "sources"]);
    sound.unheard = inputs.is_none();
    sound.inputs = devices(&inputs.unwrap_or_default()).into_iter().filter(|d| !d.is_dummy() && !d.is_monitor()).collect();
    if sound.server.contains("PipeWire") {
        measure(pc, &mut sound);
    } else if let Some(block) = outputs.split("\n\n").find(|block| value(block, "Name") == Some(&sound.output)) {
        let used = value(block, "Latency").and_then(|v| v.split_whitespace().next()?.parse::<f64>().ok());
        sound.latency = used.filter(|us| *us > 0.0).map(|us| us / 1000.0);
    }
    Some(sound)
}

fn measure(pc: &Pc, sound: &mut Sound) {
    let (_, now) = pc.run_for(8.0, ["pw-top", "-b", "-n", "2"]);
    if let Some((block, rate, late)) = row_of(&now, &sound.output) {
        (sound.block, sound.rate, sound.late) = (Some(block), Some(rate), Some(late));
        return;
    }
    // nothing plays, or it is an older version: what it would use
    let (_, set) = pc.run_for(6.0, ["pw-metadata", "-n", "settings"]);
    let forced = |forced: &str, usual: &str| setting(&set, forced).filter(|n| *n > 0).or_else(|| setting(&set, usual));
    sound.block = forced("clock.force-quantum", "clock.quantum");
    sound.rate = forced("clock.force-rate", "clock.rate");
}

/// Where `pactl` isn't installed: less, but enough to say what is in use.
fn with_wireplumber(pc: &Pc) -> Option<Sound> {
    let one = |which: &str| {
        let (code, out) = pc.run_for(6.0, ["wpctl", "inspect", which]);
        let get = |key: &str| {
            out.lines()
                .find_map(|line| line.trim_start_matches([' ', '*']).strip_prefix(key)?.strip_prefix(" = \"")?.strip_suffix('"'))
                .map(String::from)
        };
        let name = get("node.name").filter(|_| code == 0)?;
        let (_, loud) = pc.run_for(6.0, ["wpctl", "get-volume", which]);
        let volume = loud.strip_prefix("Volume: ").and_then(|v| v.split_whitespace().next()?.parse::<f64>().ok()).map(|v| (v * 100.0).round() as u32);
        let title = get("node.description").or_else(|| get("node.nick")).unwrap_or_else(|| name.clone());
        let rate = get("audio.rate").and_then(|r| r.parse().ok()).unwrap_or(0);
        let channels = get("audio.channels").and_then(|r| r.parse().ok()).unwrap_or(0);
        Some(Device {
            name,
            title,
            volume,
            muted: loud.contains("[MUTED]"),
            rate,
            channels,
            codec: get("api.bluez5.codec").unwrap_or_default(),
            ..Device::default()
        })
    };
    let (output, input) = (one("@DEFAULT_AUDIO_SINK@"), one("@DEFAULT_AUDIO_SOURCE@"));
    if output.is_none() && input.is_none() && pc.run_for(6.0, ["wpctl", "status"]).0 != 0 {
        return None;
    }
    let mut sound = Sound { server: "PipeWire".into(), ..Sound::default() };
    sound.output = output.as_ref().map(|d| d.name.clone()).unwrap_or_default();
    sound.input = input.as_ref().map(|d| d.name.clone()).unwrap_or_default();
    sound.outputs.extend(output.filter(|d| !d.is_dummy()));
    sound.inputs.extend(input.filter(|d| !d.is_dummy() && !d.is_monitor()));
    measure(pc, &mut sound);
    Some(sound)
}

/// What the sound cards really do now, from the kernel: "HDA Intel PCH, S32_LE, 48000 Hz". Empty while nothing plays.
pub fn cards_at_work(pc: &Pc) -> Vec<String> {
    let mut found = vec![];
    for card in pc.list("/proc/asound").into_iter().filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("card"))) {
        let name = std::fs::read_to_string(card.join("id")).unwrap_or_default().trim().to_string();
        for way in crate::pc::in_folder(&card).into_iter().filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("pcm"))) {
            let plays = way.to_string_lossy().ends_with('p');
            for sub in crate::pc::in_folder(&way) {
                let text = std::fs::read_to_string(sub.join("hw_params")).unwrap_or_default();
                let get = |key: &str| value(&text, key).and_then(|v| v.split_whitespace().next()).unwrap_or_default().to_string();
                if get("rate").is_empty() {
                    continue;
                }
                let kind = if plays { tr!("plays") } else { tr!("records") };
                let rate = tr!("{rate} Hz", rate = get("rate"));
                found.push(format!("{name}: {kind}, {rate}, {}", get("format")));
            }
        }
    }
    found
}

// ---------- when nothing is heard ----------

fn quick(id: &str, title: String, cmd: &[&str]) -> Fix {
    // it is what the volume control of the desktop does too, so nobody has to be asked first
    Fix { free: true, record: String::new(), ..Fix::own(id, title, "", command(cmd)) }
}

fn restart(pc: &Pc, system: &System) -> Option<Fix> {
    fixes::recovery_fixes(pc, system).into_iter().find(|fix| fix.id == "audio")
}

/// Without these, nobody can be asked.
fn no_program(pc: &Pc, title: &str) -> Option<Report> {
    let why =
        tr!("Not checked: the programs \"pactl\" and \"wpctl\" are missing. The package \"pulseaudio-utils\" or \"libpulse\" has the first one");
    (!pc.have("pactl") && !pc.have("wpctl")).then(|| Report::unknown(title, why))
}

pub fn check_output(pc: &Pc, system: &System) -> Vec<Report> {
    let title = tr!("Sound output");
    if let Some(report) = no_program(pc, &title) {
        return vec![report];
    }
    let Some(sound) = read(pc) else {
        return vec![Report::new(title, Mark::Warn, tr!("The sound system doesn't answer")).fix(restart(pc, system))];
    };
    let Some(now) = sound.plays() else {
        let words = if sound.unread {
            tr!("The sound system didn't say which devices it has to play on")
        } else if sound.outputs.is_empty() {
            tr!("The sound system knows no device to play on. Is the headset switched on, or the driver missing?")
        } else {
            tr!("No device is chosen to play on. Choose one below")
        };
        let first = Report::new(title, Mark::Warn, words).fix(restart(pc, system)).go("SYSTEM INFO");
        return [vec![first], others(&sound, false)].concat();
    };
    let (mark, words, fix) = if now.muted {
        let fix = quick("sound-on", tr!("Turn the sound on"), &["pactl", "set-sink-mute", "@DEFAULT_SINK@", "0"]);
        (Mark::Warn, tr!("It plays on {name}, but that is muted", name = now.words()), Some(fix))
    } else if now.volume.is_some_and(|v| v < 10) {
        let fix = quick("sound-louder", tr!("Set it to 50 %"), &["pactl", "set-sink-volume", "@DEFAULT_SINK@", "50%"]);
        (Mark::Warn, tr!("It plays on {name}, but the volume is only {volume} %", name = now.words(), volume = now.volume.unwrap_or(0)), Some(fix))
    } else if now.plugged == Some(false) {
        (Mark::Warn, tr!("It plays on {name}, but nothing is plugged in there", name = now.words()), None)
    } else if now.calls {
        (
            Mark::Info,
            tr!(
                "It plays on {name} in the mode for calls, which sounds like a phone. It changes back when no app uses its microphone",
                name = now.words()
            ),
            None,
        )
    } else {
        (
            Mark::Ok,
            tr!(
                "It plays on {name}, volume {volume}. Is that the right device?",
                name = now.words(),
                volume = now.volume_words().unwrap_or("-".into())
            ),
            None,
        )
    };
    let fix = fix.filter(|_| pc.have("pactl")).or_else(|| restart(pc, system));
    [vec![Report::new(title, mark, words).fix(fix)], others(&sound, false)].concat()
}

pub fn check_input(pc: &Pc, system: &System) -> Vec<Report> {
    let title = tr!("Microphone");
    if let Some(report) = no_program(pc, &title) {
        return vec![report];
    }
    let Some(sound) = read(pc) else {
        return vec![Report::new(title, Mark::Warn, tr!("The sound system doesn't answer")).fix(restart(pc, system))];
    };
    let Some(now) = sound.records() else {
        let words = match () {
            () if sound.unheard => tr!("The sound system didn't say which microphones there are"),
            () if sound.inputs.is_empty() => tr!("No microphone was found"),
            () => tr!("No microphone is chosen. Choose one below"),
        };
        let first = Report::new(title, Mark::Warn, words).fix(restart(pc, system));
        return [vec![first], others(&sound, true)].concat();
    };
    let (mark, words, fix) = if now.muted {
        let fix = quick("mic-on", tr!("Turn the microphone on"), &["pactl", "set-source-mute", "@DEFAULT_SOURCE@", "0"]);
        (Mark::Warn, tr!("{name} is in use, but muted", name = now.words()), Some(fix))
    } else if now.volume.is_some_and(|v| v < 10) {
        let fix = quick("mic-louder", tr!("Set it to 80 %"), &["pactl", "set-source-volume", "@DEFAULT_SOURCE@", "80%"]);
        (Mark::Warn, tr!("{name} is in use, but its volume is only {volume} %", name = now.words(), volume = now.volume.unwrap_or(0)), Some(fix))
    } else if now.plugged == Some(false) {
        (Mark::Warn, tr!("{name} is in use, but nothing is plugged in there", name = now.words()), None)
    } else {
        (
            Mark::Ok,
            tr!("{name} is in use, volume {volume}. Is that the right one?", name = now.words(), volume = now.volume_words().unwrap_or("-".into())),
            None,
        )
    };
    let fix = fix.filter(|_| pc.have("pactl")).or_else(|| restart(pc, system));
    [vec![Report::new(title, mark, words).fix(fix).go("CAMERA AND MIC")], others(&sound, true)].concat()
}

/// The devices that aren't in use, each with a button that chooses it.
fn others(sound: &Sound, inputs: bool) -> Vec<Report> {
    let (all, now) = if inputs { (&sound.inputs, &sound.input) } else { (&sound.outputs, &sound.output) };
    let of = |d: &Device| {
        let (words, verb) =
            if inputs { (tr!("Another microphone"), "set-default-source") } else { (tr!("Another device to play on"), "set-default-sink") };
        let words = if d.plugged == Some(false) { words + &tr!(". Nothing is plugged in there") } else { words };
        let title = if inputs { tr!("Use this one") } else { tr!("Play here") };
        Report::new(d.words(), Mark::Info, words).fix(Some(quick(&format!("{verb} {}", d.name), title, &["pactl", verb, &d.name])))
    };
    // without pactl only the one in use is known
    all.iter().filter(|d| d.name != *now).map(of).collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use tempfile::TempDir;

    pub const INFO: &str = "Server String: /run/user/1000/pulse/native\nServer Name: PulseAudio (on PipeWire 1.4.9)\nServer Version: 15.0.0\nDefault Sample Specification: float32le 2ch 48000Hz\nDefault Sink: alsa_output.pci-0000_0b_00.4.analog-stereo\nDefault Source: alsa_input.usb-Mic.mono-fallback";
    pub const SINKS: &str = r#"Sink #56
	State: SUSPENDED
	Name: alsa_output.pci-0000_09_00.1.hdmi-stereo
	Description: Navi Digital Stereo (HDMI)
	Driver: PipeWire
	Sample Specification: s32le 2ch 48000Hz
	Mute: no
	Volume: front-left: 65536 / 100% / 0.00 dB,   front-right: 65536 / 100% / 0.00 dB
	Latency: 0 usec, configured 0 usec
	Ports:
		hdmi-output-0: HDMI / DisplayPort (type: HDMI, priority: 5900, availability group: Legacy 1, not available)
	Active Port: hdmi-output-0

Sink #57
	State: RUNNING
	Name: alsa_output.pci-0000_0b_00.4.analog-stereo
	Description: Built-in Audio Analog Stereo
	Driver: PipeWire
	Sample Specification: s32le 2ch 48000Hz
	Mute: no
	Volume: front-left: 26214 /  40% / -23.88 dB,   front-right: 26214 /  40% / -23.88 dB
	Properties:
		device.class = "sound"
	Ports:
		analog-output-lineout: Line Out (type: Line, priority: 9000, availability group: Legacy 3, not available)
		analog-output-headphones: Headphones (type: Headphones, priority: 9900, availability group: Legacy 4, available)
	Active Port: analog-output-headphones"#;
    pub const SOURCES: &str = "Source #57\n\tName: alsa_output.pci-0000_0b_00.4.analog-stereo.monitor\n\tDescription: Monitor of Built-in Audio\n\nSource #60\n\tName: alsa_input.usb-Mic.mono-fallback\n\tDescription: USB Microphone Mono\n\tSample Specification: s24le 1ch 96000Hz\n\tMute: yes\n\tVolume: mono: 65536 / 100% / 0.00 dB";
    pub const TOP: &str = "S   ID  QUANT   RATE    WAIT    BUSY   W/Q   B/Q  ERR FORMAT           NAME \nR   57      0      0    ---     ---   ---   ---     0                  alsa_output.pci-0000_0b_00.4.analog-stereo\nS   ID  QUANT   RATE    WAIT    BUSY   W/Q   B/Q  ERR FORMAT           NAME \nR   57   1024  48000 101.3us  12.7us  0.00  0.00    3    S32LE 2 48000 alsa_output.pci-0000_0b_00.4.analog-stereo\nR  102    900  48000  30.6us  40.8us  0.00  0.00    0    F32LE 2 48000  + Firefox";

    pub fn pretend(programs: &[(&str, i32, &str)]) -> (Pc, TempDir) {
        let folder = tempfile::tempdir().unwrap();
        (Pc::pretend(folder.path()).programs(programs), folder)
    }

    fn usual() -> Vec<(&'static str, i32, &'static str)> {
        vec![("pactl info", 0, INFO), ("pactl list sinks", 0, SINKS), ("pactl list sources", 0, SOURCES), ("pw-top", 0, TOP), ("pactl", 0, "")]
    }

    #[test]
    fn what_plays_and_records() {
        let (pc, _folder) = pretend(&usual());
        let sound = read(&pc).unwrap();
        let out = sound.plays().unwrap();
        assert_eq!(
            (out.words(), out.format_words(), out.volume_words()),
            ("Built-in Audio Analog Stereo (Headphones)".into(), "48000 Hz, 2 channels, s32le".into(), Some("40 %".into()))
        );
        assert_eq!((out.plugged, sound.outputs[0].plugged), (Some(true), Some(false)));
        assert_eq!((sound.delay().unwrap(), sound.late), ("21.3 ms (1024 samples at a time)".into(), Some(3)));
        assert_eq!(sound.inputs.len(), 1); // not what only repeats the output
        assert!(sound.records().unwrap().muted);
    }

    #[test]
    fn nothing_plays_now() {
        let set = "Found \"settings\" metadata 31\nupdate: id:0 key:'clock.rate' value:'48000' type:''\nupdate: id:0 key:'clock.quantum' value:'1024' type:''\nupdate: id:0 key:'clock.force-quantum' value:'256' type:''\nupdate: id:0 key:'clock.force-rate' value:'0' type:''";
        let mut programs = usual();
        programs[3].2 = "";
        programs.push(("pw-metadata", 0, set));
        let (pc, _folder) = pretend(&programs);
        assert_eq!(read(&pc).unwrap().delay().unwrap(), "5.3 ms (256 samples at a time)");
    }

    #[test]
    fn with_pulseaudio_itself() {
        let info = INFO.replace("PulseAudio (on PipeWire 1.4.9)", "pulseaudio");
        let sinks = SINKS.replace("Volume: front-left: 26214", "Latency: 25400 usec, configured 30000 usec\n\tVolume: front-left: 26214");
        let (pc, _folder) = pretend(&[("pactl info", 0, &info), ("pactl list sinks", 0, &sinks), ("pactl list sources", 0, "")]);
        assert_eq!(read(&pc).unwrap().delay().unwrap(), "25.4 ms");
    }

    #[test]
    fn only_wireplumber() {
        let node =
            "id 57, type PipeWire:Interface:Node\n  * node.description = \"Speakers\"\n  * node.name = \"alsa_output.x\"\n    audio.rate = \"44100\"";
        let (pc, _folder) = pretend(&[
            ("wpctl inspect @DEFAULT_AUDIO_SINK@", 0, node),
            ("wpctl get-volume @DEFAULT_AUDIO_SINK@", 0, "Volume: 0.45 [MUTED]"),
            ("wpctl", 1, ""),
        ]);
        let sound = read(&pc).unwrap();
        let out = sound.plays().unwrap();
        assert_eq!((out.title.as_str(), out.volume, out.muted, out.rate), ("Speakers", Some(45), true, 44100));
        let (pc, _folder) = pretend(&[]);
        assert_eq!(read(&pc), None);
    }

    #[test]
    fn why_nothing_is_heard() {
        let system = System::default();
        let first = |programs: &[(&str, i32, &str)]| {
            let (pc, _folder) = pretend(programs);
            check_output(&pc, &system)
        };
        let all = first(&usual());
        assert_eq!((all[0].status, all.len()), (Mark::Ok, 2));
        assert_eq!(all[1].title, "Navi Digital Stereo (HDMI) (HDMI / DisplayPort)");
        assert!(all[1].summary.contains("Nothing is plugged in") && all[1].fix.is_some());
        let muted =
            SINKS.replace("Volume: front-left: 26214", "Mute: yes\n\tVolume: front-left: 26214").replace("Mute: no\n\tMute: yes", "Mute: yes");
        let with = |sinks: &'static str| {
            let mut programs = usual();
            programs[1].2 = sinks;
            programs
        };
        let r = &first(&with(Box::leak(muted.into_boxed_str())))[0];
        assert!(r.status == Mark::Warn && r.summary.ends_with("but that is muted") && r.fix.as_ref().unwrap().id == "sound-on", "{r:?}");
        let quiet = SINKS.replace("26214 /  40%", "2000 /  3%");
        assert!(first(&with(Box::leak(quiet.into_boxed_str())))[0].summary.contains("only 3 %"));
        assert!(first(&with(""))[0].summary.contains("knows no device"));
        assert!(first(&[("pactl", 1, "")])[0].summary.contains("doesn't answer"));
        assert!(first(&[])[0].summary.contains("are missing"));
    }

    #[test]
    fn why_the_microphone_is_silent() {
        let (pc, _folder) = pretend(&usual());
        let all = check_input(&pc, &System::default());
        assert!(
            all.len() == 1 && all[0].summary == "USB Microphone Mono is in use, but muted" && all[0].fix.as_ref().unwrap().id == "mic-on",
            "{all:?}"
        );
    }

    #[test]
    fn bluetooth_in_the_mode_for_calls() {
        let sinks = SINKS.replace("device.class = \"sound\"", "api.bluez5.codec = \"msbc\"\n\t\tapi.bluez5.profile = \"headset-head-unit\"");
        let found = devices(&sinks);
        assert!(found[1].calls && found[1].codec == "msbc" && !found[0].calls);
    }

    #[test]
    fn what_the_card_does() {
        let (pc, _folder) = pretend(&[]);
        assert!(cards_at_work(&pc).is_empty());
        pc.put("/proc/asound/card0/id", "PCH\n");
        pc.put(
            "/proc/asound/card0/pcm0p/sub0/hw_params",
            "access: MMAP_INTERLEAVED\nformat: S32_LE\nsubformat: STD\nchannels: 2\nrate: 48000 (48000/1)\nperiod_size: 1024\n",
        );
        pc.put("/proc/asound/card0/pcm1c/sub0/hw_params", "closed\n");
        assert_eq!(cards_at_work(&pc), ["PCH: plays, 48000 Hz, S32_LE"]);
    }
}
