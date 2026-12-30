// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The page System Info.

mod common;
#[path = "common/hardware.rs"]
mod hardware;

use std::sync::atomic::Ordering;

use common::{Rig, rig_with};
use crew::hwinfo::Screen;
use crew::pc::Pc;
use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, OutputCommand};
use egui_kittest::kittest::Queryable;
use tux_crew::pages::Page;

const ABOUT: &str = "This page only reads. Ctrl+C copies the lines you select.";
const PASSWORD: &str = "Show the rest, with your password…";

fn made(pc: Pc) -> Pc {
    hardware::made(&pc);
    pc.answers(hardware::answer)
}

fn started(prepare: impl FnOnce(Pc) -> Pc, wide: f32, high: f32) -> Rig {
    let mut rig = rig_with(prepare, wide, high);
    rig.app().go_to("SYSTEM INFO");
    rig
}

fn open() -> Rig {
    let mut rig = started(made, 1120.0, 920.0);
    seen(&mut rig, ABOUT);
    rig
}

fn seen(rig: &mut Rig, text: &str) {
    for _ in 0..500 {
        if rig.sees(text) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.frames(1);
    }
    panic!("never saw {text} among {:?}", rig.buttons());
}

fn banner(rig: &Rig) -> bool {
    rig.window.query_all_by(|n| n.role() == Role::Image && n.label().is_some_and(|l| l == "Fedora Linux 45, sample-pc")).next().is_some()
}

/// What was copied by a key press.
fn copied(rig: &mut Rig) -> String {
    rig.window.input_mut().events.push(Event::Copy);
    rig.window.step();
    let all = &rig.window.output().platform_output.commands;
    all.iter().find_map(|c| if let OutputCommand::CopyText(text) = c { Some(text.clone()) } else { None }).unwrap_or_default()
}

/// The search in the page. The one of the window has the same name.
fn search(rig: &mut Rig, text: &str) {
    let fields = |rig: &Rig| rig.window.query_all_by(|n| n.role() == Role::TextInput && n.label().as_deref() == Some("Find in the details")).count();
    assert_eq!(fields(rig), 1);
    rig.window.get_by(|n| n.role() == Role::TextInput && n.label().as_deref() == Some("Find in the details")).focus();
    rig.frames(2);
    let all = Event::Key { key: Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::CTRL | Modifiers::COMMAND };
    rig.window.input_mut().events.push(all);
    rig.frames(1);
    if text.is_empty() {
        rig.key(Key::Delete);
    } else {
        rig.window.input_mut().events.push(Event::Text(text.into()));
    }
    rig.frames(3);
}

fn choose_file(rig: &mut Rig, name: &str) {
    let folder = rig.pc.home.clone();
    rig.press("Save as text…");
    rig.until("the picker is there", |app| !app.sheets.is_empty());
    seen(rig, "tux-crew-system-info.txt");
    rig.write("Folder", folder.to_str().unwrap());
    rig.key(Key::Enter);
    rig.frames(5);
    rig.write("Name", name);
    rig.until_usable("Save");
    rig.press("Save");
}

fn save(rig: &mut Rig, name: &str) -> String {
    choose_file(rig, name);
    seen(rig, "Saved as ");
    std::fs::read_to_string(rig.pc.home.join(name)).unwrap()
}

#[test]
fn at_a_glance() {
    let mut rig = open();
    rig.picture("system-info");
    assert!(banner(&rig), "{:?}", rig.buttons());
    assert!(rig.sees("AMD Ryzen 7 5800X") && rig.sees("7.1.4-200.fc45.x86_64"));
    for part in ["Overview", "Live sensors", "Processor", "USB devices", "Connected devices", "enp5s0"] {
        assert!(rig.buttons().iter().any(|b| b == part), "{part} among {:?}", rig.buttons());
    }
    assert!(rig.helper.asked().is_empty() && !rig.helper.started.load(Ordering::SeqCst), "nobody asked for a password");
    assert!(rig.app().bridge.job.is_none());
}

#[test]
fn parts_and_headings() {
    let mut rig = open();
    rig.press("Connected devices");
    assert!(rig.sees("Serial number: SN-MOUSE") && !rig.sees("Kernel: ") && !banner(&rig));
    assert!(rig.buttons().iter().any(|b| b == hardware::ODD), "a name is shown as it is");
    rig.press("USB devices");
    assert!(rig.sees("Connected devices: Fast Mouse") && rig.sees("Hubs and controllers: Root Hub"), "a heading shows everything under it");
    rig.press("USB devices");
    let hubs = |rig: &Rig| rig.buttons().iter().any(|b| b == "Hubs and controllers");
    rig.key(Key::ArrowLeft);
    assert!(!hubs(&rig), "it can be closed");
    rig.key(Key::ArrowRight);
    assert!(hubs(&rig));
    rig.press("Rescan");
    seen(&mut rig, ABOUT);
    assert!(rig.sees("Connected devices: Fast Mouse"), "and stays chosen");
}

