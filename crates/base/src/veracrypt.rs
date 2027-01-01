// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The command line version of VeraCrypt: its commands, what it says about the volumes that are open, and the answers to what it asks. Passwords,
//! PIMs and the names of keyfiles only go in as such answers, never as words of a command: everybody on the PC can see those.

use std::path::Path;

use crate::base64;
use crate::secret::Secret;
use crate::talk::Reply;

/// The actions of the admin helper.
pub const OPEN: &str = "vault-open";
pub const CLOSE: &str = "vault-close";
pub const FILL: &str = "vault-fill";
pub const MAKE: &str = "vault-make";
pub const CHANGE: &str = "vault-change";
pub const SAVE: &str = "vault-save";
pub const BRING: &str = "vault-bring";

pub const PROGRAM: &str = "veracrypt";
/// A folder that isn't there, for XDG_CONFIG_HOME. With its own settings, VeraCrypt could speak another language, and then nobody would know its
/// questions.
pub const NO_SETTINGS: &str = "/run/tux-crew-no-settings";
/// It takes no longer password, in bytes.
pub const LONGEST: usize = 128;
/// From here on, it lets everybody choose how long a try takes.
pub const LONG_ENOUGH: usize = 20;
/// What it takes for a PIM when none is given, and the largest one.
pub const USUAL_PIM: u32 = 485;
const LARGEST_PIM: u32 = 2_147_468;
/// The same for the smallest volumes, in bytes.
pub const SMALLEST: u64 = 1 << 20;

/// As it wants to have them.
pub const CIPHERS: [&str; 15] = [
    "AES",
    "Serpent",
    "Twofish",
    "Camellia",
    "Kuznyechik",
    "AES-Twofish",
    "AES-Twofish-Serpent",
    "Camellia-Kuznyechik",
    "Camellia-Serpent",
    "Kuznyechik-AES",
    "Kuznyechik-Serpent-Camellia",
    "Kuznyechik-Twofish",
    "Serpent-AES",
    "Serpent-Twofish-AES",
    "Twofish-Serpent",
];
pub const HASHES: [&str; 5] = ["SHA-512", "SHA-256", "BLAKE2s-256", "Whirlpool", "Streebog"];
/// The file systems that a new volume can get: by what program. VeraCrypt makes the first one itself.
pub const KINDS: [(&str, &str); 5] = [("fat", ""), ("exfat", "mkfs.exfat"), ("ext4", "mkfs.ext4"), ("btrfs", "mkfs.btrfs"), ("none", "")];

/// Can it be given to VeraCrypt?
pub fn is_path(path: &str) -> bool {
    path.starts_with('/') && !path.contains(char::is_control)
}

/// What opens a volume. Debug can't show the password and the PIM.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Key {
    pub password: Secret,
    /// Empty: the usual one.
    pub pim: Secret,
    pub files: Vec<String>,
}

impl Key {
    /// Only what it would take.
    pub fn is_right(&self) -> bool {
        let pim = self.pim.bare();
        let password = self.password.bare();
        (!password.is_empty() || !self.files.is_empty())
            && password.len() <= LONGEST
            && !password.contains(['\0', '\n', '\r'])
            && (pim.is_empty() || (pim.bytes().all(|b| b.is_ascii_digit()) && pim.parse::<u32>().is_ok_and(|pim| pim <= LARGEST_PIM)))
            && self.files.iter().all(|file| is_path(file))
    }

    /// Would both open the same? No PIM, 0 and the usual one are the same to VeraCrypt.
    pub fn is_same(&self, other: &Key) -> bool {
        let pim = |key: &Key| key.pim.bare().parse::<u32>().ok().filter(|pim| ![0, USUAL_PIM].contains(pim));
        self.password == other.password && self.files == other.files && pim(self) == pim(other)
    }

