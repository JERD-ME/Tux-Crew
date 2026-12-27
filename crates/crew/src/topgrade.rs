// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Updates what the other steps don't know, through Topgrade: a separate program that calls the updaters of developer tools, editors and
//! more. It only runs where the user has installed it, with the user's own rights, and after its list of commands was shown.

use std::io::ErrorKind;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use regex::Regex;
use tempfile::{Builder, TempDir};

use crate::pc::{Emit, Pc, Stopper};
use crate::step::{Fix, ended, job, worked};
use crate::text::{clean_line, printable, reason};
use crate::{tr, trn};

pub const ID: &str = "topgrade";
pub const LINK: &str = "https://github.com/topgrade-rs/topgrade";

/// The steps of this app do these, and take care of more. Without them, Topgrade isn't run at all.
const OURS: [&str; 4] = ["system", "flatpak", "snap", "firmware"];
/// Left out where this version has them: itself, other computers, and what always needs admin rights.
const OUT: [&str; 18] = [
    "self_update",
    "remotes",
    "restarts",
    "config_update",
    "am",
    "deb_get",
    "pacstall",
    "pacdef",
    "lure",
    "dkp_pacman",
    "pkgin",
    "waydroid",
    "auto_cpufreq",
    "mandb",
    "pkgfile",
    "certbot",
    "clam_av_db",
    "ruby_gems",
];
/// Where developer tools put programs. Sessions of a desktop often don't look there, because only the settings of a shell say so.
const FOLDERS: [&str; 14] = [
    ".local/bin",
    ".cargo/bin",
    ".pyenv/bin",
    ".pyenv/shims",
    ".juliaup/bin",
    ".volta/bin",
    ".bun/bin",
    ".deno/bin",
    ".npm-global/bin",
    ".local/share/pnpm",
    ".local/share/mise/shims",
    ".asdf/shims",
    ".nix-profile/bin",
    "go/bin",
];
const BREW: &str = "/home/linuxbrew/.linuxbrew/bin";
/// What asks for admin rights.
const ASKS: [&str; 5] = ["sudo", "doas", "pkexec", "run0", "please"];
/// Seconds for the dry run. Some tools go online for it.
const LIMIT: u64 = if cfg!(test) { 5 } else { 120 };
/// Letters of one command in the list.
const LONGEST: usize = 600;

/// The PC as Topgrade gets to see it.
pub fn wider(pc: &Pc) -> Pc {
    let mut folders: Vec<PathBuf> = FOLDERS.iter().map(|folder| pc.home.join(folder)).collect();
    folders.push(pc.path(BREW));
    folders.retain(|folder| folder.is_dir());
    // the first would wait for a key at the end. The others: no question about a new version, no window of tmux, no update of itself
    let pc = pc.clone().looking_in(&folders).without_env("TOPGRADE_KEEP_END");
    pc.with_env("TOPGRADE_SKIP_BRKC_NOTIFY", "true").with_env("TOPGRADE_INSIDE_TMUX", "1").with_env("TOPGRADE_NO_SELF_UPGRADE", "1")
}

/// The same, and as long as the folder is there, what asks for admin rights leads nowhere: not even where sudo needs no password.
/// Containers don't see this folder. They have a sudo of their own, for what is in them.
fn guarded(pc: &Pc) -> std::io::Result<(Pc, TempDir)> {
    let pc = wider(pc).without_env("SUDO_ASKPASS");
    let folder = Builder::new().prefix("tux-crew.").tempdir_in(pc.path("/var/tmp"))?;
    let nothing = pc.which("false").ok_or(ErrorKind::NotFound)?;
    for name in ASKS.iter().filter(|name| pc.have(name)) {
        symlink(&nothing, folder.path().join(name))?;
    }
    let path = format!("{}:{}", folder.path().display(), pc.env("PATH").unwrap_or_default());
    Ok((pc.with_env("PATH", path), folder))
}

