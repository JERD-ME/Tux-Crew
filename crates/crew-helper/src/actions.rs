// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Everything that this helper can be asked to do. There is nothing else.

use crate::helper::{Helper, Step};
use crate::{
    accounts, aide, auditlog, bans, busy, confine, containers, crashes, disks, drivers, earlier, encrypt, firewall, firmware, fstab, gear, goback,
    guard, guards, installs, iscsi, kernel, look, lynis, newsources, packages, points, printers, privacy, raid, realtime, recover, removals, rescue,
    rules, sandboxes, scan, schedule, services, signing, snitch, sources, sticks, suricata, traffic, uninstall, updates, usb, vault, virus,
};

pub struct Action {
    name: &'static str,
    /// Gets the words that stand behind the name.
    run: fn(&mut Helper, &[&str]) -> Step,
    /// Words can stand behind the name. The action checks them itself.
    words: bool,
    free: bool,
    /// It changes packages, kernels or boot images, or asks about that.
    system: bool,
}

impl Action {
    const fn new(name: &'static str, run: fn(&mut Helper, &[&str]) -> Step) -> Action {
        Action { name, run, words: false, free: false, system: false }
    }
    const fn words(self) -> Action {
        Action { words: true, ..self }
    }
    /// It also runs while another one of us is at work, because it changes nothing, or nothing that could get in the way.
    const fn free(self) -> Action {
        Action { free: true, ..self }
    }
    const fn system(self) -> Action {
        Action { system: true, ..self }
    }
    pub fn is_free(&self) -> bool {
        self.free
    }

    /// Whoever calls this has the lock, unless the action is free.
    pub fn run(&self, h: &mut Helper, words: &[&str]) -> Step {
        self.may(h)?;
        (self.run)(h, words)
    }

    pub fn may(&self, h: &Helper) -> Step {
        if self.system { goback::settled(h, self.name.ends_with("kernels")) } else { Ok(()) }
    }
}

