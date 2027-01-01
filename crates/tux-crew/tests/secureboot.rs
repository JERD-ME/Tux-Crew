// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Secure Boot of the page Fix something, with a made-up PC whose driver isn't trusted.

mod common;

use common::{Rig, alive, rig, rig_with};
use crew::signing::samples::{self, KEY, NEWER, certificate};

fn page(signer: &'static str, new: String, wide: f32) -> Rig {
    let mut rig = rig_with(
        move |pc| {
            alive(&pc);
            samples::pc(pc, signer, "", &new)
        },
        wide,
        900.0,
    );
    rig.app().go_to("SECURE BOOT");
    rig.read("the drivers", |lines| lines.len() >= 2);
    rig
}

#[test]
fn only_where_it_can_matter() {
    assert!(!rig().app().all_parts().contains(&"SECURE BOOT"));
}

#[test]
fn a_key_is_registered_with_a_password_for_the_blue_screen() {
    let mut rig = page("box_17", String::new(), 1120.0);
    assert!(rig.sees("is signed with a key that this PC doesn't trust yet"), "{:?}", rig.lines());
    rig.choose(NEWER);
    assert!(rig.sees("Signed by box_17. This PC doesn't trust that key."));
    rig.picture("secure-boot");
    rig.press("Register its key…");
    rig.write("Password for one time", "Grün");
    rig.write("The same once more", "Grün");
    rig.press("Go on…");
    rig.until_sees("small letters and digits, such as a word and a number");
    rig.write("Password for one time", "green2lion");
    rig.write("The same once more", "green2lion");
    rig.press("Go on…");
    rig.asks("Register the key of the driver?");
    let said = rig.output();
    for words in ["trust the key “box_17”", "UEFI key management", "Enroll MOK", "Nothing changes until the next start"] {
        assert!(said.contains(words), "{words}: {said}");
    }
    rig.keeps_unseen(&["green2lion"]);
    rig.answer("n");
    rig.idle();
}

#[test]
fn what_to_do_at_the_next_start_stays_in_sight() {
    let mut rig = page("box_17", certificate(KEY, "box_17"), 540.0);
    assert!(rig.sees("A key is waiting. Restart the PC and agree on the blue screen"));
    assert!(rig.sees("UEFI key management") && rig.can_use("Take back the request…"));
    rig.picture("secure-boot-waiting");
    rig.press("Take back the request…");
    rig.asks("Take back the request?");
    assert!(rig.output().contains("waiting: box_17"), "{}", rig.output());
    rig.answer("n");
    rig.idle();
}
