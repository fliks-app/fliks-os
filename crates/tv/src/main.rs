mod app;
mod covers;
mod cursor;
mod draw;
mod first_start;
mod home_copy;
mod images;
#[cfg(test)]
mod layers;
mod nav;
mod notes;
mod pages;
mod prefs;
#[cfg(feature = "dev")]
mod script;
mod sheet;
mod shelf;
mod songs;
mod system;
mod tiles;
mod told;
mod typing;
mod video;

use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use fliks_core::api::Client;
use slint::ComponentHandle;
use slint::platform::WindowEvent;

slint::include_modules!();

fn config_dir() -> PathBuf {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    config.join("fliks-tv")
}

/// The pages are drawn for 1920x1080 or longer on one side: scales them to the window.
fn fit(window: &AppWindow) {
    let (window, size) = (window.window(), window.window().size());
    let scale_factor = (size.width as f32 / 1920.0).min(size.height as f32 / 1080.0);
    if scale_factor > 0.0 && (scale_factor - window.scale_factor()).abs() > 0.001 {
        window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        window.dispatch_event(WindowEvent::Resized { size: size.to_logical(scale_factor) });
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The one place that tells a box, whose display we drive ourselves; `FLIKS_TV_BOX` is for dev tests.
    let boxed = fliks_system::device::product().is_some() || std::env::var_os("FLIKS_TV_BOX").is_some();
    if boxed {
        // SAFETY: a plain allocator setting. mpv's threads otherwise keep 300 MB of glibc arenas.
        unsafe { libc::mallopt(libc::M_ARENA_MAX, 2) };
    }
    // Before any thread and before the window: it blocks the signals and becomes Slint's platform.
    let screen = boxed
        .then(|| {
            let able = system::Abilities::of_box();
            fliks_screen::Screen::open(fliks_screen::Options { ui_lines: Some(able.ui_lines), ..Default::default() })
        })
        .transpose()?;
    let client = Arc::new(Client::open(config_dir().join("session.json"))?);
    let window = AppWindow::new()?;
    let sys = system::open(boxed);
    let prefs = prefs::Prefs::open(config_dir(), &sys.default_name());
    prefs.apply_language();
    window.global::<Ui>().on_key(|text, modified| {
        if !modified {
            app::with(|app| app.typed(&text));
        }
    });
    let weak = window.as_weak();
    window.global::<Ui>().on_resized(move || {
        weak.upgrade().iter().for_each(fit);
        app::with(|_| ());
    });
    // The box's UI may be drawn smaller than 1080p from the first frame: no resize says so.
    if boxed {
        fit(&window);
    }
    app::start(&window, screen, client, sys, prefs)?;
    if boxed {
        fliks_system::health::keep();
    }
    #[cfg(feature = "dev")]
    script::start(&window);
    // From the event loop, never another thread: a frozen app goes silent and systemd restarts it.
    let watchdog = slint::Timer::default();
    if let Some(socket) = std::env::var_os("NOTIFY_SOCKET") {
        watchdog.start(slint::TimerMode::Repeated, Duration::from_secs(20), move || {
            let _ = UnixDatagram::unbound().and_then(|s| s.send_to(b"WATCHDOG=1", &socket));
        });
    }
    window.run()?;
    // A stop asked for, as at a restart: what a cut or a hang never reaches.
    if boxed {
        fliks_system::health::closed();
    }
    app::shutdown();
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    fn used(dir: &Path, texts: &mut Vec<String>) {
        for path in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
            if path.is_dir() {
                used(&path, texts);
            } else if path.extension().is_some_and(|e| e == "slint") {
                let file = std::fs::read_to_string(path).unwrap();
                texts.extend(file.split("@tr(\"").skip(1).map(|at| {
                    let (first, rest) = at.split_once('"').unwrap();
                    // `"context" => "text"` has its French under that context.
                    match rest.strip_prefix(" => \"") {
                        Some(text) => format!("msgctxt \"{first}\"\nmsgid \"{}\"\n", text.split('"').next().unwrap()),
                        None => format!("msgid \"{first}\"\n"),
                    }
                }));
            }
        }
    }

    #[test]
    fn every_text_has_its_french() {
        let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
        let french = std::fs::read_to_string(ui.join("lang/fr/LC_MESSAGES/fliks-tv.po")).unwrap();
        let mut texts = Vec::new();
        used(&ui, &mut texts);
        texts.retain(|entry| !french.contains(entry.as_str()));
        assert!(texts.is_empty(), "no French for {texts:?}");
    }

    /// By hand, a list hides its rows by where they go, and a fast scroll draws them over the rest.
    #[test]
    fn only_scroll_moves_a_list() {
        let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
        for path in ["components", "pages"].iter().flat_map(|dir| std::fs::read_dir(ui.join(dir)).unwrap()).map(|e| e.unwrap().path()) {
            let file = std::fs::read_to_string(&path).unwrap();
            let moved = |line: &&str| line.trim().starts_with("y:") && ["scroll", "raised", "first"].iter().any(|word| line.contains(word));
            assert_eq!(file.lines().find(moved), None, "{}: use Scroll", path.display());
        }
    }
}