const ACTIONS: &[Action] = &[
    Action::new("ping", ping).free(),
    Action::new("keep", guard::keep).words().free(),
    // other package managers
    Action::new("who", busy::who).free(),
    Action::new("stop-download", busy::stop_download).free(),
    Action::new("preview-upgrade", updates::preview_upgrade).free(),
    Action::new("upgrade", updates::upgrade).system(),
    Action::new("clean", updates::clean),
    // more packages: a list first
    Action::new("preview-install", installs::preview_install).system().words().free(),
    Action::new("install", installs::install).system().words(),
    // removing packages: a list first
    Action::new("preview-kernels", removals::preview_kernels).system().free(),
    Action::new("kernels", removals::kernels).system(),
    Action::new("preview-unneeded", removals::preview_unneeded).system().free(),
    Action::new("unneeded", removals::unneeded).system(),
    Action::new("preview-uninstall", uninstall::preview_uninstall).system().words().free(),
    Action::new("uninstall", uninstall::uninstall).system().words(),
    Action::new("preview-uninstall-snap", uninstall::preview_uninstall_snap).system().words().free(),
    Action::new("uninstall-snap", uninstall::uninstall_snap).system().words(),
    Action::new("preview-firmware", firmware::preview).system().free(),
    Action::new("firmware", firmware::firmware).system(),
    // putting back what an update replaced: a list first
    Action::new("preview-earlier", earlier::preview).system().words().free(),
    Action::new(crew_base::updates::EARLIER, earlier::earlier).system().words(),
    Action::new(crew_base::updates::ARCHIVE, earlier::archive).system(),
    // building again, and comparing
    Action::new("boot-image", drivers::boot_image).system(),
    Action::new("nvidia", drivers::nvidia).system(),
    // Secure Boot
    Action::new(crew_base::signing::SIGN, signing::sign).system(),
    Action::new(crew_base::signing::REGISTER, signing::register).words(),
    Action::new(crew_base::signing::FORGET, signing::forget),
    Action::new("verify", packages::verify),
    // deleting: a list first
    Action::new("preview-tmp", privacy::preview_tmp).free(),
    Action::new("tmp", privacy::tmp),
    Action::new("preview-crash-files", privacy::preview_crash_files).free(),
    Action::new("crash-files", privacy::crash_files),
    Action::new("preview-var-cache", privacy::preview_var_cache).free(),
    Action::new("var-cache", privacy::var_cache),
    Action::new("preview-root-history", privacy::preview_root_history).free(),
    Action::new("root-history", privacy::root_history),
    Action::new("preview-root-files", privacy::preview_root_files).free(),
    Action::new("root-files", privacy::root_files),
    Action::new("preview-root-trash", privacy::preview_root_trash).free(),
    Action::new("root-trash", privacy::root_trash),
    Action::new("preview-apt-lists", privacy::preview_apt_lists).free(),
    Action::new("apt-lists", privacy::apt_lists),
    Action::new("preview-snap-cache", privacy::preview_snap_cache).free(),
    Action::new("snap-cache", privacy::snap_cache),
    Action::new("preview-snap-old", privacy::preview_snap_old).free(),
    Action::new("snap-old", privacy::snap_old),
    Action::new("crash-records", crashes::delete).words(),
    Action::new("preview-all-logs", privacy::preview_all_logs).free(),
    Action::new("all-logs", privacy::all_logs),
    Action::new("logs", privacy::logs),
    Action::new("preview-older-logs", privacy::preview_older_logs).words().free(),
    Action::new("older-logs", privacy::older_logs).words(),
    Action::new(crew_base::printers::ACTION, printers::printing).words(),
    Action::new(crew_base::sandboxes::FLATPAK, sandboxes::flatpak).words(),
    Action::new(crew_base::sandboxes::SNAP, sandboxes::snap).words(),
    Action::new(crew_base::sandboxes::TIMES, sandboxes::times).words(),
    Action::new("look-containers", containers::look).free(),
    Action::new("preview-container", containers::preview).words().free(),
    Action::new("container", containers::remove).words(),
    // disks and other hardware
    Action::new("hardware", disks::hardware).free(),
    Action::new(crew_base::traffic::COUNT, traffic::report).free(),
    Action::new("energy", disks::energy).free(),
    Action::new("smart", disks::smart).free(),
    Action::new("self-test", disks::self_test).words(),
    Action::new("write-stick", sticks::write_stick).words(),
    Action::new(crew_base::fstab::ACTION, fstab::change).words(),
    Action::new("rescue", rescue::rescue).words(),
    Action::new(crew_base::recover::RECOVER, recover::recover).words(),
    Action::new(crew_base::recover::SEARCH, recover::find).words(),
    Action::new(crew_base::recover::PUT_BACK, recover::put_back).words(),
    // other devices
    Action::new(crew_base::scan::ACTION, scan::scan).words().free(),
    Action::new(crew_base::iscsi::ACTION, iscsi::iscsi).words(),
    Action::new(crew_base::iscsi::LOOK, iscsi::look).free(),
    Action::new("encrypt", encrypt::encrypt).words(),
    Action::new(crew_base::raid::ACTION, raid::raid).words(),
    Action::new("drive-password", encrypt::drive_password).words(),
    Action::new(crew_base::veracrypt::OPEN, vault::open).words(),
    Action::new(crew_base::veracrypt::CLOSE, vault::close).words(),
    Action::new(crew_base::veracrypt::FILL, vault::fill).words(),
    Action::new(crew_base::veracrypt::MAKE, vault::make_it).words(),
    Action::new(crew_base::veracrypt::CHANGE, vault::change).words(),
    Action::new(crew_base::veracrypt::SAVE, vault::save).words(),
    Action::new(crew_base::veracrypt::BRING, vault::bring).words(),
    Action::new("power-profile", disks::power_profile).words(),
    Action::new(crew_base::pads::ALLOW, rules::allow).words(),
    Action::new(crew_base::wake::LET, rules::wake).words(),
    Action::new(crew_base::wake::FORGET, rules::forget_wake),
    Action::new("trim", disks::trim),
    Action::new("trim-now", disks::trim_now),
    Action::new("scrub", disks::scrub),
    // services and programs
    Action::new("service", services::service).words().free(),
    Action::new(crew_base::wake::GRAPHICS, services::graphics),
    Action::new("process", services::process).words().free(),
    Action::new("network", services::network),
    Action::new("ssh-off", services::ssh_off),
    Action::new("store-reset", services::store_reset),
    Action::new("reset-failed", services::reset_failed),
    Action::new("flatpak-repair", sources::flatpak_repair),
    // restore points
    Action::new("restore-point", points::restore_point).words(),
    Action::new("restore-delete", points::restore_delete).words(),
    Action::new("restore-list", points::restore_list).words().free(),
    Action::new("restore-file", points::restore_file).words().free(),
    Action::new("restore-sizes", points::restore_sizes).free(),
    Action::new("preview-goback", goback::preview_goback).words(),
    Action::new("goback", goback::goback).words(),
    Action::new("goback-return", goback::goback_return),
    Action::new("preview-goback-keep", goback::preview_goback_keep),
    Action::new("goback-keep", goback::goback_keep),
    // the pages of the system's own tools
    Action::new("look-logs", look::logs).words().free(),
    Action::new("look-accounts", look::accounts).free(),
    Action::new("account", accounts::account).words(),
    Action::new("group", accounts::group).words(),
    Action::new("look-firewall", firewall::look).free(),
    Action::new("preview-firewall", firewall::preview).words().free(),
    Action::new("firewall", firewall::change).words(),
    Action::new("firewall-on", firewall::on).words(),
    Action::new(crew_base::bans::LOOK, bans::look).free(),
    Action::new(crew_base::bans::ACTION, bans::change).words(),
    Action::new(crew_base::aide::LOOK, aide::look).free(),
    Action::new(crew_base::aide::REMEMBER, aide::remember),
    Action::new(crew_base::aide::CHECK, aide::check),
    Action::new(crew_base::aide::ACCEPT, aide::accept).words(),
    Action::new(crew_base::lynis::LOOK, lynis::look).free(),
    Action::new(crew_base::lynis::RUN, lynis::run),
    Action::new(crew_base::lynis::DETAILS, lynis::details).words().free(),
    Action::new(crew_base::lynis::SKIP, lynis::skip).words(),
    Action::new(crew_base::auditlog::LOOK, auditlog::look).free(),
    Action::new(crew_base::auditlog::ACTION, auditlog::change).words(),
    Action::new(crew_base::suricata::LOOK, suricata::look).free(),
    Action::new(crew_base::suricata::ACTION, suricata::change).words(),
    Action::new(crew_base::usb::LOOK, usb::look).free(),
    Action::new(crew_base::usb::ACTION, usb::change).words(),
    Action::new(crew_base::snitch::LOOK, snitch::look).free(),
    Action::new(crew_base::snitch::ACTION, snitch::change).words(),
    Action::new(crew_base::guards::LOOK, guards::look).free(),
    Action::new(crew_base::guards::ACTION, guards::change).words(),
    Action::new("source", sources::source).words(),
    Action::new("add-source", newsources::add_source).system().words(),
    Action::new("look-confine", confine::look).free(),
    Action::new("confine", confine::change).words(),
    Action::new("virus-update", virus::update),
    Action::new(crew_base::realtime::ACTION, realtime::change).words(),
    Action::new("look-power", gear::power).free(),
    Action::new("tlp", gear::tlp).words(),
    Action::new("battery-limit", gear::battery_limit).words(),
    Action::new("look-drives", gear::drives).free(),
    Action::new("time", gear::time).words(),
    Action::new("kernel", kernel::kernel).words(),
    // scheduled runs. These wait for each other by themselves, step by step
    Action::new("schedule-set", schedule::set).words().free(),
    Action::new("schedule-remove", schedule::remove).free(),
    Action::new("schedule-refresh", schedule::refresh).free(),
    Action::new("schedule-now", schedule::now).free(),
    Action::new("unattended", schedule::unattended).words().free(),
    Action::new("move-in", schedule::move_in),
];

