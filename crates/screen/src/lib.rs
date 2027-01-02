//! The screen of the box: DRM/KMS output, a Slint UI on one plane and libmpv video on the plane under it.

// Only Linux opens a screen: the rest is built elsewhere for its types.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

mod backdrop;
#[cfg(target_os = "linux")]
mod drm;
#[cfg(target_os = "linux")]
mod edid;
#[cfg(target_os = "linux")]
mod egl;
/// No display to open elsewhere, so no [`Screen`] is ever made there.
#[cfg(not(target_os = "linux"))]
mod egl {
    pub enum Egl {}

    impl Egl {
        pub fn clear(&self) -> crate::Result<()> {
            match *self {}
        }

        pub fn proc_address(&self, _: &std::ffi::CStr) -> *const std::ffi::c_void {
            match *self {}
        }
    }
}
#[cfg(target_os = "linux")]
mod hotplug;
pub mod modes;
pub mod mpv;
#[cfg(target_os = "linux")]
mod platform;

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::fmt;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub use backdrop::MOVE;
pub use backdrop::Pixels;
pub use modes::{Choice, Signal, Transfer};
use modes::{Mode, Wanted};
use mpv::{Mpv, Planes, Render, Surface};

/// What a plug or an unplug changed.
#[derive(Clone, Copy)]
pub struct Display {
    /// The screen is showing its mode, not about to change it.
    pub shown: bool,
    pub plugged: bool,
    /// The number of the HDMI port in use, from 1.
    pub hdmi: Option<u32>,
    /// The video was laid out for another screen: its file has to be loaded again.
    pub video_reset: bool,
}

type OnDisplay = Rc<dyn Fn(Display)>;

/// How long a picture on trial stays before the one before it comes back.
pub const TRIAL: Duration = Duration::from_secs(15);
/// The choice and HDR screen to go back to, and when.
type Trial = ((Option<Choice>, Option<u64>), Instant);

/// What is asked of the screen.
#[derive(Clone, Copy, Default)]
struct Asked {
    wanted: Wanted,
    /// Whether a film gets the screen's rate to match its own.
    match_rate: bool,
    /// The mode on trial, what to go back to and when.
    trial: Option<Trial>,
    /// The HDR signal of the film on screen.
    signal: Option<Signal>,
}

impl Asked {
    /// Applies what is due; true when `wanted` changed.
    fn tick(&mut self, now: Instant) -> bool {
        self.trial.is_some_and(|(_, until)| now >= until) && self.revert()
    }

    /// Back to the choice before the trial; false when none was on.
    fn revert(&mut self) -> bool {
        let Some((before, _)) = self.trial.take() else { return false };
        (self.wanted.chosen, self.wanted.hdr) = before;
        true
    }

    /// Starts a trial, or goes on with the one running from what it would go back to.
    fn try_out(&mut self, now: Instant) {
        let before = self.trial.map_or((self.wanted.chosen, self.wanted.hdr), |t| t.0);
        self.trial = Some((before, now + TRIAL));
    }

    /// A trial can be kept once what it tries is on screen: only a mode can be missing from it.
    fn can_keep(&self, current: Mode, tv: Option<u64>) -> bool {
        let here = self.wanted.chosen.filter(|c| Some(c.0) == tv);
        self.trial.is_some_and(|(before, _)| before.0 == self.wanted.chosen || here.is_none_or(|(_, key)| current.is(key)))
    }

    /// The film's signal, or HDR10 to look at during a trial with HDR on.
    fn shown_signal(&self) -> Option<Signal> {
        // Any trial while HDR is on: a film will need this mode with HDR too.
        let trying = self.wanted.hdr.is_some() && self.trial.is_some();
        self.signal.or(trying.then_some(Signal { transfer: Transfer::Pq, light: [0; 4] }))
    }

    /// The film on screen, its rate and HDR signal, or none.
    fn film(&mut self, film: Option<(Option<f64>, Option<Signal>)>) {
        let (rate, signal) = film.unwrap_or_default();
        (self.wanted.film, self.signal) = (rate.filter(|r| self.match_rate && *r > 0.0), signal);
    }

    fn deadline(&self) -> Option<Instant> {
        self.trial.map(|t| t.1)
    }
}

