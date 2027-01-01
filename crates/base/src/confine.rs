// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the app and its admin helper both have to know about SELinux and AppArmor, the walls around programs.

pub const ENFORCE: &str = "/sys/fs/selinux/enforce";
/// The switches ("booleans") of the rules, one file for each: what counts now, and what is waiting to count.
pub const SWITCHES: &str = "/sys/fs/selinux/booleans";
pub const CONFIG: &str = "/etc/selinux/config";
/// "Y" when AppArmor is on.
pub const ARMOR: &str = "/sys/module/apparmor/parameters/enabled";
/// "1" when programs without rules of their own may not make namespaces, as on Ubuntu.
pub const NAMESPACES: &str = "/proc/sys/kernel/apparmor_restrict_unprivileged_userns";
pub const RULES: &str = "/etc/apparmor.d";
/// Begins the name of each file with rules that this app has made.
pub const OURS: &str = "tux-crew.";

/// The switches that this app may change, and which way: each allows something that is often blocked on a PC at home.
pub const MAY_SWITCH: [(&str, bool); 17] = [
    ("selinuxuser_execheap", true),
    ("selinuxuser_execmod", true),
    ("selinuxuser_execstack", true),
    ("mmap_low_allowed", true),
    ("domain_can_mmap_files", true),
    ("deny_ptrace", false),
    ("use_nfs_home_dirs", true),
    ("use_samba_home_dirs", true),
    ("use_fusefs_home_dirs", true),
    ("samba_enable_home_dirs", true),
    ("httpd_enable_homedirs", true),
    ("httpd_can_network_connect", true),
    ("virt_use_nfs", true),
    ("virt_use_samba", true),
    ("virt_use_usb", true),
    ("container_use_devices", true),
    ("container_manage_cgroup", true),
];

/// Without rules for these, nothing would be left of the protection, or nobody could sign in when something goes wrong.
const NEVER_LOOSE: [&str; 9] = ["init_t", "kernel_t", "systemd_", "sshd_", "passwd_", "chkpwd_", "policykit_", "unconfined_t", "user_t"];

/// May the rules for this kind of program only log what they would block?
pub fn may_loosen(domain: &str) -> bool {
    domain.ends_with("_t") && !NEVER_LOOSE.iter().any(|name| domain.starts_with(name))
}

/// These run whatever they are given, so an exception for one of them would be one for every program.
pub fn runs_anything(program: &str) -> bool {
    const ALL: [&str; 26] = [
        "sh", "bash", "dash", "zsh", "fish", "ksh", "mksh", "tcsh", "csh", "busybox", "toybox", "env", "perl", "ruby", "node", "nodejs", "php",
        "lua", "java", "bwrap", "unshare", "nsenter", "setpriv", "sudo", "pkexec", "ld.so",
    ];
    ALL.contains(&program) || program.starts_with("python") || program.starts_with("ld-linux")
}

/// The admin helper says this in place of the log when that doesn't answer.
pub const SILENT: &str = "the log didn't answer";

/// So many lines are read.
const MOST: &str = "4000";

/// Are there older ones that aren't in this answer?
pub fn is_cut(lines: usize) -> bool {
    lines >= MOST.parse().expect("a number")
}

/// What asks the journal for all that was blocked in the last week, the newest first.
pub fn journal() -> Vec<&'static str> {
    let mut cmd = vec!["journalctl", "--since=-7d", "-r", "-n", MOST, "-o", "short-unix", "-q", "--no-hostname", "--no-pager", "--all"];
    cmd.extend([
        "--case-sensitive=yes",
        "--grep=avc: +denied|apparmor=\"(DENIED|ALLOWED)\"|operation=\"userns_create\"",
        "_TRANSPORT=audit",
        "+",
        "_TRANSPORT=kernel",
        "+",
        "_COMM=dbus-daemon", // that of a session doesn't talk to the audit system
    ]);
    cmd
}

/// Is it a line that says so? For logs that are files.
pub fn tells(line: &str) -> bool {
    line.contains("avc:  denied")
        || line.contains("avc: denied")
        || ["apparmor=\"DENIED\"", "apparmor=\"ALLOWED\"", "operation=\"userns_create\""].iter().any(|mark| line.contains(mark))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_keeps_its_rules() {
        for name in ["init_t", "sshd_t", "sshd_session_t", "systemd_logind_t", "unconfined_t", "httpd", "*", ""] {
            assert!(!may_loosen(name), "{name}");
        }
        assert!(may_loosen("httpd_t") && may_loosen("cupsd_t"));
    }

    #[test]
    fn programs_that_run_others() {
        assert!(["bash", "python3.14", "bwrap", "ld-linux-x86-64.so.2"].into_iter().all(runs_anything));
        assert!(!runs_anything("Obsidian.AppImage") && !runs_anything("chrome"));
    }
}