    /// Would it refuse this PIM for a new volume, because the password is too short for one that is so low?
    pub fn is_too_quick(&self) -> bool {
        let low = self.pim.bare().parse::<u32>().is_ok_and(|pim| (1..USUAL_PIM).contains(&pim));
        low && self.password.bare().len() < LONG_ENOUGH
    }

    /// For an action of the admin helper, which goes over a pipe and is never shown.
    pub fn word(&self) -> String {
        let mut all = vec![self.password.bare(), self.pim.bare()];
        all.extend(self.files.iter().map(String::as_str));
        base64::encode(all.join("\0").as_bytes())
    }

    pub fn from_word(word: &str) -> Option<Key> {
        let text = String::from_utf8(base64::decode(word)?).ok()?;
        let mut all = text.split('\0');
        let (password, pim) = (Secret::new(all.next()?), Secret::new(all.next()?));
        Some(Key { password, pim, files: all.map(String::from).collect() }).filter(Key::is_right)
    }
}

/// Makes a new volume. Nothing may have the name of the file yet.
pub struct New<'a> {
    /// A file, or the device of a drive.
    pub path: &'a str,
    /// In bytes. None: all of a drive.
    pub size: Option<u64>,
    /// Inside the volume that is there.
    pub hidden: bool,
    pub cipher: &'a str,
    pub hash: &'a str,
    /// With an empty file system of the kind FAT. Otherwise it has none yet.
    pub fat: bool,
    /// Doesn't write all of it.
    pub quick: bool,
}

const RANDOM: &str = "--random-source=/dev/urandom"; // otherwise it wants somebody to type at random

fn command(words: &[&str]) -> Vec<String> {
    [PROGRAM, "-t"].iter().chain(words).map(|word| word.to_string()).collect()
}

impl New<'_> {
    pub fn command(&self) -> Vec<String> {
        let kind = format!("--volume-type={}", if self.hidden { "hidden" } else { "normal" });
        let size = self.size.map(|size| match size % (1 << 20) {
            0 => format!("--size={}M", size >> 20),
            _ => format!("--size={}K", size >> 10),
        });
        let (cipher, hash) = (format!("--encryption={}", self.cipher), format!("--hash={}", self.hash));
        let mut words = vec!["--create", self.path, &kind];
        words.extend(size.as_deref());
        words.extend([cipher.as_str(), &hash, if self.fat { "--filesystem=FAT" } else { "--filesystem=none" }, RANDOM]);
        if self.quick {
            words.push("--quick");
        }
        command(&words)
    }
}

/// protect: another password protects the hidden volume in it. bare: only its device, without its file system.
pub fn open(path: &str, read_only: bool, protect: bool, bare: bool) -> Vec<String> {
    let mut words = vec![if protect { "--protect-hidden=yes" } else { "--protect-hidden=no" }];
    if read_only {
        words.extend(["-m", "ro"]);
    }
    if bare {
        words.push("--filesystem=none");
    }
    words.push(path);
    command(&words)
}

pub fn close(path: &str) -> Vec<String> {
    command(&["-d", path])
}

/// hash: "" keeps the one that it has.
pub fn change(path: &str, hash: &str) -> Vec<String> {
    let hash = format!("--new-hash={hash}");
    let mut words = vec!["--change", path, RANDOM];
    if hash.len() > "--new-hash=".len() {
        words.push(&hash);
    }
    command(&words)
}

pub fn save(path: &str) -> Vec<String> {
    command(&["--backup-headers", path, RANDOM])
}

pub fn bring(path: &str) -> Vec<String> {
    command(&["--restore-headers", path, RANDOM])
}

/// It asks for the name of the file.
pub fn keyfile() -> Vec<String> {
    command(&["--create-keyfile", RANDOM])
}

pub fn look() -> Vec<String> {
    command(&["--volume-properties"])
}