/// The video on screen, and what its render context was made for.
struct Video {
    render: Option<Render>,
    geometry: modes::Geometry,
    mpv: Rc<Mpv>,
    surface: Rc<Surface>,
}

#[derive(Debug)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Turns any error into ours, saying what was being done.
trait Context<T> {
    fn context(self, what: &str) -> Result<T>;
}

impl<T, E: fmt::Display> Context<T> for std::result::Result<T, E> {
    fn context(self, what: &str) -> Result<T> {
        self.map_err(|e| Error(format!("{what}: {e}")))
    }
}

fn error(what: impl Into<String>) -> Error {
    Error(what.into())
}

#[derive(Default)]
pub struct Options {
    /// The DRM card; the first one with a connected output when absent.
    pub card: Option<PathBuf>,
    /// The most lines the UI is drawn with; 1080 when absent.
    pub ui_lines: Option<u32>,
}

/// What the app and the event loop share.
struct Shared {
    egl: Rc<egl::Egl>,
    layered: bool,
    /// The GPU's own device, for the decoders of a PC.
    gpu: Option<File>,
    /// Size the UI is drawn at; the display hardware scales it to the mode.
    ui_size: Cell<(u32, u32)>,
    ui_visible: Cell<bool>,
    /// The plane shows the last picture of a film that ended: mpv is not drawn over it.
    held: Cell<bool>,
    /// The UI's visibility or the video changed: a frame is due.
    dirty: Cell<bool>,
    video: RefCell<Option<Video>>,
    backdrop: backdrop::Wanted,
    backdrop_visible: Cell<bool>,
    /// The atomic request being filled while a frame is drawn, which mpv adds its plane to.
    request: Cell<*mut c_void>,
    fd: i32,
    plugged: Cell<bool>,
    connector: Cell<u32>,
    /// The number of the HDMI port in use, from 1.
    hdmi: Cell<Option<u32>>,
    /// The CRTC and picture size as of the last mode set.
    geometry: Cell<modes::Geometry>,
    on_display: RefCell<Option<OnDisplay>>,
    /// The display has taken a picture.
    accepted: Cell<bool>,
    /// The app asks for a dark screen.
    off: Cell<bool>,
    asked: Cell<Asked>,
    /// `asked` changed: the loop has to look.
    reconsider: Cell<bool>,
    /// The screen's modes and the one in use.
    modes: RefCell<modes::Modes>,
    hdr10: Cell<bool>,
    /// The screen has said what it takes.
    described: Cell<bool>,
}

impl Shared {
    /// Draws the video, when one is on and this frame goes to the display.
    fn draw_video(&self) -> bool {
        let video = self.video.borrow();
        let drawn = video.as_ref().filter(|v| v.surface.active.get() && !self.held.get() && !self.request.get().is_null());
        match drawn.and_then(|v| v.render.as_ref()) {
            Some(render) => {
                render.draw(self.ui_size.get());
                // The picture is under the UI: mpv's black must not hide it.
                if self.backdrop_visible.get()
                    && let Err(e) = self.egl.clear()
                {
                    eprintln!("screen: {e}");
                }
                true
            }
            None => false,
        }
    }

    /// Off the film's plane: mpv copies the picture, draws it in the UI's and turns it itself.
    fn draw_on_gpu(&self) {
        if let Some(video) = self.video.borrow().as_ref() {
            video.mpv.command(&["set", "file-local-options/hwdec", "drm-copy,v4l2m2m-copy,no"]);
        }
        self.dirty.set(true);
    }

    /// A context for the video's planes, which reads the CRTC's mode once.
    fn render(&self, mpv: Rc<Mpv>) -> std::result::Result<Render, String> {
        let planes = Planes {
            fd: self.fd,
            crtc: self.geometry.get().0,
            connector: self.connector.get(),
            request: self.request.as_ptr(),
            size: self.ui_size.get(),
            gpu: self.gpu.as_ref().map(AsRawFd::as_raw_fd),
        };
        // A frame wakes the loop, which then asks the context.
        let wake = || drop(slint::invoke_from_event_loop(|| {}));
        Render::create(mpv, &|name| self.egl.proc_address(name), Some(planes), Box::new(wake))
    }

