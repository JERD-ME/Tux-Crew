// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Getting a new app from Flathub. It needs Flatpak, the internet, and room for an app with what it runs on. The words: what to look for, and the
//! name of the app to install. And what Snap's store says about its apps, which needs a running snapd. In a container, none can be installed.

use crew::apps::Kind;
use crew::newapps::{Maker, Offer, flathub, search};

use crate::bench::Bench;

/// What the question before the installation says.
fn offer(b: &mut Bench, typed: &str, key: &str) -> Option<Offer> {
    let shelf = search(&b.pc, typed);
    let list: Vec<String> = shelf.offers.iter().map(|o| format!("{} {} {:?}", o.key, o.version, o.maker)).collect();
    b.expect(&format!("the search for {typed}"), !list.is_empty() && shelf.problems.is_empty(), (&list, &shelf.problems));
    println!("{}", list.join("\n"));
    shelf.offers.into_iter().find(|offer| offer.kind == Kind::Flatpak && offer.key == key)
}

pub fn run(b: &mut Bench) {
    let [typed, key] = b.words.clone().try_into().unwrap_or(["chess".to_string(), "org.gnome.Chess".to_string()]);
    let before = search(&b.pc, &typed);
    b.expect("without Flathub, it says so", before.no_flathub && before.offers.is_empty(), &before.problems);
    let step = flathub(false);
    println!("{}\n{}", step.id, step.note);
    let (code, said) = b.ask(&step.id);
    b.expect("Flathub is added", code == 0 && b.sh(&["flatpak", "remotes", "--system"]).contains("flathub"), &said);

    let Some(found) = offer(b, &typed, &key) else { return b.expect("the app is found", false, &key) };
    b.expect("Flathub knows its maker", matches!(&found.maker, Maker::Checked(who) if !who.is_empty()), &found.maker);
    let step = found.install(&b.pc, false);
    b.expect("the store says more about it", step.is_ok(), step.as_ref().err());
    let Ok(step) = step else { return };
    println!("{}\n{}", step.id, step.note);
    let known = ["Version: ", "Download: ", "on the disk: ", "Runs on ", "Everybody on this PC gets it."];
    b.expect("with all that somebody wants to know", known.iter().all(|word| step.note.contains(word)), &step.note);
    let (code, said) = b.ask(&step.id);
    b.expect("it is installed", code == 0 && b.sh(&["flatpak", "list", "--app", "--columns=application"]) == key, &said);
    let there = offer(b, &typed, &key).is_some_and(|offer| offer.there);
    b.expect("and known as installed", there, &key);
    let (code, said) = b.ask(&step.id.replace(&key, "org.nothing.There"));
    b.expect("what isn't there can't be installed", code != 0, &said);
}

pub fn snaps(b: &mut Bench) {
    let shelf = search(&b.pc, "code");
    let all: Vec<&Offer> = shelf.offers.iter().filter(|offer| offer.kind == Kind::Snap).collect();
    b.expect("the search", all.len() > 5 && shelf.problems.is_empty(), (all.len(), &shelf.problems));
    let checked = |offer: &Offer| matches!(&offer.maker, Maker::Checked(who) if !who.is_empty());
    let code = all.iter().find(|offer| offer.key == "code");
    b.expect("an app without a sandbox, whose maker was checked", code.is_some_and(|code| code.classic && checked(code)), code);
    if let Some(code) = code {
        let step = code.install(&b.pc, false);
        let known = ["Version: ", "Download: ", "Snap's store has made sure that it comes from ", "It runs without a sandbox"];
        b.expect(
            "the question",
            step.as_ref().is_ok_and(|s| s.grave && known.iter().all(|word| s.note.contains(word))),
            step.as_ref().map(|s| &s.note),
        );
        println!("{:?}", step.map(|step| step.id));
    }
    let others = all.iter().filter(|offer| !offer.classic).take(4);
    for offer in others {
        let step = offer.install(&b.pc, false);
        println!("{} {:?}: {:?}", offer.key, offer.maker, step.as_ref().map(|step| (&step.id, &step.note)));
        b.expect(&format!("the question before {}", offer.key), step.is_ok(), step.err());
    }
    let nothing = search(&b.pc, "qqzzxxqqzz");
    b.expect("nothing is like it", nothing.offers.is_empty() && nothing.problems.is_empty(), &nothing.problems);
    let gone = Offer { key: "nothing-is-called-this-way".into(), ..all[0].clone() }.install(&b.pc, false);
    b.expect("an app that is gone", gone.as_ref().is_err_and(|why| why.contains("no snap found")), gone.err());
}
