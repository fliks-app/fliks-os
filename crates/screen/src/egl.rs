//! One OpenGL ES context on a GBM surface, shared by Slint and mpv.

use std::cell::Cell;
use std::ffi::{CStr, c_void};

use gbm::AsRaw;
use khronos_egl as egl;

use crate::drm::Output;
use crate::{Context, Result, error};

type Instance = egl::DynamicInstance<egl::EGL1_4>;

pub struct Egl {
    api: Instance,
    display: egl::Display,
    context: egl::Context,
    config: egl::Config,
    surface: Cell<egl::Surface>,
}

impl Egl {
    pub fn new(output: &Output) -> Result<Self> {
        // SAFETY: loads the system's libEGL, whose symbols match these bindings.
        let api = unsafe { Instance::load_required() }.context("loading libEGL.so.1")?;
        // SAFETY: the GBM device outlives the display (dropped after it in `Screen`).
        let display = unsafe { api.get_display(output.gbm.as_raw() as *mut c_void) }.ok_or_else(|| error("no EGL display"))?;
        api.initialize(display).context("EGL initialise")?;
        api.bind_api(egl::OPENGL_ES_API).context("EGL bind GLES")?;
        #[rustfmt::skip]
        let wanted = [
            egl::SURFACE_TYPE, egl::WINDOW_BIT, egl::RENDERABLE_TYPE, egl::OPENGL_ES2_BIT,
            egl::RED_SIZE, 8, egl::GREEN_SIZE, 8, egl::BLUE_SIZE, 8, egl::ALPHA_SIZE, 8, egl::STENCIL_SIZE, 8,
            egl::NONE,
        ];
        let mut configs = Vec::with_capacity(64);
        api.choose_config(display, &wanted, &mut configs).context("EGL configs")?;
        let config = configs
            .into_iter()
            .find(|&c| api.get_config_attrib(display, c, egl::NATIVE_VISUAL_ID) == Ok(gbm::Format::Argb8888 as i32))
            .ok_or_else(|| error("no EGL config for ARGB8888 with a stencil"))?;
        // ES 3, else 2: VideoCore IV stops at 2.
        let context_of = |version| api.create_context(display, config, None, &[egl::CONTEXT_CLIENT_VERSION, version, egl::NONE]);
        let context = context_of(3).or_else(|_| context_of(2)).context("OpenGL ES context")?;
        let surface = window_surface(&api, display, config, output)?;
        let this = Self { api, display, context, config, surface: Cell::new(surface) };
        this.ready()?;
        Ok(this)
    }

    fn ready(&self) -> Result<()> {
        self.make_current()?;
        // Page flips pace the frames, not the swap.
        self.api.swap_interval(self.display, 0).context("EGL swap interval")
    }

    /// Moves the context to a surface of another size; `resize` replaces the buffers in between.
    pub fn resize(&self, output: &mut Output, resize: impl FnOnce(&mut Output) -> Result<()>) -> Result<()> {
        self.api.make_current(self.display, None, None, None).context("EGL release")?;
        self.api.destroy_surface(self.display, self.surface.get()).context("EGL destroy surface")?;
        resize(output)?;
        self.surface.set(window_surface(&self.api, self.display, self.config, output)?);
        self.ready()
    }

    pub fn make_current(&self) -> Result<()> {
        let surface = Some(self.surface.get());
        self.api.make_current(self.display, surface, surface, Some(self.context)).context("EGL make current")
    }

    pub fn swap(&self) -> Result<()> {
        self.api.swap_buffers(self.display, self.surface.get()).context("EGL swap")
    }

    /// Fills the back buffer with transparent black.
    pub fn clear(&self) -> Result<()> {
        const COLOR_BUFFER_BIT: u32 = 0x4000;
        let [color, clear] = [c"glClearColor", c"glClear"].map(|name| self.proc_address(name));
        if color.is_null() || clear.is_null() {
            return Err(error("no glClear in the OpenGL ES library"));
        }
        // SAFETY: both functions have these signatures.
        unsafe {
            std::mem::transmute::<*const c_void, extern "system" fn(f32, f32, f32, f32)>(color)(0.0, 0.0, 0.0, 0.0);
            std::mem::transmute::<*const c_void, extern "system" fn(u32)>(clear)(COLOR_BUFFER_BIT);
        }
        Ok(())
    }

    pub fn proc_address(&self, name: &CStr) -> *const c_void {
        let name = name.to_str().unwrap_or_default();
        self.api.get_proc_address(name).map_or(std::ptr::null(), |f| f as *const c_void)
    }
}

fn window_surface(api: &Instance, display: egl::Display, config: egl::Config, output: &Output) -> Result<egl::Surface> {
    // SAFETY: the GBM surface outlives the EGL surface.
    unsafe { api.create_window_surface(display, config, output.surface().as_raw() as *mut c_void, None) }.context("EGL window surface")
}

impl Drop for Egl {
    fn drop(&mut self) {
        let _ = self.api.make_current(self.display, None, None, None);
        let _ = self.api.destroy_surface(self.display, self.surface.get());
        let _ = self.api.destroy_context(self.display, self.context);
        let _ = self.api.terminate(self.display);
    }
}