    /// Frees a context made for another screen, before anything is drawn for the new one.
    fn drop_stale_render(&self, geometry: modes::Geometry) {
        if let Some(video) = self.video.borrow_mut().as_mut()
            && video.geometry != geometry
        {
            video.render = None;
        }
    }

    /// Makes the freed context again; true when it did.
    fn rebuild_render(&self) -> bool {
        let mut video = self.video.borrow_mut();
        let geometry = self.geometry.get();
        let Some(video) = video.as_mut().filter(|v| v.render.is_none() || v.geometry != geometry) else { return false };
        video.render = None;
        video.geometry = geometry;
        video.render = self.render(video.mpv.clone()).map_err(|e| eprintln!("screen: {e}")).ok();
        true
    }
}

/// The box's display. Opening it installs the Slint platform, whose event loop drives it.
#[derive(Clone)]
pub struct Screen(Rc<Shared>);

impl Screen {
    /// Takes the display, plugged in or not; call before any thread exists and before creating a component.
    /// Nothing changes on screen until the first frame, which keeps the mode if it is the preferred one.
    #[cfg(target_os = "linux")]
    pub fn open(options: Options) -> Result<Self> {
        // Before any thread exists, so that all of them inherit the mask and only the signalfd sees these.
        let signals = platform::block_signals()?;
        // Before the connectors are read, so that no plug goes unheard.
        let hotplug = hotplug::open()?;
        let mut output = drm::Output::open(options.card.as_deref(), options.ui_lines.unwrap_or(1080))?;
        let egl = Rc::new(egl::Egl::new(&output)?);
        output.sdr_only = !output.layered() || !egl.reads_in_place();
        let gpu = File::options().read(true).write(true).open("/dev/dri/renderD128").ok().filter(|_| !output.layered());
        let shared = Rc::new(Shared {
            egl,
            layered: output.layered(),
            gpu,
            ui_size: Cell::new(output.ui_size),
            ui_visible: Cell::new(true),
            held: Cell::new(false),
            dirty: Cell::new(false),
            video: RefCell::new(None),
            backdrop: Default::default(),
            backdrop_visible: Cell::new(false),
            request: Cell::new(std::ptr::null_mut()),
            fd: output.fd(),
            plugged: Cell::new(output.plugged()),
            connector: Cell::new(output.connector()),
            hdmi: Cell::new(output.hdmi()),
            geometry: Cell::new(output.current_geometry()),
            on_display: RefCell::new(None),
            accepted: Cell::new(false),
            off: Cell::new(false),
            asked: Default::default(),
            reconsider: Cell::new(false),
            modes: RefCell::new(output.modes()),
            hdr10: Cell::new(output.offers_hdr()),
            described: Cell::new(output.described()),
        });
        platform::install(shared.clone(), output, signals, hotplug)?;
        Ok(Self(shared))
    }

    pub fn hdmi_port(&self) -> Option<u32> {
        self.0.hdmi.get()
    }

    /// The display shows the film and the backdrop under the UI; else the GPU draws them with it.
    pub fn layered(&self) -> bool {
        self.0.layered
    }

    pub fn plugged(&self) -> bool {
        self.0.plugged.get()
    }

    /// Whether the display ever took a picture from us.
    pub fn accepted(&self) -> bool {
        self.0.accepted.get()
    }

    /// Switches the output off, and back on; nothing is drawn meanwhile.
    pub fn set_off(&self, off: bool) {
        self.0.off.set(off);
        // Wakes the loop.
        let _ = slint::invoke_from_event_loop(|| {});
    }

    /// Calls `told` from the event loop after each plug event.
    pub fn on_display(&self, told: impl Fn(Display) + 'static) {
        *self.0.on_display.borrow_mut() = Some(Rc::new(told));
    }

    /// For a film the plane cannot show as it is.
    pub fn draw_on_gpu(&self) {
        self.0.draw_on_gpu();
    }

    /// The modes of the screen, empty when there is none, and the one in use.
    pub fn modes(&self) -> (Vec<Mode>, Mode) {
        let modes = self.0.modes.borrow();
        (modes.0.iter().map(|o| o.mode).collect(), modes.1)
    }

    /// Which screen is there, to keep a choice made on it.
    pub fn tv(&self) -> Option<u64> {
        self.0.modes.borrow().2
    }