/// None: Topgrade isn't installed.
pub fn step(pc: &Pc) -> Option<Fix> {
    if !wider(pc).have(ID) {
        return None;
    }
    let stopper = Stopper::default();
    let stop = stopper.clone();
    let note = tr!("What the steps above don't update: developer tools, extensions of editors and more. You see the commands first");
    let confirm = tr!("Topgrade also updates developer tools. Your own projects may need the older versions, and this app can't bring those back.");
    let fix = Fix::own(ID, tr!("Update everything else with Topgrade"), note, job(move |pc, emit| run(pc, emit, &stopper)));
    Some(Fix { preview: Some(job(list)), has_preview: true, confirm, stop: Some(stop), ..fix })
}

/// What it is started with. None: this version has other options or steps, so nobody knows what it would do.
fn options(help: &str) -> Option<Vec<&str>> {
    static STEPS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)--disable\s.*?possible values:([^\]]*)\]").expect("a fixed pattern"));
    let has = |option: &str| help.split([' ', ',', '\n']).any(|word| word == option);
    let known: Vec<&str> = STEPS.captures(help)?.get(1)?.as_str().split(',').map(str::trim).collect();
    if !has("--dry-run") || !has("--yes") || OURS.iter().any(|step| !known.contains(step)) {
        return None;
    }
    let mut all = vec![];
    // the older names stand second
    for choice in [&[&["--no-ask-retry"][..], &["--no-retry"]][..], &[&["--notify-end", "never"], &["--skip-notify"]], &[&["--no-self-update"]]] {
        all.extend(choice.iter().find(|words| has(words[0])).copied().unwrap_or_default());
    }
    all.push("--disable");
    all.extend(OURS.iter().chain(OUT.iter().filter(|step| known.contains(step))));
    all.push("--yes"); // last, because it can have names of steps behind it
    Some(all)
}

/// The whole command, the PC to run it on, and the folder that has to stay until it has ended. Otherwise the reason for the user.
fn command(pc: &Pc, dry: bool) -> Result<(Vec<String>, Pc, TempDir), String> {
    let (pc, folder) =
        guarded(pc).map_err(|e| tr!("Topgrade couldn't be kept away from admin rights, so it wasn't run: {error}", error = reason(&e)))?;
    let said = pc.ask(30.0, &[], [ID, "--help"]);
    let options = options(&said.out).ok_or_else(|| {
        tr!("Tux Crew doesn't know this version of Topgrade, and can't tell what it would update. So it wasn't run. Its page: {link}", link = LINK)
    })?;
    let cmd = [ID].into_iter().chain(dry.then_some("--dry-run")).chain(options).map(String::from).collect();
    Ok((cmd, pc, folder))
}

/// A line that begins a part, such as "―― 13:36:52 - pipx ――".
fn heading(line: &str) -> Option<&str> {
    static HEAD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[―─]{2} (?:[0-9]{2}:[0-9]{2}:[0-9]{2} - )?(.+?) [―─]{2,}\s*$").expect("a fixed pattern"));
    Some(HEAD.captures(line)?.get(1)?.as_str())
}

/// A line of its summary: the name of a part, and whether that worked. What was skipped says nothing.
fn result(line: &str) -> Option<(String, bool)> {
    static END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+): (OK|FAILED|IGNORED)$").expect("a fixed pattern"));
    let found = END.captures(line.trim_end())?;
    Some((printable(&found[1], 60), &found[2] != "FAILED"))
}

/// Without the title that a terminal gets.
fn plain(line: &str) -> String {
    static TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)").expect("a fixed pattern"));
    clean_line(&TITLE.replace_all(line, ""))
}

/// What a dry run says.
#[derive(Default)]
struct Plan {
    /// The name of a part and one of its commands as it would be typed. Some parts say something else.
    rows: Vec<String>,
    results: Vec<(String, bool)>,
    /// It wants admin rights before anything else.
    root_first: bool,
    /// Why it can't read its settings.
    unread: Vec<String>,
}

