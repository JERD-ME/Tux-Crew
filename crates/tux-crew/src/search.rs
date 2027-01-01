// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The search box: finds any setting, fix or check, and opens the place where it is.
//!
//! What is on the pages right now is read from the pages themselves, so nothing new can be forgotten here: they are drawn on a stage that
//! nobody sees, and each button, tick box and title there says its name. PLACES adds what is only listed after a check has run, and other
//! words that people use for it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crew::system::Pm;
use crew::words::{self, tr as say};
use crew::{gametools, schedule, topgrade, tr, word};
use egui::{Align, Context, Id, RawInput, Rect, Response, Stroke, StrokeKind, Ui, Vec2, pos2};

use crate::app::App;
use crate::focus;
use crate::kit;
use crate::look::{self, worn};

const MOST: usize = 60;

// ---------- what the pages say -----------------------------------------------

#[derive(Clone, Default)]
struct Seen {
    name: String,
    more: String,
    fold: String,
}

/// Only there on the hidden stage.
#[derive(Default)]
struct Hunt {
    seen: Vec<Seen>,
    views: Vec<String>,
    folds: Vec<String>,
    quiet: u32,
}
type Shared = Arc<Mutex<Hunt>>;

/// What was chosen in the list, and is lit up for a moment.
#[derive(Clone, Default)]
struct Glow {
    name: String,
    fold: String,
    /// The time when it ends. None: it wasn't met yet.
    until: Option<f64>,
    /// When it was chosen.
    since: f64,
}
impl Glow {
    /// The page can have to read something first. Later it would only take the keyboard away from something else.
    fn waits(&self, ui: &Ui) -> bool {
        self.until.is_none() && ui.input(|i| i.time) - self.since < 15.0
    }
}

fn hunt_id() -> Id {
    Id::unique("search hunt")
}
fn glow_id() -> Id {
    Id::unique("search glow")
}

fn hunt(ui: &Ui) -> Option<Shared> {
    ui.data(|d| d.get_temp::<Shared>(hunt_id()))
}

fn with<R>(shared: &Shared, what: impl FnOnce(&mut Hunt) -> R) -> R {
    what(&mut shared.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The pages are only drawn to see what is on them.
pub fn hunting(ui: &Ui) -> bool {
    hunt(ui).is_some()
}

/// Something with a name was drawn. more: other words that find it.
pub fn met(ui: &Ui, response: &Response, name: &str, more: &str) {
    if let Some(shared) = hunt(ui) {
        with(&shared, |h| {
            if h.quiet == 0 && name.chars().count() > 2 {
                h.seen.push(Seen { name: name.into(), more: more.into(), fold: h.folds.last().cloned().unwrap_or_default() });
            }
        });
        return;
    }
    focus::drawn(ui, response, name);
    let Some(mut glow) = ui.data(|d| d.get_temp::<Glow>(glow_id())) else { return };
    if glow.name != name {
        return;
    }
    if glow.until.is_none() && !glow.waits(ui) {
        ui.data_mut(|d| d.remove::<Glow>(glow_id()));
        return;
    }
    let now = ui.input(|i| i.time);
    let until = *glow.until.get_or_insert_with(|| {
        response.scroll_to_me(Some(Align::Center));
        if ui.is_enabled() {
            response.request_focus();
        }
        now + 1.8
    });
    if now < until {
        let look = worn(ui);
        ui.painter().rect_stroke(response.rect.expand(3.0), look.round(), Stroke::new(2.0, look.shades.fg), StrokeKind::Outside);
        ui.data_mut(|d| d.insert_temp(glow_id(), glow));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
    } else {
        ui.data_mut(|d| d.remove::<Glow>(glow_id()));
    }
}

/// A button for one of several views of a page.
pub fn met_view(ui: &Ui, name: &str) {
    if let Some(shared) = hunt(ui) {
        with(&shared, |h| h.views.push(name.into()));
    }
}

/// What is drawn in here is in a line that opens.
pub fn inside<R>(ui: &mut Ui, fold: &str, draw: impl FnOnce(&mut Ui) -> R) -> R {
    let shared = hunt(ui);
    if let Some(shared) = &shared {
        with(shared, |h| h.folds.push(fold.into()));
    }
    let result = draw(ui);
    if let Some(shared) = &shared {
        with(shared, |h| h.folds.pop());
    }
    result
}

/// What was chosen in the list is in this line, so it has to open.
pub fn wanted_in(ui: &Ui, fold: &str) -> bool {
    ui.data(|d| d.get_temp::<Glow>(glow_id())).is_some_and(|g| g.fold == fold && g.waits(ui))
}

/// Lists that change all the time, such as the programs that are running, aren't looked through.
pub fn quiet<R>(ui: &mut Ui, draw: impl FnOnce(&mut Ui) -> R) -> R {
    let shared = hunt(ui);
    if let Some(shared) = &shared {
        with(shared, |h| h.quiet += 1);
    }
    let result = draw(ui);
    if let Some(shared) = &shared {
        with(shared, |h| h.quiet -= 1);
    }
    result
}

// ---------- the list ---------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub title: String,
    /// The page, and what it is in there.
    pub place: String,
    more: String,
    /// The part of the page, and which view in it.
    part: &'static str,
    view: Option<usize>,
    fold: String,
    /// What lights up. Empty for a page.
    name: String,
}

/// The hidden stage, and what was found there.
#[derive(Default)]
pub struct Search {
    ctx: Option<Context>,
    hits: Vec<Hit>,
    /// What was typed when it was looked through.
    text: String,
    /// The line that Enter opens.
    at: usize,
    /// From the keys in the box: so many lines on, and Enter.
    pub step: isize,
    pub enter: bool,
}

/// Is every word of this somewhere in the text? Both in small letters. All search fields in lists work like this.
pub fn fits(text: &str, typed: &str) -> bool {
    typed.split_whitespace().all(|word| text.contains(word))
}

/// Every word has to be somewhere. First what has them in its name, and there at the start.
fn rank(hit: &Hit, typed: &[String]) -> Option<u8> {
    let title = hit.title.to_lowercase();
    let all = format!("{} {} {}", hit.title, hit.place, hit.more).to_lowercase();
    let starts =
        |text: &str, word: &str| text.match_indices(word).any(|(at, _)| !text[..at].chars().next_back().is_some_and(|c| c.is_alphanumeric()));
    let each = |test: &dyn Fn(&str) -> bool| typed.iter().all(|w| test(w));
    match () {
        () if typed.is_empty() || !each(&|w| all.contains(w)) => None,
        () if title.starts_with(typed[0].as_str()) => Some(0),
        () if each(&|w| starts(&title, w)) => Some(1),
        () if each(&|w| title.contains(w)) => Some(2),
        () if each(&|w| starts(&all, w)) => Some(3),
        () => Some(4),
    }
}

pub fn found<'a>(hits: &'a [Hit], text: &str) -> Vec<&'a Hit> {
    let typed: Vec<String> = text.to_lowercase().split_whitespace().map(String::from).collect();
    let mut ranked: Vec<(u8, &Hit)> = hits.iter().filter_map(|h| Some((rank(h, &typed)?, h))).collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, hit)| hit).take(MOST).collect()
}

