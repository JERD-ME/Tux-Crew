// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Turning off SSH and turning on a firewall with a real systemd. The services are stand-ins with the names and aliases of Debian and Fedora.

use crew::repairs;
use crew::system::System;

use crate::bench::Bench;

const UNIT: &str = "[Unit]\\nDescription=Stand-in\\n[Service]\\nExecStart=/bin/sleep 9999\\n[Install]\\nWantedBy=multi-user.target\\n";

pub fn run(b: &mut Bench) {
    let on = ("active".to_string(), "enabled".to_string());
    let off = ("inactive".to_string(), "disabled".to_string());
    for (name, alias, socket) in [("ssh", "Alias=sshd.service\\n", true), ("sshd", "", false)] {
        b.try_root("systemctl disable --now ssh.socket ssh.service sshd.service 2>/dev/null; find /etc/systemd/system /usr/lib/systemd/system -maxdepth 2 \\( -name 'ssh.*' -o -name 'sshd.*' \\) -delete");
        b.root(&format!("printf '{UNIT}{alias}' >/etc/systemd/system/{name}.service"));
        if socket {
            b.root(&format!("printf '[Socket]\\nListenStream=2222\\n[Install]\\nWantedBy=sockets.target\\n' >/etc/systemd/system/{name}.socket"));
        }
        b.root(&format!("systemctl daemon-reload; systemctl enable --now {name}.service"));
        if socket {
            b.root(&format!("systemctl enable {name}.socket"));
        }
        let unit = format!("{name}.service");
        b.expect(&format!("{name}: runs before"), b.state(&unit) == on, b.state(&unit));
        let said = b.ask("ssh-off");
        b.expect(&format!("{name}: is off, now and later"), said.0 == 0 && b.state(&unit) == off, (&said, b.state(&unit)));
        if socket {
            b.expect(&format!("{name}: the socket too"), b.state("ssh.socket") == off, b.state("ssh.socket"));
        }
        let said = b.ask("ssh-off");
        b.expect(&format!("{name}: doing it again is no error"), said.0 == 0, &said);
    }

    let there = b.pc.have("ufw") || b.pc.have("firewall-cmd");
    b.expect("without a firewall there is no button", repairs::firewall(&b.pc).is_some() == there, there);
    b.root(&format!("printf '#!/bin/sh\\necho public\\n' >/usr/bin/firewall-cmd; chmod 755 /usr/bin/firewall-cmd; printf '{UNIT}' >/etc/systemd/system/firewalld.service; systemctl daemon-reload"));
    let fix = repairs::firewall(&b.pc);
    b.expect("an installed one that is off gets a button", fix.as_ref().is_some_and(|f| f.id == "firewall-on"), fix.map(|f| f.id));
    let said = b.ask("firewall-on");
    b.expect(
        "it is on, now and later",
        said.0 == 0 && b.state("firewalld.service") == on && said.1.join(" ").contains("public"),
        (&said, b.state("firewalld.service")),
    );
    let system = System::detect(&b.pc);
    let count = crew::dashboard::checks(crew::dashboard::Pace::Slow).into_iter().flat_map(|look| (look.run)(&b.pc, &system)).count();
    b.expect("every security check runs", count > 4, count);
}
