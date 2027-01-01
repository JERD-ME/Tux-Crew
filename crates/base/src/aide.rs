// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! AIDE, which remembers what the files of the system look like. The names of the actions of the admin helper.

/// What is remembered, and the report of the last check.
pub const LOOK: &str = "look-aide";
/// Remembers the files as they are now.
pub const REMEMBER: &str = "aide-remember";
pub const CHECK: &str = "aide-check";
/// aide-accept <time of the report>: what that check found counts as right from now on.
pub const ACCEPT: &str = "aide-accept";

/// Where its settings are: at Debian and its relatives in a folder of their own.
pub const SETTINGS: [&str; 2] = ["/etc/aide.conf", "/etc/aide/aide.conf"];
