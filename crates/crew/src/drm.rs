// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! How much every program uses AMD and Intel graphics cards.
//!
//! The kernel counts this for each program that has a card open, and shows it with the open file in /proc/<pid>/fdinfo. Only the owner of a
//! program may read that, so programs of other accounts and of the system are missing.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::hwinfo::{folder, name_of};
use crate::live::read_into;
use crate::pc::Pc;

/// Looking through all open files takes long, so there are so many seconds in between.
const EVERY: f64 = 10.0;

/// Does this part of a card work on videos?
pub fn is_video(engine: &str) -> bool {
    ["enc", "dec", "jpeg", "vpe", "video", "vcs", "vecs", "unified"].iter().any(|word| engine.contains(word))
}

/// What all programs together do with one card.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Use {
    /// Percent. Empty until there is something to compare with.
    pub engines: BTreeMap<String, f64>,
    /// The number of a process: percent of its busiest engine, bytes of memory.
    pub programs: BTreeMap<i32, (Option<f64>, u64)>,
}

impl Use {
    /// The busiest engine, of those for video or of the others.
    pub fn most(&self, video: bool) -> f64 {
        self.engines.iter().filter(|(name, _)| is_video(name) == video).map(|(_, share)| *share).fold(0.0, f64::max).min(100.0)
    }
}

/// The lines about the card in such a file, without the "drm-" in front.
pub fn parse(raw: &str) -> BTreeMap<&str, &str> {
    raw.lines().filter_map(|line| line.strip_prefix("drm-")?.split_once(':')).map(|(name, value)| (name, value.trim())).collect()
}

fn amount(value: &str) -> u64 {
    let mut words = value.split_whitespace();
    let number: u64 = words.next().and_then(|n| n.parse().ok()).unwrap_or(0);
    let unit = match words.next() {
        Some("KiB") => 1 << 10,
        Some("MiB") => 1 << 20,
        Some("GiB") => 1 << 30,
        _ => 1,
    };
    number.saturating_mul(unit)
}

/// On the card itself, or in the PC's own memory for graphics inside the processor.
pub fn memory(values: &BTreeMap<&str, &str>) -> u64 {
    const PLACES: [[&str; 2]; 2] = [["vram", "local"], ["system", "gtt"]];
    PLACES
        .iter()
        .map(|places| {
            // what is really there, then the older names for it
            let named = ["resident-", "memory-", "total-"].iter().find_map(|prefix| {
                let found: Vec<u64> =
                    values.iter().filter(|(k, _)| k.starts_with(prefix) && places.iter().any(|p| k.contains(p))).map(|(_, v)| amount(v)).collect();
                found.into_iter().reduce(u64::saturating_add)
            });
            named.unwrap_or(0)
        })
        .find(|sum| *sum > 0)
        .unwrap_or(0)
}

/// An open file of a program: its number there, and which device it is.
struct Open {
    pid: i32,
    file: String,
    node: String,
}

#[derive(Default)]
pub struct Clients {
    files: Vec<Open>,
    /// By card, client and engine: what it counted, what was possible, and when.
    before: HashMap<(String, String, String), (u64, u64, f64)>,
    /// When the programs were last searched for open cards.
    found: Option<f64>,
}

fn find(pc: &Pc, pids: &[i32]) -> Vec<Open> {
    let mut found = vec![];
    for &pid in pids {
        // it can have ended meanwhile, or belong to somebody else
        for file in std::fs::read_dir(pc.path(format!("/proc/{pid}/fd"))).into_iter().flatten().flatten() {
            let Ok(target) = std::fs::read_link(file.path()) else { continue };
            if target.starts_with("/dev/dri") {
                found.push(Open { pid, file: file.file_name().to_string_lossy().into_owned(), node: name_of(&target) });
            }
        }
    }
    found
}