/// Buttons that every page or row has.
fn everywhere() -> Vec<String> {
    vec![
        tr!("Details"),
        tr!("Tick all"),
        tr!("Delete…"),
        tr!("Apply…"),
        tr!("Rescan"),
        tr!("Summary"),
        tr!("Try failed steps again"),
        tr!("Look inside…"),
        tr!("Show log"),
        tr!("Up"),
        tr!("Stop"),
        tr!("Remove"),
    ]
}

/// A window that is large enough for a whole page. dots: how many a point of the real one has, so that pictures are read in the size that it needs.
fn unseen(dots: f32) -> RawInput {
    let mut input = RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(900.0, 3000.0))), ..Default::default() };
    if let Some(window) = input.viewports.get_mut(&input.viewport_id) {
        window.native_pixels_per_point = Some(dots);
    }
    input
}

/// Draws the pages one by one where nobody sees them, and takes down what they say.
fn on_pages(app: &mut App, dots: f32) -> Vec<Hit> {
    let ctx = app.finder.ctx.get_or_insert_with(Context::default).clone();
    let b = &app.bridge;
    let worn = look::Look::of(&b.settings, &b.desk, &b.system.desktop);
    if ctx.data(|d| d.get_temp::<Shared>(hunt_id())).is_none() {
        ctx.set_fonts(look::fonts(&b.desk));
    }
    worn.clone().wear(&ctx);
    let common = everywhere();
    let mut hits = vec![];
    for (section, page) in app.menu.pages().to_vec() {
        let (parts, title) = (app.pages.parts(page), words::page_name(page));
        let line = |title: &str, place: String, part, view| Hit {
            title: title.into(),
            place,
            more: String::new(),
            part,
            view,
            fold: String::new(),
            name: String::new(),
        };
        let more = if section.is_empty() { String::new() } else { words::page_name(section) };
        hits.push(Hit { more, ..line(&title, tr!("Menu"), page, None) });
        for part in &parts {
            let mut around = title.clone();
            if parts.len() > 1 {
                let name = words::page_name(part);
                hits.push(line(&name, title.clone(), part, None));
                around = place(&title, part);
            }
            let (before, count) = app.pages.part(part).view().map_or((0, 0), |(at, count)| (*at, count));
            for n in 0..count.max(1) {
                if let Some((at, _)) = app.pages.part(part).view() {
                    *at = n;
                }
                let shared = Shared::default();
                ctx.data_mut(|d| d.insert_temp(hunt_id(), shared.clone()));
                let input = unseen(dots);
                let mut out = ctx.run_ui(input, |ui| app.pages.part(part).show(ui, &mut app.bridge));
                out.textures_delta.clear();
                let hunt = with(&shared, std::mem::take);
                let view = (count > 0).then_some(n);
                let place = hunt.views.get(n).map_or(around.clone(), |name| format!("{around}, {name}"));
                if let Some(name) = hunt.views.get(n) {
                    hits.push(line(name, around.clone(), part, view));
                }
                for seen in hunt.seen.into_iter().filter(|s| !common.contains(&s.name) && !hunt.views.contains(&s.name)) {
                    let place = if seen.fold.is_empty() { place.clone() } else { format!("{place}, {}", seen.fold) };
                    let title = seen.name.trim_end_matches('…');
                    hits.push(Hit { more: seen.more, fold: seen.fold, name: seen.name.clone(), ..line(title, place, part, view) });
                }
            }
            if let Some((at, _)) = app.pages.part(part).view() {
                *at = before;
            }
        }
    }
    hits
}

