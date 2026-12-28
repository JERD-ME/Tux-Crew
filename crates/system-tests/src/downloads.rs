// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The check of a download with the real programs: those for checksums, and GnuPG, which gets a maker with a key of their own.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use crew::pc::Pc;
use crew::step::{Ended, ended};
use crew::verify::{Pasted, check, near, typed};

use crate::bench::{Bench, put};
use crate::distro::{UID, USER, account};

const HOME: &str = "/home/alex";
const AS_USER: &str = "downloads-user";
const MAKER: &str = "Maker One <maker@example.org>";

pub fn run(b: &mut Bench) {
    use std::os::unix::process::CommandExt;
    account(USER, UID);
    let program = std::env::current_exe().expect("this program");
    let ended = Command::new(program).arg(AS_USER).env("HOME", HOME).env("USER", USER).current_dir(HOME).uid(UID).gid(UID).status();
    b.expect("everything as an ordinary user", ended.as_ref().is_ok_and(|s| s.success()), &ended);
}

struct Folder {
    pc: Pc,
    path: PathBuf,
}

impl Folder {
    /// How it ended, and what stood in the live output.
    fn check(&self, pasted: &str) -> (Ended, String) {
        let mut said: Vec<String> = vec![];
        let sums = match typed(pasted, "app.iso") {
            Pasted::One(sums) => sums,
            _ => vec![],
        };
        let job = check(&self.pc, &self.path.join("app.iso"), sums).job.expect("a job");
        (job(&self.pc, &mut said), said.join("\n"))
    }
    fn say(&self, cmd: &str) -> String {
        let out = Command::new("sh").arg("-c").arg(cmd).current_dir(&self.path).env("LC_ALL", "C").output().expect("a shell");
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
    }
    /// The maker's GnuPG, which has its own folder.
    fn maker(&self, words: &str) -> String {
        self.say(&format!("gpg --homedir ~/maker --batch --yes --pinentry-mode loopback --passphrase '' {words}"))
    }
    fn only(&self, names: &[&str]) {
        for entry in fs::read_dir(&self.path).unwrap().flatten() {
            if !names.contains(&entry.file_name().to_str().unwrap()) {
                fs::remove_file(entry.path()).unwrap();
            }
        }
    }
}

pub fn as_user(b: &mut Bench) {
    let f = Folder { pc: b.pc.clone(), path: b.pc.home.join("Downloads") };
    fs::create_dir(&f.path).expect("a new folder");
    put(&f.path.join("app.iso"), "what somebody has made\n".repeat(5000), 0o644);

    let (end, said) = f.check("");
    b.expect("nothing to compare with: the checksum is shown", end.code == ended::HELD && said.contains("  /home/alex/Downloads/app.iso"), &said);
    for program in ["md5sum", "sha1sum", "sha224sum", "sha256sum", "sha384sum", "sha512sum", "b2sum"] {
        let line = f.say(&format!("{program} app.iso"));
        let (end, said) = f.check(&line);
        b.expect(&format!("{program}, pasted"), end.code == ended::DONE && said.contains("is the one that you have pasted"), &said);
        f.say(&format!("{program} --tag app.iso > sums.txt 2>/dev/null || {program} app.iso > sums.txt"));
        let (end, said) = f.check("");
        b.expect(&format!("{program}, in a list"), end.code == ended::DONE && said.contains("is the same as in ~/Downloads/sums.txt"), &said);
    }
    let (end, said) = f.check(&"0f".repeat(32));
    b.expect("another checksum", end.code == ended::FAILED && said.contains("Don't open this file."), &said);
    f.only(&["app.iso"]);
    if !b.pc.have("gpg") {
        f.say("sha256sum app.iso > SHA256SUMS");
        put(&f.path.join("SHA256SUMS.gpg"), [0x89, 1, 2], 0o644);
        let (end, said) = f.check("");
        b.expect("without GnuPG, it says so", end.code == ended::DONE && said.contains("GnuPG isn't installed"), &said);
        return;
    }

    let made = f.say("mkdir -m 700 ~/maker") + &f.maker(&format!("--quick-gen-key '{MAKER}' rsa2048 sign never"));
    let key = f
        .maker("--with-colons --list-keys")
        .lines()
        .find_map(|l| l.strip_prefix("fpr:")?.trim_matches(':').split(':').next_back().map(str::to_string));
    b.expect("the maker has a key", key.is_some(), &made);
    let groups: Vec<String> = key.unwrap_or_default().as_bytes().chunks(4).map(|four| String::from_utf8_lossy(four).into_owned()).collect();
    let groups = groups.join(" ");
    f.say("sha256sum app.iso > SHA256SUMS");
    // the three ways of signing: a list and a signature next to it, one around the list, and one of the file itself
    let ways = [
        ("next to the list", "--detach-sign --output SHA256SUMS.gpg SHA256SUMS", vec!["app.iso", "SHA256SUMS", "SHA256SUMS.gpg", "key.asc"]),
        ("around the list", "--clear-sign --output CHECKSUM SHA256SUMS", vec!["app.iso", "CHECKSUM", "key.asc"]),
        ("of the file", "--detach-sign --armor --output app.iso.asc app.iso", vec!["app.iso", "app.iso.asc", "key.asc"]),
    ];
    for (n, (what, sign, stay)) in ways.iter().enumerate() {
        f.only(&["app.iso"]);
        f.say("sha256sum app.iso > SHA256SUMS");
        let signed = f.maker(sign);
        f.only(stay);
        b.expect(&format!("signed {what}: it is found"), !near(&f.path.join("app.iso")).names().is_empty(), &signed);
        let (end, said) = f.check("");
        let wanted = if n == 2 { ended::HELD } else { ended::DONE };
        b.expect(&format!("signed {what}, without the key"), end.code == wanted && said.contains("because the key isn't on this PC"), &said);

        f.maker("--armor --output key.asc --export");
        let (end, said) = f.check("");
        let right = end.words == Some(format!("Signed with a key that says {MAKER}, compare its characters"));
        b.expect(&format!("signed {what}, the key next to it"), right && said.contains(&groups), (&end, &said));

        f.say("cp app.iso app.keep; echo more >> app.iso");
        let (end, said) = f.check("");
        b.expect(&format!("signed {what}, another file"), end.code == ended::FAILED && said.contains("Don't open this file."), &said);
        f.say("mv app.keep app.iso; rm key.asc");
        if n == 0 {
            f.say("echo '# more' >> SHA256SUMS");
            f.maker("--armor --output key.asc --export");
            let (end, said) = f.check("");
            b.expect("another list than the one that was signed", end.code == ended::FAILED && said.contains("The signature is WRONG"), &said);
        }
    }
    prepared(b, &f);
    b.expect("nobody gets a folder of GnuPG", !b.pc.home.join(".gnupg").exists(), "~/.gnupg");

    // the user knows the maker
    f.only(&["app.iso"]);
    f.maker("--detach-sign --armor --output app.iso.asc app.iso");
    f.maker("--armor --output key.asc --export");
    f.say("gpg --batch --import key.asc");
    f.only(&["app.iso", "app.iso.asc"]);
    let (end, said) = f.check("");
    b.expect("a key of the user's own", end.words == Some(format!("Right, signed by {MAKER}")) && said.contains(&groups), (&end, &said));
    f.maker("--clear-sign --output CHECKSUM SHA256SUMS");
    f.only(&["app.iso"]);
    f.say("sha256sum app.iso > SHA256SUMS");
    f.maker("--clear-sign --output CHECKSUM SHA256SUMS");
    f.only(&["app.iso", "CHECKSUM"]);
    let (end, said) = f.check("");
    b.expect("the same around a list", end.words == Some(format!("Right, signed by {MAKER}")) && said.contains(&groups), (&end, &said));
    prepared(b, &f);
    let left = f.say("ls -d /tmp/tux-crew-check-* 2>/dev/null");
    b.expect("nothing is left over", left.is_empty(), &left);
}

