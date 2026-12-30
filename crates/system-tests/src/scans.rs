// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Devices and ports with a real nmap and ncat. It needs a network of its own, 10.77.0.0/24, where this system is .1. The device .2 is the router, has
//! the name nas.lan, gives out the names, and has open ports: 7 and 22, which speaks as SSH does, 80 with a web page, and 5353 for UDP, which says
//! "hello" and what it got. `talks` needs three more there with the same web page: 17443 with TLS 1.3, 17080 plain and 17444 with TLS 1.3, both only after
//! 2.5 seconds. The device .3 has none.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, UdpSocket};
use std::time::Duration;

use crew::netscan::{self, Here, How, Known};
use crew::scan::{Ports, Scan, Target};
use crew::step::{Fix, ended};

use crate::bench::Bench;

const NET: &str = "10.77.0.0/28";

fn target(text: &str) -> Target {
    Target::read(text).unwrap_or_else(|| panic!("{text}"))
}

fn scan(text: &str, ports: &str) -> Scan {
    Scan { target: target(text), ports: Ports::read(ports).expect("ports"), udp: false, versions: false, system: false, silent: false }
}

/// Runs a step. What it ends with, and what it printed.
fn go(b: &Bench, what: &str, fix: Result<Fix, String>) -> (i32, String, String) {
    let fix = match fix {
        Ok(fix) => fix,
        Err(why) => return (-1, why, String::new()),
    };
    let mut out: Vec<String> = vec![];
    let end = fix.job.as_ref().map(|job| job(&b.pc, &mut out));
    let (code, words) = end.map_or((-1, String::new()), |end| (end.code, end.words.unwrap_or_default()));
    println!("== {what}: {code} {words}\n{}", out.join("\n"));
    (code, words, out.join("\n"))
}

fn ports(known: &Known, address: &str) -> Vec<String> {
    let host = known.all().into_iter().find(|host| host.address.to_string() == address);
    host.map(|host| host.ports.iter().map(|p| format!("{} {} {}", p.name(), p.state, p.service)).collect()).unwrap_or_default()
}

