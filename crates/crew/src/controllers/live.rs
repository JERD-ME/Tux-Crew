// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The buttons and sticks of a controller while somebody tries them, and whether its sticks rest in the middle when nobody touches them.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crew_base::pads::Pad;
use crew_base::text::reason;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};

use crate::pc::Pc;

const KEY: u16 = 1;
const TURN: u16 = 3;
const RUMBLE: u16 = 0x15;
/// The pad left, right, up and down, as two axes.
pub const HAT: (u16, u16) = (0x10, 0x11);

/// So many directions of a stick are told apart.
pub const DIRECTIONS: usize = 24;
/// So long it is watched while nobody touches it.
pub const REST: Duration = Duration::from_secs(3);

/// Below the first, hardly any game notices. Above the second, it goes beyond what many games leave out around the middle: with controllers for the
/// Xbox, that is about a quarter of the way.
const GOOD: f32 = 0.08;
const DRIFTS: f32 = 0.2;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Axis {
    pub value: i32,
    pub least: i32,
    pub most: i32,
}

impl Axis {
    /// From 0 at one end to 1 at the other.
    pub fn part(&self) -> f32 {
        let whole = (f64::from(self.most) - f64::from(self.least)).max(1.0);
        ((f64::from(self.value) - f64::from(self.least)) / whole).clamp(0.0, 1.0) as f32
    }

    /// From -1 over 0 in the middle to 1.
    pub fn turned(&self) -> f32 {
        self.part() * 2.0 - 1.0
    }
}

/// Which axes belong together, by what drivers make of controllers.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Layout {
    pub sticks: Vec<(u16, u16)>,
    /// Left and right.
    pub triggers: Vec<u16>,
    pub hat: bool,
    pub others: Vec<u16>,
}

pub fn layout(pad: &Pad) -> Layout {
    let [x, y, z, rx, ry, rz, gas, brake] = [0, 1, 2, 3, 4, 5, 9, 10];
    let has = |n: u16| pad.axes.has(n);
    let both = |(a, b): (u16, u16)| has(a) && has(b);
    let mut made = Layout { hat: both(HAT), ..Layout::default() };
    if both((x, y)) {
        made.sticks.push((x, y));
    }
    if pad.keys.has(0x130) {
        // one for playing with both hands, and not a flight stick or a wheel
        if both((rx, ry)) {
            made.sticks.push((rx, ry));
            made.triggers = vec![z, rz];
        } else if both((z, rz)) {
            made.sticks.push((z, rz));
            made.triggers = vec![brake, gas];
        }
        made.triggers.retain(|n| has(*n));
    }
    let used = |n: &u16| made.sticks.iter().any(|(a, b)| a == n || b == n) || made.triggers.contains(n) || [HAT.0, HAT.1].contains(n);
    made.others = pad.axes.all().filter(|n| *n < 0x20 && !used(n)).collect();
    made
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Good,
    /// Games that react to the smallest movement can notice it.
    Slight,
    Drifts,
    /// Somebody moved it meanwhile.
    Moved,
}

/// One stick, or one trigger, while nobody touches it.
#[derive(Debug, Clone, PartialEq)]
pub struct Resting {
    /// The axes. A trigger has only one.
    pub axes: (u16, Option<u16>),
    /// How far from where it should be, as a part of the way to the edge.
    pub off: f32,
    /// How far it went to and fro.
    pub wobble: f32,
    pub verdict: Verdict,
}

#[derive(Debug, Clone, Default)]
struct Watched {
    began: Option<Instant>,
    /// The least, the most, the sum and the number of what was seen.
    axes: BTreeMap<u16, (f32, f32, f64, u32)>,
    /// Pressed all the time.
    pressed: Option<BTreeSet<u16>>,
}

/// What is known of a controller right now.
#[derive(Debug, Clone, Default)]
pub struct Now {
    pub pressed: BTreeSet<u16>,
    /// All that were pressed since the test began.
    pub tried: BTreeSet<u16>,
    pub axes: BTreeMap<u16, Axis>,
    /// How far each stick has gone in each direction, beginning at the right and going round downwards.
    pub reach: BTreeMap<u16, [f32; DIRECTIONS]>,
    layout: Layout,
    watched: Watched,
    /// How the sticks and triggers rested, and the buttons that were pressed all the time.
    pub result: Option<(Vec<Resting>, BTreeSet<u16>)>,
    /// It isn't connected any more.
    pub gone: bool,
}

