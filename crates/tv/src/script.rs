//! Dev only: `FLIKS_TV_SCRIPT` plays keys and saves screenshots.

use std::collections::VecDeque;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use fliks_core::focus::Key;
use slint::{ComponentHandle, Timer, Weak};

use crate::{AppWindow, app};

pub fn run(window: &AppWindow, script: &str) {
    app::with(|a| drop(a.video.frames()));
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
            _ => None,
        };
        match (command, key) {
            (_, Some(key)) => app::with(|a| a.key(key)),
            ("wait", _) => wait = Duration::from_millis(arg.parse().unwrap_or(500)),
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
            ("shot", _) => {
                if let Some(window) = window.upgrade() {
                    let at = started.elapsed().as_millis();
                    match window.window().take_snapshot() {
                        // Encoding off the UI thread keeps shots of a transition close together.
                        Ok(b) => {
                            let path = arg.to_string();
                            saving.push(std::thread::spawn(move || {
                                let saved = image::save_buffer(&path, b.as_bytes(), b.width(), b.height(), image::ColorType::Rgba8);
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
