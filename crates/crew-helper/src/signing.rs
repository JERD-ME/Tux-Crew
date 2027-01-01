// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Signs the NVIDIA driver with a key of this PC, and asks the start program of the PC (shim) to trust that key. Whoever sits at the PC has to
//! agree at the next start, on a blue screen, with the password that is set here. Nothing else changes until then.

use crew_base::secret::Secret;
use crew_base::system::Pm;
use crew_base::{ended, signing};

use crate::drivers;
use crate::helper::{Helper, Step, WRONG};
use crate::run::How;

const AKMODS: &str = "/etc/pki/akmods/certs/public_key.der";

/// Makes a key if there is none, and builds the driver again, which signs it.
pub fn sign(h: &mut Helper, _: &[&str]) -> Step {
    if h.have("akmods") {
        if !h.pc.exists(AKMODS) {
            h.needs(&["kmodgenca"])?;
            h.step(&["kmodgenca", "-a"])?;
        }
    } else if !h.have("dkms") || h.pm == Pm::None {
        return h.unsupported(); // dkms makes a key by itself when it builds something, and there is none
    }
    drivers::nvidia(h, &[])?;
    // dkms goes on without a signature when it lacks something for it, and calls that a success
    for kernel in h.kernels_in_use() {
        // Debian has it under another name, so modinfo is told the file
        let folder = format!("/lib/modules/{kernel}");
        let files = h.pc.read(format!("{folder}/modules.dep")).unwrap_or_default();
        let files = files.lines().filter_map(|line| line.split_once(':')).map(|(file, _)| file);
        for file in files.filter(|file| signing::is_nvidia_module(file) && !file.starts_with('/')) {
            let said = h.ask(&["modinfo", "-F", "signer", &h.pc.path(format!("{folder}/{file}")).to_string_lossy()]);
            if !said.worked() {
                h.say(format!("Whether it is signed for the kernel {kernel} couldn't be checked."));
            } else if said.text().trim().is_empty() {
                return h.end(ended::FAILED, "The driver was built, but not signed. What stands above says why.");
            }
        }
    }
    Ok(())
}

/// register-key <serial number of the key> <password, in base64>
pub fn register(h: &mut Helper, words: &[&str]) -> Step {
    let [number, secret] = *words else { return h.unsupported() };
    let secret = Secret::from_word(secret).filter(|secret| signing::is_fine_password(secret.bare()));
    let (Some(number), Some(secret)) = (signing::plain(number), secret) else {
        return h.end(WRONG, "Refused: that can't be the number of a key, or its password.");
    };
    h.needs(&["mokutil"])?;
    let Some(key) = signing::key(&h.pc, &number) else {
        return h.end(ended::MISSING, "The key that this driver was signed with wasn't found in the usual places, so it can't be registered here.");
    };
    let key = key.display().to_string();
    let typed = Secret::new(&format!("{0}\n{0}\n", secret.bare()));
    let import = |h: &Helper| {
        let how = How { join: true, input: typed.bare().as_bytes(), limit: 60.0, ..How::default() };
        let said = h.ask_how(&["mokutil", "--import", &key], how);
        h.shown(&said);
        said
    };
    let waiting = |h: &Helper| signing::certificates(&h.ask(&["mokutil", "--list-new"]).text());
    let mut said = import(h);
    let mut kept = "Nothing has changed.";
    if said.text().contains("already in the enrollment request") {
        // mokutil leaves the request with its password as it is then, and doesn't read the new one
        let others = waiting(h).iter().filter(|(one, _)| *one != number).count();
        h.step(&["mokutil", "--revoke-import"])?;
        if others > 0 {
            h.say("Other keys were waiting, too. They have to be registered once more.");
        }
        kept = "The request from before is gone, too.";
        said = import(h);
    }
    let text = said.text();
    if ["is already enrolled", "is already in db", "Already in kernel trusted keyring"].iter().any(|words| text.contains(words)) {
        h.say("This PC trusts that key already.");
        return Ok(());
    }
    if !said.worked() || !waiting(h).iter().any(|(one, _)| *one == number) {
        return h.end(ended::FAILED, format!("The key wasn't registered. {kept}"));
    }
    h.say("The PC asks about the key at its next start.");
    Ok(())
}