/// Where a part is, such as "Files, Loose ends".
fn place(title: &str, part: &str) -> String {
    let name = words::page_name(part);
    if title == name { name } else { format!("{title}, {name}") }
}

fn there(app: &App, need: &str) -> bool {
    let b = &app.bridge;
    match need {
        "" => true,
        "packages" => b.system.pm != Pm::None,
        "schedule" => schedule::why_not(&b.pc).is_none(),
        "launchers" => gametools::has_launcher(&b.pc),
        "power" => b.pc.have("tuned-adm") || b.pc.have("powerprofilesctl"),
        topgrade::ID => topgrade::wider(&b.pc).have(need),
        tool => b.pc.have(tool),
    }
}

fn entries(app: &mut App, dots: f32) -> Vec<Hit> {
    let mut all: Vec<Hit> = vec![];
    let mut seen: HashMap<(String, &str), usize> = HashMap::new();
    for hit in on_pages(app, dots) {
        if !all.iter().any(|h| (&h.title, &h.place) == (&hit.title, &hit.place)) {
            seen.entry((hit.title.to_lowercase(), hit.part)).or_insert(all.len());
            all.push(hit);
        }
    }
    for (part, title, more, need, view) in PLACES {
        let page = app.pages.page_of(part);
        if !app.menu.has(page) || !app.pages.parts(page).contains(part) || !there(app, need) {
            continue;
        }
        let (title, more) = (say(title, &[]), say(more, &[]));
        match seen.get(&(title.to_lowercase(), *part)) {
            Some(n) => all[*n].more += &format!(" {more}"),
            None => {
                let views = app.pages.part(part).view().map(|(_, count)| count);
                let view = views.map(|count| (*view).min(count.saturating_sub(1)));
                all.push(Hit { title, place: place(&words::page_name(page), part), more, part, view, fold: String::new(), name: String::new() });
            }
        }
    }
    all
}

/// The list in the place of the page, while something is typed. The arrows and Enter come from the box.
pub fn show(app: &mut App, ui: &mut Ui) {
    if app.finder.hits.is_empty() || app.finder.text != app.search {
        app.finder.hits = entries(app, ui.pixels_per_point());
        app.finder.text.clone_from(&app.search);
        app.finder.at = 0;
    }
    let list: Vec<Hit> = found(&app.finder.hits, &app.search).into_iter().cloned().collect();
    let at = (app.finder.at as isize + std::mem::take(&mut app.finder.step)).clamp(0, (list.len() as isize - 1).max(0)) as usize;
    let moved = at != app.finder.at;
    app.finder.at = at;
    let mut go = if std::mem::take(&mut app.finder.enter) { list.get(at).cloned() } else { None };
    match list.len() {
        0 => kit::dim(ui, tr!("Nothing found. Try a shorter word, such as \"kernel\", \"cookies\" or \"color\".")),
        1 => kit::dim(ui, ""),
        n if at == 0 => kit::dim(ui, tr!("{n} found. Press Enter for the first one.", n)),
        n => kit::dim(ui, tr!("{n} found. Press Enter for the chosen one.", n)),
    };
    ui.add_space(worn(ui).px(6.0));
    kit::scroll(ui, "found", |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (n, hit) in list.iter().enumerate() {
            let response = ui.push_id(n, |ui| kit::found(ui, &hit.title, &hit.place, n == at)).inner;
            if n == at {
                kit::is_chosen(ui, egui::Id::unique(crate::app::SEARCH), &response);
                if moved {
                    response.scroll_to_me(None);
                }
            }
            if response.clicked() {
                go = Some(hit.clone());
            }
        }
    });
    let Some(hit) = go else { return };
    app.search.clear();
    app.finder.hits.clear();
    app.go_to(hit.part);
    // without a view it can be the name of a whole page, which isn't a part
    if let Some(n) = hit.view
        && let Some((at, _)) = app.pages.part(hit.part).view()
    {
        *at = n;
    }
    if !hit.name.is_empty() {
        let since = ui.input(|i| i.time);
        ui.data_mut(|d| d.insert_temp(glow_id(), Glow { name: hit.name, fold: hit.fold, until: None, since }));
    }
    ui.ctx().request_repaint();
}