    fn ask(&self, change: impl FnOnce(&mut Asked)) {
        let mut asked = self.0.asked.get();
        change(&mut asked);
        self.0.asked.set(asked);
        self.0.reconsider.set(true);
        // Wakes the loop.
        let _ = slint::invoke_from_event_loop(|| {});
    }

    /// The backdrop changes at once, with no zoom nor fade.
    pub fn set_calm(&self, calm: bool) {
        self.0.backdrop.calm.set(calm);
    }

    /// The user's standing choice: a mode as [`Mode::key`], none for automatic, and the screen HDR is on for.
    pub fn prefer(&self, chosen: Option<Choice>, match_rate: bool, hdr: Option<u64>) {
        self.ask(|a| {
            (a.wanted.chosen, a.wanted.hdr, a.match_rate, a.trial) = (chosen, hdr, match_rate, None);
            a.wanted.film = a.wanted.film.filter(|_| match_rate);
        });
    }

    /// Shows a mode for [`TRIAL`], then goes back unless [`Screen::keep`] is called.
    pub fn try_mode(&self, chosen: Option<Choice>) {
        self.ask(|a| {
            a.try_out(Instant::now());
            a.wanted.chosen = chosen;
        });
    }

    /// Shows HDR10 on this screen for [`TRIAL`], then goes back unless [`Screen::keep`] is called.
    pub fn try_hdr(&self) {
        let tv = self.tv();
        self.ask(|a| {
            a.try_out(Instant::now());
            a.wanted.hdr = tv;
        });
    }

    /// Whole seconds the mode on trial has left; `None` when none is.
    pub fn trial_left(&self) -> Option<u64> {
        let until = self.0.asked.get().trial?.1;
        Some(until.saturating_duration_since(Instant::now()).as_millis().div_ceil(1000) as u64)
    }

    /// Ends the trial on its mode; false, and back to the one before, when that was never shown.
    pub fn keep(&self) -> bool {
        let shown = self.0.asked.get().can_keep(self.modes().1, self.tv());
        self.ask(|a| {
            if shown {
                a.trial = None;
            } else {
                a.revert();
            }
        });
        shown
    }

    pub fn revert(&self) {
        self.ask(|a| {
            a.revert();
        });
    }

    /// For a picture nobody can see: 1080p60, or automatic on a screen without it.
    /// Returns what has to be kept, on a screen where automatic goes past what is safe.
    pub fn recover(&self) -> Option<Choice> {
        let safe = self.tv().zip(modes::safe(&self.0.modes.borrow().0));
        let higher = {
            let offered = &self.0.modes.borrow().0;
            modes::choose(offered, self.tv(), Default::default()).is_some_and(|i| !offered[i].mode.modest())
        };
        self.ask(|a| (a.wanted.chosen, a.wanted.film, a.wanted.hdr, a.trial) = (safe, None, None, None));
        safe.filter(|_| higher)
    }

    /// Whether the screen has said what it takes: until then it passes for one that takes nothing more.
    pub fn described(&self) -> bool {
        self.0.described.get()
    }

    /// Whether the screen takes HDR10 and HLG.
    pub fn takes_hdr10(&self) -> bool {
        self.0.hdr10.get()
    }

    /// Whether films are to come in HDR10: the screen takes it and it was turned on for it.
    pub fn hdr10(&self) -> bool {
        self.takes_hdr10() && self.0.asked.get().wanted.hdr_on(self.tv())
    }

    /// The film on screen, as its images per second and HDR signal, or none; true when the screen is
    /// about to change for it.
    pub fn film(&self, film: Option<(Option<f64>, Option<Signal>)>) -> bool {
        let before = self.0.asked.get().signal;
        self.ask(|a| a.film(film));
        if film.is_none() {
            return false;
        }
        let asked = self.0.asked.get();
        let modes = self.0.modes.borrow();
        asked.signal != before && self.hdr10() || modes::would_change(&modes.0, modes.2, modes.1, asked.wanted)
    }

    /// Puts mpv's picture under the UI, on its own plane, while the surface is active.
    pub fn show_video(&self, mpv: Rc<Mpv>) -> Result<Rc<Surface>> {
        let shared = &self.0;
        let render = Some(shared.render(mpv.clone()).map_err(error)?);
        let surface = Rc::new(Surface::default());
        *shared.video.borrow_mut() = Some(Video { render, geometry: shared.geometry.get(), mpv, surface: surface.clone() });
        Ok(surface)
    }

