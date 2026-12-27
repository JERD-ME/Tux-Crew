// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Puts the finished admin helper and the licenses of the libraries into the app. `cargo xtask build` makes them first. Without them, in tests, their
//! places stay empty.

use std::path::Path;
use std::{env, fs};

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let folder = env::var("OUT_DIR").expect("cargo sets it");
    for (name, file) in [("TUX_CREW_HELPER", "helper"), ("TUX_CREW_LICENSES", "licenses.txt")] {
        println!("cargo::rerun-if-env-changed={name}");
        let to = Path::new(&folder).join(file);
        match env::var(name) {
            Ok(from) => {
                println!("cargo::rerun-if-changed={from}");
                fs::copy(&from, &to).unwrap_or_else(|e| panic!("{from}: {e}"));
            }
            Err(_) => fs::write(&to, b"").expect("a place for it"),
        }
    }
}
