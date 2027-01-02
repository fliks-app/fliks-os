mod egl;
mod player;

use std::sync::mpsc;
use std::time::{Duration, Instant};

slint::include_modules!();

unsafe extern "C" {
    fn fx_init();
    fn fx_keys() -> u64;
    fn fx_docked() -> i32;
    fn appletMainLoop() -> bool;
}

const PLUS: u64 = 1 << 10;

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        let _ = std::fs::write("/switch/error.txt", e);
    }
}

/// A first request and a second one on the same connection, from `/switch/https.txt`.
fn https() -> String {
    let url = std::fs::read_to_string("/switch/https.txt").unwrap_or("https://example.com".into());
    let agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).build().new_agent();
    let get = || {
        let started = Instant::now();
        match agent.get(url.trim()).call().and_then(|mut r| Ok((r.status(), r.body_mut().read_to_vec()?.len()))) {
            Ok((status, bytes)) => format!("{status}, {bytes} bytes, {} ms", started.elapsed().as_millis()),
            Err(e) => e.to_string(),
        }
    };
    format!("HTTPS: {} / {}", get(), get())
}

fn run() -> Result<(), String> {
    // SAFETY: once, before the keys are read.
    unsafe { fx_init() };
    // ring has no post-quantum key exchange, and aws-lc does not build here.
    #[allow(deprecated)]
    rustls::crypto::ring::default_provider().install_default().map_err(|_| "TLS provider already set")?;
    let adapter = egl::install()?;
    let ui = Main::new().map_err(|e| e.to_string())?;
    ui.show().map_err(|e| e.to_string())?;

    let (send, answer) = mpsc::channel();
    std::thread::spawn(move || send.send(https()));
    let player = player::start(&ui)?;

    let (mut frames, mut since) = (0, Instant::now());
    // SAFETY: libnx's main loop and pad, on the main thread.
    while unsafe { appletMainLoop() && fx_keys() & PLUS == 0 } {
        slint::platform::update_timers_and_animations();
        if let Ok(text) = answer.try_recv() {
            eprintln!("{text}");
            ui.set_https(text.into());
        }
        if let Some(player) = &player {
            player.tick();
        }
        adapter.renderer.render().map_err(|e| e.to_string())?;
        frames += 1;
        if since.elapsed() >= Duration::from_secs(1) {
            // SAFETY: a plain query.
            let mode = if unsafe { fx_docked() } == 0 { "handheld" } else { "docked" };
            let film = player.as_ref().map(player::Player::status).unwrap_or_default();
            let status = format!("{frames} fps, {mode} {film}");
            let _ = std::fs::write("/switch/ok.txt", format!("{status}\n{}\n", ui.get_https()));
            ui.set_status(status.into());
            (frames, since) = (0, Instant::now());
        }
    }
    Ok(())
}
