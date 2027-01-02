//! What libnx says of the console, through shim.c.

use std::ffi::c_int;

unsafe extern "C" {
    fn fx_init();
    fn fx_keys() -> u64;
    fn fx_docked() -> c_int;
    fn fx_focus() -> c_int;
    fn fx_events() -> u32;
    fn fx_application() -> c_int;
    fn fx_playing(playing: c_int);
    fn fx_memory(used: *mut u64, available: *mut u64);
    fn fx_exit();
    fn appletMainLoop() -> bool;
}

const PLUS: u64 = 1 << 10;
/// libnx's AppletHookType, as bits of `events`.
const HOOKS: [(u32, &str); 5] = [(0, "focus"), (1, "dock"), (2, "performance"), (3, "close"), (4, "resume")];

/// Once, first: a close of the app is then ours to handle until `exit`.
pub fn init() {
    // SAFETY: plain libnx calls, on the main thread as all below.
    unsafe { fx_init() }
}

/// Takes in the system's messages; false once it wants the app closed.
pub fn running() -> bool {
    // SAFETY: libnx's main loop.
    unsafe { appletMainLoop() }
}

pub fn plus_pressed() -> bool {
    // SAFETY: the pad `init` set up.
    unsafe { fx_keys() & PLUS != 0 }
}

/// The messages since the last call.
pub fn events() -> impl Iterator<Item = &'static str> {
    // SAFETY: a plain read.
    let seen = unsafe { fx_events() };
    HOOKS.into_iter().filter(move |(bit, _)| seen & (1 << bit) != 0).map(|(_, name)| name)
}

pub fn in_focus() -> bool {
    // SAFETY: a plain query.
    unsafe { fx_focus() == 1 }
}

pub fn focus() -> &'static str {
    // SAFETY: a plain query.
    match unsafe { fx_focus() } {
        1 => "in",
        2 => "out",
        _ => "background",
    }
}

pub fn mode() -> &'static str {
    // SAFETY: a plain query.
    if unsafe { fx_docked() } == 0 { "handheld" } else { "docked" }
}

pub fn applet() -> &'static str {
    // SAFETY: a plain query.
    if unsafe { fx_application() } == 0 { "applet" } else { "application" }
}

/// Keeps the console from dimming and sleeping by itself while a film plays.
pub fn playing(playing: bool) {
    // SAFETY: a plain call.
    unsafe { fx_playing(playing.into()) }
}

/// Used and available, in MiB.
pub fn memory() -> (u64, u64) {
    let (mut used, mut available) = (0, 0);
    // SAFETY: two valid pointers.
    unsafe { fx_memory(&mut used, &mut available) };
    (used >> 20, available >> 20)
}

pub fn exit() {
    // SAFETY: after the last message was read.
    unsafe { fx_exit() }
}
