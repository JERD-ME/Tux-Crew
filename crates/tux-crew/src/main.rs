// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Starts the window, or does what it was asked for without one, or says in plain words why it can't.

use std::process::ExitCode;
use std::sync::Arc;

use crew::admin::Helper;
use crew::pc::Pc;
use crew::{alerts, appimage, boxed, menuentry, moving, names, notices, schedrun, tr, words};
use tux_crew::{image, shell, unpack};

/// The admin helper, for the password window of the desktop.
static HELPER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/helper"));

const USAGE: &str = "Tux Crew: check-ups, updates and cleanup for Linux desktops.

Start it without options to open the window.

  --scheduled       do what is on the schedule now, without a window (the timer uses this)
  --show-last-run   open the window with the summary of the last scheduled run (a click on the notification uses this)
  --wait-for-click  show a result as a notification and wait for a click on it (a scheduled run uses this)
  --watch           watch for what is turned on under Alerts, and under Security for the camera and the
                    microphone, without a window
  --sandbox NUMBER  start a program in its sandbox, without a window of this app (the app menu uses this)
  --no-opengl       draw the window without the graphics card, for when the picture is broken. Where OpenGL
                    doesn't work at all, the app finds out by itself
  --version         show the version
  --help            show this text";

fn main() -> ExitCode {
    let options: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    // there is nothing to unpack before the start
    let mut options: Vec<&str> = options.iter().map(String::as_str).filter(|o| *o != "--appimage-extract-and-run").collect();
    if options == [image::DRAW] {
        return image::draw_for_the_app();
    }
    let pc = appimage::known(Pc::real());
    if let Some(code) = unpack::asked(&pc, &options) {
        return code;
    }
    let opengl = !options.contains(&shell::NO_OPENGL);
    options.retain(|o| *o != shell::NO_OPENGL);
    let show_last = options == [notices::SHOW];
    match options[..] {
        ["--help" | "-h"] => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        ["--version" | "-V"] => {
            println!("{} {}", names::NAME, names::version());
            return ExitCode::SUCCESS;
        }
        [] | ["--scheduled" | "--watch"] => {}
        [notices::WAIT, _, _] | [boxed::OPTION, _] => {}
        _ if show_last => {}
        _ => {
            eprintln!("Unknown option: {}\n\n{USAGE}", options.join(" "));
            return ExitCode::from(2);
        }
    }
    let is_root = nix::unistd::geteuid().is_root();
    let window = options.is_empty() || show_last;
    let brought = if window && !is_root { moving::bring(&pc) } else { None };
    words::choose_now(words::chosen(&names::config(&pc).join("language")));
    if is_root {
        let why = tr!("Start Tux Crew as yourself, not as root or with sudo. It asks for your password when it needs it.");
        return shell::cannot_start(&pc, &why);
    }
    image::draw_apart("/proc/self/exe");
    let admin = Arc::new(Helper::new(HELPER));
    let code = match options[..] {
        ["--scheduled"] => schedrun::run(&pc, admin),
        ["--watch"] => alerts::watch(&pc),
        [boxed::OPTION, id] => boxed::from_menu(&pc, id),
        [notices::WAIT, title, text] => {
            if let Some(app) = menuentry::menu_target(&pc) {
                notices::wait_for_click(&pc, title, text, &app.to_string_lossy());
            }
            0
        }
        _ => return shell::open(&pc, admin, show_last, brought, opengl),
    };
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
