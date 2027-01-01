// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The name of the app, and where it keeps its own files.

use std::path::PathBuf;

use crate::pc::Pc;

pub const NAME: &str = "Tux Crew";
pub const ID: &str = "tux-crew";
/// Another name under which files, units and menu entries for this app can be on a PC. `moving` brings them under the one above.
pub const OTHER_NAME: &str = "Linux Janitor";
pub const OTHER_ID: &str = "linux-janitor";
/// A profile or schedule can name these steps, but there is nothing behind them. They are read as if they weren't there.
pub const GONE: [&str; 1] = ["pyenv"];
pub const PROJECT: &str = "https://github.com/JERD-ME/Tux-Crew";

/// The user's choices. Always in the same place, also where XDG_CONFIG_HOME names another one: a scheduled run doesn't get to hear of that, and it must
/// never miss the never-touch list.
pub fn config(pc: &Pc) -> PathBuf {
    pc.home.join(".config").join(ID)
}

/// What the app remembers by itself: history, snapshots, results.
pub fn data(pc: &Pc) -> PathBuf {
    pc.home.join(".local/share").join(ID)
}

/// Where locks and the door for a second start are. Private to the user: other accounts must not be able to talk to the window.
pub fn runtime(pc: &Pc) -> PathBuf {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let own = pc.env("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.metadata().is_ok_and(|m| m.is_dir() && m.uid() == pc.uid));
    own.unwrap_or_else(|| {
        let folder = data(pc);
        let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder);
        folder
    })
}

/// The number of this version, as people see it.
pub const VERSION: &str = "1.5.0";
/// Meant for trying out. The user then hears of later pre-releases as well.
pub const PRE_RELEASE: bool = false;

/// "1.5.0", or "1.5.0 Pre-release"
pub fn version() -> String {
    if PRE_RELEASE { format!("{VERSION} Pre-release") } else { VERSION.into() }
}

/// When this file was built, such as "2026-12-24". None: not a finished build.
pub fn built() -> Option<&'static str> {
    option_env!("CREW_BUILD")
}
