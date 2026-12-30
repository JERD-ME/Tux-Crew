// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The view Browser extensions of the page Security.

mod common;

use common::rig_with;
use crew::pc::Pc;

fn made(pc: Pc) -> Pc {
    let base = "/home/alex/.config/chromium";
    pc.put(&format!("{base}/Local State"), r#"{"profile": {"info_cache": {"Default": {"name": "Me"}}}}"#);
    pc.put(
        &format!("{base}/Default/Preferences"),
        r#"{"extensions": {"settings": {
            "aaaabbbbccccddddeeeeffffgggghhhh": {"location": 1, "from_webstore": true,
                "manifest": {"name": "Example Blocker", "version": "1.60", "host_permissions": ["<all_urls>"], "permissions": ["storage", "webNavigation"]}},
            "bbbb": {"location": 1, "manifest": {"name": "Free Coupons", "version": "0.3", "permissions": ["history", "https://shop.example/*"]}},
            "cccc": {"location": 1, "from_webstore": true, "disable_reasons": [1], "manifest": {"name": "Old Notes", "version": "2"}},
            "dddd": {"location": 6, "from_webstore": true, "manifest": {"name": "Desktop Bridge", "version": "2"}}
        }}}"#,
    );
    pc
}

#[test]
fn what_they_may_do() {
    let mut rig = rig_with(made, 1120.0, 800.0);
    rig.app().go_to("BROWSER EXTENSIONS");
    rig.read("the extensions", |lines| lines.iter().any(|l| l.contains("Example Blocker")));
    let lines = rig.lines();
    let has = |wanted: &str| lines.iter().any(|l| l.contains(wanted));
    assert!(has("Example Blocker, On, Everything on every website, Official store"), "{lines:#?}");
    assert!(has("Free Coupons, On, 1 website, Not from the official store") && has("Old Notes, Off, No website, Official store"), "{lines:#?}");
    assert!(rig.sees(
        "1 that is on can read every website. 1 didn't come from the official store of its browser. 1 was put there by a program or an administrator."
    ));
    rig.choose("Free Coupons");
    assert!(rig.sees("Can read and change these websites: shop.example.") && rig.sees("Can read your history."), "{:?}", rig.lines());
    rig.picture("extensions");
}

#[test]
fn without_a_browser() {
    let mut rig = rig_with(|pc| pc, 1120.0, 800.0);
    rig.app().go_to("BROWSER EXTENSIONS");
    for _ in 0..400 {
        rig.frames(1);
        if rig.sees("No browser was found that is built on Chrome or Firefox.") {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("it doesn't say that there is none");
}