/// Part of a page, what it is called there, other words for it, what the PC needs to have for it, and the view in that part.
type Place = (&'static str, &'static str, &'static str, &'static str, usize);
const PLACES: &[Place] = &[
    ("CHECK-UP", word!("Disk space"), word!("full storage free gb hard drive ssd"), "", 0),
    ("CHECK-UP", word!("Disk health"), word!("smart broken failing drive ssd"), "smartctl", 0),
    ("CHECK-UP", word!("Install system updates"), word!("upgrade patch packages dnf apt pacman zypper"), "packages", 0),
    ("CHECK-UP", word!("What the updates would change"), word!("preview pending waiting list security restart held back"), "", 0),
    ("CHECK-UP", word!("Switch the power profile"), word!("latency performance tuned balanced powersave speed snappy battery governor"), "power", 0),
    ("CHECK-UP", word!("Drivers"), word!("graphics nvidia amd intel wifi sound bluetooth missing firmware gpu"), "", 0),
    ("CHECK-UP", word!("Update Flatpak apps"), word!("upgrade flathub"), "flatpak", 0),
    ("CHECK-UP", word!("Remove old kernels"), word!("linux boot space clean"), "packages", 0),
    ("CHECK-UP", word!("Remove packages nothing needs anymore"), word!("autoremove orphans unused clean uninstall"), "packages", 0),
    ("CHECK-UP", word!("Empty the Trash"), word!("bin recycle delete clean"), "", 0),
    ("CHECK-UP", word!("Clear the package download cache"), word!("clean dnf apt pacman space"), "packages", 0),
    ("CHECK-UP", word!("Delete old system logs"), word!("journal clean space"), "journalctl", 0),
    ("CHECK-UP", word!("Backups"), word!("copy save restore lost files"), "", 0),
    ("CHECK-UP", word!("SSD trim"), word!("fstrim drive slow"), "", 0),
    ("CHECK-UP", word!("Firmware updates"), word!("bios uefi fwupd"), "fwupdmgr", 0),
    (
        "CHECK-UP",
        word!("Update everything else with Topgrade"),
        word!("upgrade developer tools pip pipx npm cargo rust pyenv conda extensions vs code"),
        "topgrade",
        0,
    ),
    ("CHECK-UP", word!("Background services"), word!("systemd failed daemon"), "systemctl", 0),
    ("CHECK-UP", word!("What changed?"), word!("new since last time difference"), "", 0),
    ("WHAT IS WRONG", word!("Something doesn't work"), word!("help problem guide trouble no sound internet slow freeze start"), "", 0),
    ("HELP REPORT", word!("Report for somebody who helps you"), word!("support forum system details errors share send text"), "", 0),
    ("LOGS", word!("System messages"), word!("journalctl journal dmesg kernel errors warnings syslog log"), "", 0),
    ("CLEAN UP", word!("Browser cache, cookies and history"), word!("firefox chrome brave edge web clean delete sign out internet"), "", 0),
    ("CLEAN UP", word!("Saved passwords and bookmarks"), word!("browser logins favorites permanent"), "", 0),
    ("CLEAN UP", word!("Terminal history"), word!("bash zsh fish shell commands"), "", 0),
    ("CLEAN UP", word!("Recently used files"), word!("recent documents history"), "", 0),
    ("CLEAN UP", word!("Thumbnails"), word!("previews pictures cache"), "", 0),
    ("CLEAN UP", word!("App caches"), word!("clean space temporary flatpak snap"), "", 0),
    ("CLEAN UP", word!("Temporary folders"), word!("tmp temp files clean"), "", 0),
    ("CLEAN UP", word!("Screenshots"), word!("pictures delete"), "", 0),
    ("CLEAN UP", word!("Data of uninstalled Flatpak apps"), word!("leftover clean space"), "flatpak", 0),
    (
        "SECURITY CHECK",
        word!("How well this PC is protected"),
        word!("security dashboard overview threats safe hacker attack clamav fail2ban crowdsec suricata opensnitch usbguard aide lynis auditd fwupd"),
        "",
        0,
    ),
    ("SECURITY CHECK", word!("Firewall"), word!("ufw firewalld ports network open protect"), "", 0),
    ("SECURITY CHECK", word!("Remote sign-in (SSH)"), word!("sshd login server ports"), "", 0),
    ("SECURITY CHECK", word!("Open ports"), word!("network listening"), "", 0),
    ("SECURITY CHECK", word!("Disk encryption"), word!("luks laptop stolen"), "", 0),
    ("SECURITY CHECK", word!("Secure Boot"), word!("uefi bios"), "", 0),
    (
        "ACCOUNTS",
        word!("People and groups on this PC"),
        word!("user accounts useradd usermod groupadd password lock administrator wheel sudo"),
        "",
        0,
    ),
    ("ACCOUNTS", word!("Who may do things as the administrator"), word!("sudo sudoers doas root rights nopasswd without password"), "", 0),
    ("ACCOUNTS", word!("Failed sign-ins"), word!("login attempts attack who last lastb ssh keys"), "", 0),
    ("SOFTWARE SOURCES", word!("Third-party package sources"), word!("repositories repo ppa copr aur flathub signatures gpg keys"), "", 0),
    ("FIREWALL", word!("Open or close a port"), word!("ufw firewalld nftables iptables rule allow block network game server share"), "", 0),
    ("FIREWALL", word!("Block an address"), word!("ufw firewalld nftables iptables ban ip deny drop reject limit sign-in attempts"), "", 0),
    (
        "FIREWALL",
        word!("Zones and rules of the firewall"),
        word!("firewalld nftables iptables ip6tables chain zone forward port rich rule outgoing incoming policy log"),
        "",
        0,
    ),
    (
        "BLOCKED ADDRESSES",
        word!("Block whoever tries many passwords"),
        word!("fail2ban crowdsec ban jail brute force attacker ip address ssh sign-in allowlist whitelist"),
        "",
        0,
    ),
    (
        "ONLINE ACCESS",
        word!("Which programs may go online"),
        word!("opensnitch application firewall outgoing connection internet allow deny rule prompt ask"),
        "",
        0,
    ),
    ("NETWORK ALERTS", word!("Attacks on the network"), word!("suricata ids intrusion detection alert signature rules traffic"), "", 0),
    ("KNOWN HOLES", word!("Known security holes"), word!("cve vulnerability advisory exploit debsecan arch-audit update packages"), "", 0),
    ("FIRMWARE SECURITY", word!("How well the firmware is protected"), word!("fwupd hsi host security id uefi bios tpm secure boot iommu"), "", 0),
    ("USB DEVICES", word!("Which USB devices may be used"), word!("usbguard stick keyboard badusb allow block port device"), "", 0),
    ("CHANGED FILES", word!("Files of the system that changed"), word!("aide integrity checksum tamper rootkit intrusion database compare"), "", 0),
    ("AUDIT LOG", word!("Who changed important files"), word!("auditd auditctl ausearch log watch sudo sign-in event"), "", 0),
    ("SYSTEM AUDIT", word!("Which settings could be safer"), word!("lynis hardening audit score suggestions warnings"), "", 0),
    ("VIRUS SCAN", word!("Look at files as they are opened"), word!("clamav real time on access clamonacc background protection"), "clamonacc", 0),
    ("VIRUS SCAN", word!("Scan files for viruses"), word!("clamav clamscan freshclam malware antivirus trojan quarantine"), "", 0),
    (
        "LOOSE ENDS",
        word!("Old installers and broken shortcuts"),
        word!("appimage rpm deb iso downloads symlink desktop menu entry dead link leftover"),
        "",
        0,
    ),
    (
        "CONTAINERS",
        word!("Clean up after Docker, Podman and Distrobox"),
        word!("container image volume build cache toolbox prune space delete"),
        "",
        0,
    ),
    (
        "DEVELOPER FILES",
        word!("Clean up after building software"),
        word!("node_modules target build cache cargo npm pip gradle maven go rust python cmake unity godot programming project"),
        "",
        0,
    ),
    ("TIMERS", word!("Jobs that run at set times"), word!("systemd timer cron crontab anacron schedule task every day hourly"), "", 0),
    ("DRIVES", word!("Mount and unmount drives"), word!("usb stick disk partition eject udisks luks unlock lvm lsblk"), "", 0),
    ("DRIVES", word!("Encrypt a drive"), word!("password luks cryptsetup lock protect secret external internal disk stick"), "", 0),
    ("DRIVES", word!("Password of an encrypted drive"), word!("change add remove luks cryptsetup passphrase key"), "", 0),
    ("DRIVES", word!("Rescue the data of a failing drive"), word!("ddrescue copy image clone broken bad sectors damaged recover backup disk"), "", 0),
    ("AT EACH START", word!("Mount a drive at each start"), word!("fstab crypttab automatic boot nofail folder options permanent mount"), "", 0),
    ("RAID", word!("Several drives as one (RAID)"), word!("mdadm raid0 raid1 raid5 raid6 raid10 mirror stripe array spare rebuild degraded"), "", 0),
    (
        "VERACRYPT",
        word!("Encrypted volumes of VeraCrypt"),
        word!("container truecrypt hidden volume password pim keyfile header mount open close file drive secret hc"),
        "",
        0,
    ),
    ("SERVER DRIVES", word!("Drives of a server over the network"), word!("iscsi nas san target initiator iscsiadm open-iscsi storage"), "", 0),
    ("POWER", word!("Battery and power profile"), word!("laptop charge limit threshold tlp thermald powertop upower quiet fast governor"), "", 0),
    (
        "SLEEP",
        word!("What wakes the PC, or keeps it awake"),
        word!("suspend resume wakeup standby hibernate s3 s2idle inhibit keyboard mouse rtc timer nvidia black screen"),
        "",
        0,
    ),
    (
        "GAMES",
        word!("Launch options of Steam games"),
        word!("gamemode mangohud gamescope proton_log command line parameters arguments fps settings"),
        "",
        0,
    ),
    (
        "GAMES",
        word!("Games of Lutris, Heroic and Bottles"),
        word!("epic gog amazon legendary nile sideload launcher wine runner prefix bottle library"),
        "launchers",
        0,
    ),
    (
        "GAMES",
        word!("Proton version of Steam games"),
        word!("ge-proton glorious eggroll compatibility tool wine download update latest force"),
        "",
        0,
    ),
    (
        "GAMES",
        word!("gamescope for Steam games"),
        word!("upscaling scaling fsr nis sgsr resolution limit frames per second fps hdr vrr adaptive sync borderless fullscreen sharpness"),
        "",
        0,
    ),
    (
        "GAMES",
        word!("ProtonDB ratings of Steam games"),
        word!("platinum gold silver bronze borked compatibility rating reports does it run on linux"),
        "",
        0,
    ),
    (
        "GAMES",
        word!("Download gaming tools"),
        word!(
            "steamtinkerlaunch proton-tkg luxtorpeda boxtron roberta northstar steam-play-none wine-ge lutris kron4ek dxvk vkd3d d8vk heroic bottles"
        ),
        "",
        0,
    ),
    (
        "WINETRICKS",
        word!("Windows components for games"),
        word!("winetricks protontricks dll vcrun visual c++ runtime dotnet .net directx d3dx9 d3dcompiler corefonts physx xact prefix"),
        "",
        0,
    ),
    (
        "WINETRICKS",
        word!("Wine's settings and registry"),
        word!("winecfg regedit wineprefix compatdata dll override native builtin windows version run exe msi setup uninstall"),
        "",
        0,
    ),
    (
        "STEAMTINKERLAUNCH",
        word!("Settings of SteamTinkerLaunch"),
        word!("stl reshade special k specialk vkbasalt vortex mod organizer mo2 mods dlss ray tracing primerun mangohud gamemode custom command"),
        "",
        0,
    ),
    (
        "GAME SAVES",
        word!("Back up game saves"),
        word!("savegame save game progress steam cloud proton prefix compatdata restore copy settings"),
        "",
        0,
    ),
    (
        "CONTROLLERS",
        word!("Test a game controller"),
        word!(
            "gamepad joystick joypad xbox playstation dualsense dualshock nintendo switch pro 8bitdo battery buttons stick drift dead zone rumble vibration udev hidraw uinput steam input xpad xone"
        ),
        "",
        0,
    ),
    (
        "PERFORMANCE",
        word!("Record how fast a game runs"),
        word!("mangohud fps frames per second frame time benchmark compare proton versions stutter hitch log 1% low performance"),
        "",
        0,
    ),
    (
        "LEFTOVER GAME DATA",
        word!("Data of uninstalled games"),
        word!("compatdata shadercache shader cache proton prefix pfx steam orphan disk space clean"),
        "",
        0,
    ),
    (
        "MEMORY & LIMITS",
        word!("Swappiness and how many files can be watched"),
        word!("swap ram memory inotify watches instances max_user_watches max_user_instances max_queued_events zram sysctl games"),
        "",
        0,
    ),
    (
        "KERNEL SETTINGS",
        word!("Change settings of the kernel"),
        word!("sysctl proc sys vm net tuning tweak parameter hardening swappiness dirty_ratio max_map_count bbr"),
        "",
        0,
    ),
    ("DATE & TIME", word!("Time zone and clock"), word!("timezone ntp chrony timedatectl summer time server sync"), "", 0),
    (
        "NETWORK",
        word!("Wi-Fi, VPN and encrypted DNS"),
        word!("wifi wlan vpn wireguard openvpn dns doh dot nmcli networkmanager mac address random internet ethernet"),
        "",
        0,
    ),
    (
        "NETWORK CHECK",
        word!("Find out why the internet doesn't work"),
        word!("network test ping router dns provider offline connection slow wifi"),
        "",
        0,
    ),
    (
        "DEVICES & PORTS",
        word!("Find the devices in your network and their open ports"),
        word!("nmap ncat netcat nc scan scanner port ports ip address host open closed lan mac telnet listen who is in my network"),
        "",
        0,
    ),
    (
        "NETWORK",
        word!("Set up a VLAN or a bond of network cards"),
        word!("vlan bond bonding lacp 802.3ad 802.1q teaming aggregation failover tag trunk nmcli static address"),
        "",
        0,
    ),
    (
        "MOBILE MODEM",
        word!("Mobile internet and text messages"),
        word!("modem sim pin puk apn lte 4g 5g umts gsm wwan sms mmcli modemmanager roaming provider surf stick"),
        "",
        0,
    ),
    ("BLUETOOTH", word!("Pair Bluetooth devices"), word!("headphones headset controller gamepad keyboard mouse speaker pair bluez wireless"), "", 0),
    (
        "DRIVES",
        word!("Test a drive for faults"),
        word!("smart self-test short long smartctl health bad sectors broken failing hard disk hdd ssd nvme"),
        "",
        0,
    ),
    (
        "BROWSER EXTENSIONS",
        word!("What browser extensions may do"),
        word!("addon add-on plugin chrome firefox brave edge permissions store tracking spy"),
        "",
        0,
    ),
    ("LEAKED PASSWORDS", word!("Check whether a password was leaked"), word!("breach pwned stolen hacked known attackers"), "", 0),
    (
        "DEFAULT APPS",
        word!("Choose which app opens links and files"),
        word!("default browser video player mail mime association open with xdg pdf pictures music editor"),
        "",
        0,
    ),
    (
        "PRINTERS",
        word!("Clear stuck documents of a printer"),
        word!("print printing cups job queue paper default restart scanner stuck hp epson canon brother"),
        "",
        0,
    ),
    ("PHOTOS", word!("Take the location out of photos"), word!("exif metadata gps location camera pictures jpeg heic privacy share"), "", 0),
    ("CLIPBOARD", word!("Clear the clipboard history"), word!("copy paste klipper cliphist copyq gpaste clipman passwords"), "", 0),
    ("BACKUPS", word!("Backups"), word!("backup copy restore rsync rclone cloud drive ssh NAS older versions"), "", 0),
    (
        "SANDBOXES",
        word!("Start a program in a sandbox"),
        word!("appimage download untrusted isolate bubblewrap bwrap firejail without access files"),
        "",
        0,
    ),
    ("ENCRYPTED BACKUPS", word!("Encrypted backups"), word!("restic backup password versions snapshot cloud drive ssh NAS private"), "", 0),
    ("ENCRYPTED BACKUPS", word!("Can a backup be restored?"), word!("test try verify check backup restic damaged restore"), "", 0),
    ("SETTINGS", word!("Update Tux Crew"), word!("new version upgrade download release appimage"), "", 0),
    ("SETTINGS", word!("Updates for the tools"), word!("dependencies check clamav firewalld versions installed"), "", 0),
    ("SETTINGS", word!("Welcome screen"), word!("tour first start help introduction"), "", 0),
    ("SETTINGS", word!("Colors, light or dark"), word!("theme style system desktop default mode colour font look screen"), "", 0),
    (
        "BLOCKED PROGRAMS",
        word!("What SELinux or AppArmor blocked"),
        word!("denied avc policy profile enforcing permissive restorecon boolean"),
        "",
        0,
    ),
    ("CAMERA AND MIC", word!("Camera and microphone"), word!("webcam mic recording history who used spy privacy"), "", 0),
    ("APP PERMISSIONS", word!("App permissions"), word!("flatpak snap camera microphone files access allow sandbox"), "", 0),
    ("CRASHES", word!("Why programs crashed"), word!("coredump error closed freeze bug"), "", 0),
    ("SYSTEM INFO", word!("This PC at a glance"), word!("overview summary distro kernel uptime packages shell desktop theme font version"), "", 0),
    ("SYSTEM INFO", word!("Processor, memory, graphics and mainboard"), word!("cpu ram gpu motherboard hardware specs model"), "", 0),
    ("SYSTEM INFO", word!("Installed kernels, the default one and Secure Boot"), word!("boot loader grub uefi start version"), "", 0),
    ("SYSTEM INFO", word!("Temperatures and fans"), word!("sensors hot heat live speed voltage"), "", 1),
    (
        "SYSTEM INFO",
        word!("Everything that nvidia-smi says about the graphics card"),
        word!("nvidia gpu driver cuda vbios clocks power limit temperature vram video memory processes performance state throttle"),
        "nvidia-smi",
        3,
    ),
    ("SYSTEM INFO", word!("Sound device, sample rate and delay"), word!("pipewire pulseaudio audio latency speaker headphones khz"), "", 0),
    ("SYSTEM INFO", word!("Health over time"), word!("history graph trend weeks disk space wear temperature startup"), "", 2),
    ("TASK MANAGER", word!("Stop or restart a program"), word!("kill close force frozen process task manager background"), "", 0),
    (
        "TASK MANAGER",
        word!("CPU, memory, GPU, disk and network load"),
        word!("usage ram slow performance speed graph graphics card video vram fan battery"),
        "",
        0,
    ),
    ("TASK MANAGER", word!("Network use of each program"), word!("bandwidth traffic internet download upload data connection which app"), "", 0),
    ("TASK MANAGER", word!("Services"), word!("systemd start stop daemon failed background"), "systemctl", 1),
    ("STARTUP", word!("Apps that start with the PC"), word!("autostart boot login disable slow"), "", 0),
    ("STARTUP", word!("How long the start took"), word!("boot slow time"), "", 0),
    ("BIG FILES", word!("Largest files and folders"), word!("space full storage disk usage"), "", 0),
    ("BIG FILES", word!("Map of the disk"), word!("treemap space full storage usage folders"), "", 0),
    ("DUPLICATES", word!("Files that are there more than once"), word!("duplicate double copies same identical space"), "", 0),
    ("PROFILES", word!("Profiles, several steps with one click"), word!("save set choices preset favorite batch"), "", 0),
    ("ALERTS", word!("Warn when a disk is nearly full"), word!("notification space storage watch background"), "", 0),
    ("ALERTS", word!("Warn when a disk starts to fail"), word!("notification smart health broken dying watch background"), "", 0),
    ("ALERTS", word!("Warn when something is too hot"), word!("notification temperature heat limit cpu gpu watch background"), "", 0),
    ("INSTALLED APPS", word!("Uninstall an app"), word!("remove delete program package flatpak snap leftover"), "", 0),
    ("INSTALLED APPS", word!("Older version of an app"), word!("downgrade go back revert flatpak snap"), "", 0),
    ("INSTALLED APPS", word!("Hold the updates of an app"), word!("pin mask freeze flatpak snap"), "", 0),
    ("INSTALLED APPS", word!("Channel of a Snap app"), word!("beta edge candidate stable"), "", 0),
    (
        "RECOVER FILES",
        word!("Recover deleted files"),
        word!("undelete restore lost photos pictures documents photorec testdisk accidentally formatted memory card sd usb"),
        "",
        0,
    ),
    (
        "RECOVER FILES",
        word!("Find lost partitions"),
        word!("partition table gone missing testdisk gpt mbr repair unallocated not mounted raw"),
        "",
        0,
    ),
    (
        "WRITE A USB STICK",
        word!("Write a Linux image to a USB stick"),
        word!("iso img bootable live usb flash burn dd installer pendrive thumb drive memory card sd"),
        "",
        0,
    ),
    ("VIRUS SCAN", word!("Check a download"), word!("checksum sha256 sha512 md5 signature gpg pgp verify genuine iso hash integrity"), "", 0),
    ("GET NEW APPS", word!("Install a new app"), word!("download add program software store flathub snapcraft flatpak snap"), "", 0),
    ("INSTALLED APPS", word!("When Snap looks for updates"), word!("refresh schedule timer metered"), "", 0),
    (
        "UNDO AN UPDATE",
        word!("Put earlier versions back after an update"),
        word!("undo downgrade rollback history dnf apt pacman zypper package broken"),
        "",
        0,
    ),
    (
        "SECURE BOOT",
        word!("Sign the NVIDIA driver for Secure Boot"),
        word!("mok mokutil shim uefi signature key enroll register akmods dkms module black screen low resolution after update"),
        "",
        0,
    ),
    ("RESTORE POINTS", word!("Restore points"), word!("snapshot btrfs undo rollback old version file"), "", 0),
    ("SCHEDULE", word!("Run by itself, daily, weekly or monthly"), word!("automatic timer regular plan notification"), "schedule", 0),
    ("SCHEDULE", word!("Past scheduled runs"), word!("history log"), "schedule", 1),
    ("HISTORY", word!("Past runs and freed space"), word!("log what did done total"), "", 0),
    ("NEVER TOUCH", word!("Folders, apps and browsers that always stay"), word!("protect exclude exception ignore whitelist keep safe"), "", 0),
    ("SETTINGS", word!("Language"), word!("translation german spanish french portuguese english"), "", 0),
    ("SETTINGS", word!("Text size"), word!("font bigger smaller large zoom read scale letters"), "", 0),
    ("SETTINGS", word!("Live output"), word!("commands terminal shell output console show typed"), "", 0),
    ("SETTINGS", word!("Logs"), word!("folder record files"), "", 0),
    ("SETTINGS", word!("Tools that Tux Crew uses"), word!("programs links website github makers list credits dependencies"), "", 0),
    ("SETTINGS", word!("Licenses and bundled components"), word!("license licence gpl source copyright libraries"), "", 0),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(title: &str, more: &str) -> Hit {
        let place = "Privacy".to_string();
        Hit { title: title.into(), place, more: more.into(), part: "CLEAN UP", view: None, fold: String::new(), name: String::new() }
    }

    #[test]
    fn each_place_is_on_a_page_that_there_is() {
        let pages = crate::pages::every_part();
        for (part, title, ..) in PLACES {
            assert!(pages.contains(part), "{title} leads to {part}, and there is no such page");
        }
    }

    #[test]
    fn nobody_sees_it_and_its_dots_are_those_of_the_window() {
        let mut dots = vec![];
        Context::default().run_ui(unseen(1.5), |ui| dots.push(ui.pixels_per_point())).textures_delta.clear();
        assert!(!dots.is_empty() && dots.iter().all(|d| *d == 1.5), "{dots:?}");
    }

    #[test]
    fn the_best_one_comes_first() {
        let hits =
            [hit("Warn when cookies crumble", ""), hit("Delete cookies", ""), hit("Cookies", ""), hit("Browser", "cookies cache"), hit("Trash", "")];
        let titles = |text: &str| found(&hits, text).into_iter().map(|h| h.title.clone()).collect::<Vec<_>>();
        assert_eq!(titles("cook"), ["Cookies", "Warn when cookies crumble", "Delete cookies", "Browser"]);
        assert_eq!(titles("cache cookies"), ["Browser"]);
        assert_eq!(titles("privacy trash"), ["Trash"]);
        assert!(titles("nothing like that").is_empty() && titles("  ").is_empty());
    }
}