pub fn forget(h: &mut Helper, _: &[&str]) -> Step {
    h.needs(&["mokutil"])?;
    h.step(&["mokutil", "--revoke-import"])?;
    h.say("The PC doesn't ask about the key any more.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use crew_base::ended;
    use crew_base::secret::Secret;
    use crew_base::signing::samples::{certificate, key};
    use crew_base::system::Pm;

    use crate::helper::WRONG;
    use crate::testing::Bench;

    /// Remembers what it was asked, and says like the real one what is waiting.
    const MOKUTIL: &str = "case \"$1\" in
        --import) [ -e \"$0.asked\" ] && { echo \"SKIP: $2 is already in the enrollment request\"; exit 0; }
            read one; read two; [ \"$one\" = \"$two\" ] || exit 1; echo \"input password: \"; echo \"$one $2\" > \"$0.asked\" ;;
        --list-new) [ -e \"$0.asked\" ] && /bin/cat \"$0.list\" ;;
        --revoke-import) /bin/rm \"$0.asked\" ;;
    esac";

    fn bench() -> Bench {
        let b = Bench::new();
        b.program("mokutil", MOKUTIL);
        std::fs::write(b.bin().join("mokutil.list"), certificate("0a:a7", "box_17")).unwrap();
        b.pc.put("/var/lib/dkms/mok.pub", key(&[0x0a, 0xa7]));
        b
    }

    fn word(typed: &str) -> String {
        Secret::new(typed).word()
    }

    #[test]
    fn registers_a_key_of_this_pc_and_no_other() {
        let b = bench();
        let mut h = b.helper();
        assert_eq!(h.act(&format!("register-key AA7 {}", word("green2lion"))), Ok(()));
        let asked = std::fs::read_to_string(b.bin().join("mokutil.asked")).unwrap();
        assert!(asked.starts_with("green2lion ") && asked.trim().ends_with("/var/lib/dkms/mok.pub"), "{asked}");
        let said = b.said();
        assert!(said.contains("The PC asks about the key at its next start.") && !said.contains("green2lion"), "{said}");
        // once more, with another password: that is the one that counts
        assert_eq!(h.act(&format!("register-key AA7 {}", word("green3lion"))), Ok(()));
        assert!(std::fs::read_to_string(b.bin().join("mokutil.asked")).unwrap().starts_with("green3lion "));
        assert!(!b.said().contains("Other keys were waiting"));
        assert_eq!(h.act("forget-key-request"), Ok(()));
        assert!(!b.bin().join("mokutil.asked").exists());
        assert_eq!(h.act(&format!("register-key BB {}", word("green2lion"))), Err(ended::MISSING));
        for wrong in [format!("AA7 {}", word("Short")), "AA7 not-base64!".into(), format!("../x {}", word("green2lion"))] {
            assert_eq!(h.act(&format!("register-key {wrong}")), Err(WRONG), "{wrong}");
        }
        assert!(!b.bin().join("mokutil.asked").exists());
    }

    #[test]
    fn says_when_it_did_not_work() {
        let b = bench();
        b.program("mokutil", "echo 'EFI variables are not supported on this system'; exit 1");
        assert_eq!(b.helper().act(&format!("register-key AA7 {}", word("green2lion"))), Err(ended::FAILED));
        for words in ["SKIP: x is already enrolled", "SKIP: x is already in db", "Already in kernel trusted keyring. Skip x"] {
            b.program("mokutil", &format!("echo '{words}'"));
            assert_eq!(b.helper().act(&format!("register-key AA7 {}", word("green2lion"))), Ok(()));
            assert!(b.said().contains("trusts that key already"), "{words}");
        }
        // something waits, but it is another one
        let b = bench();
        std::fs::write(b.bin().join("mokutil.list"), certificate("0a:a8", "another")).unwrap();
        assert_eq!(b.helper().act(&format!("register-key AA7 {}", word("green2lion"))), Err(ended::FAILED));
        assert!(b.said().contains("The key wasn't registered."));
    }

    #[test]
    fn a_key_where_dkms_was_told_to_keep_it() {
        let b = bench();
        b.pc.put("/etc/dkms/framework.conf", "# mok_certificate=/no\nmok_certificate=\"/etc/keys/own.der\"\n");
        b.pc.put("/etc/dkms/framework.conf.d/x.conf", "mok_certificate=/etc/keys/$kernelver.der\n");
        b.pc.put("/etc/keys/own.der", key(&[0x0b]));
        std::fs::write(b.bin().join("mokutil.list"), certificate("0b", "own")).unwrap();
        assert_eq!(b.helper().act(&format!("register-key B {}", word("green2lion"))), Ok(()));
    }

    #[test]
    fn built_but_not_signed() {
        let b = Bench::new();
        b.tells(&["akmods", "dracut", "kmodgenca"]);
        b.pc.put("/proc/sys/kernel/osrelease", "7.1.2\n");
        b.pc.put("/lib/modules/7.1.2/modules.dep", "updates/dkms/nvidia-current-drm.ko.xz:\nupdates/dkms/nvidia-current.ko.xz: kernel/x.ko\n");
        let sign = |signer: &str| {
            b.program("modinfo", &format!("case \"$*\" in '-F signer '*/updates/dkms/nvidia-current.ko.xz) echo '{signer}' ;; *) exit 1 ;; esac"));
            let mut h = b.helper();
            h.pm = Pm::Dnf;
            h.act("sign-driver")
        };
        assert_eq!((sign("box_17"), sign("")), (Ok(()), Err(ended::FAILED)));
        assert!(b.said().contains("built, but not signed"));
    }

    #[test]
    fn akmods_gets_a_key_first() {
        let b = Bench::new();
        b.tells(&["akmods", "dracut", "kmodgenca"]);
        b.pc.put("/proc/sys/kernel/osrelease", "7.1.2\n");
        b.pc.put("/lib/modules/7.1.2/modules.dep", "");
        let sign = || {
            let mut h = b.helper();
            h.pm = Pm::Dnf;
            h.act("sign-driver")
        };
        assert_eq!(sign(), Ok(()));
        let said = b.said();
        assert!(said.find("RAN kmodgenca -a").unwrap() < said.find("RAN akmods --force --rebuild --kernels 7.1.2").unwrap(), "{said}");
        b.pc.put(super::AKMODS, "x");
        assert_eq!(sign(), Ok(()));
        assert!(!b.said().contains("kmodgenca"));
        assert_eq!(Bench::new().helper().act("sign-driver"), Err(ended::MISSING));
    }
}