fn plan(out: &str) -> Plan {
    let (mut found, mut part, mut told, mut open) = (Plan::default(), String::new(), false, false);
    let quoted = |text: &str| text.replace(r"'\''", "").matches('\'').count() % 2 == 1;
    for line in out.lines().map(plain) {
        let text = line.trim();
        if open && let Some(row) = found.rows.last_mut() {
            // a command of more than one line
            *row += " ";
            *row += text;
            open = quoted(row);
        } else if let Some(name) = heading(&line) {
            found.root_first |= name == "Sudo";
            (part, told) = (name.into(), false);
        } else if part.is_empty() {
            if !text.is_empty() && (text.contains("ERROR") || !found.unread.is_empty()) {
                found.unread.push(printable(text, LONGEST));
            }
        } else if part == "Summary" {
            found.results.extend(result(&line));
        } else if let Some(command) = line.strip_prefix("Dry running: ") {
            if command.ends_with(" invalidarg67") {
                continue; // only asks whether a program knows an option
            }
            let (program, rest) = command.split_once(' ').unwrap_or((command, ""));
            let name = if program.starts_with('/') { program.rsplit('/').next().unwrap_or_default() } else { program };
            found.rows.push(format!("{part}: {name} {rest}").trim_end().into());
            (told, open) = (true, quoted(command));
        } else if told && line.starts_with("  in ") {
            found.rows.last_mut().into_iter().for_each(|row| *row += &format!(" ({text})"));
        } else if !text.is_empty() && !text.starts_with("Skipping") && (!told || line.starts_with("Would ")) {
            found.rows.push(format!("{part}: {text}"));
            told = true;
        }
    }
    let short = |row: &String| if row.chars().count() > LONGEST { printable(row, LONGEST) + "…" } else { printable(row, LONGEST) };
    found.rows = found.rows.iter().map(short).collect();
    found
}

/// Keeps what is said on a terminal of its own.
struct Heard(String);
impl Emit for Heard {
    fn line(&mut self, text: &str) {
        self.0.extend([text, "\n"]);
    }
    fn shown(&self) -> bool {
        false
    }
    fn draws(&self) -> bool {
        true
    }
    fn draw(&mut self, text: &str) {
        self.0 += text;
    }
}

/// What it says about itself in a dry run, on a terminal like in the real run, because some parts leave themselves out without one.
/// None: it took too long.
fn dry_run(pc: &Pc, cmd: &[String]) -> Option<(i32, String)> {
    let (stopper, (ended, wait)) = (Stopper::default(), mpsc::channel::<()>());
    let late = stopper.clone();
    std::thread::spawn(move || {
        if wait.recv_timeout(Duration::from_secs(LIMIT)) == Err(RecvTimeoutError::Timeout) {
            late.stop();
        }
    });
    let mut heard = Heard(String::new());
    let code = pc.stream_with(cmd, &mut heard, None, &stopper);
    drop(ended);
    (!stopper.stopped()).then_some((code, heard.0))
}

fn failed(results: &[(String, bool)]) -> Vec<&str> {
    results.iter().filter(|(_, worked)| !worked).map(|(name, _)| name.as_str()).collect()
}

/// The commands that it would run.
fn list(pc: &Pc, emit: &mut dyn Emit) -> i32 {
    let (cmd, pc, _folder) = match command(pc, true) {
        Ok(ready) => ready,
        Err(why) => {
            emit.line(&why);
            return ended::FAILED;
        }
    };
    let Some((code, out)) = dry_run(&pc, &cmd) else {
        emit.line(&tr!("Topgrade took too long to say what it would do, so it was stopped. Nothing was updated."));
        return ended::FAILED;
    };
    let found = plan(&out);
    if !found.unread.is_empty() {
        emit.line(&tr!(
            "Topgrade can't read its settings. It would go on without them, and also update what you turned off there, so it wasn't run. Correct the file first:"
        ));
        found.unread.iter().take(12).for_each(|line| emit.line(line));
        return ended::HELD;
    }
    if found.root_first {
        emit.line(&tr!(
            "Your settings of Topgrade have \"pre_sudo\": it then asks for admin rights before anything else, which it doesn't get here. Turn that off in topgrade.toml, or run Topgrade in a terminal."
        ));
        return ended::HELD;
    }
    let failed = failed(&found.results);
    if !found.rows.is_empty() || code == 0 {
        found.rows.iter().for_each(|row| emit.line(row));
        failed.iter().for_each(|name| emit.line(&tr!("{name}: Topgrade couldn't look at it now, and tries again when it runs", name)));
        return ended::DONE;
    }
    if failed.is_empty() {
        out.lines().map(plain).filter(|line| !line.trim().is_empty()).take(12).for_each(|line| emit.line(&line));
    } else {
        emit.line(&tr!("Topgrade couldn't look at these: {names}.", names = failed.join(", ")));
    }
    ended::FAILED
}

