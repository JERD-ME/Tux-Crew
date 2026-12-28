// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Makes the pictures of the app. Everything in them is made up, so that none shows a real person's PC.
//!
//!     cargo run --example pictures <folder>

use std::path::PathBuf;
use std::sync::Arc;

use crew::admin::{Admin, News, Trouble};
use crew::desk::{Colours, Desk};
use crew::pc::{Emit, Pc};
use crew::report::Report;
use crew::settings::Settings;
use crew::step::{Fix, Mark};
use crew::system::{Pm, System};
use tux_crew::app::App;
use tux_crew::look;
use tux_crew::picture::Stage;
use tux_crew::rows::Group;
use tux_crew::run;

fn reports() -> Vec<Report> {
    let new = |title: &str, mark, summary: &str, details: &str| Report::new(title, mark, summary).details(details);
    vec![
        new("System", Mark::Ok, "Ubuntu 26.04 LTS, up 3 h 12 min", "Kernel 7.0.0-14"),
        new("What changed?", Mark::Ok, "2 routine changes since 2026-12-17 13:57", "x"),
        new("Disk space", Mark::Ok, "1.3 TB free", "").go("BIG FILES"),
        new("Background services", Mark::Warn, "1 failed: backup", "System service that failed:\n  backup.service  Nightly backup"),
        new("Errors and crashes", Mark::Ok, "3 crashes this week, 4 logged errors (1 from the kernel)", "x").go("CRASHES"),
        new("Updates and packages", Mark::Info, "23 updates waiting", "x"),
        new("Drivers", Mark::Ok, "All 9 devices have their driver", "x"),
        new("Backups", Mark::Ok, "The last one is from yesterday", "x").go("BACKUPS"),
        new("Security", Mark::Ok, "Nothing needs your attention", "x").go("SECURITY CHECK"),
        new("Disk health", Mark::Info, "Needs your password to read", "").go("DRIVES"),
    ]
}

fn fixes() -> Vec<Fix> {
    let mut all = vec![
        Fix::admin(
            "autoremove",
            "Remove packages nothing needs anymore",
            "You see the exact list before anything is removed. Old kernels are included",
        ),
        Fix::admin("flatpak-unused", "Remove unused Flatpak runtimes", "You see the exact list first"),
        Fix::admin("update", "Install system updates", "23 packages, 412 MB to download"),
        Fix::own("trash", "Empty the Trash", "Files and folders in it are deleted for good", crew::step::job(|_, _| crew::step::ended::DONE)),
    ];
    for fix in &mut all {
        fix.group = "main".into();
    }
    all[3].size = 734 << 20;
    all
}

const BREEZE_LIGHT: Colours =
    Colours { window: [0xef, 0xf0, 0xf1], words: [0x23, 0x26, 0x29], base: [0xff; 3], text: [0x23, 0x26, 0x29], accent: Some([0x3d, 0xae, 0xe9]) };
const BREEZE_DARK: Colours =
    Colours { window: [0x20, 0x23, 0x26], words: [0xfc; 3], base: [0x14, 0x16, 0x18], text: [0xfc; 3], accent: Some([0x3d, 0xae, 0xe9]) };

fn main() {
    let folder = PathBuf::from(std::env::args().nth(1).expect("a folder for the pictures"));
    let pc = Pc::real();
    let plain = |colours: Option<Colours>, dark: bool, font: &str, size: f64| Desk {
        dark,
        accent: None,
        colours,
        font: font.into(),
        size: Some(size),
        fixed: "monospace".into(),
        ..Desk::default()
    };
    let same = |dark: bool, accent: [u8; 3]| Desk {
        dark,
        accent: Some(accent),
        colours: None,
        font: "Inter".into(),
        size: Some(10.5),
        fixed: "DejaVu Sans Mono".into(),
        ..Desk::default()
    };
    let scenes: [(&str, Option<Desk>, &str, f32, f32); 9] = [
        ("same-light", Some(same(false, [0x35, 0x84, 0xe4])), "KDE", 1120.0, 800.0),
        ("same-dark", Some(same(true, [0xe6, 0x61, 0x00])), "GNOME", 1120.0, 800.0),
        ("retro", None, "KDE", 1120.0, 800.0),
        ("retro-portrait", None, "KDE", 1080.0, 1880.0),
        ("retro-narrow", None, "KDE", 560.0, 800.0),
        ("kde-light", Some(plain(Some(BREEZE_LIGHT), false, "Noto Sans", 10.0)), "KDE", 1120.0, 800.0),
        ("kde-dark", Some(plain(Some(BREEZE_DARK), true, "Noto Sans", 10.0)), "KDE", 1120.0, 800.0),
        ("gnome-light", Some(plain(None, false, "Inter", 11.0)), "GNOME", 1120.0, 800.0),
        ("gnome-dark", Some(plain(None, true, "Inter", 11.0)), "GNOME", 1120.0, 800.0),
    ];
    for (name, desk, desktop, wide, high) in scenes {
        let home = std::env::temp_dir().join(format!("tux-crew-picture-{}", std::process::id()));
        let there = Pc::pretend(&home);
        let settings = Settings::of(&there);
        settings.turn(look::RETRO, desk.is_none());
        let mut found = desk.unwrap_or_default();
        found.files = crew::desk::font_files(&pc, &found.font, &found.fixed); // the ones of this machine
        let ctx = egui::Context::default();
        let mut app = App::new(there, Arc::new(Nobody), found.clone(), &ctx);
        app.bridge.system = System { name: "Ubuntu 26.04 LTS".into(), pm: Pm::Apt, desktop: desktop.into(), ..System::default() };
        app.dress(&ctx);
        let page = &mut app.pages.checkup;
        page.results = reports();
        page.about = "Last check-up at 13:57: 1 thing to look at.".into();
        page.panel.list.fill(fixes(), vec![Group::new("main", "", "")], &["update".to_string()].into());
        let mut stage = Stage::new(ctx.clone(), wide, high, 1.0);
        for _ in 0..4 {
            stage.frame(vec![], |ui| {
                app.think(ui.ctx());
                app.draw(ui);
            });
        }
        stage.save(&folder.join(format!("{name}.ppm"))).unwrap();
        let list: Vec<Fix> = app.pages.checkup.panel.list.rows.iter().map(|r| r.fix.clone()).collect();
        let shown = [("autoremove".to_string(), vec!["libold1 1.2-3".to_string(), "linux-image-6.17.0-4".to_string()])].into();
        let ask = run::what_happens(&app.bridge.pc, &list[..3].iter().collect::<Vec<_>>(), &shown);
        app.bridge.ask(ask, |_, _| {});
        for _ in 0..16 {
            stage.frame(vec![], |ui| {
                app.think(ui.ctx());
                app.draw(ui);
            });
        }
        stage.save(&folder.join(format!("{name}-question.ppm"))).unwrap();
        println!("{name}");
        let _ = std::fs::remove_dir_all(&home);
    }
}

/// No admin helper.
struct Nobody;
impl Admin for Nobody {
    fn start(&self, _pc: &Pc) -> Result<(), Trouble> {
        Err(Trouble::Other("Not in a picture.".into()))
    }
    fn act(&self, _pc: &Pc, _action: &str, _emit: &mut dyn Emit, _news: News) -> Result<i32, Trouble> {
        Err(Trouble::Other("Not in a picture.".into()))
    }
    fn cancel(&self) {}
    fn running(&self) -> bool {
        false
    }
    fn pid(&self) -> i32 {
        0
    }
    fn close(&self) {}
}