/// names: the server for the names answers.
pub fn run(b: &mut Bench) {
    let names = !b.words.iter().any(|word| word == "no-names");
    let known = Known::default();
    let here = Here::look(&b.pc);
    b.expect("the own network", here.plain() == Some(target("10.77.0.0/24")), &here);

    let (code, words, _) = go(b, "devices", netscan::find(target(NET), &known));
    b.expect("devices are found", (code, words.as_str()) == (0, "3 devices found"), (code, &words));
    let all = known.all();
    let shown: Vec<_> = all.iter().map(|h| (h.address.to_string(), h.name.clone(), h.mac.clone())).collect();
    b.expect("there are three", shown.iter().map(|(a, ..)| a.as_str()).eq(["10.77.0.1", "10.77.0.2", "10.77.0.3"]), &shown);
    b.expect("their network cards are known", shown.iter().filter(|(.., mac)| mac.starts_with("52:54:00:12:34:0")).count() == 2, &shown);
    b.expect("and who made them", all.iter().any(|h| h.maker.contains("QEMU")), &all);
    b.expect("and their names", !names || shown.iter().any(|(_, name, _)| name == "nas.lan"), &shown);
    b.expect("roles", all.iter().filter_map(|h| here.role(h.address)).eq(["This PC", "Router"].map(String::from)), &all);
    if !names {
        return;
    }

    let (code, words, _) = go(b, "ports", netscan::ports(scan("10.77.0.2-3", "usual"), &known));
    b.expect("ports are found", (code, words.as_str()) == (0, "3 open ports found"), (code, &words));
    b.expect("these", ports(&known, "10.77.0.2") == ["7/tcp open echo", "22/tcp open ssh", "80/tcp open http"], ports(&known, "10.77.0.2"));
    let rest = known.all().iter().find(|h| h.address.to_string() == "10.77.0.2").and_then(|h| h.tcp.clone()).map(|looked| looked.rest);
    b.expect("and how many are closed", rest == Some(vec![(997, "closed".into())]), &rest);
    b.expect("none there", ports(&known, "10.77.0.3").is_empty(), ports(&known, "10.77.0.3"));

    go(b, "programs", netscan::ports(Scan { versions: true, ..scan("10.77.0.2", "22,80-81") }, &known));
    let host = known.all().into_iter().find(|h| h.address.to_string() == "10.77.0.2");
    let version = host.as_ref().and_then(|h| h.ports.iter().find(|p| p.number == 22)).map(|p| p.version.clone()).unwrap_or_default();
    b.expect("the program behind a port", version.starts_with("OpenSSH 9.6"), &version);
    b.expect("a closed one is named", ports(&known, "10.77.0.2").contains(&"81/tcp closed hosts2-ns".to_string()), ports(&known, "10.77.0.2"));

    let (code, words, _) = go(b, "nobody there", netscan::ports(scan("10.77.0.9", "few"), &known));
    b.expect("nobody there", code == 0 && words.starts_with("Nothing answered there. The device is off"), (code, &words));
    let (code, words, _) = go(b, "nobody there, looked at anyway", netscan::ports(Scan { silent: true, ..scan("10.77.0.9", "80") }, &known));
    b.expect("nobody there, looked at anyway", (code, words.as_str()) == (0, "Nothing answered there"), (code, &words));
    let (code, words, _) = go(b, "an unknown name", netscan::ports(scan("nosuch.lan", "few"), &known));
    b.expect("an unknown name", (code, words.as_str()) == (ended::FAILED, "Nobody knows an IPv4 address for nosuch.lan"), (code, &words));

    for (host, port, how, wanted) in [
        ("10.77.0.2", "80", How::Tcp, "Port 80 of 10.77.0.2 is open"),
        ("10.77.0.2", "81", How::Tcp, "Port 81 of 10.77.0.2 is closed"),
        ("10.77.0.2", "5353", How::Udp, "UDP port 5353 of 10.77.0.2 didn't refuse"),
        ("10.77.0.2", "5354", How::Udp, "Port 5354 of 10.77.0.2 is closed"),
        ("nosuch.lan", "80", How::Tcp, "Nobody knows the name nosuch.lan"),
    ] {
        let (code, words, _) = go(b, &format!("try {host} {port}"), netscan::check(host, port, how, &known));
        b.expect(&format!("try {host} {port}"), words.starts_with(wanted), (code, &words));
    }
    let (code, words, _) = go(b, "try 10.77.0.9 80", netscan::check("10.77.0.9", "80", How::Tcp, &known));
    b.expect("try 10.77.0.9 80", words.contains("doesn't answer") || words.contains("can't be reached"), (code, &words));

    let (code, _, out) = go(b, "a web page", netscan::talk("10.77.0.2", "80", How::Tcp, "HEAD / HTTP/1.0\n\n", true));
    b.expect("a web page answers", code == 0 && out.contains("HEAD / HTTP/1.0\n") && out.contains("Server: example/1.0"), (code, &out));

    // somebody connects to this system, sends a word, and it is stopped
    let waits = netscan::listen("5000", false, "127.0.0.0/8").expect("a step");
    let stopper = waits.stop.clone().expect("it can be stopped");
    let pc = b.pc.clone();
    let caller = std::thread::spawn(move || {
        for _ in 0..50 {
            pc.sleep(0.2);
            let mut said: Vec<String> = vec![];
            let sent =
                netscan::talk("127.0.0.1", "5000", How::Tcp, "good morning", false).ok().and_then(|fix| fix.job).map(|job| job(&pc, &mut said).code);
            if sent == Some(0) || said.iter().any(|line| line.contains("Connected to")) {
                break;
            }
        }
        pc.sleep(0.5);
        stopper.stop();
    });
    let (code, _, out) = go(b, "wait for others", Ok(waits));
    let _ = caller.join();
    b.expect(
        "it shows what comes, until it is stopped",
        code == ended::STOPPED && out.contains("good morning") && out.contains("Connection from 127.0.0.1"),
        (code, &out),
    );
}

