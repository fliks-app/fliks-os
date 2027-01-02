use std::{env, fs};

fn main() {
    slint_build::compile("ui/main.slint").unwrap();

    let ryujinx = env::var_os("CARGO_FEATURE_RYUJINX").is_some();
    let mut shim = cc::Build::new();
    shim.file("shim.c").cargo_metadata(false);
    if ryujinx {
        shim.define("RYUJINX", None);
    }
    shim.compile("shim");
    println!("cargo:rerun-if-changed=shim.c");

    let arg = |a: &str| println!("cargo:rustc-link-arg={a}");
    let mut wraps = vec!["pthread_key_create", "pthread_key_delete", "pthread_getspecific", "pthread_setspecific"];
    if ryujinx {
        wraps.extend(["recv", "ioctl", "socket", "connect"]);
    }
    for wrap in wraps {
        arg(&format!("-Wl,--wrap={wrap}"));
    }
    // Before portlibs, whose libmpv and libplacebo are older.
    println!("cargo:rerun-if-env-changed=SWITCH_MPV_DIR");
    let mpv = env::var("SWITCH_MPV_DIR").expect("SWITCH_MPV_DIR: see scripts/build-switch.sh");
    println!("cargo:rerun-if-changed={mpv}/link.txt");
    arg(&format!("-L{mpv}/lib"));
    arg("-L/opt/devkitpro/portlibs/switch/lib");
    arg("-Wl,--start-group");
    // First: its realpath must be seen before libsysbase's.
    arg(&format!("{}/libshim.a", env::var("OUT_DIR").unwrap()));
    fs::read_to_string(format!("{mpv}/link.txt")).unwrap().split_whitespace().for_each(arg);
    for lib in ["pthread", "c", "gcc", "sysbase"] {
        arg(&format!("-l{lib}"));
    }
    arg("-Wl,--end-group");
}
