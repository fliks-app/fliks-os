//! The screen of the box: DRM/KMS output, a Slint UI on one plane and libmpv video on the plane under it.

mod drm;
mod egl;
pub mod mpv;
mod platform;

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::fmt;
use std::path::PathBuf;
use std::rc::Rc;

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

pub struct Options {
    /// The DRM card; the first one with a connected output when absent.
    pub card: Option<PathBuf>,
    /// Size the UI is drawn at; the display hardware scales it to the mode.
    pub ui_size: (u32, u32),
}

impl Default for Options {
    fn default() -> Self {
        Self { card: None, ui_size: (1920, 1080) }
    }
}

/// What the app and the event loop share.
struct Shared {
    egl: Rc<egl::Egl>,
    ui_size: (u32, u32),
    ui_visible: Cell<bool>,
    /// The UI's visibility or the video changed: a frame is due.
    dirty: Cell<bool>,
    video: RefCell<Option<(Render, Rc<Surface>)>>,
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
        let output = drm::Output::open(options.card.as_deref(), options.ui_size)?;
        let egl = Rc::new(egl::Egl::new(&output)?);
        let shared = Rc::new(Shared {
            egl,
            ui_size: options.ui_size,
            ui_visible: Cell::new(true),
            dirty: Cell::new(false),
            video: RefCell::new(None),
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