/// What is sent gets its answer, however long that takes, and who connects to this system isn't sent away.
pub fn talks(b: &mut Bench) {
    let web = "HEAD / HTTP/1.0\n\n";
    for (what, port, how, text, wanted, tries) in [
        ("a web page", "80", How::Tcp, web, "Server: example/1.0", 2),
        ("a slow web page", "17080", How::Tcp, web, "Server: example/1.0", 1),
        ("a web page over TLS", "17443", How::Tls, web, "Server: example/1.0", 8),
        ("a slow web page over TLS", "17444", How::Tls, web, "Server: example/1.0", 1),
        ("UDP", "5353", How::Udp, "hi", "hello hi", 3),
        ("only a greeting", "22", How::Tcp, "", "SSH-2.0-OpenSSH_9.6", 1),
    ] {
        let ends: Vec<_> = (0..tries).map(|_| go(b, what, netscan::talk("10.77.0.2", port, how, text, true))).collect();
        let came = ends.iter().filter(|(code, _, out)| *code == 0 && out.contains(wanted)).count();
        b.expect(&format!("{what} answers each time"), came == tries, format!("{came} of {tries}, {:?}", ends[0].1));
    }

    let waits = netscan::listen("5001", true, "127.0.0.0/8").expect("a step");
    let stopper = waits.stop.clone().expect("it can be stopped");
    let pc = b.pc.clone();
    let caller = std::thread::spawn(move || {
        let sends = UdpSocket::bind("127.0.0.1:0").expect("a way out");
        for _ in 0..15 {
            pc.sleep(0.2);
            let _ = sends.send_to(b"good night\n", "127.0.0.1:5001");
        }
        stopper.stop();
    });
    let (code, _, out) = go(b, "wait for others over UDP", Ok(waits));
    let _ = caller.join();
    b.expect("it shows what comes over UDP, until it is stopped", code == ended::STOPPED && out.contains("good night"), (code, &out));

    let waits = netscan::listen("5000", false, "127.0.0.0/8").expect("a step");
    let stopper = waits.stop.clone().expect("it can be stopped");
    let pc = b.pc.clone();
    let caller = std::thread::spawn(move || {
        let connected = (0..50).find_map(|_| {
            pc.sleep(0.2);
            TcpStream::connect("127.0.0.1:5000").ok()
        });
        let mut line = connected.expect("somebody waits there");
        line.set_read_timeout(Some(Duration::from_secs(2))).expect("a limit");
        let stays = line.read(&mut [0; 10]).is_err_and(|e| matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut));
        let _ = line.write_all(b"good evening\n");
        pc.sleep(0.5);
        stopper.stop();
        stays
    });
    let (code, _, out) = go(b, "somebody who takes time", Ok(waits));
    let stays = caller.join().unwrap_or_default();
    b.expect("who connects isn't sent away", stays, &out);
    b.expect("and what comes later is shown", code == ended::STOPPED && out.contains("good evening"), (code, &out));
}

/// What only root may do.
pub fn admin(b: &mut Bench) {
    let (code, out) = b.ask("scan 10.77.0.2 53,5353,5354 udp");
    let said = |out: &[String], wanted: &str| out.iter().any(|line| line.split_whitespace().collect::<Vec<_>>().join(" ").starts_with(wanted));
    println!("{}", out.join("\n"));
    b.expect("UDP", code == 0 && said(&out, "5353/udp open zeroconf") && said(&out, "5354/udp closed"), (code, &out));
    let (code, out) = b.ask("scan 10.77.0.2 22,81 system versions");
    println!("{}", out.join("\n"));
    // on a network inside one PC, nmap can be unsure
    let guess = ["OS details: ", "Aggressive OS guesses: ", "No exact OS matches "].iter().any(|start| said(&out, start.trim()));
    b.expect("the system", code == 0 && said(&out, "22/tcp open ssh OpenSSH") && guess, (code, &out));
}