#[test]
fn searching_in_the_page() {
    let mut rig = open();
    search(&mut rig, "no such thing");
    assert!(rig.sees("Nothing found") && !banner(&rig));
    search(&mut rig, "sn-mouse");
    assert!(rig.sees("USB devices, Connected devices: Fast Mouse") && rig.sees("Serial number: SN-MOUSE"));
    assert!(!rig.sees("Kernel: ") && !rig.sees("Speed: "), "only the lines that have it");
    search(&mut rig, "fast mouse");
    assert!(rig.sees("Speed: 12 Mbit/s"), "all lines below a title that has it");
    rig.press("Cores");
    assert!(rig.sees("Core 0: ") && !rig.sees("SN-MOUSE"), "choosing a part ends the search");
    search(&mut rig, "kernel");
    search(&mut rig, "");
    rig.press("Overview");
    assert!(banner(&rig));
}

#[test]
fn a_low_window_has_no_logo() {
    let mut rig = started(made, 1120.0, 520.0);
    seen(&mut rig, ABOUT);
    assert!(!banner(&rig) && rig.sees("AMD Ryzen 7 5800X"));
}

#[test]
fn a_narrow_window() {
    let mut rig = started(made, 480.0, 900.0);
    seen(&mut rig, ABOUT);
    assert!(rig.sees("AMD Ryzen 7 5800X"));
    rig.press("Parts");
    let name = rig.buttons().into_iter().find(|b| b.trim() == "Connected devices").unwrap();
    rig.press(&name);
    assert!(rig.sees("Serial number: SN-MOUSE"));
}

#[test]
fn copying_lines() {
    let mut rig = open();
    rig.press("Connected devices");
    let line = rig.buttons().into_iter().find(|b| b.starts_with("Serial number: ")).unwrap();
    rig.press(&line);
    assert_eq!(copied(&mut rig), "Serial number\tSN-MOUSE");
    for pressed in [true, false] {
        let modifiers = Modifiers::SHIFT;
        rig.window.input_mut().events.push(Event::Key { key: Key::ArrowUp, physical_key: None, pressed, repeat: false, modifiers });
        rig.frames(1);
    }
    let two = copied(&mut rig);
    assert!(two.lines().count() == 2 && two.ends_with("SN-MOUSE"), "{two}");
}

#[test]
fn the_password_brings_more() {
    let mut rig = open();
    rig.helper.say("hardware", 0, &hardware::ROOT);
    rig.press("Rescan");
    seen(&mut rig, ABOUT);
    assert!(rig.helper.asked().is_empty(), "without the password, it doesn't ask for it");
    rig.press(PASSWORD);
    rig.idle();
    rig.until("the button is gone", |app| app.bridge.job.is_none());
    seen(&mut rig, ABOUT);
    assert!(!rig.can_use(PASSWORD));
    search(&mut rig, "sn-ram");
    assert!(rig.sees("SN-RAM-7"));
    rig.press("Rescan");
    rig.idle();
    seen(&mut rig, ABOUT);
    assert_eq!(rig.helper.asked(), ["hardware", "hardware"], "what needs the password is read again as well");
}

#[test]
fn a_password_while_it_reads() {
    let mut rig = rig_with(
        |pc| {
            hardware::made(&pc);
            pc.answers(|cmd| {
                if cmd[0] == "udevadm" {
                    std::thread::sleep(std::time::Duration::from_millis(300)); // the first thing that is read
                }
                hardware::answer(cmd)
            })
        },
        1120.0,
        800.0,
    );
    rig.helper.say("hardware", 0, &hardware::ROOT);
    rig.app().go_to("SYSTEM INFO");
    rig.frames(2);
    assert!(!rig.can_use("Rescan"), "one after the other");
    rig.press(PASSWORD);
    seen(&mut rig, ABOUT);
    search(&mut rig, "sn-ram");
    assert!(rig.sees("SN-RAM-7"), "it is in what is shown");
}

#[test]
fn no_password_is_no_accident() {
    let mut rig = open();
    *rig.helper.refuses.lock().unwrap() = Some("The password was not given.".into());
    rig.press(PASSWORD);
    rig.idle();
    assert!(rig.sees("The password was not given.") && rig.can_use(PASSWORD) && rig.sees("AMD Ryzen 7 5800X"));
    rig.press("Processor");
    assert!(rig.sees(ABOUT));
}

