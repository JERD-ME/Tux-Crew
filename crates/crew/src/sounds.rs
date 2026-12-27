// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Short sounds like those of an old terminal. All of them are computed here, no recording is used. Off until the user turns them on.

use std::f64::consts::TAU;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;
use std::thread::JoinHandle;

use crate::files::write_whole;
use crate::names;
use crate::pc::Pc;
use crate::settings::Settings;

pub const SETTING: &str = "sounds";
const RATE: u32 = 22050;
/// Of full scale: quieter than speech.
const LOUD: f64 = 0.12;
/// From the sound server that is there, else straight to the sound card.
const PLAYERS: [&str; 3] = ["paplay", "pw-play", "aplay"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    Start,
    /// A run waits for an answer.
    Ask,
    Done,
    Fail,
}

/// From this pitch to that one in Hz, seconds, how much of a square wave is in it, and how strong: ears hear low tones less.
type Tone = (f64, f64, f64, f64, f64);

const fn pause(seconds: f64) -> Tone {
    (0.0, 0.0, seconds, 0.0, 0.0)
}

impl Sound {
    pub const ALL: [Sound; 4] = [Sound::Start, Sound::Ask, Sound::Done, Sound::Fail];

    fn word(self) -> &'static str {
        match self {
            Sound::Start => "start",
            Sound::Ask => "ask",
            Sound::Done => "done",
            Sound::Fail => "fail",
        }
    }

    fn tones(self) -> &'static [Tone] {
        const START: [Tone; 6] = [
            (58.0, 58.0, 0.10, 0.2, 1.0),
            (196.0, 392.0, 0.16, 0.5, 1.0),
            pause(0.05),
            (784.0, 784.0, 0.07, 0.6, 1.0),
            pause(0.03),
            (1047.0, 1047.0, 0.12, 0.6, 1.0),
        ];
        const ASK: [Tone; 3] = [(784.0, 784.0, 0.05, 0.6, 1.0), pause(0.09), (784.0, 784.0, 0.05, 0.6, 1.0)];
        const DONE: [Tone; 3] = [(659.0, 659.0, 0.07, 0.6, 1.0), pause(0.03), (988.0, 988.0, 0.14, 0.6, 1.0)];
        const FAIL: [Tone; 3] = [(311.0, 311.0, 0.14, 0.9, 1.5), pause(0.05), (233.0, 233.0, 0.24, 0.9, 2.0)];
        match self {
            Sound::Start => &START,
            Sound::Ask => &ASK,
            Sound::Done => &DONE,
            Sound::Fail => &FAIL,
        }
    }
}

pub fn chosen(settings: &Settings) -> bool {
    settings.on(SETTING, false)
}

/// They belong to the old computer. retro: does the app look like one?
pub fn wanted(settings: &Settings, retro: bool) -> bool {
    retro && chosen(settings)
}

pub fn possible(pc: &Pc) -> bool {
    PLAYERS.iter().any(|player| pc.have(player))
}

fn samples(sound: Sound) -> Vec<i16> {
    let (mut out, mut turn) = (Vec::new(), 0.0);
    for (low, high, seconds, hard, strong) in sound.tones() {
        let n = (f64::from(RATE) * seconds) as u32;
        for i in 0..n {
            turn += (low + (high - low) * f64::from(i) / f64::from(n)) / f64::from(RATE);
            let sine = (TAU * turn).sin();
            let edge = (f64::from(i) / 60.0).min(f64::from(n - i) / 200.0).min(1.0); // without it every tone would begin and end with a crack
            let height = sine * (1.0 - hard) + (4.0 * sine).tanh() * hard;
            out.push(if *low == 0.0 { 0 } else { (f64::from(i16::MAX) * LOUD * strong * edge * height) as i16 });
        }
    }
    out
}

/// As a WAV file: one channel, 16 bits.
fn wave(samples: &[i16]) -> Vec<u8> {
    let size = 2 * samples.len() as u32;
    let mut out = Vec::with_capacity(44 + size as usize);
    out.extend(b"RIFF");
    out.extend((36 + size).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend([1u16, 1].map(u16::to_le_bytes).concat()); // plain numbers, one channel
    out.extend([RATE, 2 * RATE].map(u32::to_le_bytes).concat());
    out.extend([2u16, 16].map(u16::to_le_bytes).concat());
    out.extend(b"data");
    out.extend(size.to_le_bytes());
    out.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    out
}

fn file(pc: &Pc, sound: Sound) -> io::Result<PathBuf> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _held = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let path = names::runtime(pc).join(format!("{}-{}-{}.wav", names::ID, names::VERSION, sound.word()));
    if !path.exists() {
        write_whole(&path, wave(&samples(sound)))?;
    }
    Ok(path)
}

/// Doesn't wait for the end. A PC without sound stays silent.
pub fn play(pc: &Pc, settings: &Settings, retro: bool, sound: Sound) -> Option<JoinHandle<bool>> {
    if !wanted(settings, retro) || !possible(pc) {
        return None;
    }
    let pc = pc.clone();
    Some(std::thread::spawn(move || run(&pc, sound)))
}

