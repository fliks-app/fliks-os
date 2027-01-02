mod console;
mod egl;
mod measure;
mod player;

use std::sync::mpsc;
use std::time::{Duration, Instant};

slint::include_modules!();

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        let _ = std::fs::write("/switch/error.txt", e);
    }
}

/// An API request and a second one on the same connection, to `/switch/https.txt`.
fn https() -> String {
    let url = std::fs::read_to_string("/switch/https.txt").unwrap_or("https://example.com".into());
    let agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).build().new_agent();
    let get = || {
        let started = Instant::now();
        let sent = agent.get(url.trim()).header("Accept", "application/json").call();
        match sent.and_then(|mut r| Ok((r.status(), r.body_mut().read_to_vec()?.len()))) {
            Ok((status, bytes)) => format!("{status}, {bytes} bytes, {} ms", started.elapsed().as_millis()),
            Err(e) => e.to_string(),
        }
    };
    format!("HTTPS: {} / {}", get(), get())
}

fn run() -> Result<(), String> {
    console::init();
    // ring has no post-quantum key exchange, and aws-lc does not build here.
    #[allow(deprecated)]
    rustls::crypto::ring::default_provider().install_default().map_err(|_| "TLS provider already set")?;
    let adapter = egl::install()?;
    let ui = Main::new().map_err(|e| e.to_string())?;
    ui.show().map_err(|e| e.to_string())?;

    let mut measures = measure::Measures::new();
    measures.line(None, "start");
    let (send, answer) = mpsc::channel();
    let request = std::thread::spawn(move || send.send(https()));
    let mut player = player::start(&ui)?;
    if let Some(player) = &mut player {
        let event = player.next_film(&ui);
        measures.line(Some(player), &event);
    }

    let (mut frames, mut since) = (0, Instant::now());
    let why = loop {
        if !console::running() {
            break "closed";
        }
        if console::plus_pressed() {
            break "quit";
        }
        for message in console::events() {
            if let Some(player) = &mut player {
                player.suspend(!console::in_focus());
            }
            measures.line(player.as_ref(), message);
        }
        slint::platform::update_timers_and_animations();
        if let Ok(text) = answer.try_recv() {
            eprintln!("{text}");
            measures.line(player.as_ref(), &text);
            ui.set_https(text.into());
        }
        if let Some(player) = &mut player {
            for event in player.tick(&ui) {
                measures.line(Some(player), &event);
            }
        }
        adapter.renderer.render().map_err(|e| e.to_string())?;
        frames += 1;
        if since.elapsed() >= Duration::from_secs(1) {
            measures.fps = frames;
            measures.line(player.as_ref(), "");
            let film = player.as_ref().and_then(|p| p.get("time-pos")).unwrap_or_default();
            ui.set_status(format!("{frames} fps, {}, {} {film}", console::mode(), console::applet()).into());
            (frames, since) = (0, Instant::now());
        }
    };

    measures.line(player.as_ref(), why);
    // mpv and its threads go first, then the window; homebrew menu reuses the process.
    drop(player);
    let _ = request.join();
    drop(ui);
    egl::terminate();
    measures.line(None, "clean exit");
    console::exit();
    Ok(())
}
