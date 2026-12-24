//! Feature `dev`: scripts of keys, screenshots and measures, from `FLIKS_TV_SCRIPT` at start
//! or written later to the pipe `FLIKS_TV_CONTROL`.

use std::collections::VecDeque;
use std::ffi::CString;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use fliks_core::focus::Key;
use slint::{ComponentHandle, Timer, Weak};

use crate::AppWindow;
use crate::app::{self, App};

pub fn start(window: &AppWindow) {
    if let Ok(path) = std::env::var("FLIKS_TV_CONTROL") {
        listen(window.as_weak(), path);
    }
    if let Ok(script) = std::env::var("FLIKS_TV_SCRIPT") {
        app::with(|a| drop(a.video.frames()));
        run(window, &script);
    }
}

fn listen(window: Weak<AppWindow>, path: String) {
    let Ok(name) = CString::new(path.as_str()) else { return };
    let _ = std::fs::remove_file(&path);
    // SAFETY: a valid C string.
    if unsafe { libc::mkfifo(name.as_ptr(), 0o600) } != 0 {
        eprintln!("no control pipe {path}: {}", std::io::Error::last_os_error());
        return;
    }
    std::thread::spawn(move || {
        // Each read ends when its writer closes.
        while let Ok(script) = std::fs::read_to_string(&path) {
            let window = window.clone();
            let _ = slint::invoke_from_event_loop(move || window.upgrade().iter().for_each(|w| run(w, &script)));
        }
    });
}

fn run(window: &AppWindow, script: &str) {
    let steps = script.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    step(window.as_weak(), steps, Duration::from_millis(100), Instant::now(), Vec::new());
}

fn step(window: Weak<AppWindow>, mut steps: VecDeque<String>, after: Duration, started: Instant, mut saving: Vec<JoinHandle<()>>) {
    Timer::single_shot(after, move || {
        let Some(line) = steps.pop_front() else { return };
        let (command, arg) = line.split_once(' ').unwrap_or((&line, ""));
        let mut wait = Duration::from_millis(120);
        let key = match command {
            "up" => Some(Key::Up),
            "down" => Some(Key::Down),
            "left" => Some(Key::Left),
            "right" => Some(Key::Right),
            "ok" => Some(Key::Ok),
            "back" => Some(Key::Back),
            "home" => Some(Key::Home),
            "menu" => Some(Key::Menu),
            "playpause" => Some(Key::PlayPause),
            "rew" => Some(Key::Rewind),
            "ff" => Some(Key::Forward),
            "volup" => Some(Key::VolumeUp),
            "voldown" => Some(Key::VolumeDown),
            "mute" => Some(Key::Mute),
            "power" => Some(Key::Power),
            "play" => Some(Key::Play),
            "pause" => Some(Key::Pause),
            "stop" => Some(Key::Stop),
            _ => None,
        };
        match (command, key) {
            (_, Some(key)) => app::with(|a| a.key(key)),
            ("wait", _) => wait = Duration::from_millis(arg.parse().unwrap_or(500)),
            ("tvoff", _) => app::with(|a| a.tv(fliks_system::cec::Event::Standby)),
            // The delays of the screen saver and of the sleep timer, at once.
            ("idle", _) => app::with(App::pretend_idle),
            ("size", _) => {
                if let (Some(window), Some((w, h))) = (window.upgrade(), arg.split_once('x')) {
                    window.window().set_size(slint::PhysicalSize::new(w.parse().unwrap_or(1920), h.parse().unwrap_or(1080)));
                }
            }
            ("text", _) => app::with(|a| arg.chars().for_each(|c| a.char(c))),
            ("code", _) => app::with(|a| println!("code {}", a.code().unwrap_or("none"))),
            ("frames", _) => {
                let mut frames = Vec::new();
                app::with(|a| frames = a.video.frames());
                let mut gaps: Vec<_> = frames.windows(2).map(|w| (w[1].0 - w[0].0).as_secs_f32() * 1000.0).filter(|g| *g < 200.0).collect();
                let mut costs: Vec<_> = frames.iter().map(|(a, b)| (*b - *a).as_secs_f32() * 1000.0).collect();
                gaps.sort_by(f32::total_cmp);
                costs.sort_by(f32::total_cmp);
                let at = |v: &[f32], p: usize| v.get(v.len() * p / 100).copied().unwrap_or(0.0);
                let late = gaps.iter().filter(|g| **g > 25.0).count();
                println!(
                    "frames {arg}: {} drawn, gap {:.1}/{:.1}/{:.1} ms (50/95/99 %), {late} late, cost {:.1}/{:.1}/{:.1} ms",
                    frames.len(),
                    at(&gaps, 50),
                    at(&gaps, 95),
                    at(&gaps, 99),
                    at(&costs, 50),
                    at(&costs, 95),
                    at(&costs, 99),
                );
            }
            // `mpv` prints the counters, `mpv <command>` runs it.
            ("mpv", _) if arg.is_empty() => app::with(|a| println!("mpv: {}", a.video.counters())),
            ("mpv", _) => app::with(|a| a.video.command(&arg.split_whitespace().collect::<Vec<_>>())),
            ("shot", _) => {
                if let Some(window) = window.upgrade() {
                    let at = started.elapsed().as_millis();
                    match window.window().take_snapshot() {
                        // Encoding off the UI thread keeps shots of a transition close together.
                        Ok(b) => {
                            let path = arg.to_string();
                            saving.push(std::thread::spawn(move || {
                                // Renamed once whole, so a reader that waits for the file gets all of it.
                                let part = format!("{path}.part.png");
                                let saved = image::save_buffer(&part, b.as_bytes(), b.width(), b.height(), image::ColorType::Rgba8)
                                    .map_err(|e| e.to_string())
                                    .and_then(|()| std::fs::rename(&part, &path).map_err(|e| e.to_string()));
                                println!("shot {path} at {at} ms: {saved:?}");
                            }));
                        }
                        Err(e) => println!("shot failed: {e}"),
                    }
                }
            }
            ("quit", _) => {
                saving.drain(..).for_each(|s| drop(s.join()));
                let _ = slint::quit_event_loop();
                return;
            }
            _ => app::with(|a| a.dev(command, arg)),
        }
        step(window, steps, wait, started, saving);
    });
}