/// A volume that is open.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Volume {
    pub slot: u32,
    /// The file or the drive that it is in.
    pub path: String,
    /// Where its content can be read, such as /dev/mapper/veracrypt1.
    pub device: String,
    /// Where its files are. "": it has no file system, or only its device was opened.
    pub place: String,
    pub size: String,
    /// "Normal", "Hidden" or "Outer".
    pub kind: String,
    pub read_only: bool,
    /// The hidden volume in it is safe from what is written here.
    pub protected: bool,
    pub cipher: String,
    pub hash: String,
}

/// What `look` says. Without any open volume it says so, as an error.
pub fn volumes(text: &str) -> Vec<Volume> {
    let mut all: Vec<Volume> = vec![];
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = value.strip_prefix(' ').unwrap_or(value);
        if key == "Slot" {
            all.push(Volume { slot: value.parse().unwrap_or_default(), ..Volume::default() });
            continue;
        }
        let Some(one) = all.last_mut() else { continue };
        match key {
            "Volume" => one.path = value.into(),
            "Virtual Device" => one.device = value.into(),
            "Mount Directory" => one.place = value.into(),
            "Size" => one.size = value.into(),
            "Type" => one.kind = value.into(),
            "Read-Only" => one.read_only = value == "Yes",
            "Hidden Volume Protected" => one.protected = value.starts_with("Yes"),
            "Encryption Algorithm" => one.cipher = value.into(),
            "KDF" | "PKCS-5 PRF" => one.hash = value.trim_start_matches("HMAC-").into(),
            _ => {}
        }
    }
    all.retain(|one| !one.path.is_empty());
    all
}

/// Why it didn't get an answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Trouble {
    /// The password, the PIM or the keyfiles don't open it.
    Wrong,
    /// The same for those of the hidden volume.
    WrongHidden,
    /// It doesn't take this PIM.
    Pim,
    /// Something that nobody here expected.
    Question(String),
}

/// Whose key it asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Whose {
    Own,
    Hidden,
    New,
}

/// Answers the questions of one command.
#[derive(Default)]
pub struct Answers {
    /// The file or the drive. Its name stands in the questions, and it could look like one.
    path: String,
    key: Key,
    /// The one of the hidden volume in it.
    hidden: Option<Key>,
    /// The one that it gets.
    new: Option<Key>,
    /// Where the copy of the header is. "": inside the volume itself. Without a volume, it is a new keyfile.
    file: String,
    pub trouble: Option<Trouble>,
    /// The one that it is at, and how many of its keyfiles it knows.
    at: Option<(Whose, usize)>,
    /// The passwords it got.
    given: Vec<Whose>,
    pims: Vec<Whose>,
}

impl Answers {
    pub fn of(path: &str, key: Key) -> Answers {
        Answers { path: path.into(), key, ..Answers::default() }
    }

    pub fn and_hidden(self, hidden: Option<Key>) -> Answers {
        Answers { hidden, ..self }
    }

    pub fn and_new(self, new: Key) -> Answers {
        Answers { new: Some(new), ..self }
    }

    pub fn and_file(self, file: &str) -> Answers {
        Answers { file: file.into(), ..self }
    }

    fn of_whom(&self, whose: Whose) -> Option<&Key> {
        match whose {
            Whose::Own => Some(&self.key),
            Whose::Hidden => self.hidden.as_ref(),
            Whose::New => self.new.as_ref(),
        }
    }

    fn give_up(&mut self, why: Trouble) -> Reply {
        self.trouble.get_or_insert(why);
        Reply::Hang
    }

    fn password(&mut self, whose: Whose, line: &str) -> Reply {
        if self.given.contains(&whose) {
            return self.give_up(if whose == Whose::Hidden { Trouble::WrongHidden } else { Trouble::Wrong });
        }
        let Some(key) = self.of_whom(whose) else { return self.give_up(Trouble::Question(line.into())) };
        let password = key.password.clone();
        self.given.push(whose);
        self.at = Some((whose, 0));
        Reply::Hidden(password)
    }

