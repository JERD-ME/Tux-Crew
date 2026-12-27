// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The menu on the left: pages in sections that open and close, in the order in which they were added.

use std::collections::BTreeSet;

use crew::settings::Settings;
use crew::tr;
use egui::{Key, Modifiers, Rect, Response, Ui, Vec2, pos2};

use crate::look::{Look, worn};
use crate::rows::{name_in, page_name};
use crate::{kit, logo};

const OPEN: &str = "menu-open";
/// The whole menu is folded away.
pub const FOLDED: &str = "menu-folded";
const ARROW: f32 = 12.0;
const HEAD: f32 = 26.0;

/// What was chosen in the menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Chosen {
    Section,
    /// Also the one that is open already.
    Page,
}

/// The pages of the app, each with its section. Without one, a page stands alone.
pub struct Menu {
    pages: Vec<(&'static str, &'static str)>, // section, page
    open: BTreeSet<String>,
    here: usize,
    reveal: bool, // the page that is open has to come into view
}

impl Menu {
    pub fn new(settings: &Settings, pages: Vec<(&'static str, &'static str)>) -> Menu {
        let open = settings.get(OPEN).map_or_else(|| ["DOCTOR".to_string()].into(), |v| v.split(',').map(String::from).collect());
        let mut menu = Menu { pages, open, here: 0, reveal: false };
        menu.go(settings, 0);
        menu
    }

    pub fn page(&self) -> &'static str {
        self.pages[self.here].1
    }

    /// Section and page of each, from top to bottom.
    pub fn pages(&self) -> &[(&'static str, &'static str)] {
        &self.pages
    }

    pub fn section(&self) -> &'static str {
        self.pages[self.here].0
    }

    pub fn has(&self, page: &str) -> bool {
        self.pages.iter().any(|p| p.1 == page)
    }

    /// Goes to a page, and opens the section that it is in.
    pub fn go_to(&mut self, settings: &Settings, page: &str) {
        if let Some(n) = self.pages.iter().position(|p| p.1 == page) {
            self.go(settings, n);
        }
    }

    pub fn step(&mut self, settings: &Settings, by: isize) {
        self.go(settings, (self.here as isize + by).rem_euclid(self.pages.len() as isize) as usize);
    }

    fn go(&mut self, settings: &Settings, n: usize) {
        self.here = n;
        self.reveal = true;
        self.turn(settings, self.pages[n].0, true);
    }

    fn turn(&mut self, settings: &Settings, section: &str, on: bool) {
        if section.is_empty() || self.open.contains(section) == on {
            return;
        }
        if on {
            self.open.insert(section.into());
        } else {
            self.open.remove(section);
        }
        settings.set(OPEN, &self.open.iter().cloned().collect::<Vec<_>>().join(","));
    }

    /// As wide as its longest name, with room for the scroll bar.
    pub fn width(&self, ui: &Ui) -> f32 {
        let look = worn(ui);
        let of = |(section, page): &(&str, &str)| {
            let (head, name) = (page_name(&look, section), page_name(&look, page));
            kit::row_width(ui, &head, before_head(&look)).max(kit::row_width(ui, &format!("{}{name}", sign(&look, true)), before_page(&look)))
        };
        let bar = ui.spacing().scroll.allocated_width();
        (self.pages.iter().map(of).fold(0.0, f32::max) + bar + 4.0).ceil()
    }

    pub fn show(&mut self, ui: &mut Ui, settings: &Settings) -> Option<Chosen> {
        let look = worn(ui);
        let mut lines: Vec<(Response, Option<&'static str>, usize)> = vec![]; // with the section, or the number of the page
        ui.spacing_mut().item_spacing.y = 0.0;
        for n in 0..self.pages.len() {
            let (section, page) = self.pages[n];
            let opened = self.open.contains(section);
            if !section.is_empty() && self.pages[..n].iter().all(|p| p.0 != section) {
                let inside = self.section() == section && !opened;
                lines.push((self.head(ui, &look, section, section, Some(opened), inside), Some(section), n));
            }
            if section.is_empty() {
                lines.push((self.head(ui, &look, page, page, None, n == self.here), None, n));
            } else if opened {
                let name = format!("{}{}", sign(&look, n == self.here), page_name(&look, page));
                lines.push((kit::row(ui, n == self.here, &name, before_page(&look)), None, n));
            }
        }
        if std::mem::take(&mut self.reveal)
            && let Some((response, ..)) = lines.iter().find(|(_, section, n)| section.is_none() && *n == self.here)
        {
            response.scroll_to_me(None);
        }
        let mut chosen = None;
        for (response, section, n) in &lines {
            if response.clicked() {
                response.request_focus();
                match section {
                    Some(name) => self.turn(settings, name, !self.open.contains(*name)),
                    None => self.go(settings, *n),
                }
                chosen = Some(if section.is_some() { Chosen::Section } else { Chosen::Page });
            }
        }
        self.keys(ui, settings, &lines);
        chosen
    }

    /// The arrows go up and down, and to the sides they open and close a section.
    fn keys(&mut self, ui: &Ui, settings: &Settings, lines: &[(Response, Option<&'static str>, usize)]) {
        let Some(at) = lines.iter().position(|l| l.0.has_focus()) else { return };
        ui.memory_mut(|m| {
            let filter = egui::EventFilter { vertical_arrows: true, horizontal_arrows: true, ..Default::default() };
            m.set_focus_lock_filter(lines[at].0.id, filter);
        });
        let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        let to = |n: usize| lines[n].0.request_focus();
        let next = at as isize + isize::from(pressed(Key::ArrowDown)) - isize::from(pressed(Key::ArrowUp));
        if let Some((response, section, page)) = lines.get(usize::try_from(next).unwrap_or(at)).filter(|_| next != at as isize) {
            response.request_focus();
            if section.is_none() {
                self.go(settings, *page); // a section only opens when asked to
            }
        }
        let (left, right) = (pressed(Key::ArrowLeft), pressed(Key::ArrowRight));
        match lines[at].1 {
            Some(section) if left || right => self.turn(settings, section, right),
            None if left => {
                if let Some(head) = (0..at).rev().find(|n| lines[*n].1 == Some(self.pages[lines[at].2].0)) {
                    to(head);
                }
            }
            _ => {}
        }
    }

    /// A section, or a page that stands alone: with an arrow, and on the old screen the head of the one who works there.
    fn head(&self, ui: &mut Ui, look: &Look, name: &str, art: &str, opened: Option<bool>, chosen: bool) -> Response {
        let before = before_head(look);
        let sign = if chosen && look.retro { "> " } else { "" };
        let top = ui.cursor().top();
        let least = if look.retro { look.px(HEAD + 2.0) } else { 0.0 };
        let response = kit::tall_row(ui, chosen, &format!("{sign}{}", page_name(look, name)), before, least);
        let rect = Rect::from_min_max(pos2(response.rect.left(), top), response.rect.max);
        let shade = if chosen { look.shades.ink } else { look.shades.fg };
        let middle = rect.center().y;
        if let Some(opened) = opened {
            kit::arrow(ui, pos2(rect.left() + look.px(4.0 + ARROW / 2.0), middle), look.px(ARROW), opened, shade);
            let state = if opened { tr!("open") } else { tr!("closed") };
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::DisclosureTriangle, true, chosen, format!("{}, {state}", name_in(look, name)))
            });
        }
        if look.retro {
            let side = look.px(HEAD);
            logo::head(
                ui,
                look,
                art,
                Rect::from_center_size(pos2(rect.left() + look.px(8.0 + ARROW) + side / 2.0, middle), Vec2::splat(side)),
                chosen,
            );
        }
        let about = if look.retro { logo::job(name) } else { about(name) };
        if about.is_empty() { response } else { response.on_hover_text(format!("{}: {about}", name_in(look, name))) }
    }
}

