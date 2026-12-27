// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The pages about the displays: what the desktop does with them, and what they say about themselves (EDID).

use super::*;

/// The letters above 127 on the first PCs, which is how a monitor writes its name.
const LETTERS: &str =
    "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

/// Width, height and pictures per second.
type Mode = (u32, u32, u32);

fn little(bytes: &[u8]) -> u32 {
    bytes.iter().rev().fold(0, |n, b| n << 8 | u32::from(*b))
}

fn rate(clock: f64, dots: u32) -> u32 {
    (clock / f64::from(dots)).round_ties_even() as u32
}

/// A mode as the first block and the one for TVs describe it.
fn detailed(d: &[u8]) -> Option<Mode> {
    let [c0, c1, w0, hb0, w1, h0, vb0, h1, ..] = *d else { return None };
    let long = |low: u8, high: u8| u32::from(low) | u32::from(high) << 8;
    let (w, h) = (long(w0, w1 >> 4), long(h0, h1 >> 4));
    let (clock, dots) = (long(c0, c1) * 10_000, (w + long(hb0, w1 & 15)) * (h + long(vb0, h1 & 15)));
    (clock > 0 && dots > 0).then(|| (w, h, rate(clock.into(), dots)))
}

/// What the extra blocks add.
#[derive(Default)]
struct More {
    modes: Vec<Mode>,
    hdr: Vec<(&'static str, String)>,
    other: Vec<(&'static str, String)>,
}

impl More {
    /// CTA-861: TVs and most modern monitors
    fn tv(&mut self, block: &[u8]) {
        let details = usize::from(block[2]);
        let end = if details == 0 { 127 } else { details.min(127) };
        let mut at = 4;
        while at < end {
            let (size, tag) = (usize::from(block[at] & 31), block[at] >> 5);
            self.data(tag, &block[at + 1..(at + 1 + size).min(block.len())]);
            at += 1 + size;
        }
        if details > 0 {
            let timings = (details..110).step_by(18).map(|at| &block[at..at + 18]);
            self.modes.extend(timings.take_while(|d| d[0] != 0 || d[1] != 0).filter_map(detailed));
        }
    }

    fn data(&mut self, tag: u8, data: &[u8]) {
        let nits = |code: u8| 50.0 * 2f64.powf(f64::from(code) / 32.0);
        match (tag, data) {
            (7, [6, curves, rest @ ..]) => {
                let kinds = [(2, "HDR10 (PQ)"), (3, "HLG")].into_iter().filter(|(bit, _)| curves >> bit & 1 == 1).map(|(_, name)| name);
                self.hdr.push((word!("HDR formats"), joined(kinds, ", ")));
                let Some(peak) = rest.get(1).filter(|p| **p > 0).map(|p| nits(*p)) else { return };
                self.hdr.push((word!("Brightest small area"), format!("{peak:.0} nits")));
                if let Some(full) = rest.get(2).filter(|f| **f > 0) {
                    self.hdr.push((word!("Brightest full screen"), format!("{:.0} nits", nits(*full))));
                }
                if let Some(black) = rest.get(3) {
                    self.hdr.push(("Darkest black", format!("{:.4} nits", peak * (f64::from(*black) / 255.0).powi(2) / 100.0)));
                }
            }
            (7, [5, colors, ..]) => self.other.push(("Wide color (BT.2020)", yes(colors & 0xE0 != 0).into())),
            (3, [0x1a, 0, 0, _, _, low, high, ..]) if high > low => self.other.push(("FreeSync range", format!("{low} to {high} Hz"))),
            (3, [0xd8, 0x5d, 0xc4, _, _, _, _, _, low, high, ..]) if low & 63 > 0 => {
                let top = u32::from(low & 0xC0) << 2 | u32::from(*high);
                let to = if top > 0 { format!(" to {top} Hz") } else { String::new() };
                self.other.push(("HDMI variable refresh", format!("from {} Hz{to}", low & 63)));
            }
            _ => {}
        }
    }

    /// DisplayID: where fast modes live
    fn fast(&mut self, block: &[u8]) {
        let mut at = 5;
        while at + 3 <= 126 && (block[at] != 0 || block[at + 2] != 0) {
            let (tag, size) = (block[at], usize::from(block[at + 2]));
            if let 0x03 | 0x22 = tag {
                let unit = if tag == 0x03 { 10_000.0 } else { 1000.0 };
                for d in block[at + 3..(at + 3 + size).min(127)].chunks_exact(20) {
                    let [w, hb, h, vb] = [4, 6, 12, 14].map(|j| little(&d[j..j + 2]) + 1);
                    let dots = (w + hb).saturating_mul(h + vb);
                    self.modes.push((w, h, rate(f64::from(little(&d[..3]) + 1) * unit, dots)));
                }
            }
            at += 3 + size;
        }
    }
}

/// What a monitor says about itself: its name and the lines.
pub fn read_edid(raw: &[u8]) -> (String, Vec<Row>) {
    if raw.len() < 128 || raw[..8] != [0, 255, 255, 255, 255, 255, 255, 0] {
        return (String::new(), vec![]);
    }
    let code = u32::from(raw[8]) << 8 | u32::from(raw[9]);
    let maker: String = [10, 5, 0].iter().filter_map(|shift| char::from_u32((code >> shift & 31) + 64)).collect();
    let (mut name, mut serial, mut limits, mut first) = (String::new(), String::new(), String::new(), None);
    let mut more = More::default();
    let letter = |b: &u8| if b.is_ascii() { char::from(*b) } else { LETTERS.chars().nth(usize::from(*b) - 128).unwrap_or('?') };
    for d in raw[54..126].chunks_exact(18) {
        let words = || d[5..].split(|b| *b == b'\n').next().unwrap_or_default().iter().map(letter).collect::<String>().trim().to_string();
        match (d[0], d[1], d[3]) {
            (0, 0, 0xFC) => name = words(),
            (0, 0, 0xFF) => serial = words(),
            (0, 0, 0xFD) => {
                let extra = |on: bool| if on { 255 } else { 0 };
                limits = format!("{} to {} Hz", u32::from(d[5]) + extra(d[4] & 3 == 3), u32::from(d[6]) + extra(d[4] & 2 != 0));
            }
            (0, 0, _) => {}
            _ => {
                let mode = detailed(d);
                first = first.or(mode);
                more.modes.extend(mode);
            }
        }
    }
    for block in raw[128..].chunks_exact(128) {
        match block[0] {
            0x02 => more.tv(block),
            0x70 => more.fast(block),
            _ => {}
        }
    }

    let mode = |(w, h, hz): Mode| format!("{w} x {h} at {hz} Hz");
    let mut s = Section::new("");
    s.add("Model", &name);
    s.add("Maker code", &maker);
    s.add("Product code", format!("{:02X}{:02X}", raw[11], raw[10]));
    let number = Some(little(&raw[12..16])).filter(|n| *n > 0).map(|n| n.to_string()).unwrap_or_default();
    s.add_private("Serial number", if serial.is_empty() { number } else { serial });
    if raw[17] > 0 {
        let week = if (1..54).contains(&raw[16]) { format!("week {} of ", raw[16]) } else { String::new() };
        s.add("Made in", format!("{week}{}", 1990 + u32::from(raw[17])));
    }
    if raw[21] > 0 && raw[22] > 0 {
        let across = f64::from(raw[21]).hypot(raw[22].into()) / 2.54;
        s.add("Size", format!("{} x {} cm, {across:.1} inch", raw[21], raw[22]));
    }
    if raw[20] & 0x80 != 0 {
        let input = match raw[20] & 15 {
            1 => word!("Digital (DVI)"),
            2 | 3 => word!("Digital (HDMI)"),
            5 => word!("Digital (DisplayPort)"),
            _ => word!("Digital"),
        };
        s.add("Input", input);
        s.add("Color depth", Some(raw[20] >> 4 & 7).filter(|n| (1..7).contains(n)).map(|n| format!("{} bits", 4 + 2 * n)));
    }
    if raw[23] != 255 {
        s.add("Gamma", format!("{:.2}", f64::from(raw[23]) / 100.0 + 1.0));
    }
    s.add("Preferred mode", first.map(mode));
    s.add("Fastest listed mode", more.modes.iter().copied().max_by_key(|(w, h, hz)| (*hz, *w, *h)).map(mode));
    s.add("Refresh range", &limits);
    if more.hdr.is_empty() {
        more.other.push((word!("HDR formats"), word!("None reported").into()));
    }
    for (title, value) in more.hdr.into_iter().chain(more.other) {
        s.add(title, value);
    }
    s.add("Description format", format!("EDID {}.{}, {} bytes", raw[18], raw[19], raw.len()));
    (if name.is_empty() { maker } else { name }, s.rows)
}

/// KDE knows whether HDR and variable refresh are on. By plug: names and values.
fn kde_outputs(pc: &Pc) -> HashMap<String, Vec<(&'static str, String)>> {
    let out = crate::text::without_colours(&pc.run_for(10.0, ["kscreen-doctor", "-o"]).1);
    let mut found: HashMap<String, Vec<(&'static str, String)>> = HashMap::new();
    let mut now = String::new();
    for line in out.lines() {
        if let Some(rest) = line.strip_prefix("Output: ") {
            now = rest.split_whitespace().nth(1).unwrap_or_default().into();
            continue;
        }
        let Some((name, value)) = line.split_once(':').map(|(name, value)| (name.trim(), value.trim())) else { continue };
        let title = match name {
            "Vrr" => word!("Variable refresh"),
            "HDR" => "HDR",
            "Wide Color Gamut" => word!("Wide color"),
            "SDR brightness" => word!("SDR brightness"),
            "Scale" => word!("Scale"),
            "Color power preference" => word!("Color preference"),
            "ICC profile" => word!("Color profile"),
            "RgbRange" => word!("RGB range"),
            "Max bpc" => word!("Color depth in use"),
            _ => continue,
        };
        if !now.is_empty() && !value.is_empty() {
            found.entry(now.clone()).or_default().push((title, value.into()));
        }
    }
    found
}

fn add_picture(s: &mut Section, screen: &Screen) {
    let hz = if screen.hz > 0.0 { format!(" at {:.2} Hz", screen.hz) } else { String::new() };
    s.add("Picture", format!("{} x {}{hz}", screen.width, screen.height));
    s.add("Desktop scale", Some(screen.scale).filter(|scale| *scale > 0.0).map(|scale| format!("{:.0}%", scale * 100.0)));
    s.add("Main display", screen.main.map(yes));
}

pub fn display_pages(pc: &Pc, facts: &Facts) -> Vec<Page> {
    let (kde, mut screens) = (kde_outputs(pc), facts.screens.to_vec());
    let mut pages = vec![];
    let called = |name: &str, plug: &str| format!("{} ({plug})", if name.is_empty() { "Display" } else { name });
    for port in folder(&pc.path("/sys/class/drm")) {
        let port_name = name_of(&port);
        let Some((_, plug)) = port_name.split_once('-').filter(|_| text(&port.join("status")) == "connected") else { continue };
        let (name, mut rows) = read_edid(&std::fs::read(port.join("edid")).unwrap_or_default());
        let mut page = Page::new("Displays", called(&name, plug));
        let s = page.section("In use now");
        s.add("Connector", plug);
        let screen = screens.iter().position(|screen| screen.name == plug).map(|at| screens.remove(at));
        s.add("Turned on", yes(screen.is_some() || text(&port.join("enabled")) == "enabled"));
        if let Some(screen) = &screen {
            add_picture(s, screen);
        }
        let scaled = screen.as_ref().is_none_or(|screen| screen.scale > 0.0);
        for (title, value) in kde.get(plug).into_iter().flatten().filter(|(title, _)| *title != "Scale" || !scaled) {
            s.add(*title, value);
        }
        if rows.is_empty() {
            rows.push(Row { name: "Details".into(), value: NONE.into(), private: false });
        }
        page.section("From the monitor").rows = rows;
        let sizes = text(&port.join("modes"));
        page.section("Picture sizes").add("Sizes it accepts", once(sizes.split_whitespace()).join(", "));
        pages.push(page);
    }
    // The desktop sees these, /sys doesn't
    for screen in &screens {
        let mut page = Page::new("Displays", called(&screen.model, &screen.name));
        let s = page.section("In use now");
        add_picture(s, screen);
        s.add("Maker", &screen.maker);
        s.add_private("Serial number", &screen.serial);
        for (title, value) in kde.get(&screen.name).into_iter().flatten() {
            s.add(*title, value);
        }
        pages.push(page);
    }
    pages
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broken_descriptions() {
        assert_eq!(LETTERS.chars().count(), 128);
        assert_eq!(read_edid(b"short"), (String::new(), vec![]));
        let good = fake::edid();
        // Any byte can be wrong when a cable is bad
        for at in 8..good.len() {
            for wrong in [0, 0x7f, 0xff] {
                let mut raw = good.clone();
                raw[at] = wrong;
                read_edid(&raw);
            }
        }
        for size in 128..good.len() {
            read_edid(&good[..size]);
        }
    }

    #[test]
    fn a_screen_that_only_the_desktop_sees() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path());
        let screens =
            [Screen { name: "Virtual-1".into(), width: 1920, height: 1080, hz: 60.0, scale: 1.25, serial: "SN-1".into(), ..Screen::default() }];
        let system = System::default();
        let pages = display_pages(&pc, &Facts::new(&pc, &system, &screens, None));
        assert_eq!((pages.len(), pages[0].title.as_str()), (1, "Display (Virtual-1)"));
        assert_eq!(pages[0].value(None, "Desktop scale"), Some("125%"));
        assert!(pages[0].sections[0].rows.iter().any(|r| r.name == "Serial number" && r.private));
        assert_eq!(pages[0].value(None, "Main display"), None, "nobody said which one it is");
    }

    #[test]
    fn what_the_desktop_does_not_say_is_left_out() {
        let folder = tempfile::tempdir().unwrap();
        let pc = Pc::pretend(folder.path()).programs(&[("kscreen-doctor -o", 0, "Output: 1 DP-1\n  Scale: 1.5\n")]);
        pc.put("/sys/class/drm/card0-DP-1/status", "connected\n");
        let system = System::default();
        let mut screens = [Screen { name: "DP-1".into(), width: 1920, height: 1080, ..Screen::default() }];
        let pages = display_pages(&pc, &Facts::new(&pc, &system, &screens, None));
        let get = |pages: &[Page], name: &str| pages[0].value(None, name).map(String::from);
        assert_eq!(get(&pages, "Picture").as_deref(), Some("1920 x 1080"));
        assert_eq!((get(&pages, "Desktop scale"), get(&pages, "Scale").as_deref()), (None, Some("1.5")));
        screens[0].scale = 1.5;
        let pages = display_pages(&pc, &Facts::new(&pc, &system, &screens, None));
        assert_eq!((get(&pages, "Desktop scale").as_deref(), get(&pages, "Scale")), (Some("150%"), None));
    }
}