    /// For `Talk`: before is what it has said since the last answer, and line the one that it is at.
    pub fn asked(&mut self, before: &str, line: &str) -> Reply {
        let plain = |text: &str| if self.path.is_empty() { text.to_string() } else { text.replace(&self.path, "…") };
        let (before, line) = (plain(before), plain(line));
        let Some(ask) = line.strip_suffix(": ") else { return Reply::Wait };
        if ask.contains("(y=Yes/n=No)") {
            return self.yes_or_no(&before, ask);
        }
        let (whose, files) = self.at.unwrap_or((Whose::Own, 0));
        match () {
            () if ask.starts_with("Re-enter password") => Reply::Hidden(self.of_whom(whose).map(|key| key.password.clone()).unwrap_or_default()),
            () if ask.starts_with("Enter mount directory") => Reply::Plain(String::new()),
            () if ask.starts_with("Enter filename") && !self.file.is_empty() => match self.path.as_str() {
                "" => Reply::Hidden(Secret::new(&self.file)),
                _ => Reply::Plain(self.file.clone()),
            },
            () if ask.starts_with("Select") => Reply::Plain(if self.file.is_empty() { "1" } else { "2" }.into()),
            () if ask.starts_with("Enter") && ask.contains("keyfile") => {
                self.at = Some((whose, files + 1));
                let file = self.of_whom(whose).and_then(|key| key.files.get(files)).cloned();
                // the name of such a file is a part of what opens the volume
                Reply::Hidden(Secret::new(&file.unwrap_or_default()))
            }
            () if ask.starts_with("Enter") && ask.contains("PIM") => {
                if self.pims.contains(&whose) {
                    return self.give_up(Trouble::Pim);
                }
                self.pims.push(whose);
                Reply::Hidden(self.of_whom(whose).map(|key| key.pim.clone()).unwrap_or_default())
            }
            () if ask.starts_with("Enter new password") => self.password(Whose::New, ask),
            () if ask.starts_with("Enter password") && ask.contains("hidden volume") => self.password(Whose::Hidden, ask),
            () if ask.starts_with("Enter password") => self.password(Whose::Own, ask),
            () => self.give_up(Trouble::Question(ask.into())),
        }
    }

    fn yes_or_no(&mut self, before: &str, ask: &str) -> Reply {
        let text = format!("{before}{ask}");
        let yes = [
            "Short passwords are easy to crack",                // the app has asked for a long one
            "that is smaller than the default VeraCrypt value", // the PIM
            "should use Quick Format only",
            "want to create volume header backup for",
            "want to restore volume header of",
        ];
        let answer = match () {
            () if text.contains("contain a hidden volume?") => self.hidden.is_some(),
            () if yes.iter().any(|words| text.contains(words)) => true,
            () if text.contains("Keep current keyfiles?") || text.contains("Protect hidden volume") => false,
            () => {
                self.trouble.get_or_insert(Trouble::Question(text.trim().into()));
                false
            }
        };
        Reply::Plain(if answer { "y" } else { "n" }.into())
    }
}

/// Is it a device, and not a file?
pub fn is_device(path: &str) -> bool {
    Path::new(path).starts_with("/dev")
}

