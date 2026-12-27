// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! A stand-in for the library of NVIDIA's driver, for the tests of nvml.rs: they compile it into a library file and open that. The functions have the
//! names and the shapes of the real ones. PLACE is the folder of the test. What happens is in its file "says", and what was asked goes into "log".
#![allow(non_snake_case, clippy::missing_safety_doc, clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::{CStr, c_char, c_int, c_uint, c_ulonglong};
use std::io::Write;

const PLACES: [&str; 2] = ["0000:0b:00.0", "0000:0c:00.0"];
static CARDS: [c_int; 2] = [0, 1];

const FINE: c_int = 0;
const BAD_ARGUMENT: c_int = 2;
const NOT_SUPPORTED: c_int = 3;
const NOT_FOUND: c_int = 6;
const TOO_SMALL: c_int = 7;
const LOST: c_int = 15;
const OTHER_VERSION: c_int = 18;

fn mark(what: &str) {
    let mut log = std::fs::OpenOptions::new().append(true).open(concat!(env!("PLACE"), "/log")).expect("the log");
    writeln!(log, "{what}").expect("the log");
}

fn is(what: &str) -> bool {
    std::fs::read_to_string(concat!(env!("PLACE"), "/says")).is_ok_and(|said| said.contains(what))
}

fn give<T>(to: *mut T, value: T) -> c_int {
    // SAFETY: the caller has room for it
    unsafe { to.write(value) };
    FINE
}

fn write(to: *mut c_char, size: c_uint, text: &str) -> c_int {
    assert!(text.len() < size as usize);
    // SAFETY: the caller has room for so many bytes
    unsafe {
        to.copy_from_nonoverlapping(text.as_ptr().cast(), text.len());
        to.add(text.len()).write(0);
    }
    FINE
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlInit_v2() -> c_int {
    mark("init");
    if is("mismatch") { OTHER_VERSION } else { FINE }
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlShutdown() -> c_int {
    mark("shutdown");
    FINE
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlSystemGetDriverVersion(to: *mut c_char, size: c_uint) -> c_int {
    write(to, size, "580.1")
}

type Card = &'static c_int;

#[unsafe(no_mangle)]
pub extern "C" fn nvmlDeviceGetHandleByPciBusId_v2(place: *const c_char, to: *mut Card) -> c_int {
    // SAFETY: the caller gives a text
    let place = unsafe { CStr::from_ptr(place) }.to_str().expect("an address");
    mark(place);
    if is("lost") {
        return LOST;
    }
    PLACES.iter().position(|p| *p == place).map_or(NOT_FOUND, |n| give(to, &CARDS[n]))
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlDeviceGetName(card: Card, to: *mut c_char, size: c_uint) -> c_int {
    write(to, size, &format!("NVIDIA GeForce Test {card}"))
}

#[repr(C)]
pub struct Rates {
    gpu: c_uint,
    memory: c_uint,
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlDeviceGetUtilizationRates(_: Card, to: *mut Rates) -> c_int {
    give(to, Rates { gpu: if is("idle") { 0 } else { 37 }, memory: 12 })
}

#[repr(C)]
pub struct Memory {
    total: c_ulonglong,
    free: c_ulonglong,
    used: c_ulonglong,
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlDeviceGetMemoryInfo(_: Card, to: *mut Memory) -> c_int {
    give(to, Memory { total: 16 << 30, free: 13 << 30, used: 3 << 30 })
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlDeviceGetTemperature(_: Card, kind: c_uint, to: *mut c_uint) -> c_int {
    if kind == 0 { give(to, 51) } else { BAD_ARGUMENT }
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlDeviceGetPowerUsage(_: Card, to: *mut c_uint) -> c_int {
    give(to, 41250)
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlDeviceGetEnforcedPowerLimit(_: Card, to: *mut c_uint) -> c_int {
    give(to, 285_000)
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlDeviceGetClockInfo(_: Card, kind: c_uint, to: *mut c_uint) -> c_int {
    give(to, [2610, 1, 10501].get(kind as usize).copied().unwrap_or(1))
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlDeviceGetMaxClockInfo(_: Card, kind: c_uint, to: *mut c_uint) -> c_int {
    give(to, [3105, 1, 10501].get(kind as usize).copied().unwrap_or(1))
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlDeviceGetEncoderUtilization(_: Card, to: *mut c_uint, every: *mut c_uint) -> c_int {
    give(every, 100);
    give(to, 5)
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlDeviceGetDecoderUtilization(_: Card, _: *mut c_uint, _: *mut c_uint) -> c_int {
    NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlDeviceGetNumFans(_: Card, to: *mut c_uint) -> c_int {
    give(to, 2)
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlDeviceGetFanSpeed_v2(_: Card, fan: c_uint, to: *mut c_uint) -> c_int {
    give(to, 30 + fan)
}

#[repr(C)]
pub struct Turns {
    version: c_uint,
    fan: c_uint,
    speed: c_uint,
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlDeviceGetFanSpeedRPM(_: Card, to: &mut Turns) -> c_int {
    if to.version != 0x100_000C || to.fan != 0 {
        return BAD_ARGUMENT;
    }
    to.speed = 1100;
    FINE
}

#[repr(C)]
pub struct Program {
    pid: c_uint,
    memory: c_ulonglong,
    part: c_uint,
    subpart: c_uint,
}

fn programs(count: &mut c_uint, to: *mut Program, all: &[(c_uint, c_ulonglong)]) -> c_int {
    if (*count as usize) < all.len() {
        return TOO_SMALL;
    }
    *count = all.len() as c_uint;
    for (n, &(pid, memory)) in all.iter().enumerate() {
        // SAFETY: the caller has room for as many as it says
        give(unsafe { to.add(n) }, Program { pid, memory, part: 0, subpart: 0 });
    }
    FINE
}

/// Older drivers have it under another name.
#[cfg_attr(old, unsafe(export_name = "nvmlDeviceGetGraphicsRunningProcesses_v2"))]
#[cfg_attr(not(old), unsafe(no_mangle))]
pub extern "C" fn nvmlDeviceGetGraphicsRunningProcesses_v3(_: Card, count: &mut c_uint, to: *mut Program) -> c_int {
    programs(count, to, if is("idle") { &[(900, 4 << 20)] } else { &[(100, 500 << 20), (200, c_ulonglong::MAX)] })
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlDeviceGetComputeRunningProcesses_v3(_: Card, count: &mut c_uint, to: *mut Program) -> c_int {
    programs(count, to, if is("idle") || is("nocompute") { &[] } else { &[(100, 500 << 20)] })
}

#[repr(C)]
pub struct Share {
    pid: c_uint,
    when: c_ulonglong,
    gpu: c_uint,
    memory: c_uint,
    encode: c_uint,
    decode: c_uint,
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlDeviceGetProcessUtilization(_: Card, to: *mut Share, count: &mut c_uint, since: c_ulonglong) -> c_int {
    mark(&format!("since {since}"));
    if is("idle") || since >= 9000 {
        *count = 0;
        return NOT_FOUND;
    }
    let all = if is("odd") {
        [(100, since + 1, 33), (100, c_ulonglong::MAX, 4_000_000_000), (300, 1 << 62, 7)]
    } else {
        [(100, 9000, 33), (100, 8000, 90), (300, 8500, 4)]
    };
    *count = all.len() as c_uint;
    for (n, (pid, when, gpu)) in all.into_iter().enumerate() {
        // SAFETY: the caller has room for more than these
        give(unsafe { to.add(n) }, Share { pid, when, gpu, memory: 0, encode: 0, decode: 0 });
    }
    FINE
}
