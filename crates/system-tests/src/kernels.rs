// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! "Remove old kernels" with the real dnf and made-up packages kernel-core and kernel-modules, 6.1.0 to 6.4.0, in /kern. /proc is made to say
//! which one runs.

use std::path::Path;

use crate::bench::{Bench, put};

fn left(b: &Bench) -> String {
    b.sh(&["sh", "-c", "rpm -q --qf '%{name}-%{version}\\n' kernel-core kernel-modules | sort | paste -sd ' '"])
}

pub fn run(b: &mut Bench) {
    let runs = |b: &Bench, version: &str| {
        put(Path::new("/opt/release"), format!("{version}-1.test.x86_64\n"), 0o644);
        b.sh(&["sh", "-c", "umount /proc/sys/kernel/osrelease 2>/dev/null; mount --bind /opt/release /proc/sys/kernel/osrelease"]);
    };
    let again =
        |b: &Bench| b.sh(&["sh", "-c", "rpm -i --nodeps --nosignature --oldpackage --replacepkgs --force /kern/*.rpm; rpm -q kernel-core | wc -l"]);
    let newest = "kernel-core-6.3.0 kernel-core-6.4.0 kernel-modules-6.3.0 kernel-modules-6.4.0";

    runs(b, "6.4.0");
    let four = again(b);
    b.expect("four are installed", four.ends_with('4'), &four);
    let list = b.ask("preview-kernels");
    let named = ["6.1.0", "6.2.0"].iter().all(|v| list.1.iter().any(|l| l.contains(v))) && !list.1.iter().any(|l| l.contains("kernel-core-6.4"));
    b.expect("the list names the oldest two", list.0 == 0 && named, &list);
    let said = b.ask("kernels");
    b.expect("the newest two are left", said.0 == 0 && left(b) == newest, (&said, left(b)));
    let said = b.ask("kernels");
    b.expect("one approval is good for one time", said.0 == 4, &said);
    let list = b.ask("preview-kernels");
    b.expect("then there is nothing to remove", list.0 == 0 && list.1.is_empty(), &list);

    again(b);
    runs(b, "6.1.0");
    let (list, said) = (b.ask("preview-kernels"), b.ask("kernels"));
    println!("{list:?}\n{said:?}\n{}", left(b));
    b.expect(
        "the running one stays, also when it is the oldest",
        left(b).contains("kernel-core-6.1.0") && left(b).contains("kernel-modules-6.1.0"),
        left(b),
    );
    b.expect("and the newest one", left(b).contains("kernel-core-6.4.0"), left(b));
}
