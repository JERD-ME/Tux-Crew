// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What each program sends and receives, counted by the real admin helper. It needs an empty network of its own, with its own /sys, and the program ip:
//!
//!     unshare --net --mount sh -c 'mount -t sysfs sysfs /sys && HELPER=... system-tests traffic'

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::process;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use crew::admin::Admin;
use crew::pc::Pc;
use crew::traffic::{COUNT, Report};
use nix::sched::{CloneFlags, unshare};

use crate::bench::{Bench, wait_for};

const MB: u64 = 1_000_000;

fn report(b: &Bench) -> Report {
    let said = b.ask(COUNT);
    Report::read(said.1.iter().map(String::as_str)).unwrap_or_else(|| panic!("no report: {said:?}"))
}

/// Everything until the end.
fn swallow(mut from: impl Read) -> u64 {
    let mut room = vec![0; 1 << 20];
    let mut all = 0;
    while let Ok(n @ 1..) = from.read(&mut room) {
        all += n as u64;
    }
    all
}

fn pour(to: &mut TcpStream, bytes: u64) {
    let some = vec![7; 1 << 20];
    let mut left = bytes;
    while left > 0 {
        let now = left.min(some.len() as u64) as usize;
        to.write_all(&some[..now]).expect("it listens");
        left -= now as u64;
    }
}

pub fn run(b: &mut Bench) {
    let ip = |words: &str| {
        let (code, said) = Pc::real().run(std::iter::once("ip").chain(words.split_whitespace()).collect::<Vec<_>>());
        assert_eq!(code, 0, "ip {words}: {said}");
    };
    for words in ["link set lo up", "link add v0 type veth peer name v1", "link add br0 type bridge", "link set v0 master br0"] {
        ip(words);
    }
    for words in ["link set v0 up", "link set br0 up", "addr add 10.77.0.1/24 dev br0"] {
        ip(words);
    }
    // the other PC: a thread in a network of its own
    let (says, hears) = channel();
    let (go, wait) = channel::<u64>();
    std::thread::spawn(move || {
        unshare(CloneFlags::CLONE_NEWNET).expect("another network");
        says.send(nix::unistd::gettid()).expect("somebody waits");
        wait.recv().expect("go");
        // only this thread is in there, so what it starts is, too
        for words in ["addr add 10.77.0.2/24 dev v1", "link set v1 up"] {
            let done = process::Command::new("ip").args(words.split_whitespace()).status().expect("ip");
            assert!(done.success(), "ip {words}");
        }
        let door = TcpListener::bind("10.77.0.2:7000").expect("a door");
        says.send(nix::unistd::gettid()).expect("somebody waits");
        for back in wait {
            let (mut guest, _) = door.accept().expect("a guest");
            swallow(&mut guest);
            pour(&mut guest, back);
            let game = UdpSocket::bind("10.77.0.2:0").expect("a socket");
            for _ in 0..200 {
                let _ = game.send_to(&[1; 1000], "10.77.0.1:7001"); // the game
                let _ = game.send_to(&[1; 1000], "10.77.0.1:7999"); // nobody is there. Linux says so, which is an error here
            }
        }
    });
    let there = hears.recv().expect("the other PC");
    ip(&format!("link set v1 netns {there}"));
    go.send(0).expect("it listens");
    hears.recv().expect("it is ready");

    let first = report(b);
    b.expect("nothing yet", first.programs.is_empty(), &first);
    let game = UdpSocket::bind("0.0.0.0:7001").expect("a port");
    let visit = |sent: u64, back: u64| {
        go.send(back).expect("it listens");
        let mut far = TcpStream::connect("10.77.0.2:7000").expect("a way");
        pour(&mut far, sent);
        far.shutdown(std::net::Shutdown::Write).expect("the end");
        assert_eq!(swallow(&mut far), back);
    };
    visit(50 * MB, 10 * MB);
    // what stays in the PC doesn't count
    let door = TcpListener::bind("127.0.0.1:0").expect("a door");
    let mut own = TcpStream::connect(door.local_addr().expect("an address")).expect("a way");
    let guest = std::thread::spawn(move || swallow(door.accept().expect("a guest").0));
    pour(&mut own, 30 * MB);
    drop(own);
    guest.join().expect("it came");

    let me = |r: &Report| r.programs.iter().find(|((pid, _), _)| *pid == process::id() as i32).map(|(_, flow)| *flow).unwrap_or_default();
    let mut now = report(b);
    wait_for(5, || {
        now = report(b);
        now.nobody.received >= 200 * 1028
    });
    let mine = me(&now);
    println!("{now:?}");
    let near = |have: u64, want: u64| (want..want + want / 12).contains(&have);
    b.expect("what this program sent, once and not again for the card in the bridge", near(mine.sent, 50 * MB), mine);
    b.expect("what it received, with the game", near(mine.received, 10 * MB + 200 * 1028), mine);
    b.expect("what nobody wanted", near(now.nobody.received, 200 * 1028) && now.nobody.sent < 200 * 1028, now.nobody);
    b.expect("nothing was missed", now.lost == 0, now.lost);
    drop(game);

    // as fast as this PC can
    let ticks = |pid: i32| {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        let words: Vec<u64> = stat.rsplit(')').next().unwrap_or_default().split_whitespace().filter_map(|w| w.parse().ok()).collect();
        words.get(10).zip(words.get(11)).map_or(0, |(a, b)| a + b)
    };
    let (helper, before, began) = (b.helper.pid(), me(&report(b)), Instant::now());
    let busy = ticks(helper);
    visit(4000 * MB, 0);
    let took = began.elapsed().as_secs_f64();
    std::thread::sleep(Duration::from_millis(600));
    let now = report(b);
    let more = me(&now).sent - before.sent;
    let share = (ticks(helper) - busy) as f64 / took;
    println!("{:.0} MB/s: {more} bytes counted of {}, {} packets lost, {share:.0}% of a core", 4000.0 / took, 4000 * MB, now.lost);
    b.expect("also when it is fast", more > 3800 * MB || now.lost > 0, more);

    b.expect("one helper counts", b.sh(&["sh", "-c", &format!("grep -l network-use /proc/{helper}/task/*/comm | wc -l")]) == "1", "");
    println!("it stops when nobody asks for 30 seconds");
    let over = || b.sh(&["sh", "-c", &format!("grep -l network-use /proc/{helper}/task/*/comm | wc -l")]) == "0";
    let stopped = wait_for(40, over);
    b.expect("it has stopped", stopped, "");
    let again = report(b);
    b.expect("and begins again", again.since > now.since && again.programs.is_empty(), &again);
}
