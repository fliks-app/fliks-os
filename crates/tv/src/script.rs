//! Feature `dev`: scripts of keys, screenshots and measures, from `FLIKS_TV_SCRIPT` at start
//! or written later to the pipe `FLIKS_TV_CONTROL`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::CString;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use fliks_core::focus::Key;
use slint::{ComponentHandle, Timer, Weak};

use crate::AppWindow;
use crate::app::{self, App};

/// From a key to the end of what it moves: the only time a long gap is a hitch.
struct Movement {
    from: Instant,
    key: Instant,
    until: Option<Instant>,
}

thread_local! {
    static MOVES: RefCell<Vec<Movement>> = const { RefCell::new(Vec::new()) };
    static SINCE: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

fn moved(window: &Weak<AppWindow>) {
    let now = Instant::now();
    let open = MOVES.with_borrow_mut(|moves| match moves.last_mut() {
        Some(last) if last.until.is_none() => {
            last.key = now;
            true
        }
        _ => {
            moves.push(Movement { from: now, key: now, until: None });
            false
        }
    });
    if !open {
        settle(window.clone());
    }
}

fn settle(window: Weak<AppWindow>) {
    Timer::single_shot(Duration::from_millis(16), move || {
        let animating = window.upgrade().is_some_and(|w| w.window().has_active_animations());
        let going = MOVES.with_borrow_mut(|moves| match moves.last_mut() {
            // An animation only starts at the first draw after its key.
            Some(last) if animating || last.key.elapsed() < Duration::from_millis(100) => true,
            Some(last) => {
                last.until = Some(Instant::now());
                false
            }
            None => false,
        });
        if going {
            settle(window);
        }
    });
}

/// The gaps of each movement, in ms with when they started: key to first frame, then frame to frame.
fn moving_gaps(moves: &[(Instant, Instant)], frames: &[Instant]) -> Vec<(Instant, f32)> {
    let mut gaps = Vec::new();
    for &(from, until) in moves {
        let mut last = from;
        for &frame in frames.iter().filter(|f| **f > from) {
            // A stall ends the movement before its frame is drawn: that frame still counts.
            if frame > until + Duration::from_millis(50) {
                break;
            }
            gaps.push((last, (frame - last).as_secs_f32() * 1000.0));
            last = frame;
        }
    }
    gaps
}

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
            "channels" => Some(Key::Channels),
            _ => None,
        };
        match (command, key) {
            (_, Some(key)) => {
                moved(&window);
                app::with(|a| a.key(key));
                // Handling the key can take long: the movement ends no sooner than after it.
                moved(&window);
                // `down 33`: the next step comes as fast as from a held key.
                wait = arg.parse().map_or(wait, Duration::from_millis);
            }
            ("wait", _) => wait = Duration::from_millis(arg.parse().unwrap_or(500)),
            ("tvoff", _) => app::with(|a| a.tv(fliks_system::cec::Event::Standby)),
            // The delay of the screen saver, at once.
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
                let now = Instant::now();
                let since = SINCE.replace(Some(now)).unwrap_or(now);
                let moves: Vec<_> = MOVES.take().iter().map(|m| (m.from, m.until.unwrap_or(now))).collect();
                let starts: Vec<_> = frames.iter().map(|f| f.0).collect();
                let moving = moving_gaps(&moves, &starts);
                let hitches = match moving.iter().max_by(|a, b| a.1.total_cmp(&b.1)) {
                    Some(&(at, ms)) => {
                        let over = moving.iter().filter(|g| g.1 > 200.0).count();
                        let at = at.saturating_duration_since(since).as_secs_f32();
                        format!("longest {ms:.0} ms at {at:.1} s, {over} over 200 ms")
                    }
                    None => "no key moved anything".into(),
                };
                let mut gaps: Vec<_> = frames.windows(2).map(|w| (w[1].0 - w[0].0).as_secs_f32() * 1000.0).filter(|g| *g < 200.0).collect();
                let mut costs: Vec<_> = frames.iter().map(|(a, b)| (*b - *a).as_secs_f32() * 1000.0).collect();
                gaps.sort_by(f32::total_cmp);
                costs.sort_by(f32::total_cmp);
                let at = |v: &[f32], p: usize| v.get(v.len() * p / 100).copied().unwrap_or(0.0);
                let late = gaps.iter().filter(|g| **g > 25.0).count();
                println!(
                    "frames {arg}: {} drawn, gap {:.1}/{:.1}/{:.1} ms (50/95/99 %), {late} late, draw call {:.1}/{:.1}/{:.1} ms; while moving: {hitches}",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_still_screen_is_no_gap_and_a_stall_is() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        // Two movements, one second apart; the second stalls past its end.
        let moves = [(at(0), at(100)), (at(1100), at(1800))];
        let frames = [at(16), at(32), at(1116), at(1820), at(3000)];
        let gaps: Vec<_> = moving_gaps(&moves, &frames).iter().map(|g| g.1.round() as u32).collect();
        assert_eq!(gaps, [16, 16, 16, 704]);
    }
}