/// Free room at the left of a section, for the arrow and the head.
fn before_head(look: &Look) -> f32 {
    look.px(if look.retro { ARROW + 4.0 + HEAD + 4.0 } else { ARROW + 4.0 })
}

fn before_page(look: &Look) -> f32 {
    look.px(if look.retro { 14.0 } else { ARROW + 8.0 })
}

fn sign(look: &Look, chosen: bool) -> &'static str {
    match (look.retro, chosen) {
        (false, _) => "",
        (true, true) => "> ",
        (true, false) => "  ",
    }
}

pub const SECTIONS: [&str; 7] = ["DOCTOR", "JANITOR", "GUARD", "WATCHMAN", "MECHANIC", "OPERATOR", "BUTLER"];

/// What there is in a section.
pub fn about(section: &str) -> String {
    match section {
        "DOCTOR" => tr!(
            "The check-up, help when something is wrong, repairs for sound, network and more, why programs crashed, and what the system wrote down."
        ),
        "JANITOR" => tr!(
            "Traces of apps and browsers, what photos tell about you, large files, files that are there more than once, what containers and developer tools keep, and your apps."
        ),
        "GUARD" => tr!(
            "How well the PC is protected, virus scan, programs that were blocked, browser extensions, firewall, who can get in, where software comes from, and what must never be touched."
        ),
        "WATCHMAN" => tr!("What is running, what is inside your PC, how it does over time, and alerts."),
        "MECHANIC" => tr!("What starts by itself or at set times, which app opens what, the games of Steam, power, and drives."),
        "OPERATOR" => tr!("The network and where it fails, Bluetooth, printers, and the clock."),
        "BUTLER" => tr!("Runs steps by itself or several with one click, makes backups, and keeps a history of all runs."),
        _ => String::new(),
    }
}

/// How the pages stand in the menu. useful: whether there is anything on a page that is of use on this PC.
pub fn pages(useful: impl Fn(&'static str) -> bool) -> Vec<(&'static str, &'static str)> {
    let all = [
        ("DOCTOR", &["CHECK-UP", "FIX SOMETHING", "CRASHES AND LOGS"][..]),
        ("JANITOR", &["PRIVACY", "FILES", "UNINSTALL"]),
        ("GUARD", &["SECURITY", "FIREWALL", "ACCOUNTS", "SOFTWARE SOURCES", "NEVER TOUCH"]),
        ("WATCHMAN", &["TASK MANAGER", "SYSTEM INFO", "ALERTS"]),
        ("MECHANIC", &["STARTUP", "GAMING", "POWER", "DRIVES"]),
        ("OPERATOR", &["CONNECTIONS", "DATE AND TIME"]),
        ("BUTLER", &["SCHEDULE", "BACKUPS", "HISTORY"]),
        ("", &["SETTINGS"]),
    ];
    let rows = all.into_iter().flat_map(|(section, pages)| pages.iter().map(move |page| (section, *page)));
    rows.filter(|(_, page)| useful(page)).collect()
}