    pub fn close_video(&self) {
        let video = self.0.video.borrow_mut().take();
        drop(video);
    }

    /// Fades to another picture behind the UI, which shows wherever the UI is transparent.
    pub fn set_backdrop(&self, pixels: Pixels) {
        *self.0.backdrop.picture.borrow_mut() = Some(pixels);
        self.0.dirty.set(true);
    }

    /// Zooms the backdrop in while a player opens, and takes it away once the video shows.
    pub fn leave_backdrop(&self, zoomed: bool, covered: bool) {
        let wanted = &self.0.backdrop;
        if (wanted.zoomed.replace(zoomed) != zoomed) | (wanted.covered.replace(covered) != covered) {
            self.0.dirty.set(true);
        }
    }

    pub fn ui_visible(&self) -> bool {
        self.0.ui_visible.get()
    }

    /// Hidden, the UI is not drawn at all, which the V3D needs to keep up with 60 fps video.
    pub fn set_ui_visible(&self, visible: bool) {
        if self.0.ui_visible.replace(visible) != visible {
            self.0.dirty.set(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PQ: Signal = Signal { transfer: Transfer::Pq, light: [0; 4] };

    #[test]
    fn a_trial_and_a_film_end_by_themselves() {
        let (now, later) = (Instant::now(), Instant::now() + Duration::from_secs(60));
        let choice = Some((1, (1920, 1080, 6000)));
        let mut asked = Asked::default();
        (asked.wanted.chosen, asked.trial) = (choice, Some(((None, None), later)));
        assert!(!asked.tick(now));
        assert!(asked.tick(later));
        assert!(asked.wanted.chosen.is_none() && asked.deadline().is_none());
        // A refused mode ends the trial the same way, and only a trial.
        (asked.wanted.chosen, asked.trial) = (choice, Some(((None, None), later)));
        assert!(asked.revert() && asked.wanted.chosen.is_none());
        asked.wanted.chosen = choice;
        assert!(!asked.revert() && asked.wanted.chosen == choice);
    }

    #[test]
    fn a_stored_mode_that_is_not_shown_does_not_hold_hdr_back() {
        let now = Instant::now();
        let current = Mode { width: 1920, height: 1080, refresh: 60.0 };
        let refused = Some((7, (3840, 2160, 6000)));
        let mut asked = Asked::default();
        assert!(!asked.can_keep(current, Some(7)), "no trial");
        asked.wanted.chosen = refused;
        asked.try_out(now);
        asked.wanted.hdr = Some(7);
        assert!(asked.can_keep(current, Some(7)));
        asked.revert();
        asked.wanted.chosen = None;
        asked.try_out(now);
        asked.wanted.chosen = refused;
        assert!(!asked.can_keep(current, Some(7)));
    }

    #[test]
    fn a_film_with_no_signal_is_not_the_same_as_no_film() {
        let mut asked = Asked { match_rate: true, ..Asked::default() };
        asked.film(Some((Some(24.0), Some(PQ))));
        assert!(asked.signal == Some(PQ) && asked.wanted.film == Some(24.0));
        asked.film(Some((Some(24.0), None)));
        assert!(asked.signal.is_none() && asked.wanted.film == Some(24.0));
        asked.film(None);
        assert!(asked.signal.is_none() && asked.wanted.film.is_none());
    }

    #[test]
    fn hdr_is_shown_while_on_trial_and_left_unless_kept() {
        let now = Instant::now();
        let mut asked = Asked::default();
        asked.try_out(now);
        asked.wanted.hdr = Some(7);
        assert_eq!(asked.shown_signal(), Some(PQ));
        assert!(asked.wanted.hdr_on(Some(7)) && !asked.wanted.hdr_on(Some(8)) && !asked.wanted.hdr_on(None));
        assert!(asked.tick(now + TRIAL));
        assert!(asked.wanted.hdr.is_none() && asked.shown_signal().is_none());
        // A mode tried with HDR kept is shown in HDR.
        asked.wanted.hdr = Some(7);
        assert_eq!(asked.shown_signal(), None);
        asked.try_out(now);
        assert_eq!(asked.shown_signal(), Some(PQ));
    }
}