impl Now {
    /// An event of the kernel.
    fn hears(&mut self, kind: u16, code: u16, value: i32) {
        match kind {
            KEY if value == 0 => {
                self.pressed.remove(&code);
            }
            KEY => {
                self.pressed.insert(code);
                self.tried.insert(code);
            }
            TURN => {
                if let Some(axis) = self.axes.get_mut(&code) {
                    axis.value = value;
                }
            }
            0 if code == 0 => self.reaches(), // both axes of a stick are there now
            _ => {}
        }
    }

    pub fn stick(&self, (a, b): (u16, u16)) -> (f32, f32) {
        let turned = |n| self.axes.get(&n).map_or(0.0, Axis::turned);
        (turned(a), turned(b))
    }

    fn reaches(&mut self) {
        for stick in self.layout.sticks.clone() {
            let (x, y) = self.stick(stick);
            let round = y.atan2(x).rem_euclid(std::f32::consts::TAU) / std::f32::consts::TAU;
            let direction = (round * DIRECTIONS as f32).round() as usize % DIRECTIONS;
            let far = &mut self.reach.entry(stick.0).or_insert([0.0; DIRECTIONS])[direction];
            *far = far.max(x.hypot(y));
        }
    }

    /// The shortest way to the edge, once the stick has been in all directions.
    pub fn shortest(&self, stick: (u16, u16)) -> Option<f32> {
        let reach = self.reach.get(&stick.0)?;
        let least = reach.iter().copied().fold(f32::MAX, f32::min);
        (least > 0.5).then_some(least)
    }

    pub fn is_watched(&self) -> bool {
        self.watched.began.is_some()
    }

    fn watch(&mut self, at: Instant) {
        self.result = None;
        self.watched = Watched { began: Some(at), ..Watched::default() };
    }

    /// Looks at everything once more while nobody should touch it.
    fn sample(&mut self, at: Instant) {
        let Some(began) = self.watched.began else { return };
        for (n, axis) in &self.axes {
            let now = axis.turned();
            let (least, most, sum, count) = self.watched.axes.entry(*n).or_insert((now, now, 0.0, 0));
            *least = least.min(now);
            *most = most.max(now);
            *sum += f64::from(now);
            *count += 1;
        }
        let pressed = &self.pressed;
        self.watched.pressed.get_or_insert_with(|| pressed.clone()).retain(|n| pressed.contains(n));
        if at.duration_since(began) >= REST {
            let watched = std::mem::take(&mut self.watched);
            self.result = Some((self.judge(&watched), watched.pressed.unwrap_or_default()));
        }
    }

    fn judge(&self, watched: &Watched) -> Vec<Resting> {
        let of = |n: &u16| watched.axes.get(n).map(|(least, most, sum, count)| ((*sum / f64::from(*count).max(1.0)) as f32, most - least));
        let mut all = vec![];
        for (a, b) in &self.layout.sticks {
            let (Some((x, dx)), Some((y, dy))) = (of(a), of(b)) else { continue };
            let (off, wobble) = (x.hypot(y), dx.max(dy));
            let verdict = match off + wobble / 2.0 {
                _ if wobble > 0.3 => Verdict::Moved,
                far if far <= GOOD => Verdict::Good,
                far if far <= DRIFTS => Verdict::Slight,
                _ => Verdict::Drifts,
            };
            all.push(Resting { axes: (*a, Some(*b)), off, wobble, verdict });
        }
        for n in &self.layout.triggers {
            let Some((at, wobble)) = of(n) else { continue };
            let (off, wobble) = ((at + 1.0) / 2.0, wobble / 2.0); // a trigger rests at its end
            let verdict = match off {
                _ if wobble > 0.15 => Verdict::Moved,
                off if off <= 0.03 => Verdict::Good,
                off if off <= 0.1 => Verdict::Slight,
                _ => Verdict::Drifts,
            };
            all.push(Resting { axes: (*n, None), off, wobble, verdict });
        }
        all
    }
}

/// struct input_absinfo of the kernel.
#[repr(C)]
#[derive(Default)]
struct About {
    value: i32,
    least: i32,
    most: i32,
    rest: [i32; 3],
}

