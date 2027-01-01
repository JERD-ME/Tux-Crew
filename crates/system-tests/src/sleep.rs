// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! The PC really sleeps here, and the clock wakes it. A keyboard is kept from doing so, also after it was taken out and put in again. It needs an
//! emulated PC with systemd, and a keyboard and a mouse on USB.

use std::fs;
use std::time::Duration;

use crew::sleep::{self, Bus, Device, Sort};
use crew::sleep::{let_wake, slept};

use crate::bench::{Bench, wait_for};

fn device(b: &Bench, name: &str) -> Option<Device> {
    sleep::devices(&b.pc).into_iter().find(|one| one.waker.known.bus == Bus::Usb && one.name.contains(name))
}

/// Takes it out and puts it in again.
fn again(b: &Bench, place: &str) {
    for what in ["unbind", "bind"] {
        if let Err(e) = fs::write(format!("/sys/bus/usb/drivers/usb/{what}"), place) {
            println!("{what} {place}: {e}");
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    b.sh(&["udevadm", "settle", "--timeout=20"]);
}

fn may(b: &mut Bench, name: &str, on: bool) {
    let word = if on { "may" } else { "may not" };
    let Some(one) = device(b, name) else { return b.expect("it is there", false, sleep::devices(&b.pc)) };
    let (code, said) = b.ask(&let_wake(&one, on).id);
    println!("{}", said.join("\n"));
    let now = |b: &Bench| device(b, name).map(|one| one.waker.on);
    b.expect(&format!("the {name} {word}"), code == 0 && now(b) == Some(on), (code, now(b)));
    again(b, &one.waker.name);
    wait_for(10, || now(b) == Some(on));
    b.expect(&format!("the {name} {word}, also after it was taken out"), now(b) == Some(on), now(b));
}

/// Sleeps once. wake: sets up what ends it. least: how many seconds it takes at least.
fn night(b: &mut Bench, what: &str, least: f64, wake: &dyn Fn(&Bench)) {
    let before = slept(&b.pc).map_or(0, |all| all.len());
    wake(b);
    // right after the last time, systemd says no
    b.expect(&format!("{what}: it goes to sleep"), wait_for(20, || b.pc.run(["systemctl", "suspend"]).0 == 0), "");
    let woke = wait_for(90, || slept(&b.pc).is_some_and(|all| all.len() > before && all[0].to.is_some()));
    let all = slept(&b.pc).unwrap_or_default();
    println!("{all:#?}");
    b.expect(&format!("{what}: it slept and came back"), woke && !all[0].failed, &all);
    let Some(one) = all.first() else { return };
    let last = sleep::last(&b.pc, one);
    println!("{last:#?}\n{:?}", sleep::counted(&b.pc));
    b.expect(&format!("{what}: for as long as it should"), one.long().is_some_and(|long| (least..60.0).contains(&long)), one.long());
    b.expect(&format!("{what}: the clock woke it"), last.woke.first().is_some_and(|one| one.sort == Sort::Clock) && last.errors.is_empty(), &last);
}

pub fn run(b: &mut Bench) {
    let (mode, both) = sleep::mode(&b.pc);
    println!("{mode:?} {both} {:#?}", sleep::devices(&b.pc));
    may(b, "Keyboard", false);
    may(b, "Mouse", true);
    may(b, "Keyboard", true);
    may(b, "Mouse", false);
    let left = fs::exists("/etc/udev/rules.d/70-tux-crew-wake.rules").unwrap_or(true);
    b.expect("nothing is left of the rules", !left, left);

    let made = b.sh(&["systemd-run", "--unit=night", "--on-calendar=*-*-* 03:00:00", "--timer-property=WakeSystem=yes", "true"]);
    let alarms = sleep::alarms(&b.pc).0.unwrap_or_default();
    b.expect(
        "a timer that would wake it",
        alarms.len() == 1 && alarms[0].unit == "night.timer" && alarms[0].next.contains("03:00:00"),
        (made, alarms),
    );
    night(b, "with the clock of the mainboard", 3.0, &|_| {
        for text in ["0", "+12"] {
            fs::write("/sys/class/rtc/rtc0/wakealarm", text).expect("the clock can be set");
        }
    });
    // an emulated clock can go off too early the second time
    night(b, "with a timer", 0.5, &|b| {
        println!("{}", b.sh(&["systemd-run", "--unit=soon", "--on-active=40", "--timer-property=WakeSystem=yes", "true"]));
    });
}
