// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! How a step ended, when that is an answer and not a failure. The admin helper uses the same numbers. What a program itself ends with never
//! gets here: only `DONE` or `FAILED`.

pub const DONE: i32 = 0;
pub const FAILED: i32 = 1;
/// Not available on this system.
pub const MISSING: i32 = 3;
/// Done, and there is something to look at.
pub const FOUND: i32 = 5;
pub const STOPPED: i32 = 6;
/// A program is open.
pub const BLOCKED: i32 = 7;
/// A file that chattr has locked.
pub const LOCKED: i32 = 8;
/// A download failed.
pub const NOT_LOADED: i32 = 9;
/// Something else is updating.
pub const BUSY: i32 = 10;
/// Needs the user.
pub const HELD: i32 = 11;
pub const DAMAGED: i32 = 12;
pub const PARTLY: i32 = 13;
/// It is on the never-touch list.
pub const KEPT: i32 = 14;
