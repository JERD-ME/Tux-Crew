// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Where the system keeps what it knows about programs that crashed.

/// The action of the admin helper that deletes it, and the word for all of it.
pub const DELETE: &str = "crash-records";
pub const ALL: &str = "all";
/// Ubuntu's reports, and what systemd keeps: a file for each crash.
pub const FILES: [&str; 2] = ["/var/crash", "/var/lib/systemd/coredump"];
/// What ABRT keeps: a folder for each crash. Older systems have the second place.
pub const REPORTS: [&str; 2] = ["/var/spool/abrt", "/var/tmp/abrt"];
pub const FOLDERS: [&str; 4] = [FILES[0], FILES[1], REPORTS[0], REPORTS[1]];
