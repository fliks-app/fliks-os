//! The films of /switch/url.txt, one per line and in order, under the interface.

#[allow(dead_code)]
#[path = "../../screen/src/mpv.rs"]
mod mpv;

use crate::{Main, console, egl};
use slint::ComponentHandle;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

static WAKE: AtomicBool = AtomicBool::new(false);
const OBSERVED: [&str; 10] = [
    "time-pos",
    "hwdec-current",
    "video-params/w",
    "frame-drop-count",
    "decoder-frame-drop-count",
    "demuxer-cache-duration",
    "paused-for-cache",
    "current-ao",
    "avsync",
    "pause",
];

pub struct Player {
    // Dropped first: the render context goes before its player.
    render: Rc<mpv::Render>,
    mpv: Rc<mpv::Mpv>,
    films: Vec<String>,
    /// The one loaded, from 1; 0 once the list is over.
    item: usize,
    suspended: bool,
}

pub fn start(ui: &Main) -> Result<Option<Player>, String> {
    let list = std::fs::read_to_string("/switch/url.txt").unwrap_or_default();
    let films: Vec<String> = list.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(String::from).collect();
    if films.is_empty() {
        return Ok(None);
    }
    let hwdec = std::fs::read_to_string("/switch/hwdec.txt").unwrap_or("nvtegra-copy".into());
    let mpv = Rc::new(mpv::Mpv::new(&[
        ("config", "no"),
        ("vo", "libmpv"),
        ("ao", "hos"),
        ("tls-verify", "yes"),
        ("hwdec", hwdec.trim()),
        ("gpu-dumb-mode", "yes"),
        ("video-sync", "audio"),
    ])?);
    mpv.on_wakeup(|| WAKE.store(true, Ordering::SeqCst));
    for name in OBSERVED {
        mpv.observe(0, name);
    }
    let render = Rc::new(mpv::Render::new(mpv.clone(), &egl::proc_address, || {})?);
    // Weak: the window lives for ever, and the player must not.
    let (drawn, weak) = (Rc::downgrade(&render), ui.as_weak());
    ui.window()
        .set_rendering_notifier(move |state, _| {
            if matches!(state, slint::RenderingState::BeforeRendering)
                && weak.upgrade().is_some_and(|ui| ui.get_playing())
                && let Some(render) = drawn.upgrade()
            {
                render.draw(egl::SIZE);
            }
        })
        .map_err(|e| format!("{e:?}"))?;
    Ok(Some(Player { render, mpv, films, item: 0, suspended: false }))
}

impl Player {
    /// Loads the film after this one; what happened, for the measures.
    pub fn next_film(&mut self, ui: &Main) -> String {
        self.item = if self.item < self.films.len() { self.item + 1 } else { 0 };
        ui.set_playing(self.item != 0);
        console::playing(self.item != 0);
        let Some(film) = self.item.checked_sub(1).map(|i| &self.films[i]) else { return "list over".into() };
        self.mpv.load(&["loadfile", film]);
        format!("play {}", mpv::redact(film))
    }

    /// Draws nothing: takes in what mpv says, and goes on to the next film at the end of one.
    pub fn tick(&mut self, ui: &Main) -> Vec<String> {
        let mut events = Vec::new();
        if WAKE.swap(false, Ordering::SeqCst) {
            while let Some(happened) = self.mpv.next() {
                let ended = match happened {
                    mpv::Happened::Finished { failed, .. } => Some(if failed { "failed" } else { "ended" }),
                    mpv::Happened::Loaded { entry: -1, .. } => Some("refused"),
                    _ => None,
                };
                if let Some(how) = ended {
                    events.push(how.into());
                    events.push(self.next_film(ui));
                }
            }
        }
        self.render.has_frame();
        events
    }

    /// Paused while another screen has the console, then as it was.
    pub fn suspend(&mut self, away: bool) {
        if away && !self.suspended && self.get("pause").as_deref() != Some("yes") {
            self.suspended = true;
            self.mpv.command(&["set", "pause", "yes"]);
        } else if !away && std::mem::take(&mut self.suspended) {
            self.mpv.command(&["set", "pause", "no"]);
        }
        console::playing(!away && self.item != 0);
    }

    pub fn item(&self) -> usize {
        self.item
    }

    pub fn get(&self, name: &str) -> Option<String> {
        self.mpv.get(name)
    }
}