fn axis(file: &File, n: u16) -> Option<Axis> {
    let mut about = About::default();
    let request = nix::request_code_read!(b'E', 0x40 + n, size_of::<About>());
    // SAFETY: the kernel writes at most this struct, and it lives as long as the call.
    let code = unsafe { libc::ioctl(file.as_raw_fd(), request as _, &mut about) };
    if code >= 0 {
        return Some(Axis { value: about.value, least: about.least, most: about.most });
    }
    #[cfg(any(test, feature = "testing"))]
    {
        // a pipe that stands in for a controller
        let (least, most) = match n {
            0 | 1 | 3 | 4 => (-32768, 32767),
            0x10 | 0x11 => (-1, 1),
            _ => (0, 1023),
        };
        Some(Axis { value: if least == -1 { 0 } else { (least + most + 1) / 2 * i32::from(least < 0) }, least, most })
    }
    #[cfg(not(any(test, feature = "testing")))]
    None
}

/// The buttons that are pressed.
fn pressed(file: &File) -> BTreeSet<u16> {
    let mut bits = [0u8; 96];
    let request = nix::request_code_read!(b'E', 0x18, size_of::<[u8; 96]>());
    // SAFETY: the kernel writes at most so many bytes, and they live as long as the call.
    if unsafe { libc::ioctl(file.as_raw_fd(), request as _, bits.as_mut_ptr()) } < 0 {
        return BTreeSet::new();
    }
    (0..bits.len() as u16 * 8).filter(|n| bits[usize::from(n / 8)] >> (n % 8) & 1 == 1).collect()
}

/// struct ff_effect of the kernel, for a rumble.
#[repr(C)]
struct Effect {
    kind: u16,
    number: i16,
    direction: u16,
    trigger: [u16; 2],
    length: u16,
    delay: u16,
    rest: [u64; 4],
}

/// Follows a controller until it is dropped.
pub struct Live {
    now: Arc<Mutex<Now>>,
    ended: Arc<AtomicBool>,
    /// None: it can only be read.
    writes: Option<File>,
    effect: i16,
}

fn locked(now: &Mutex<Now>) -> MutexGuard<'_, Now> {
    now.lock().unwrap_or_else(|e| e.into_inner())
}

/// All as it is now. After this, the kernel only says what changes.
fn look(file: &File, pad: &Pad, now: &mut Now) {
    now.axes = pad.axes.all().filter_map(|n| Some((n, axis(file, n)?))).collect();
    now.pressed = pressed(file);
}

fn follow(mut file: File, pad: &Pad, shared: &Mutex<Now>, ended: &AtomicBool, woke: &dyn Fn()) {
    const LONG: usize = size_of::<libc::input_event>();
    let mut bytes = [0u8; LONG * 64];
    while !ended.load(Ordering::Relaxed) {
        let wait: u16 = if locked(shared).is_watched() { 15 } else { 100 };
        let mut fds = [PollFd::new(file.as_fd(), PollFlags::POLLIN)];
        let some = poll(&mut fds, PollTimeout::from(wait)).unwrap_or(0) > 0;
        let mut news = false;
        if some {
            match file.read(&mut bytes) {
                Ok(0) => {
                    locked(shared).gone = true;
                }
                Ok(n) => {
                    let mut now = locked(shared);
                    let mut lost = false;
                    for event in bytes[..n].as_chunks::<LONG>().0 {
                        let word = |at: usize| u16::from_ne_bytes([event[LONG - at], event[LONG - at + 1]]);
                        let value = i32::from_ne_bytes([event[LONG - 4], event[LONG - 3], event[LONG - 2], event[LONG - 1]]);
                        let (kind, code) = (word(8), word(6));
                        lost |= (kind, code) == (0, 3); // more came than the kernel could keep
                        now.hears(kind, code, value);
                    }
                    if lost {
                        look(&file, pad, &mut now);
                    }
                    news = true;
                }
                Err(e) if [ErrorKind::WouldBlock, ErrorKind::Interrupted].contains(&e.kind()) => {}
                Err(_) => locked(shared).gone = true,
            }
        }
        let mut now = locked(shared);
        if now.is_watched() {
            now.sample(Instant::now());
            news = true;
        }
        let gone = now.gone;
        drop(now);
        if news || gone {
            woke();
        }
        if gone {
            return;
        }
    }
}