#[test]
fn sensors_only_while_they_are_in_view() {
    let mut rig = open();
    let pc = rig.pc.clone();
    rig.press("Live sensors");
    seen(&mut rig, "Read every 2 seconds, only while you look at this page.");
    assert!(rig.sees("Temperature (Tctl), 52.1 °C, 52.1 °C, 52.1 °C, limit 90 °C") && rig.sees("812 RPM") && !banner(&rig), "{:?}", rig.buttons());
    assert!(!rig.sees("Core 3"), "the long groups are closed");
    hardware::turn(&pc, 1, 61_000);
    seen(&mut rig, "Temperature (Tctl), 61.0 °C, 52.1 °C, 61.0 °C");
    seen(&mut rig, "Load, ");
    rig.press("Temperature (Tctl), 61.0 °C, 52.1 °C, 61.0 °C, limit 90 °C");
    assert_eq!(copied(&mut rig), "Temperature (Tctl)\t61.0 °C\t52.1 °C\t61.0 °C\tlimit 90 °C");
    std::fs::remove_file(pc.path("/sys/class/hwmon/hwmon1/fan2_input")).unwrap();
    seen(&mut rig, "Fan 2, gone");
    rig.press("Processor");
    hardware::turn(&pc, 2, 88_000);
    std::thread::sleep(std::time::Duration::from_millis(2300));
    rig.frames(5);
    let read = crew::text::date(pc.now(), "%Y-%m-%d %H:");
    let text = save(&mut rig, "info.txt");
    assert!(
        text.contains(&format!("==== Sensors, read {read}"))
            && text.contains(": value, lowest, highest ====")
            && text.contains("61.0 °C, 52.1 °C, 61.0 °C"),
        "{text}"
    );
    assert!(!text.contains("88.0 °C"), "nothing was read meanwhile");
    rig.press("Live sensors");
    seen(&mut rig, "Temperature (Tctl), 88.0 °C, 52.1 °C, 88.0 °C"); // the lowest is remembered
    assert!(rig.helper.asked().is_empty());
}

#[test]
fn the_energy_meter_needs_the_helper() {
    let mut rig = open();
    rig.helper.say("hardware", 0, &hardware::ROOT);
    rig.helper.say("energy", 0, &["package-0 1000000"]);
    rig.press(PASSWORD);
    rig.idle();
    seen(&mut rig, ABOUT);
    rig.press("Live sensors");
    seen(&mut rig, "Read every 2 seconds");
    rig.until("a second reading", |app| app.bridge.admin.running());
    seen(&mut rig, "Power (whole chip), ");
    assert!(rig.helper.asked().iter().filter(|a| *a == "energy").count() >= 2);
}

#[test]
fn a_saved_file_tells_nothing_private() {
    let mut rig = open();
    let text = save(&mut rig, "info.txt");
    assert!(rig.sees(". Serial numbers and addresses are hidden in it."));
    let user = rig.pc.env("USER").unwrap_or("alex".into());
    for private in ["SN-MOUSE", "192.168.1.50", "aa:bb:cc:dd:ee:ff", "aaaaaaaa-bbbb", "sample-pc", &user, rig.pc.home.to_str().unwrap()] {
        assert!(!text.contains(private), "{private} in {text}");
    }
    assert!(text.contains("AMD Ryzen 7 5800X") && text.contains("(hidden)"));
    rig.press("Include serial numbers and addresses");
    let text = save(&mut rig, "all.txt");
    assert!(text.contains("SN-MOUSE") && text.contains("aa:bb:cc:dd:ee:ff") && text.contains("sample-pc"), "{text}");
    assert!(!rig.sees("are hidden in it"));
}

#[test]
fn what_cannot_be_saved_is_said() {
    let mut rig = open();
    choose_file(&mut rig, &"long".repeat(80));
    seen(&mut rig, "It couldn't be saved: File name too long");
    rig.press("Health over time");
    assert!(!rig.sees("It couldn't be saved"));
    choose_file(&mut rig, &"long".repeat(80));
    seen(&mut rig, "It couldn't be saved: File name too long");
    let part = |file: std::io::Result<std::fs::DirEntry>| file.unwrap().file_name().to_string_lossy().contains("long");
    assert!(!std::fs::read_dir(&rig.pc.home).unwrap().any(part));
}

#[test]
fn nothing_known_is_no_guess() {
    let mut rig = started(|pc| pc, 1120.0, 800.0);
    seen(&mut rig, ABOUT);
    rig.press("Processor");
    assert!(rig.sees("Name: Not available"), "{:?}", rig.buttons());
    assert!(rig.can_use("Save as text…"));
}