/// With the first player that works.
fn run(pc: &Pc, sound: Sound) -> bool {
    let Ok(path) = file(pc, sound) else { return false };
    PLAYERS.iter().filter(|player| pc.have(player)).any(|player| {
        let mut command = vec![player.as_ref(), path.as_os_str()];
        if *player == "aplay" {
            command.insert(1, "-q".as_ref());
        }
        pc.run_for(10.0, command).0 == 0
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    /// A PC with these players, of which some work, and what was played.
    fn bench(there: &'static [&str], work: &'static [&str]) -> (Pc, Arc<Mutex<Vec<String>>>, tempfile::TempDir) {
        let folder = tempfile::tempdir().unwrap();
        let played = Arc::new(Mutex::new(Vec::new()));
        let list = played.clone();
        let pc = Pc::pretend(folder.path()).answers(move |cmd| {
            let player = cmd.iter().find(|word| **word != "have").filter(|word| there.contains(word))?;
            if cmd.len() > 1 && cmd[0] != "have" {
                list.lock().unwrap().push(cmd[..cmd.len() - 1].join(" "));
            }
            Some((i32::from(!work.contains(player)), String::new()))
        });
        (pc, played, folder)
    }

    #[test]
    fn all_are_short_and_quiet() {
        let (pc, _, _folder) = bench(&[], &[]);
        for sound in Sound::ALL {
            let bytes = std::fs::read(file(&pc, sound).unwrap()).unwrap();
            let number = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            assert_eq!((&bytes[..4], &bytes[8..16], &bytes[36..40]), (&b"RIFF"[..], &b"WAVEfmt "[..], &b"data"[..]));
            assert_eq!((number(4), number(40)), (bytes.len() as u32 - 8, bytes.len() as u32 - 44));
            assert_eq!((bytes[22], bytes[34], number(24), number(28)), (1, 16, RATE, 2 * RATE));
            let data: Vec<i16> = bytes[44..].chunks(2).map(|two| i16::from_le_bytes([two[0], two[1]])).collect();
            assert!((data.len() as f64 / f64::from(RATE)) < 0.7, "{sound:?}");
            let loudest = data.iter().map(|s| s.unsigned_abs()).max().unwrap();
            assert!((1001..=8200).contains(&loudest), "{sound:?} {loudest}");
            assert!(data[0].abs() < 200 && data[data.len() - 1].abs() < 200); // no crack at the start and the end
        }
    }

    #[test]
    fn the_tones_are_those_of_the_older_version() {
        let start = samples(Sound::Start);
        let all: u32 = start.iter().map(|s| u32::from(s.unsigned_abs())).sum();
        assert!(start.len() == 11685 && all.abs_diff(27_966_049) < 100, "{all}");
    }

    /// How loud a tone is to an ear, in decibels: its overtones, each weighted with the curve A of IEC 61672.
    fn heard((pitch, _, _, hard, strong): Tone) -> f64 {
        let curve = |f: f64| {
            let f = f * f;
            let low = (f + 20.6_f64.powi(2)) * ((f + 107.7_f64.powi(2)) * (f + 737.9_f64.powi(2))).sqrt();
            1.2589 * 12194_f64.powi(2) * f * f / (low * (f + 12194_f64.powi(2)))
        };
        let shape = |i: usize| {
            let sine = (TAU * i as f64 / 400.0).sin();
            LOUD * strong * (sine * (1.0 - hard) + (4.0 * sine).tanh() * hard)
        };
        let part = |k: f64| (0..400).map(|i| shape(i) * (TAU * k * i as f64 / 400.0).sin()).sum::<f64>() / 200.0 * curve(k * pitch);
        let all: f64 = (1..).map(f64::from).take_while(|k| k * pitch < f64::from(RATE) / 2.0).map(|k| part(k).powi(2) / 2.0).sum();
        10.0 * all.log10()
    }

    #[test]
    fn one_is_as_loud_as_the_other() {
        for sound in Sound::ALL {
            let loudest = sound.tones().iter().filter(|t| t.0 > 0.0).map(|t| heard(*t)).fold(f64::MIN, f64::max);
            assert!((-22.0..=-19.0).contains(&loudest), "{sound:?} {loudest}");
        }
    }

    #[test]
    fn the_first_player_that_works() {
        let (pc, played, _folder) = bench(&["paplay", "pw-play", "aplay"], &["pw-play"]);
        assert!(run(&pc, Sound::Done));
        assert_eq!(*played.lock().unwrap(), ["paplay", "pw-play"]);
        let (pc, played, _folder) = bench(&["paplay", "pw-play", "aplay"], &[]);
        assert!(!run(&pc, Sound::Done));
        assert_eq!(*played.lock().unwrap(), ["paplay", "pw-play", "aplay -q"]);
        let (pc, _, _folder) = bench(&[], &[]);
        assert!(!possible(&pc) && !run(&pc, Sound::Done));
    }

    #[test]
    fn silent_until_it_is_turned_on() {
        let (pc, played, _folder) = bench(&["aplay"], &["aplay"]);
        let settings = Settings::of(&pc);
        assert!(play(&pc, &settings, true, Sound::Done).is_none());
        settings.turn(SETTING, true);
        assert!(play(&pc, &settings, false, Sound::Done).is_none());
        assert!(played.lock().unwrap().is_empty());
        assert!(play(&pc, &settings, true, Sound::Done).unwrap().join().unwrap());
    }
}
