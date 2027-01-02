//! The console's one window: EGL on libnx's, drawn by Slint's FemtoVG renderer.

use slint::platform::femtovg_renderer::{FemtoVGRenderer, OpenGLInterface};
use slint::platform::{Platform, Renderer, WindowAdapter, WindowEvent};
use slint::{PhysicalSize, PlatformError};
use std::ffi::{CStr, c_char, c_void};
use std::num::NonZeroU32;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

type P = *mut c_void;
type E = Box<dyn std::error::Error + Send + Sync>;

pub const SIZE: (u32, u32) = (1920, 1080);

unsafe extern "C" {
    fn eglGetDisplay(native: P) -> P;
    fn eglInitialize(display: P, major: P, minor: P) -> u32;
    fn eglChooseConfig(display: P, attributes: *const i32, configs: *mut P, size: i32, count: *mut i32) -> u32;
    fn eglCreateWindowSurface(display: P, config: P, window: P, attributes: P) -> P;
    fn eglCreateContext(display: P, config: P, share: P, attributes: *const i32) -> P;
    fn eglMakeCurrent(display: P, draw: P, read: P, context: P) -> u32;
    fn eglSwapBuffers(display: P, surface: P) -> u32;
    fn eglTerminate(display: P) -> u32;
    fn eglGetProcAddress(name: *const c_char) -> *const c_void;
    fn eglGetError() -> i32;
    fn fx_window() -> P;
}

pub fn proc_address(name: &CStr) -> *const c_void {
    // SAFETY: a C string.
    unsafe { eglGetProcAddress(name.as_ptr()) }
}

struct Egl {
    display: P,
    surface: P,
    context: P,
}

impl Egl {
    fn new() -> Result<Self, String> {
        // RGBA8, depth 24, stencil 8, OpenGL ES 2; then an ES 3 context.
        const CONFIG: [i32; 15] = [0x3024, 8, 0x3023, 8, 0x3022, 8, 0x3021, 8, 0x3025, 24, 0x3026, 8, 0x3040, 4, 0x3038];
        const CONTEXT: [i32; 3] = [0x3098, 3, 0x3038];
        // SAFETY: EGL calls in their documented order, every result checked.
        unsafe {
            let error = |what| Err(format!("EGL {what}: {:x}", eglGetError()));
            let null = std::ptr::null_mut();
            let display = eglGetDisplay(null);
            if eglInitialize(display, null, null) == 0 {
                return error("init");
            }
            let (mut config, mut count) = (null, 0);
            eglChooseConfig(display, CONFIG.as_ptr(), &mut config, 1, &mut count);
            if count == 0 {
                return error("config");
            }
            let surface = eglCreateWindowSurface(display, config, fx_window(), null);
            if surface.is_null() {
                return error("surface");
            }
            let context = eglCreateContext(display, config, null, CONTEXT.as_ptr());
            if context.is_null() || eglMakeCurrent(display, surface, surface, context) == 0 {
                return error("context");
            }
            Ok(Self { display, surface, context })
        }
    }
}

// SAFETY: the context is made current on the only thread that draws.
unsafe impl OpenGLInterface for Egl {
    fn ensure_current(&self) -> Result<(), E> {
        unsafe { eglMakeCurrent(self.display, self.surface, self.surface, self.context) };
        Ok(())
    }
    fn swap_buffers(&self) -> Result<(), E> {
        unsafe { eglSwapBuffers(self.display, self.surface) };
        Ok(())
    }
    fn resize(&self, _: NonZeroU32, _: NonZeroU32) -> Result<(), E> {
        Ok(())
    }
    fn get_proc_address(&self, name: &CStr) -> *const c_void {
        proc_address(name)
    }
}

pub struct Adapter {
    window: slint::Window,
    pub renderer: FemtoVGRenderer,
}

impl WindowAdapter for Adapter {
    fn window(&self) -> &slint::Window {
        &self.window
    }
    fn size(&self) -> PhysicalSize {
        PhysicalSize::new(SIZE.0, SIZE.1)
    }
    fn renderer(&self) -> &dyn Renderer {
        &self.renderer
    }
}

struct Switch(Rc<Adapter>, Instant);

impl Platform for Switch {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
    fn duration_since_start(&self) -> Duration {
        self.1.elapsed()
    }
}

/// Gives the screen back; nothing may draw after it.
pub fn terminate() {
    // SAFETY: the display `Egl::new` initialised, released by the thread that drew.
    unsafe {
        let null = std::ptr::null_mut();
        let display = eglGetDisplay(null);
        eglMakeCurrent(display, null, null, null);
        eglTerminate(display);
    }
}

/// Makes the window Slint's platform; the caller renders it once per frame.
pub fn install() -> Result<Rc<Adapter>, String> {
    let renderer = FemtoVGRenderer::new(Egl::new()?).map_err(|e| e.to_string())?;
    let adapter = Rc::new_cyclic(|weak: &Weak<Adapter>| Adapter { window: slint::Window::new(weak.clone()), renderer });
    slint::platform::set_platform(Box::new(Switch(adapter.clone(), Instant::now()))).map_err(|e| format!("{e:?}"))?;
    adapter.window.dispatch_event(WindowEvent::Resized { size: slint::LogicalSize::new(SIZE.0 as f32, SIZE.1 as f32) });
    Ok(adapter)
}
