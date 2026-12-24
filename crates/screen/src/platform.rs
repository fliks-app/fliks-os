//! The Slint platform: one full-screen window drawn by FemtoVG into our EGL surface, and the event loop.

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_void};
use std::num::NonZeroU32;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use slint::platform::femtovg_renderer::{FemtoVGRenderer, OpenGLInterface};
use slint::platform::{EventLoopProxy, Platform, Renderer, WindowAdapter, WindowEvent};
use slint::{EventLoopError, PhysicalSize, PlatformError, RenderingState};

use crate::backdrop::Backdrop;
use crate::egl::Egl;
use crate::{Context, Result, Shared, drm, error};

type BoxError = Box<dyn std::error::Error + Send + Sync>;
type Task = Box<dyn FnOnce() + Send>;

struct Gl(Rc<Egl>);

// SAFETY: `proc_address` forwards to eglGetProcAddress.
unsafe impl OpenGLInterface for Gl {
    fn ensure_current(&self) -> std::result::Result<(), BoxError> {
        Ok(self.0.make_current()?)
    }

    fn swap_buffers(&self) -> std::result::Result<(), BoxError> {
        Ok(self.0.swap()?)
    }

    fn resize(&self, _: NonZeroU32, _: NonZeroU32) -> std::result::Result<(), BoxError> {
        Ok(())
    }

    fn get_proc_address(&self, name: &CStr) -> *const c_void {
        self.0.proc_address(name)
    }
}

struct Adapter {
    window: slint::Window,
    renderer: FemtoVGRenderer,
    size: PhysicalSize,
    redraw: Cell<bool>,
}

impl WindowAdapter for Adapter {
    fn window(&self) -> &slint::Window {
        &self.window
    }

    fn size(&self) -> PhysicalSize {
        self.size
    }

    fn renderer(&self) -> &dyn Renderer {
        &self.renderer
    }

    fn request_redraw(&self) {
        self.redraw.set(true);
    }
}

/// What other threads push into the loop.
#[derive(Clone)]
struct Proxy {
    tasks: Arc<Mutex<Vec<Task>>>,
    quit: Arc<AtomicBool>,
    wake: Arc<OwnedFd>,
}

impl Proxy {
    fn wake(&self) {
        let one = 1u64;
        // SAFETY: an eventfd takes exactly 8 bytes.
        unsafe { libc::write(self.wake.as_raw_fd(), (&raw const one).cast(), 8) };
    }
}

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> std::result::Result<(), EventLoopError> {
        self.quit.store(true, Ordering::SeqCst);
        self.wake();
        Ok(())
    }

    fn invoke_from_event_loop(&self, task: Task) -> std::result::Result<(), EventLoopError> {
        self.tasks.lock().unwrap_or_else(|e| e.into_inner()).push(task);
        self.wake();
        Ok(())
    }
}

struct Loop {
    adapter: Rc<Adapter>,
    shared: Rc<Shared>,
    output: drm::Output,
    backdrop: Backdrop,
    signals: OwnedFd,
    proxy: Proxy,
    flip_pending: bool,
    /// Drawn while the previous frame waits for its flip, so that the GPU has a whole period per frame.
    next: Option<drm::Frame>,
}

impl Loop {
    fn run(&mut self) -> Result<()> {
        self.proxy.quit.store(false, Ordering::SeqCst);
        loop {
            slint::platform::update_timers_and_animations();
            let tasks = std::mem::take(&mut *self.proxy.tasks.lock().unwrap_or_else(|e| e.into_inner()));
            tasks.into_iter().for_each(|task| task());
            if self.proxy.quit.load(Ordering::SeqCst) {
                return Ok(());
            }
            if self.shared.video.borrow().as_ref().is_some_and(|(render, _)| render.has_frame()) {
                self.shared.dirty.set(true);
            }
            // Left set while a frame waits, so that no redraw asked for in between is lost.
            if self.next.is_none() {
                let ui = self.shared.ui_visible.get() && (self.adapter.redraw.replace(false) | self.adapter.window.has_active_animations());
                if ui || self.shared.dirty.get() {
                    self.shared.dirty.set(false);
                    let frame = self.render()?;
                    if self.flip_pending {
                        self.next = Some(frame);
                    } else {
                        self.commit(frame)?;
                    }
                }
            }
            let mut timeout = slint::platform::duration_until_next_timer_update();
            // An animation asks for no wait at all, but nothing can be drawn before the flip.
            if self.next.is_some() {
                timeout = timeout.map(|t| t.max(Duration::from_millis(4)));
            }
            if self.wait(timeout)? {
                return Ok(());
            }
        }
    }

