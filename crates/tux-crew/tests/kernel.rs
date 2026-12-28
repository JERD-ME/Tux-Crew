// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The views Kernel settings and Memory & limits.

mod common;

use common::{Rig, rig_with};

fn rig(place: &'static str, high: f32) -> Rig {
    let mut rig = rig_with(
        |pc| {
            for (name, value) in [
                ("vm/swappiness", "60"),
                ("vm/dirty_ratio", "20"),
                ("vm/user_reserve_kbytes", "131072"),
                ("kernel/kptr_restrict", "1"),
                ("kernel/sysrq", "16"),
                ("fs/inotify/max_user_watches", "524288"),
                ("fs/inotify/max_user_instances", "128"),
                ("fs/inotify/max_queued_events", "16384"),
                ("net/ipv4/tcp_congestion_control", "cubic"),
            ] {
                pc.put(&format!("/proc/sys/{name}"), format!("{value}\n"));
            }
            pc.put("/usr/lib/sysctl.d/10-map.conf", "fs.inotify.max_user_watches = 524288\n");
            pc.put("/proc/swaps", "Filename Type Size Used Priority\n/dev/zram0 partition 8388604 0 100\n");
            crew::steam::samples::furnish(&pc);
            pc
        },
        1120.0,
        high,
    );
    rig.app().go_to(place);
    rig.read("the page has looked", |lines| lines.len() > 3);
    rig
}

#[test]
fn a_setting_is_changed_and_put_back() {
    let mut rig = rig("KERNEL SETTINGS", 1000.0);
    rig.picture("kernel1");
    rig.choose("Kernel addresses hidden, 1 (from normal programs)");
    rig.press("Change…");
    rig.take("New value", "0 (no)");
    rig.take("How long", "Only until the next start");
    rig.picture("kernel2");
    rig.press("Go on…");
    rig.asks("Set kernel.kptr_restrict to 0 (no)?");
    assert!(rig.warned("protected less than now"), "{}", rig.output());
    rig.picture("kernel3");
    rig.helper.say("kernel set kernel.kptr_restrict MA== now", 0, &["kernel.kptr_restrict = 0"]);
    rig.answer("y");
    rig.idle();
    assert!(rig.helper.asked().contains(&"kernel set kernel.kptr_restrict MA== now".to_string()), "{:?}", rig.helper.asked());
}

#[test]
fn a_value_has_to_be_one() {
    let mut rig = rig("KERNEL SETTINGS", 1000.0);
    rig.choose("Unwritten data before programs wait, in % of the memory, 20");
    rig.press("Change…");
    rig.write("New value", "é");
    rig.press("Go on…");
    rig.until_sees("Type the new value first");
    rig.write("New value", "5");
    rig.press("Go on…");
    rig.asks("Set vm.dirty_ratio to 5?");
    assert!(rig.sees("within 30 seconds"), "{}", rig.output());
    rig.answer("n");
}

#[test]
fn what_games_need() {
    let mut rig = rig("MEMORY & LIMITS", 1000.0);
    rig.choose("How early memory moves to swap (swappiness), 60");
    rig.until_sees("The swap of this PC is compressed memory (zram).");
    rig.picture("tuning1");
    rig.press("Change…");
    rig.take("New value", "10 (late)");
    rig.press("Go on…");
    rig.asks("Set vm.swappiness to 10?");
    rig.helper.say("kernel set vm.swappiness MTA= kept", 0, &["vm.swappiness = 10"]);
    rig.answer("y");
    rig.idle();
    rig.choose("Watchers (max_user_instances), 128");
    rig.press("Change…");
    rig.take("New value", "Another value");
    rig.write("Which one", "5");
    rig.press("Go on…");
    rig.until_sees("Type a number from 128 to 1048576.");
    rig.picture("tuning2");
    rig.press("Cancel");
    rig.press("Kernel settings");
    rig.read("the other page", |lines| lines.iter().any(|l| l.starts_with("Kernel addresses hidden")));
}