fn ping(h: &mut Helper, _: &[&str]) -> Step {
    h.say("ok");
    Ok(())
}

/// The action of a line, and the words behind its name. None: there is no such action.
pub fn find(line: &str) -> Option<(&'static Action, Vec<&str>)> {
    if line.contains(char::is_control) {
        return None;
    }
    let (name, words) = line.split_once(' ').map_or((line, None), |(name, words)| (name, Some(words)));
    let action = ACTIONS.iter().find(|a| a.name == name && (a.words || words.is_none()))?;
    Some((action, words.unwrap_or_default().split(' ').filter(|w| !w.is_empty()).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table() {
        let mut names: Vec<&str> = ACTIONS.iter().map(|a| a.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), ACTIONS.len()); // none twice
        assert!(names.iter().all(|n| n.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')));
    }

    #[test]
    fn what_a_line_means() {
        let words = |line| find(line).map(|(a, words)| (a.name, words));
        assert_eq!(words("ping"), Some(("ping", vec![])));
        assert_eq!(words("keep  a b "), Some(("keep", vec!["a", "b"])));
        assert_eq!(words("keep"), Some(("keep", vec![])));
        for line in ["", " ping", "ping ", "ping x", "Ping", "pin", "keep\ta", "ping;id", "$(ping)", "who\r"] {
            assert_eq!(words(line), None, "{line:?}");
        }
    }
}