/// The program in one of these commands that would ask for admin rights.
pub fn asks_for_root(list: &[String]) -> Option<&str> {
    list.iter().find_map(|row| {
        let mut programs = row.split(": ").filter_map(|command| command.split(' ').next());
        // the user's own commands run in a shell, and stand there as "bash -c '…'"
        let own = row.split_once(" -c ").map_or("", |(_, own)| own);
        let mut words = own.split(|c: char| !c.is_alphanumeric() && !"_-.".contains(c));
        programs.find(|program| ASKS.contains(program)).or_else(|| words.find(|word| ASKS.contains(word)))
    })
}

/// Passes on what Topgrade says, and remembers its summary.
struct Ear<'a> {
    emit: &'a mut dyn Emit,
    /// The beginning of a line.
    rest: String,
    listening: bool,
    results: Vec<(String, bool)>,
}
impl<'a> Ear<'a> {
    fn new(emit: &'a mut dyn Emit) -> Ear<'a> {
        Ear { emit, rest: String::new(), listening: false, results: vec![] }
    }
    fn hear(&mut self, line: &str) {
        let line = plain(line);
        if let Some(name) = heading(&line) {
            self.listening = name == "Summary";
        } else if self.listening {
            self.results.extend(result(&line));
        }
    }
}
impl Emit for Ear<'_> {
    fn line(&mut self, text: &str) {
        self.hear(text);
        self.emit.line(text);
    }
    fn shown(&self) -> bool {
        self.emit.shown()
    }
    fn draws(&self) -> bool {
        self.emit.draws()
    }
    fn draw(&mut self, text: &str) {
        self.rest += text;
        while let Some(at) = self.rest.find('\n') {
            let line: String = self.rest.drain(..=at).collect();
            self.hear(&line);
        }
        if self.rest.len() > 1 << 16 {
            self.rest.clear(); // a progress bar
        }
        self.emit.draw(&text.replace(['―', '─'], "—")); // the retro font has only the last one
    }
}

fn run(pc: &Pc, emit: &mut dyn Emit, stopper: &Stopper) -> i32 {
    let (cmd, pc, _folder) = match command(pc, false) {
        Ok(ready) => ready,
        Err(why) => {
            emit.line(&why);
            return ended::FAILED;
        }
    };
    let mut ear = Ear::new(emit);
    let code = pc.stream_with(&cmd, &mut ear, None, stopper);
    let results = ear.results;
    if stopper.stopped() {
        return ended::STOPPED;
    }
    let failed = failed(&results);
    if failed.is_empty() {
        return worked(code);
    }
    let (n, names) = (results.len() - failed.len(), failed.join(", "));
    emit.line(&trn!(
        "Topgrade: {n} part worked, these didn't: {names}. What stands above says why.",
        "Topgrade: {n} parts worked, these didn't: {names}. What stands above says why.",
        n,
        names
    ));
    ended::FAILED
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::cleanup::made_up::Home;
    use crate::pc::Silence;

    /// Shortened from Topgrade 17.6.2.
    const HELP: &str = "Usage: topgrade [OPTIONS]

Options:
      --no-tmux
          Don't run inside tmux

  -n, --dry-run
          Print what would be done

      --no-ask-retry
          Do not ask what to do after a step fails

      --disable <STEP>...
          Do not perform upgrades for the given steps

          [possible values: am, cargo, config_update, deb_get, firmware, flatpak, pipx, remotes, restarts, ruby_gems, rustup, self_update, snap, system]

      --notify-end <NOTIFY_END>
          When to send a notification at the end of a run

  -y, --yes [<STEP>...]
          Say yes to package manager's prompt

          [possible values: am, cargo, system]

      --disable-predefined-git-repos
          Don't pull the predefined git repos

      --no-self-update
          Don't update Topgrade
";

    const DRY: &str = "―― 13:36:52 - rustup ――
Dry running: /home/me/.cargo/bin/rustup update
―― 13:36:52 - vcpkg ――
Skipping step, sudo is required
―― 13:36:52 - Node Package Manager ――
Dry running: /usr/bin/npm update '--location=global'
―― 13:36:52 - uv ――
―― 13:36:52 - Volta ――
Updating Volta packages...
Dry running: /usr/bin/flatpak run com.vysp3r.ProtonPlus invalidarg67
―― 13:36:52 - Emacs ――
Dry running: /usr/bin/emacs --eval '(print '\\''packages)'
―― 13:36:52 - The Ultimate vimrc ――
Dry running: /usr/bin/git reset --hard
  in /home/me/.vim_runtime