/// Files that somebody has prepared, so that a real signature of the maker seems to be about another download.
fn prepared(b: &mut Bench, f: &Folder) {
    let known = b.pc.home.join(".gnupg").exists();
    let what = if known { "a maker who is known" } else { "a maker whose key lies next to it" };
    let stranger = |words: &str| f.say(&format!("gpg --homedir ~/stranger --batch --yes --pinentry-mode loopback --passphrase '' {words}"));
    if !b.pc.home.join("stranger").exists() {
        f.say("mkdir -m 700 ~/stranger");
        stranger("--quick-gen-key 'Somebody <else@example.org>' rsa2048 sign never");
    }
    let make = "app.iso; printf 'evil\\n' > app.iso; printf 'about something else\\n' > SHA256SUMS; sha256sum app.iso > line";
    let mark = "echo '-----BEGIN PGP SIGNED MESSAGE-----'";
    let ways = [
        ("the text of a stranger behind it", "cat real theirs > SHA256SUMS.asc".to_string()),
        ("a text without a signature behind it", format!("(cat real; {mark}; echo; cat line) > SHA256SUMS.asc")),
        ("the other way round", "cat theirs real > SHA256SUMS.asc".to_string()),
        ("two texts", "cat theirs around > SHA256SUMS.asc".to_string()),
    ];
    for (way, put_together) in ways {
        f.only(&["app.iso"]);
        f.say(&format!("rm -f {make}"));
        f.maker("--armor --detach-sign --output real SHA256SUMS");
        f.maker("--clear-sign --output around SHA256SUMS");
        stranger("--clear-sign --output theirs line");
        f.say(&put_together);
        if !known {
            f.maker("--armor --output key.asc --export");
        }
        f.only(&["app.iso", "SHA256SUMS", "SHA256SUMS.asc", "key.asc"]);
        let (end, said) = f.check("");
        let fooled = said.contains("The signature of") && said.contains("is right") || end.words.as_ref().is_some_and(|w| w.contains("igned"));
        b.expect(&format!("{what}, {way}"), !fooled, (&end, &said));
    }
    // two files that a stranger has signed, and the stranger's key
    f.only(&["app.iso"]);
    f.say("sha256sum app.iso > SHA256SUMS; sha512sum app.iso > SHA512SUMS");
    for list in ["SHA256SUMS", "SHA512SUMS"] {
        stranger(&format!("--armor --detach-sign --output {list}.sign {list}"));
    }
    stranger("--armor --detach-sign --output app.iso.asc app.iso");
    stranger("--armor --output key.asc --export");
    let (end, said) = f.check("");
    let right = end.words.as_deref() == Some("Signed with a key that says Somebody <else@example.org>, compare its characters");
    let near = said.matches("That key lay next to the download").count() == 3;
    b.expect(&format!("{what}, and three signatures of a stranger"), right && near && !said.contains("in your GnuPG"), (&end, &said));
    f.only(&[]);
    put(&f.path.join("app.iso"), "what somebody has made\n".repeat(5000), 0o644);
}
