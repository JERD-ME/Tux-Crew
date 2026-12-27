// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What cargo alone can't do: `cargo xtask build` makes the AppImages, and `cargo xtask words` brings the translations up to date.

mod image;
mod licenses;
mod words;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const USAGE: &str = "\
cargo xtask build    makes dist/Tux_Crew-x86_64.AppImage, dist/Tux_Crew-aarch64.AppImage and dist/SHA256SUMS.
                     With x86_64 or aarch64 behind it, only that one
cargo xtask words    puts the new texts of the app into crates/crew/languages/*.po, and says how far each language is";

/// The folder with the whole source.
pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().expect("the folder of the source")
}

/// Runs it in the folder of the source. It has to work.
pub fn run(command: &mut Command) -> Result<()> {
    let done = command.current_dir(root()).status().map_err(|e| format!("{}: {e}", command.get_program().display()))?;
    if done.success() { Ok(()) } else { Err(format!("{command:?} failed").into()) }
}

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let done = match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["build"] => image::build(&image::PROCESSORS),
        ["build", one] if image::PROCESSORS.contains(&one) => image::build(&[one]),
        ["words"] => words::update(),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}