/// For the tests of all parts of the app.
#[doc(hidden)]
pub mod made_up {
    /// Asks the same things as VeraCrypt 1.26 does, one after the other, and writes down what it gets.
    /// What it makes only gets there where the file veracrypt.root says in which folder.
    pub const LIKE_VERACRYPT: &str = r#"
echo "RAN veracrypt $*"
ask() { printf '%s: ' "$1"; read -r answer || { echo; exit 1; }; echo "$1=$answer" >>$0.read; [ -n "$2" ] || echo; }
files() { ask "Enter keyfile$1 [none]" -; while [ -n "$answer" ]; do ask "Enter keyfile$1 [finish]" -; done; }
make() { [ -e $0.root ] && echo "$2" >"$(/bin/cat $0.root)$1"; }
right() { [ "$answer" = "$(/bin/cat $0.pass)" ]; }
case "$*" in *--filesystem=none*) bare=1;; *) bare=;; esac
for path; do :; done
case "$2 $*" in
--volume-properties*) [ -e $0.open ] || { echo 'Error: No volumes mounted.'; exit 1; }; /bin/cat $0.open;;
-d*) [ -e $0.busy ] && { echo 'umount: target is busy.'; printf 'Continue? (y=Yes/n=No) [No]: '; read -r answer; exit 1; }; /bin/rm -f $0.open;;
--create-keyfile*) ask 'Enter filename'; make "$answer" noise; echo 'The keyfile has been successfully created.';;
--create*) [ -e $0.late ] && { /bin/cat $0.late >"$3"; printf 'The file already exists! Are you sure? (y=Yes/n=No) [No]: '; read -r answer; [ "$answer" = y ] || exit 1; }
  ask 'Enter password'; ask 'Re-enter password'; ask 'Enter PIM'; files ' path'; make "$3" volume; [ -e $0.full ] && { echo 'Error: No space left on device'; exit 1; }; printf '\rDone:  50%%\rDone: 100%%\n'; echo 'The VeraCrypt volume has been successfully created.';;
--change*) ask 'Enter password'; right || { echo '- Incorrect password.'; ask 'Enter password'; }; ask 'Enter current PIM'; ask 'Enter new password'; ask 'Re-enter password'; ask 'Enter new PIM'; files;;
--backup*) ask 'Enter password for the normal/outer volume'; ask 'Enter PIM for the normal/outer volume'; files; ask 'Does the volume contain a hidden volume? (y=Yes/n=No) [No]'
  [ "$answer" = y ] && { ask 'Enter password for the hidden volume'; ask 'Enter PIM for the hidden volume'; files; }
  ask 'Are you sure you want to create volume header backup for it? (y=Yes/n=No) [Yes]'; ask 'Enter filename'; [ -e $0.root ] && make "$answer" HEADER || echo HEADER >"$answer";;
--restore*) ask Select; [ "$answer" = 2 ] && { ask 'Are you sure you want to restore volume header of it? (y=Yes/n=No) [Yes]'; ask 'Enter filename'; [ -e $0.root ] || echo "holds $(/bin/cat "$answer")" >>$0.read; }; ask 'Enter password'; ask 'Enter new PIM'; files;;
--protect*) [ -n "$bare" ] || ask 'Enter mount directory [default]' -
  ask "Enter password for $path"; right || { echo '- Incorrect password.'; ask "Enter password for $path"; }; ask "Enter PIM for $path"; files
  case "$*" in *--protect-hidden=yes*) ask 'Enter password for hidden volume'; ask 'Enter PIM for hidden volume'; files ' for hidden volume';; esac
  [ -e $0.old ] && case "$*" in *nokernelcrypto*) ;; *) echo 'Error: Check that device-mapper is available in the kernel.'; exit 1;; esac
  [ -n "$bare" ] && place= || place=/mnt/veracrypt1
  printf 'Slot: 1\nVolume: %s\nVirtual Device: /dev/mapper/veracrypt1\nMount Directory: %s\nType: Normal\n' "$path" $place >$0.open;;