impl Live {
    /// woke: called when something has changed.
    pub fn open(pc: &Pc, pad: &Pad, woke: impl Fn() + Send + 'static) -> Result<Live, String> {
        let path = pc.path(format!("/dev/input/{}", pad.event));
        let open = |write: bool| OpenOptions::new().read(true).write(write).custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC).open(&path);
        let writes = open(true).ok();
        let file = match &writes {
            Some(file) => file.try_clone(),
            None => open(false),
        };
        let file = file.map_err(|e| reason(&e))?;
        let mut now = Now { layout: layout(pad), ..Now::default() };
        look(&file, pad, &mut now);
        let (now, ended) = (Arc::new(Mutex::new(now)), Arc::new(AtomicBool::new(false)));
        let (shared, end, pad) = (now.clone(), ended.clone(), pad.clone());
        std::thread::Builder::new().name("controller".into()).spawn(move || follow(file, &pad, &shared, &end, &woke)).map_err(|e| reason(&e))?;
        Ok(Live { now, ended, writes, effect: -1 })
    }

    pub fn now(&self) -> Now {
        locked(&self.now).clone()
    }

    /// Watches it for a moment, while nobody should touch it.
    pub fn rest(&self) {
        locked(&self.now).watch(Instant::now());
    }

    pub fn can_rumble(&self) -> bool {
        self.writes.is_some()
    }

    /// Lets it shake for a second.
    pub fn rumble(&mut self) -> Result<(), String> {
        let Some(file) = &mut self.writes else { return Err(String::new()) };
        let strong = u64::from_ne_bytes([0xff, 0xbf, 0xff, 0xbf, 0, 0, 0, 0]); // the heavy and the light motor, each three quarters
        let mut effect = Effect { kind: 0x50, number: self.effect, direction: 0, trigger: [0, 0], length: 1000, delay: 0, rest: [strong, 0, 0, 0] };
        let request = nix::request_code_write!(b'E', 0x80, size_of::<Effect>());
        // SAFETY: the struct has the layout that the kernel expects, and lives as long as the call, which writes its number into it.
        if unsafe { libc::ioctl(file.as_raw_fd(), request as _, &mut effect) } < 0 {
            return Err(reason(&std::io::Error::last_os_error()));
        }
        self.effect = effect.number;
        let mut event = vec![0u8; size_of::<libc::input_event>() - 8];
        event.extend(RUMBLE.to_ne_bytes());
        event.extend(effect.number.to_ne_bytes());
        event.extend(1i32.to_ne_bytes());
        file.write_all(&event).map_err(|e| reason(&e))
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.ended.store(true, Ordering::Relaxed);
    }
}

/// A pipe that stands in for a controller.
#[cfg(any(test, feature = "testing"))]
pub mod made_up {
    use super::*;

    pub struct Pretended(File);

    impl Pretended {
        pub fn new(pc: &Pc, event: &str) -> Pretended {
            let path = pc.path(format!("/dev/input/{event}"));
            std::fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
            nix::unistd::mkfifo(&path, nix::sys::stat::Mode::from_bits_truncate(0o600)).expect("a pipe");
            Pretended(OpenOptions::new().read(true).write(true).open(path).expect("a pipe"))
        }

        pub fn says(&mut self, kind: u16, code: u16, value: i32) {
            let mut event = vec![0u8; size_of::<libc::input_event>() - 8];
            event.extend(kind.to_ne_bytes());
            event.extend(code.to_ne_bytes());
            event.extend(value.to_ne_bytes());
            self.0.write_all(&event).expect("a pipe");
        }

        pub fn presses(&mut self, button: u16) {
            self.says(KEY, button, 1);
        }

        pub fn lets_go(&mut self, button: u16) {
            self.says(KEY, button, 0);
        }