#[test]
fn the_screens_of_the_window() {
    let mut rig = rig_with(made, 1120.0, 800.0);
    let screen = Screen { name: "DP-9".into(), width: 1080, height: 1920, hz: 75.0, ..Screen::default() };
    rig.app().bridge.screens = Box::new(move || vec![screen.clone()]);
    rig.app().go_to("SYSTEM INFO");
    seen(&mut rig, ABOUT);
    assert!(rig.sees("Display (DP-9): 1080 x 1920 at 75 Hz") || rig.sees("1080 x 1920 at 75 Hz"), "{:?}", rig.buttons());
    assert!(!rig.sees("scale "));
}

#[test]
fn the_search_of_the_window_opens_the_right_side() {
    let mut rig = open();
    rig.press("Processor");
    for (view, sensors) in [(1, true), (0, false)] {
        rig.app().go_to("CHECK-UP");
        rig.app().go_to("SYSTEM INFO");
        *rig.app().pages.info.view().unwrap().0 = view;
        rig.frames(3);
        assert!(banner(&rig) != sensors, "{view}");
    }
}

/// A laptop with a card from Intel, and one from NVIDIA behind it.
fn two_cards(pc: Pc) -> Pc {
    hardware::made(&pc);
    let names = "8086  Intel Corporation\n\t46a6  Alder Lake-P GT2 [Iris Xe Graphics]\n10de  NVIDIA Corporation\n\t2503  GA106 [GeForce RTX 3060]\n";
    std::fs::create_dir_all(pc.path("/usr/share/hwdata")).unwrap();
    std::fs::write(pc.path("/usr/share/hwdata/pci.ids"), names).unwrap();
    for (address, vendor, device, driver) in [("0000:00:02.0", "0x8086", "0x46a6", "i915"), ("0000:0a:00.0", "0x10de", "0x2503", "nvidia")] {
        let place = pc.path("/sys/bus/pci/devices").join(address);
        std::fs::create_dir_all(&place).unwrap();
        for (name, value) in
            [("class", "0x030000"), ("vendor", vendor), ("device", device), ("subsystem_vendor", "0x1462"), ("subsystem_device", "0x5136")]
        {
            std::fs::write(place.join(name), value).unwrap();
        }
        std::os::unix::fs::symlink(format!("/x/drivers/{driver}"), place.join("driver")).unwrap();
    }
    const SAYS: &str = "<nvidia_smi_log><timestamp>Thu Jan  1 12:00:00 2026</timestamp><driver_version>575.64.05</driver_version>\
        <cuda_version>12.9</cuda_version><attached_gpus>1</attached_gpus><gpu id=\"00000000:0A:00.0\">\
        <product_name>NVIDIA GeForce RTX 3060</product_name><product_architecture>Ampere</product_architecture>\
        <persistence_mode>Disabled</persistence_mode><vbios_version>94.06.2F.00.9A</vbios_version><fan_speed>30 %</fan_speed>\
        <performance_state>P2</performance_state>\
        <gpu_power_readings><average_power_draw>92.41 W</average_power_draw><current_power_limit>170.00 W</current_power_limit></gpu_power_readings>\
        <processes><process_info><pid>4242</pid><type>G</type><process_name>/usr/bin/game</process_name><used_memory>2048 MiB</used_memory>\
        </process_info></processes></gpu></nvidia_smi_log>";
    pc.answers(|cmd| if cmd[0] == "nvidia-smi" { Some((0, SAYS.into())) } else { hardware::answer(cmd) })
}

/// Also when it was never open, and has to read everything first.
#[test]
fn the_search_of_the_window_finds_what_nvidia_smi_says() {
    let mut rig = rig_with(two_cards, 1120.0, 800.0);
    rig.app().go_to("SYSTEM INFO");
    *rig.app().pages.info.view().unwrap().0 = 3;
    seen(&mut rig, "NVIDIA driver report");
    assert!(rig.sees("PID 4242: /usr/bin/game, graphics, 2048 MiB"), "{:?}", rig.buttons());
    assert!(rig.can_use("GeForce RTX 3060"), "in view in the list: {:?}", rig.buttons());
    for group in ["Memory", "Motherboard", "Processor", "System"] {
        rig.press(group);
        rig.key(Key::ArrowLeft); // closes it
        rig.frames(2);
    }
    *rig.app().pages.info.view().unwrap().0 = 3;
    rig.picture("nvidia-smi");
    rig.app().go_to("CHECK-UP");
    rig.app().go_to("SYSTEM INFO");
    rig.press("Graphics");
    rig.key(Key::ArrowLeft);
    rig.frames(2);
    rig.press("Live sensors");
    assert!(!rig.sees("NVIDIA driver report") && !rig.sees("OpenGL and Vulkan"));
    *rig.app().pages.info.view().unwrap().0 = 3;
    rig.frames(3);
    assert!(rig.sees("NVIDIA driver report") && rig.sees("OpenGL and Vulkan"), "{:?}", rig.buttons());
}
