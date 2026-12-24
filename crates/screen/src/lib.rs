//! The screen of the box: DRM/KMS output, a Slint UI on one plane and libmpv video on the plane under it.

mod backdrop;
mod drm;
mod egl;
mod hotplug;
pub mod mpv;
mod platform;

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::fmt;
use std::path::PathBuf;
use std::rc::Rc;

pub use backdrop::Pixels;
use mpv::{Mpv, Planes, Render, Surface};

/// What a plug or an unplug changed.
#[derive(Clone, Copy)]
pub struct Display {
    pub plugged: bool,
    /// The number of the HDMI port in use, from 1.
    pub hdmi: Option<u32>,
    /// The video was laid out for another screen: its file has to be loaded again.
    pub video_reset: bool,
}

type OnDisplay = Rc<dyn Fn(Display)>;

/// The video on screen, and what its render context was made for.
struct Video {
    render: Option<Render>,
    geometry: drm::Geometry,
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
}

/// What the app and the event loop share.
struct Shared {
    egl: Rc<egl::Egl>,
    /// Size the UI is drawn at; the display hardware scales it to the mode.
    ui_size: Cell<(u32, u32)>,
    ui_visible: Cell<bool>,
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
    geometry: Cell<drm::Geometry>,
    on_display: RefCell<Option<OnDisplay>>,
    /// The display has taken a picture.
    accepted: Cell<bool>,
    /// The app asks for a dark screen.
    off: Cell<bool>,
}

impl Shared {
    /// Draws the video, when one is on and this frame goes to the display.
    fn draw_video(&self) -> bool {
        let video = self.video.borrow();
        let drawn = video.as_ref().filter(|v| v.surface.active.get() && !self.request.get().is_null());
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
        };
        // A frame wakes the loop, which then asks the context.
        let wake = || drop(slint::invoke_from_event_loop(|| {}));
        Render::create(mpv, &|name| self.egl.proc_address(name), Some(planes), Box::new(wake))
    }

    /// Frees a context made for another screen, before anything is drawn for the new one.
    fn drop_stale_render(&self, geometry: drm::Geometry) {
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
    pub fn open(options: Options) -> Result<Self> {
        // Before any thread exists, so that all of them inherit the mask and only the signalfd sees these.
        let signals = platform::block_signals()?;
        // Before the connectors are read, so that no plug goes unheard.
        let hotplug = hotplug::open()?;
        let output = drm::Output::open(options.card.as_deref())?;
        let egl = Rc::new(egl::Egl::new(&output)?);
        let shared = Rc::new(Shared {
            egl,
            ui_size: Cell::new(output.ui_size),
            ui_visible: Cell::new(true),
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
        });
        platform::install(shared.clone(), output, signals, hotplug)?;
        Ok(Self(shared))
    }

    pub fn hdmi_port(&self) -> Option<u32> {
        self.0.hdmi.get()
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