        /// Both axes of a stick, or a trigger.
        pub fn turns(&mut self, axes: &[(u16, i32)]) {
            for (axis, value) in axes {
                self.says(TURN, *axis, *value);
            }
            self.says(0, 0, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crew_base::pads;

    fn xbox() -> Pad {
        pads::parse(pads::made_up::DEVICES).remove(0)
    }

    fn at_rest(values: &[(u16, i32)]) -> Now {
        let axis = |n: u16| if [2, 5].contains(&n) { Axis { value: 0, least: 0, most: 1023 } } else { Axis { value: 0, least: -32768, most: 32767 } };
        let mut now = Now { layout: layout(&xbox()), axes: [0, 1, 2, 3, 4, 5].map(|n| (n, axis(n))).into(), ..Now::default() };
        for (n, value) in values {
            now.hears(TURN, *n, *value);
        }
        now
    }

    #[test]
    fn what_belongs_together() {
        let pad = xbox();
        assert_eq!(layout(&pad), Layout { sticks: vec![(0, 1), (3, 4)], triggers: vec![2, 5], hat: true, others: vec![] });
        let of = |keys: &str, axes: &str| {
            let said = format!(
                "I: Bus=0003 Vendor=1 Product=1 Version=1\nN: Name=\"x\"\nS: Sysfs=/devices/x/input/input1\nH: Handlers=event1\nB: KEY={keys}\nB: ABS={axes}\n"
            );
            layout(&pads::parse(&said).remove(0))
        };
        // the right stick as Z and RZ, and the triggers as pedals
        let other = of("7fdb000000000000 0 0 0 0", "30627");
        assert_eq!(other, Layout { sticks: vec![(0, 1), (2, 5)], triggers: vec![10, 9], hat: true, others: vec![] });
        // a flight stick that can be twisted
        let flight = of("fff00000000 0 0 0 0", "30063");
        assert_eq!(flight, Layout { sticks: vec![(0, 1)], triggers: vec![], hat: true, others: vec![5, 6] });
    }

    #[test]
    fn sticks_that_rest_in_the_middle_and_others() {
        let began = Instant::now();
        let watched = |now: &mut Now| {
            now.watch(began);
            now.sample(began);
            assert!(now.is_watched() && now.result.is_none());
            now.sample(began + REST);
            assert!(!now.is_watched());
            now.result.clone().unwrap()
        };
        let mut now = at_rest(&[(0, 900), (1, -700), (3, 9000), (4, -4000), (2, 0), (5, 60)]);
        now.hears(KEY, 0x130, 1);
        let (all, pressed) = watched(&mut now);
        let short: Vec<_> = all.iter().map(|one| (one.axes, one.verdict)).collect();
        use Verdict::*;
        assert_eq!(short, [((0, Some(1)), Good), ((3, Some(4)), Drifts), ((2, None), Good), ((5, None), Slight)]);
        assert!((all[1].off - 0.3).abs() < 0.01, "{:?}", all[1]);
        assert_eq!(pressed, [0x130].into());
        // moved meanwhile, and a button that was let go
        now.watch(began);
        now.sample(began);
        now.hears(TURN, 0, 30000);
        now.hears(KEY, 0x130, 0);
        now.sample(began + REST);
        let (all, pressed) = now.result.unwrap();
        assert_eq!((all[0].verdict, pressed.is_empty()), (Moved, true));
    }

    #[test]
    fn how_far_a_stick_goes() {
        let mut now = at_rest(&[]);
        assert_eq!(now.shortest((0, 1)), None);
        for n in 0..=DIRECTIONS {
            let round = n as f32 / DIRECTIONS as f32 * std::f32::consts::TAU;
            let far = if n == 6 { 0.8 } else { 1.0 } * 32767.0;
            now.hears(TURN, 0, (round.cos() * far) as i32);
            now.hears(TURN, 1, (round.sin() * far) as i32);
            now.hears(0, 0, 0);
        }
        assert!((now.shortest((0, 1)).unwrap() - 0.8).abs() < 0.05, "{:?}", now.reach);
        assert_eq!(now.shortest((3, 4)), None);
    }

    #[test]
    fn it_follows_a_controller() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        assert!(Live::open(&pc, &xbox(), || {}).is_err());
        let mut pad = made_up::Pretended::new(&pc, "event12");
        let woke = Arc::new(AtomicBool::new(false));
        let heard = woke.clone();
        let live = Live::open(&pc, &xbox(), move || heard.store(true, Ordering::Relaxed)).unwrap();
        pad.presses(0x130);
        pad.lets_go(0x130);
        pad.presses(0x131);
        pad.turns(&[(0, 32767)]);
        let end = Instant::now() + Duration::from_secs(10);
        while live.now().stick((0, 1)).0 < 0.9 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        let now = live.now();
        assert_eq!((now.pressed, now.tried), ([0x131].into(), [0x130, 0x131].into()));
        assert_eq!((now.gone, now.axes[&2].part()), (false, 0.0));
        assert!(woke.load(Ordering::Relaxed));
    }
}