esac"#;
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORDS: &str = "a long and fine one";
    const INNER: &str = "the one inside of it";

    fn key(password: &str, pim: &str, files: &[&str]) -> Key {
        Key { password: Secret::new(password), pim: Secret::new(pim), files: files.iter().map(|file| file.to_string()).collect() }
    }

    /// What is typed for each of these. "-": it gets nothing more.
    fn typed(answers: &mut Answers, asks: &[&str]) -> Vec<String> {
        let one = |ask: &&str| {
            let (before, line) = ask.rsplit_once('\n').map_or((String::new(), *ask), |(before, line)| (format!("{before}\n"), line));
            match answers.asked(&before, line) {
                Reply::Wait => "…".into(),
                Reply::Hidden(words) => format!("({})", words.bare()),
                Reply::Plain(words) => words,
                Reply::Hang => "-".into(),
            }
        };
        asks.iter().map(one).collect()
    }

    #[test]
    fn a_key_as_one_word() {
        let one = key(WORDS, "500", &["/home/alex/a, b", "/k"]);
        assert_eq!(Key::from_word(&one.word()), Some(one.clone()));
        assert!(!format!("{one:?}").contains(WORDS) && !format!("{one:?}").contains("500"));
        assert_eq!(Key::from_word(&key(WORDS, "", &[]).word()), Some(key(WORDS, "", &[])));
        for wrong in [
            key("", "", &[]),
            key("two\nlines", "", &[]),
            key(WORDS, "-1", &[]),
            key(WORDS, "2147469", &[]),
            key("", "", &["k"]),
            key(&"a".repeat(129), "", &[]),
        ] {
            assert!(!wrong.is_right() && Key::from_word(&wrong.word()).is_none());
        }
        assert!(key("", "", &["/k"]).is_right());
        assert_eq!(
            [("500", 8), ("484", 8), ("484", 20), ("", 8), ("0", 8)].map(|(pim, long)| key(&"a".repeat(long), pim, &[]).is_too_quick()),
            [false, true, false, false, false]
        );
    }

    #[test]
    fn the_usual_pim_can_be_left_out() {
        let one = key(WORDS, "", &["/k"]);
        assert!(["0", "485", "0485", ""].iter().all(|pim| one.is_same(&key(WORDS, pim, &["/k"]))));
        let others = [key(WORDS, "486", &["/k"]), key(INNER, "", &["/k"]), key(WORDS, "", &[])];
        assert!(others.iter().all(|other| !one.is_same(other)));
    }

    #[test]
    fn the_name_of_a_keyfile_is_not_shown() {
        assert_eq!(keyfile().join(" "), "veracrypt -t --create-keyfile --random-source=/dev/urandom");
        assert_eq!(typed(&mut Answers::default().and_file("/home/alex/a b"), &["Enter filename: "]), ["(/home/alex/a b)"]);
        assert_eq!(typed(&mut Answers::of("/a", key(WORDS, "", &[])).and_file("/b"), &["Enter filename: "]), ["/b"]);
    }

    #[test]
    fn the_commands() {
        let one = New { path: "/home/alex/a b.hc", size: Some(3 << 20), hidden: false, cipher: "AES", hash: "SHA-512", fat: true, quick: false };
        assert_eq!(
            one.command().join("|"),
            "veracrypt|-t|--create|/home/alex/a b.hc|--volume-type=normal|--size=3M|--encryption=AES|--hash=SHA-512|--filesystem=FAT|--random-source=/dev/urandom"
        );
        let drive = New { path: "/dev/sdb1", size: None, hidden: false, cipher: "Serpent-AES", hash: "Streebog", fat: false, quick: true };
        assert!(drive.command().join(" ").ends_with(
            "--create /dev/sdb1 --volume-type=normal --encryption=Serpent-AES --hash=Streebog --filesystem=none --random-source=/dev/urandom --quick"
        ));
        assert!(New { size: Some(5 << 10), hidden: true, ..one }.command().join(" ").contains("--volume-type=hidden --size=5K"));
        assert_eq!(open("/a", true, false, false).join(" "), "veracrypt -t --protect-hidden=no -m ro /a");
        assert_eq!(open("/a", false, true, true).join(" "), "veracrypt -t --protect-hidden=yes --filesystem=none /a");
        assert_eq!(close("/a").join(" "), "veracrypt -t -d /a");
        assert_eq!(change("/a", "").join(" "), "veracrypt -t --change /a --random-source=/dev/urandom");
        assert!(change("/a", "SHA-256").join(" ").ends_with(" --new-hash=SHA-256"));
    }

    #[test]
    fn what_is_open() {
        let text = "Slot: 1\nVolume: /home/alex/b: c.hc\nVirtual Device: /dev/mapper/veracrypt1\nMount Directory: /mnt/veracrypt1\nSize: 7.8 MiB\nType: Outer\nRead-Only: No\nHidden Volume Protected: Yes\nEncryption Algorithm: AES\nKDF: HMAC-SHA-512\n\nSlot: 2\nVolume: /dev/sdb1\nVirtual Device: /dev/loop0\nMount Directory: \nSize: 4.9 MiB\nType: Hidden\nRead-Only: Yes\nHidden Volume Protected: N/A\nEncryption Algorithm: Serpent\nPKCS-5 PRF: HMAC-Whirlpool\n\n";
        let all = volumes(text);
        let first = Volume {
            slot: 1,
            path: "/home/alex/b: c.hc".into(),
            device: "/dev/mapper/veracrypt1".into(),
            place: "/mnt/veracrypt1".into(),
            size: "7.8 MiB".into(),
            kind: "Outer".into(),
            read_only: false,
            protected: true,
            cipher: "AES".into(),
            hash: "SHA-512".into(),
        };
        assert_eq!(all[0], first);
        assert_eq!((all.len(), all[1].slot, all[1].place.as_str(), all[1].read_only, all[1].hash.as_str()), (2, 2, "", true, "Whirlpool"));
        assert!(volumes("Error: No volumes mounted.\n").is_empty());
    }

    #[test]
    fn opening_one() {
        // its name looks like a question about the other password
        let mut one = Answers::of("/home/alex/hidden volume PIM", key(WORDS, "500", &["/k", "/l"]));
        let asks = [
            "Enter mount directory [default]: ",
            "Enter password for /home/alex/hidden volume PIM: ",
            "Enter PIM for /home/alex/hidden volume PIM: ",
            "Enter keyfile [none]: ",
            "Enter keyfile [finish]: ",
            "Enter keyfile [finish]: ",
            "Operation failed due to one or more of the following:\n - Incorrect password.\n",
            "Enter password for /home/alex/hidden volume PIM: ",
        ];
        assert_eq!(typed(&mut one, &asks), ["", &format!("({WORDS})"), "(500)", "(/k)", "(/l)", "()", "…", "-"]);
        assert_eq!(one.trouble, Some(Trouble::Wrong));
    }

    #[test]
    fn protecting_the_hidden_one() {
        let mut one = Answers::of("/a", key(WORDS, "", &[])).and_hidden(Some(key(INNER, "9", &["/h"])));
        let asks = [
            "Enter password for /a: ",
            "Enter PIM for /a: ",
            "Enter keyfile [none]: ",
            "Enter password for hidden volume: ",
            "Enter PIM for hidden volume: ",
            "Enter keyfile for hidden volume [none]: ",
            "Enter keyfile for hidden volume [finish]: ",
            "Incorrect password to the protected hidden volume or the hidden volume does not exist.\nEnter password for hidden volume: ",
        ];
        assert_eq!(typed(&mut one, &asks), [&format!("({WORDS})"), "()", "()", &format!("({INNER})"), "(9)", "(/h)", "()", "-"]);
        assert_eq!(one.trouble, Some(Trouble::WrongHidden));
    }

    #[test]
    fn making_one() {
        let mut one = Answers::of("/a", key("a short one", "400", &[]));
        let asks = [
            "Enter password: ",
            "WARNING: Short passwords are easy to crack using brute force techniques!\n\nWe recommend choosing a password consisting of 20 or more characters. Are you sure you want to use a short password? (y=Yes/n=No) [No]: ",
            "Re-enter password: ",
            "Enter PIM: ",
            "Password must contain 20 or more characters in order to use the specified PIM.\nEnter PIM: ",
        ];
        assert_eq!(typed(&mut one, &asks), ["(a short one)", "y", "(a short one)", "(400)", "-"]);
        assert_eq!(one.trouble, Some(Trouble::Pim));
        // a file of that name is there now
        let mut other = Answers::of("/a", key(WORDS, "", &[]));
        let ask = "WARNING: The file '/a' already exists!\n\nIMPORTANT: VERACRYPT WILL NOT ENCRYPT THE FILE, BUT IT WILL DELETE IT. Are you sure you want to delete the file and replace it with a new VeraCrypt container? (y=Yes/n=No) [No]: ";
        assert_eq!(typed(&mut other, &[ask]), ["n"]);
        assert!(matches!(&other.trouble, Some(Trouble::Question(text)) if text.contains("already exists")));
    }

    #[test]
    fn another_password() {
        let mut one = Answers::of("/a", key(WORDS, "500", &["/k"])).and_new(key(INNER, "600", &["/n"]));
        let asks = [
            "Enter password: ",
            "Enter current PIM: ",
            "Enter keyfile [none]: ",
            "Enter keyfile [finish]: ",
            "Enter new password: ",
            "Re-enter password: ",
            "Enter new PIM: ",
            "Keep current keyfiles? (y=Yes/n=No) [Yes]: ",
            "Enter new keyfile [none]: ",
            "Enter new keyfile [finish]: ",
        ];
        let new = format!("({INNER})");
        assert_eq!(typed(&mut one, &asks), [&format!("({WORDS})"), "(500)", "(/k)", "()", &new, &new, "(600)", "n", "(/n)", "()"]);
        assert_eq!(one.trouble, None);
    }

    #[test]
    fn its_header() {
        let mut one = Answers::of("/a", key(WORDS, "500", &["/k"])).and_hidden(Some(key(INNER, "", &["/h"]))).and_file("/home/alex/a.head");
        let asks = [
            "Enter password for the normal/outer volume: ",
            "Enter PIM for the normal/outer volume: ",
            "Enter keyfile [none]: ",
            "Enter keyfile [finish]: ",
            "Does the volume contain a hidden volume? (y=Yes/n=No) [No]: ",
            "Enter password for the hidden volume: ",
            "Enter PIM for the hidden volume: ",
            "Enter keyfile [none]: ",
            "Enter keyfile [finish]: ",
            "Are you sure you want to create volume header backup for /a?\n\nNote: this is long.\n (y=Yes/n=No) [Yes]: ",
            "Enter filename: ",
        ];
        let (own, inner) = (format!("({WORDS})"), format!("({INNER})"));
        assert_eq!(typed(&mut one, &asks), [&own, "(500)", "(/k)", "()", "y", &inner, "()", "(/h)", "()", "y", "/home/alex/a.head"]);
        // and back. It asks for the PIM as for a new one
        let mut inside = Answers::of("/a", key(WORDS, "500", &[]));
        assert_eq!(typed(&mut inside, &["Select: ", "Enter password: ", "Enter new PIM: ", "Enter keyfile [none]: "]), ["1", &own, "(500)", "()"]);
        let mut outside = Answers::of("/a", key(WORDS, "", &[])).and_file("/h");
        let asks = [
            "Select: ",
            "Are you sure you want to restore volume header of /a?\n (y=Yes/n=No) [Yes]: ",
            "Enter filename: ",
            "Enter password for the header stored in backup file: ",
        ];
        assert_eq!(typed(&mut outside, &asks), ["2", "y", "/h", &own]);
        assert_eq!((one.trouble, inside.trouble, outside.trouble), (None, None, None));
    }

    #[test]
    fn what_nobody_knows() {
        let mut one = Answers::of("/a", key(WORDS, "", &[]));
        assert_eq!(typed(&mut one, &["Done:   1.000%  Speed: 7.5 MiB/s  Left: 0 s ", "Enter security token PIN: "]), ["…", "-"]);
        assert_eq!(one.trouble, Some(Trouble::Question("Enter security token PIN".into())));
    }
}
