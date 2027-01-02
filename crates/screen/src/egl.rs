//! One OpenGL ES context on a GBM surface, shared by Slint and mpv.

use std::cell::Cell;
use std::ffi::{CStr, c_void};

use gbm::AsRaw;
use khronos_egl as egl;

use crate::drm::Output;
use crate::modes::Transfer;
use crate::{Context, Result, error};

type Instance = egl::DynamicInstance<egl::EGL1_4>;

pub struct Egl {
    api: Instance,
    display: egl::Display,
    context: egl::Context,
    config: egl::Config,
    surface: Cell<egl::Surface>,
    /// The HDR signal the UI is drawn into, none for SDR.
    signal: Cell<Option<Transfer>>,
    /// The program of [`Egl::convert`], 0 until first used.
    converter: Cell<u32>,
}

impl Egl {
    pub fn new(output: &Output) -> Result<Self> {
        // SAFETY: loads the system's libEGL, whose symbols match these bindings.
        let api = unsafe { Instance::load_required() }.context("loading libEGL.so.1")?;
        // SAFETY: the GBM device outlives the display (dropped after it in `Screen`).
        let display = unsafe { api.get_display(output.gbm.as_raw() as *mut c_void) }.ok_or_else(|| error("no EGL display"))?;
        api.initialize(display).context("EGL initialise")?;
        api.bind_api(egl::OPENGL_ES_API).context("EGL bind GLES")?;
        let format = output.format();
        let alpha = if format == gbm::Format::Argb8888 { 8 } else { 0 };
        #[rustfmt::skip]
        let wanted = [
            egl::SURFACE_TYPE, egl::WINDOW_BIT, egl::RENDERABLE_TYPE, egl::OPENGL_ES2_BIT,
            egl::RED_SIZE, 8, egl::GREEN_SIZE, 8, egl::BLUE_SIZE, 8, egl::ALPHA_SIZE, alpha, egl::STENCIL_SIZE, 8,
            egl::NONE,
        ];
        let mut configs = Vec::with_capacity(64);
        api.choose_config(display, &wanted, &mut configs).context("EGL configs")?;
        let config = configs
            .into_iter()
            .find(|&c| api.get_config_attrib(display, c, egl::NATIVE_VISUAL_ID) == Ok(format as i32))
            .ok_or_else(|| error(format!("no EGL config for {format:?} with a stencil")))?;
        // ES 3, else 2: VideoCore IV stops at 2.
        let context_of = |version| api.create_context(display, config, None, &[egl::CONTEXT_CLIENT_VERSION, version, egl::NONE]);
        let context = context_of(3).or_else(|_| context_of(2)).context("OpenGL ES context")?;
        let surface = window_surface(&api, display, config, output)?;
        let this = Self { api, display, context, config, surface: Cell::new(surface), signal: Cell::new(None), converter: Cell::new(0) };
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

    pub fn set_signal(&self, signal: Option<Transfer>) {
        self.signal.set(signal);
    }

    pub fn swap(&self) -> Result<()> {
        if let Some(transfer) = self.signal.get() {
            self.convert(transfer)?;
        }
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

    /// Rewrites the back buffer's sRGB colours as BT.2020 in the film's signal, coverage kept.
    fn convert(&self, transfer: Transfer) -> Result<()> {
        macro_rules! gl {
            ($name:literal, fn($($arg:ty),*) $(-> $out:ty)?) => {{
                let function = self.proc_address($name);
                if function.is_null() {
                    return Err(error(format!("no {:?} in the OpenGL ES library", $name)));
                }
                // SAFETY: the function has this signature in OpenGL ES 2.
                unsafe { std::mem::transmute::<*const c_void, extern "system" fn($($arg),*) $(-> $out)?>(function) }
            }};
        }
        const FLOAT: u32 = 0x1406;
        const TRIANGLES: u32 = 0x0004;
        const ARRAY_BUFFER: u32 = 0x8892;
        let size = |of| self.api.query_surface(self.display, self.surface.get(), of).context("EGL surface size");
        let (width, height) = (size(egl::WIDTH)?, size(egl::HEIGHT)?);
        let mut program = self.converter.get();
        if program == 0 {
            program = gl!(c"glCreateProgram", fn() -> u32)();
            for (kind, source) in [(0x8B31, VERTEX), (0x8B30, FRAGMENT)] {
                let shader = gl!(c"glCreateShader", fn(u32) -> u32)(kind);
                let set = gl!(c"glShaderSource", fn(u32, i32, *const *const std::ffi::c_char, *const i32));
                set(shader, 1, &source.as_ptr(), std::ptr::null());
                gl!(c"glCompileShader", fn(u32))(shader);
                gl!(c"glAttachShader", fn(u32, u32))(program, shader);
            }
            gl!(c"glBindAttribLocation", fn(u32, u32, *const std::ffi::c_char))(program, 0, c"p".as_ptr());
            gl!(c"glLinkProgram", fn(u32))(program);
            let mut linked = 0;
            gl!(c"glGetProgramiv", fn(u32, u32, *mut i32))(program, 0x8B82, &mut linked);
            if linked == 0 {
                return Err(error("the HDR conversion shader does not link"));
            }
            self.converter.set(program);
        }
        gl!(c"glViewport", fn(i32, i32, i32, i32))(0, 0, width, height);
        // Both renderers set their own state again at each frame.
        let bind_array = self.proc_address(c"glBindVertexArray");
        if !bind_array.is_null() {
            // SAFETY: OpenGL ES 3's signature.
            unsafe { std::mem::transmute::<*const c_void, extern "system" fn(u32)>(bind_array)(0) };
        }
        gl!(c"glBindBuffer", fn(u32, u32))(ARRAY_BUFFER, 0);
        gl!(c"glUseProgram", fn(u32))(program);
        let at = gl!(c"glGetUniformLocation", fn(u32, *const std::ffi::c_char) -> i32)(program, c"hlg".as_ptr());
        gl!(c"glUniform1i", fn(i32, i32))(at, i32::from(transfer == Transfer::Hlg));
        // Culling, the scissor and the stencil would cut the triangle; blending would mix it in.
        for test in [0x0B44, 0x0C11, 0x0B90, 0x0B71, 0x0BE2] {
            gl!(c"glDisable", fn(u32))(test);
        }
        gl!(c"glColorMask", fn(u8, u8, u8, u8))(1, 1, 1, 1);
        // One triangle that covers the whole buffer.
        static CORNERS: [f32; 6] = [-1.0, -1.0, 3.0, -1.0, -1.0, 3.0];
        let pointer = gl!(c"glVertexAttribPointer", fn(u32, i32, u32, u8, i32, *const f32));
        pointer(0, 2, FLOAT, 0, 0, CORNERS.as_ptr());
        gl!(c"glEnableVertexAttribArray", fn(u32))(0);
        gl!(c"glDrawArrays", fn(u32, i32, i32))(TRIANGLES, 0, 3);
        gl!(c"glDisableVertexAttribArray", fn(u32))(0);
        Ok(())
    }

    /// Whether the HDR conversion can run here: it reads the picture it writes.
    pub fn reads_in_place(&self) -> bool {
        const EXTENSIONS: u32 = 0x1F03;
        let get = self.proc_address(c"glGetString");
        if get.is_null() {
            return false;
        }
        // SAFETY: OpenGL ES 2's signature; it gives a C string that lives with the context, or null.
        let list = unsafe {
            let get = std::mem::transmute::<*const c_void, extern "system" fn(u32) -> *const std::ffi::c_char>(get);
            let list = get(EXTENSIONS);
            (!list.is_null()).then(|| CStr::from_ptr(list))
        };
        list.is_some_and(|l| l.to_string_lossy().split(' ').any(|e| e == "GL_EXT_shader_framebuffer_fetch"))
    }

    pub fn proc_address(&self, name: &CStr) -> *const c_void {
        let name = name.to_str().unwrap_or_default();
        self.api.get_proc_address(name).map_or(std::ptr::null(), |f| f as *const c_void)
    }
}

const VERTEX: &CStr = c"attribute vec2 p; void main() { gl_Position = vec4(p, 0.0, 1.0); }";

// BT.2408: SDR white at 203 nits, PQ (of 10000 nits) or HLG (inverse OOTF of a 1000 nit screen).
// Read in place: a copy of the picture costs more than a frame of a 4K60 film.
const FRAGMENT: &CStr = c"#extension GL_EXT_shader_framebuffer_fetch : require
precision highp float;
uniform bool hlg;
const mat3 TO_2020 = mat3(0.627404, 0.069097, 0.016391, 0.329283, 0.919540, 0.088013, 0.043313, 0.011362, 0.895595);
void main() {
    vec4 c = gl_LastFragData[0];
    gl_FragColor = c;
    if (c.a == 0.0) return;
    vec3 light = TO_2020 * pow(min(c.rgb / c.a, 1.0), vec3(2.2)) * 0.203;
    vec3 v;
    if (hlg) {
        vec3 e = light * pow(max(dot(light, vec3(0.2627, 0.678, 0.0593)), 1e-6), -1.0 / 6.0);
        v = mix(sqrt(3.0 * e), 0.17883277 * log(max(12.0 * e - 0.28466892, 1e-6)) + 0.55991073, step(1.0 / 12.0, e));
    } else {
        vec3 p = pow(light * 0.1, vec3(0.1593017578125));
        v = pow((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p), vec3(78.84375));
    }
    gl_FragColor = vec4(v * c.a, c.a);
}";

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