impl Clients {
    /// For every card, by its address. The quiet ones are turned off, or could do so: with some drivers even these files keep a card awake.
    pub fn read(&mut self, pc: &Pc, pids: &[i32], quiet: &HashSet<String>) -> BTreeMap<String, Use> {
        let time = pc.steady();
        if self.found.is_none_or(|at| time - at >= EVERY) {
            self.files = find(pc, pids);
            self.found = Some(time);
        }
        let of_quiet = |node: &std::path::PathBuf| node.join("device").canonicalize().is_ok_and(|card| quiet.contains(&name_of(&card)));
        let nodes: HashSet<String> = match quiet.is_empty() {
            true => HashSet::new(),
            false => folder(&pc.path("/sys/class/drm")).iter().filter(|n| of_quiet(n)).map(|n| name_of(n)).collect(),
        };
        let (mut cards, mut now, mut seen, mut buffer) = (BTreeMap::<String, Use>::new(), HashMap::new(), HashSet::new(), Vec::new());
        let mut each: BTreeMap<(String, i32), (BTreeMap<String, f64>, u64)> = BTreeMap::new();
        for open in self.files.iter().filter(|open| !nodes.contains(&open.node)) {
            read_into(&pc.path(format!("/proc/{}/fdinfo/{}", open.pid, open.file)), &mut buffer);
            let (raw, when) = (String::from_utf8_lossy(&buffer), pc.steady());
            let values = parse(&raw);
            let get = |name: &str| values.get(name).copied().filter(|v| !v.is_empty());
            // the same one can be open several times, also in another program
            let (Some(card), Some(client)) = (get("pdev"), get("client-id")) else { continue };
            if !seen.insert((card.to_string(), client.to_string())) {
                continue;
            }
            let all = cards.entry(card.into()).or_default();
            let (engines, size) = each.entry((card.into(), open.pid)).or_default();
            *size = size.saturating_add(memory(&values));
            for (key, value) in &values {
                let Some((kind @ ("engine" | "cycles"), engine)) = key.split_once('-') else { continue };
                let number = |text: &str| text.split_whitespace().next().and_then(|n| n.parse::<u64>().ok());
                let Some(busy) = number(value).filter(|_| !engine.starts_with("capacity-")) else { continue };
                let cycles = kind == "cycles";
                let whole = if cycles { get(&format!("total-cycles-{engine}")).and_then(number).unwrap_or(0) } else { 0 };
                let key = (card.to_string(), client.to_string(), engine.to_string());
                if let Some((last_busy, last_whole, last_when)) = self.before.get(&key) {
                    let room = if cycles { whole.saturating_sub(*last_whole) as f64 } else { (when - last_when) * 1e9 };
                    if room > 0.0 && busy >= *last_busy {
                        let many = get(&format!("engine-capacity-{engine}")).and_then(number).unwrap_or(1).max(1);
                        let percent = 100.0 * (busy - last_busy) as f64 / room / many as f64;
                        *engines.entry(engine.into()).or_default() += percent;
                        *all.engines.entry(engine.into()).or_default() += percent;
                    }
                }
                now.insert(key, (busy, whole, when));
            }
        }
        self.before = now;
        for ((card, pid), (engines, size)) in each {
            let busiest = engines.into_values().reduce(f64::max).map(|share| share.min(100.0));
            cards.entry(card).or_default().programs.insert(pid, (busiest, size));
        }
        cards
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn which_memory_counts() {
        for (text, size) in [
            ("drm-total-vram: 9 MiB\ndrm-resident-vram: 5 MiB\ndrm-memory-vram: 7 MiB", 5 << 20),
            ("drm-memory-vram: 0 KiB\ndrm-memory-gtt: 4 KiB", 4096),
            ("drm-resident-local0: 1 GiB\ndrm-resident-system0: 3 GiB", 1 << 30),
            ("drm-total-gtt: 12", 12),
            ("drm-resident-vram: 0\ndrm-total-vram: 800 MiB", 0),
            ("drm-resident-vram: 0\ndrm-total-vram: 9 MiB\ndrm-resident-gtt: 7 KiB", 7168),
            ("", 0),
            ("drm-memory-vram:", 0),
        ] {
            assert_eq!(memory(&parse(text)), size, "{text}");
        }
    }
}