―― 13:36:52 - Git repositories ――
Would pull /home/me/work/thing
Would pull /home/me/work/other
―― 13:36:52 - My notes ――
Dry running: /bin/bash -c 'cd notes
git pull'
―― 13:36:52 - TeX Live package manager ――
Dry running: /usr/bin/sudo /usr/bin/tlmgr update --self --all
―― 13:36:52 - Summary ――
rustup: OK
vcpkg: SKIPPED: Could not find sudo
npm: OK
uv: FAILED
";

    /// As it is on a terminal, with its title and in color.
    const DONE: &str = "\x1b]0;Topgrade - rustup\x07\n── 13:38:34 - rustup ─────────────\r\nrustup: called update\r\nthing: FAILED\r\n\
        \x1b]0;Topgrade - Summary\x07\n── Summary ─────────────\r\nrustup: \x1b[31m\x1b[1mFAILED\x1b[0m\r\npipx: \x1b[32m\x1b[1mOK\x1b[0m\r\n\
        My notes: now: \x1b[32m\x1b[1mOK\x1b[0m\r\nvcpkg: SKIPPED: Could not find sudo\r\nuv: FAILED\r\n── 13:38:34 - After it ─────\r\nlast: FAILED\r\n";

    /// A PC with a Topgrade that writes down how it was called.
    fn pc(script: &str) -> (Home, Pc) {
        let home = Home::new();
        fs::create_dir_all(home.pc.path("/var/tmp")).unwrap();
        std::os::unix::fs::symlink("/bin/false", home.put(".local/bin/x", "").with_file_name("false")).unwrap();
        let file = home.pc.home.join(".cargo/bin/topgrade");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        home.put("help", HELP);
        home.put("dry", DRY);
        let text = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$HOME/calls\"\n/usr/bin/env > \"$HOME/env\"\ncase \"$1\" in --help) exec /bin/cat \"$HOME/help\";; esac\n{script}\n"
        );
        fs::write(&file, text).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        let pc = home.pc.clone().with_env("TOPGRADE_KEEP_END", "1");
        (home, pc)
    }
    fn calls(pc: &Pc) -> Vec<String> {
        fs::read_to_string(pc.home.join("calls")).unwrap().lines().map(String::from).collect()
    }
    fn listed(pc: &Pc) -> (i32, Vec<String>) {
        let mut rows = vec![];
        (step(pc).unwrap().preview.unwrap()(pc, &mut rows).code, rows)
    }
    fn ran(pc: &Pc) -> (i32, Vec<String>) {
        let mut lines = vec![];
        (step(pc).unwrap().job.unwrap()(pc, &mut lines).code, lines)
    }

    #[test]
    fn it_is_offered_where_it_is_installed() {
        let home = Home::new();
        assert!(step(&home.pc).is_none());
        let (_home, pc) = pc("");
        let fix = step(&pc).unwrap();
        assert!(!pc.have("topgrade") && !fix.root && fix.has_preview && fix.stop.is_some() && !fix.confirm.is_empty());
    }

    #[test]
    fn what_has_its_own_step_here_or_needs_root_is_left_out() {
        let expected = "--no-ask-retry --notify-end never --no-self-update --disable system flatpak snap firmware self_update remotes restarts \
                        config_update am deb_get ruby_gems --yes";
        assert_eq!(options(HELP).unwrap().join(" "), expected);
        let older = HELP.replace("--no-ask-retry", "--no-retry").replace("--notify-end <NOTIFY_END>", "--skip-notify").replace("remotes, ", "");
        let expected = expected.replace("--no-ask-retry", "--no-retry").replace("--notify-end never", "--skip-notify").replace("remotes ", "");
        assert_eq!(options(&older).unwrap().join(" "), expected);
    }

    /// Or it would update the system on its own, past everything that this app takes care of.
    #[test]
    fn a_version_with_other_steps_is_not_run() {
        for gone in ["snap, system", "firmware, ", "--dry-run", "--yes", "possible values"] {
            assert_eq!(options(&HELP.replace(gone, "")), None, "{gone}");
        }
        let (home, pc) = pc("echo ran");
        home.put("help", "topgrade 99\n");
        for (code, lines) in [listed(&pc), ran(&pc)] {
            assert_eq!((code, lines.len()), (ended::FAILED, 1));
            assert!(lines[0].contains("doesn't know this version"), "{lines:?}");
        }
        assert_eq!(calls(&pc), ["--help", "--help"]);
    }

    #[test]
    fn its_dry_run_is_the_list() {
        let rows = [
            "rustup: rustup update",
            "Node Package Manager: npm update '--location=global'",
            "Volta: Updating Volta packages...",
            "Emacs: emacs --eval '(print '\\''packages)'",
            "The Ultimate vimrc: git reset --hard (in /home/me/.vim_runtime)",
            "Git repositories: Would pull /home/me/work/thing",
            "Git repositories: Would pull /home/me/work/other",
            "My notes: bash -c 'cd notes git pull'",
            "TeX Live package manager: sudo /usr/bin/tlmgr update --self --all",
            "uv: Topgrade couldn't look at it now, and tries again when it runs",
        ];
        // one that can't look ends with 1, and the others are still there
        let (_home, pc) = pc("/bin/cat \"$HOME/dry\"; exit 1");
        assert_eq!(listed(&pc), (ended::DONE, rows.map(String::from).to_vec()));
        assert_eq!(calls(&pc)[1], format!("--dry-run {}", options(HELP).unwrap().join(" ")));
        let env = fs::read_to_string(pc.home.join("env")).unwrap();
        assert!(!env.contains("TOPGRADE_KEEP_END") && env.contains("TOPGRADE_SKIP_BRKC_NOTIFY=true") && env.contains("TOPGRADE_INSIDE_TMUX=1"));
        let list = rows.map(String::from);
        assert_eq!((asks_for_root(&list), asks_for_root(&list[..8])), (Some("sudo"), None));
        // the user's own commands
        let own = |command: &str| asks_for_root(&[format!("My notes: bash -c '{command}'")]).map(String::from);
        assert_eq!((own("sudo dnf upgrade"), own("cd x && /usr/bin/doas pkg up")), (Some("sudo".into()), Some("doas".into())));
        assert_eq!((own("sudoku --update"), own("echo please-wait")), (None, None));
    }

    #[test]
    fn lists_that_are_empty_or_were_not_made() {
        let (home, pc) = pc("/bin/cat \"$HOME/dry\"; exit \"$(/bin/cat \"$HOME/code\")\"");
        let said = |code: &str, text: &str| {
            home.put("code", code);
            home.put("dry", text);
            listed(&pc)
        };
        assert_eq!(said("0", ""), (ended::DONE, vec![]));
        assert_eq!(said("0", "―― uv ――\n―― Summary ――\nuv: OK\n"), (ended::DONE, vec![]));
        assert_eq!(said("1", "Error: no such thing\n"), (ended::FAILED, vec!["Error: no such thing".into()]));
        let long = format!("―― x ――\nDry running: /bin/x {}\n―― Summary ――\nx: OK\n", "y".repeat(LONGEST));
        assert!(said("0", &long).1[0].ends_with("yyy…"));
        assert_eq!(said("1", "―― uv ――\n―― Summary ――\nuv: FAILED\n"), (ended::FAILED, vec!["Topgrade couldn't look at these: uv.".into()]));
    }

    /// It would end there, before the first update.
    #[test]
    fn settings_that_ask_for_root_first() {
        let (home, pc) = pc("/bin/cat \"$HOME/dry\"");
        home.put("dry", format!("―― 13:39:41 - Sudo ――\nDry running: /usr/bin/sudo -v\n{DRY}"));
        let (code, lines) = listed(&pc);
        assert!(code == ended::HELD && lines.len() == 1 && lines[0].contains("pre_sudo"), "{lines:?}");
    }

    /// Topgrade would go on without them, and update what the user has turned off.
    #[test]
    fn settings_that_cant_be_read() {
        let (home, pc) = pc("/bin/cat \"$HOME/dry\"");
        home.put("dry", format!("\x1b[31mERROR\x1b[0m Failed to deserialize /home/me/.config/topgrade.toml\nunknown field\n{DRY}"));
        let (code, lines) = listed(&pc);
        assert!(code == ended::HELD && lines[0].contains("can't read its settings"), "{lines:?}");
        assert_eq!(lines[1..], ["ERROR Failed to deserialize /home/me/.config/topgrade.toml", "unknown field"]);
    }

    /// Also where sudo needs no password, and for programs that Topgrade starts.
    #[test]
    fn nothing_gets_admin_rights() {
        let (home, pc) =
            pc("sudo -n true || echo 'no sudo'\ndoas x 2>/dev/null || echo 'no doas'\n[ -t 1 ] && echo 'on a terminal'\necho '── Lines ――'");
        let file = home.put(".local/bin/sudo", "#!/bin/sh\n: > \"$HOME/root\"\n");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        let pc = pc.with_env("SUDO_ASKPASS", "/bin/x");
        let mut screen = Heard(String::new());
        step(&pc).unwrap().job.unwrap()(&pc, &mut screen);
        assert!(screen.0.contains("no sudo") && screen.0.contains("no doas") && screen.0.contains("on a terminal"), "{}", screen.0);
        assert!(screen.0.contains("—— Lines ——") && !screen.0.contains(['―', '─']), "{}", screen.0);
        assert!(!pc.home.join("root").exists() && !fs::read_to_string(pc.home.join("env")).unwrap().contains("SUDO_ASKPASS"));
        // the list comes about in the same way as the run, or parts that need a terminal would be missing in it
        home.put("dry", "");
        assert_eq!(listed(&pc).0, ended::DONE);
        assert!(!pc.home.join("root").exists() && fs::read_dir(pc.path("/var/tmp")).unwrap().count() == 0);
    }

    #[test]
    fn a_list_that_takes_too_long() {
        let (_home, pc) = pc("exec /bin/sleep 30");
        let (code, lines) = listed(&pc);
        assert!(code == ended::FAILED && lines.len() == 1 && lines[0].contains("too long"), "{lines:?}");
    }

    #[test]
    fn how_it_ended() {
        let mut lines: Vec<String> = vec![];
        let mut heard = Ear::new(&mut lines);
        // in pieces, as it comes from a terminal
        DONE.split_inclusive(['4', 'F']).for_each(|part| heard.draw(part));
        assert_eq!(heard.results, [("rustup".into(), false), ("pipx".into(), true), ("My notes: now".into(), true), ("uv".into(), false)]);
    }

    #[test]
    fn the_run_itself() {
        let (home, pc) = pc("/bin/cat \"$HOME/said\"; exit \"$(/bin/cat \"$HOME/code\")\"");
        let said = |code: &str, text: &str| {
            home.put("code", code);
            home.put("said", text);
            let (code, lines) = ran(&pc);
            (code, lines.last().cloned().unwrap_or_default())
        };
        let failed = "Topgrade: 2 parts worked, these didn't: rustup, uv. What stands above says why.";
        assert_eq!(said("1", DONE), (ended::FAILED, failed.into()));
        assert_eq!(said("0", "―― Summary ――\npipx: OK\n"), (ended::DONE, "pipx: OK".into()));
        assert_eq!(said("0", ""), (ended::DONE, String::new()));
        // what the user has set to run after it
        assert_eq!(said("1", "―― Summary ――\npipx: OK\n―― Mine ――\nno\n"), (ended::FAILED, "no".into()));
        assert_eq!(calls(&pc)[1], options(HELP).unwrap().join(" "));
    }

    #[test]
    fn stopping_it() {
        let (_home, pc) = pc("exec /bin/sleep 20");
        let fix = step(&pc).unwrap();
        let (stop, begun) = (fix.stop.clone().unwrap(), std::time::Instant::now());
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            stop.stop();
        });
        assert_eq!(fix.job.clone().unwrap()(&pc, &mut Silence).code, ended::STOPPED);
        assert!(begun.elapsed().as_secs() < 10);
    }
}
