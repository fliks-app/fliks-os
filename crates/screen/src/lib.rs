//! The screen of the box: DRM/KMS output, a Slint UI on one plane and libmpv video on the plane under it.

mod backdrop;
mod drm;
mod egl;
pub mod mpv;
mod platform;

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::fmt;
use std::path::PathBuf;
use std::rc::Rc;

pub use backdrop::Pixels;
use mpv::{Mpv, Planes, Render, Surface};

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
    ui_size: (u32, u32),
    ui_visible: Cell<bool>,
    /// The UI's visibility or the video changed: a frame is due.
    dirty: Cell<bool>,
    video: RefCell<Option<(Render, Rc<Surface>)>>,
    backdrop: backdrop::Wanted,
    backdrop_visible: Cell<bool>,
    /// The atomic request being filled while a frame is drawn, which mpv adds its plane to.
    request: Cell<*mut c_void>,
    fd: i32,
    crtc: u32,
    connector: u32,
    /// The number of the HDMI port in use, from 1.
    hdmi: Option<u32>,
}

impl Shared {
    /// Draws the video, when one is on and this frame goes to the display.
    fn draw_video(&self) -> bool {
        let video = self.video.borrow();
        match video.as_ref().filter(|(_, surface)| surface.active.get() && !self.request.get().is_null()) {
            Some((render, _)) => {
                render.draw(self.ui_size);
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
}

/// The box's display. Opening it installs the Slint platform, whose event loop drives it.
#[derive(Clone)]
pub struct Screen(Rc<Shared>);

impl Screen {
    /// Takes the display; call before any thread exists and before creating a component.
    /// Nothing changes on screen until the first frame, which keeps the mode if it is the preferred one.
    pub fn open(options: Options) -> Result<Self> {
        // Before any thread exists, so that all of them inherit the mask and only the signalfd sees these.
        let signals = platform::block_signals()?;
        let output = drm::Output::open(options.card.as_deref())?;
        let egl = Rc::new(egl::Egl::new(&output)?);
        let shared = Rc::new(Shared {
            egl,
            ui_size: output.ui_size,
            ui_visible: Cell::new(true),
            dirty: Cell::new(false),
            video: RefCell::new(None),
            backdrop: Default::default(),
            backdrop_visible: Cell::new(false),
            request: Cell::new(std::ptr::null_mut()),
            fd: output.fd(),
            crtc: output.crtc.into(),
            connector: output.connector.into(),
            hdmi: output.hdmi,
        });
        platform::install(shared.clone(), output, signals)?;
        Ok(Self(shared))
    }

    pub fn hdmi_port(&self) -> Option<u32> {
        self.0.hdmi
    }

    /// Puts mpv's picture under the UI, on its own plane, while the surface is active.
    pub fn show_video(&self, mpv: Rc<Mpv>) -> Result<Rc<Surface>> {
        let shared = &self.0;
        let planes = Planes {
            fd: shared.fd,
            crtc: shared.crtc,
            connector: shared.connector,
            request: shared.request.as_ptr(),
            size: shared.ui_size,
        };
        // A frame wakes the loop, which then asks the context.
        let wake = || drop(slint::invoke_from_event_loop(|| {}));
        let render = Render::create(mpv, &|name| shared.egl.proc_address(name), Some(planes), Box::new(wake)).map_err(error)?;
        let surface = Rc::new(Surface::default());
        *shared.video.borrow_mut() = Some((render, surface.clone()));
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