    /// Sleeps until something happens; true when a signal asks to stop.
    fn wait(&mut self, timeout: Option<Duration>) -> Result<bool> {
        let ready = |fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let mut fds = [ready(self.signals.as_raw_fd()), ready(self.output.fd()), ready(self.proxy.wake.as_raw_fd())];
        // Rounded up: a timer less than a millisecond away must not spin.
        let timeout = timeout.map_or(-1, |t| t.as_micros().div_ceil(1000).min(60_000) as i32);
        // SAFETY: a valid array of the given length.
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, timeout) } < 0 {
            let e = std::io::Error::last_os_error();
            return if e.kind() == std::io::ErrorKind::Interrupted { Ok(false) } else { Err(error(format!("poll: {e}"))) };
        }
        if fds[0].revents != 0 {
            return Ok(true);
        }
        if fds[2].revents != 0 {
            let mut count = 0u64;
            // SAFETY: an eventfd reads exactly 8 bytes.
            unsafe { libc::read(self.proxy.wake.as_raw_fd(), (&raw mut count).cast(), 8) };
        }
        if fds[1].revents != 0 && self.output.flipped()? {
            self.flip_pending = false;
            if let Some((render, _)) = self.shared.video.borrow().as_ref() {
                render.report_swap();
            }
            if let Some(frame) = self.next.take() {
                self.commit(frame)?;
            }
        }
        Ok(false)
    }

    fn render(&mut self) -> Result<drm::Frame> {
        let request = drm::Request::new()?;
        let surface = self.shared.video.borrow().as_ref().map(|(_, surface)| surface.clone());
        surface.iter().for_each(|s| s.frame_start());
        if self.backdrop.frame(&self.output, &request, &self.shared.backdrop)? {
            self.shared.dirty.set(true);
        }
        self.shared.backdrop_visible.set(self.backdrop.visible());
        // mpv adds its video plane to this request while the frame is drawn.
        self.shared.request.set(request.as_ptr().cast());
        self.adapter.renderer.set_nothing_below(!surface.as_ref().is_some_and(|s| s.active.get()));
        let drawn = if self.shared.ui_visible.get() {
            self.adapter.renderer.render().context("drawing the UI")
        } else {
            if !self.shared.draw_video() {
                self.shared.egl.clear()?;
            }
            self.shared.egl.swap()
        };
        self.shared.request.set(std::ptr::null_mut());
        drawn?;
        surface.iter().for_each(|s| s.frame_end());
        // Stopped, the plane would keep showing its last picture.
        self.output.frame(request, !surface.is_some_and(|s| s.active.get()))
    }

    fn commit(&mut self, frame: drm::Frame) -> Result<()> {
        self.output.commit(frame)?;
        self.flip_pending = true;
        Ok(())
    }
}

struct Single {
    adapter: Rc<Adapter>,
    proxy: Proxy,
    state: RefCell<Loop>,
}

impl Platform for Single {
    fn create_window_adapter(&self) -> std::result::Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.adapter.clone())
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(self.proxy.clone()))
    }

    fn run_event_loop(&self) -> std::result::Result<(), PlatformError> {
        let mut state = self.state.borrow_mut();
        let ran = state.run();
        // The console comes back when the process closes the device.
        state.output.disable();
        ran.map_err(|e| PlatformError::from(e.to_string()))
    }
}

pub fn install(shared: Rc<Shared>, output: drm::Output, signals: OwnedFd) -> Result<()> {
    // SAFETY: plain syscall, the fd is checked then owned.
    let wake = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
    if wake < 0 {
        return Err(error("eventfd failed"));
    }
    // SAFETY: a fresh fd that nothing else owns.
    let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(wake) });
    let proxy = Proxy { tasks: Arc::default(), quit: Arc::default(), wake };
    let renderer = FemtoVGRenderer::new(Gl(shared.egl.clone())).context("FemtoVG renderer")?;
    let (width, height) = shared.ui_size;
    let adapter = Rc::new_cyclic(|weak: &std::rc::Weak<Adapter>| Adapter {
        window: slint::Window::new(weak.clone()),
        renderer,
        size: PhysicalSize::new(width, height),
        redraw: Cell::new(true),
    });
    let state = Loop {
        adapter: adapter.clone(),
        shared: shared.clone(),
        output,
        backdrop: Backdrop::new(),
        signals,
        proxy: proxy.clone(),
        flip_pending: false,
        next: None,
    };
    slint::platform::set_platform(Box::new(Single { adapter: adapter.clone(), proxy, state: RefCell::new(state) }))
        .context("Slint platform")?;
    adapter
        .window
        .set_rendering_notifier(move |state, _| {
            if matches!(state, RenderingState::BeforeRendering) {
                shared.draw_video();
            }
        })
        .map_err(|e| error(format!("rendering notifier: {e:?}")))?;
    adapter.window.dispatch_event(WindowEvent::Resized { size: adapter.size.to_logical(1.0) });
    Ok(())
}

pub fn block_signals() -> Result<OwnedFd> {
    // SAFETY: the set is initialised before use and the returned fd is checked then owned.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::sigaddset(&mut set, signal);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        let fd = libc::signalfd(-1, &set, libc::SFD_CLOEXEC);
        if fd < 0 {
            return Err(error("signalfd failed"));
        }
        Ok(OwnedFd::from_raw_fd(fd))
    }
}
