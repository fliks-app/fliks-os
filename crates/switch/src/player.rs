//! The film of /switch/url.txt, under the interface, with its numbers in /switch/ok.txt.

#[allow(dead_code)]
#[path = "../../screen/src/mpv.rs"]
mod mpv;

use crate::{Main, egl};
use slint::ComponentHandle;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

static WAKE: AtomicBool = AtomicBool::new(false);
const SHOWN: [&str; 5] = ["time-pos", "hwdec-current", "video-params/w", "frame-drop-count", "estimated-vf-fps"];

pub struct Player {
    mpv: Rc<mpv::Mpv>,
    render: Rc<mpv::Render>,
}

pub fn start(ui: &Main) -> Result<Option<Player>, String> {
    let Ok(url) = std::fs::read_to_string("/switch/url.txt") else { return Ok(None) };
    let hwdec = std::fs::read_to_string("/switch/hwdec.txt").unwrap_or("nvtegra-copy".into());
    let mpv = Rc::new(mpv::Mpv::new(&[
        ("config", "no"),
        ("vo", "libmpv"),
        ("ao", "hos"),
        ("hwdec", hwdec.trim()),
        ("gpu-dumb-mode", "yes"),
        ("video-sync", "audio"),
        ("log-file", "/switch/mpv.log"),
    ])?);
    mpv.on_wakeup(|| WAKE.store(true, Ordering::SeqCst));
    for name in SHOWN {
        mpv.observe(0, name);
    }
    let render = Rc::new(mpv::Render::new(mpv.clone(), &egl::proc_address, || {})?);
    let (drawn, weak) = (render.clone(), ui.as_weak());
    ui.window()
        .set_rendering_notifier(move |state, _| {
            if matches!(state, slint::RenderingState::BeforeRendering) && weak.upgrade().is_some_and(|ui| ui.get_playing()) {
                drawn.draw((egl::SIZE.0 as _, egl::SIZE.1 as _));
            }
        })
        .map_err(|e| format!("{e:?}"))?;
    mpv.load(&["loadfile", url.trim()]);
    ui.set_playing(true);
    Ok(Some(Player { mpv, render }))
}

impl Player {
    pub fn tick(&self) {
        if WAKE.swap(false, Ordering::SeqCst) {
            self.mpv.drain();
        }
        self.render.has_frame();
    }

    pub fn status(&self) -> String {
        SHOWN.map(|name| format!("{name}={}", self.mpv.get(name).unwrap_or_default())).join(" ")
    }
}
