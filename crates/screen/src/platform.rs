//! The Slint platform: one full-screen window drawn by FemtoVG into our EGL surface, and the event loop.

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_void};
use std::num::NonZeroU32;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use slint::platform::femtovg_renderer::{FemtoVGRenderer, OpenGLInterface};
use slint::platform::{EventLoopProxy, Platform, Renderer, WindowAdapter, WindowEvent};
use slint::{EventLoopError, PhysicalSize, PlatformError, RenderingState};

use crate::backdrop::Backdrop;
use crate::egl::Egl;
use crate::{Context, Display, Result, Shared, drm, error, hotplug};

type BoxError = Box<dyn std::error::Error + Send + Sync>;
type Task = Box<dyn FnOnce() + Send>;

/// A screen that drops and comes back within this is left alone.
const SETTLE: Duration = Duration::from_millis(500);
/// How often the loop turns at most while there is no screen to draw on.
const UNPLUGGED: Duration = Duration::from_millis(100);
/// A page flip that has not come by then is not coming.
const FLIP: Duration = Duration::from_secs(2);
/// As many in a row, and only a restart is left to try.
const LOSSES: u8 = 3;
/// How long after a frame the display refused the next one is tried.
const RETRY: Duration = Duration::from_secs(1);
/// How long, and how many times, a screen is given to say what it takes.
const DESCRIBE: Duration = Duration::from_secs(2);
const DESCRIPTIONS: u8 = 3;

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
    size: Cell<PhysicalSize>,
    redraw: Cell<bool>,
}

impl WindowAdapter for Adapter {
    fn window(&self) -> &slint::Window {
        &self.window
    }

    fn size(&self) -> PhysicalSize {
        self.size.get()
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
    hotplug: OwnedFd,
    /// When to look at the connectors again.
    probe_at: Option<Instant>,
    /// A plug event the app has not heard of.
    changed: bool,
    /// Looks spent on a screen that has not described itself.
    looks: u8,
    /// Switched off as the app asked.
    dark: bool,
    /// The display refused the last frame: nothing more until then.
    retry_at: Option<Instant>,
    /// Without the backdrop's planes, until the mode changes: the display could not take them.
    bare: bool,
    /// A video was on screen at the last frame.
    filming: bool,
    /// The backdrop is on its way somewhere.
    moving: bool,
    /// The last drawn frame had the video on a plane of its own.
    overlaid: bool,
    /// Since when the ended film's picture is held, and the frames sent meanwhile.
    held: Option<(Instant, u32)>,
    proxy: Proxy,
    flip_pending: bool,
    flip_due: Instant,
    /// Page flips that never came, in a row.
    losses: u8,
    /// A frame holding the film was refused: the film's plane is tried before it is sent.
    suspect: bool,
    /// A mode set is on its way to the screen.
    landing: bool,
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
            if self.probe_at.is_some_and(|at| Instant::now() >= at) {
                self.probe_at = None;
                match self.probe() {
                    // The same screen again: its sound may still need opening anew.
                    // With a mode to set, the app is told once it is on screen.
                    Ok(_) if !self.output.setting_mode() => self.announce(),
                    Ok(_) => {}
                    Err(e) => {
                        eprintln!("screen: {e}");
                        // The TV may be there: looked at again.
                        self.probe_at = Some(Instant::now() + DESCRIBE);
                    }
                }
                self.look_again();
            }
            let off = self.shared.off.get();
            if off != self.dark && !self.flip_pending {
                self.dark = off;
                if off {
                    self.next = None;
                    self.output.blank();
                    self.hold(None);
                } else {
                    self.output.wake();
                    self.redraw();
                }
            }
            if !self.output.has_surface() {
                return Err(error("no buffers to draw the UI in"));
            }
            if self.retry_at.is_some_and(|at| Instant::now() >= at) {
                self.retry_at = None;
                self.redraw();
            }
            self.reconsider()?;
            if self.shared.video.borrow().as_ref().is_some_and(|v| v.surface.stale.take()) {
                self.shared.dirty.set(true);
            }
            let video = self.shared.video.borrow().as_ref().and_then(|v| v.render.as_ref()).is_some_and(|render| render.has_frame());
            // Left set while a frame waits, so that no redraw asked for in between is lost.
            let shown = self.output.plugged() && !off && !self.dark;
            if self.next.is_none() && shown && self.retry_at.is_none() {
                let ui = self.shared.ui_visible.get() && (self.adapter.redraw.replace(false) | self.adapter.window.has_active_animations());
                let moves = video || self.moving;
                if ui || self.shared.dirty.get() || moves {
                    let owed = video && self.shared.video.borrow().as_ref().is_some_and(|v| v.surface.redraws());
                    let frame = if ui || owed || self.shared.dirty.get() || !self.planes_alone(video) {
                        self.shared.dirty.set(false);
                        self.render()?
                    } else {
                        self.move_planes(video)?
                    };
                    if self.flip_pending {
                        self.next = Some(frame);
                    } else {
                        self.commit(frame)?;
                    }
                }
            }
            let mut timeout = slint::platform::duration_until_next_timer_update();
            // An animation asks for no wait at all, but nothing can be drawn before the flip, or without a screen.
            let floor =
                if !shown || self.retry_at.is_some() { Some(UNPLUGGED) } else { self.next.is_some().then_some(Duration::from_millis(4)) };
            timeout = timeout.map(|t| floor.map_or(t, |floor| t.max(floor)));
            let flip = self.flip_pending.then_some(self.flip_due);
            let due = [self.probe_at, self.retry_at, self.shared.asked.get().deadline(), flip];
            if let Some(at) = due.into_iter().flatten().min() {
                let left = at.saturating_duration_since(Instant::now());
                timeout = Some(timeout.map_or(left, |t| t.min(left)));
            }
            if self.wait(timeout)? {
                return Ok(());
            }
        }
    }

    /// Sleeps until something happens; true when a signal asks to stop.
    fn wait(&mut self, timeout: Option<Duration>) -> Result<bool> {
        let ready = |fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let mut fds =
            [ready(self.signals.as_raw_fd()), ready(self.output.fd()), ready(self.proxy.wake.as_raw_fd()), ready(self.hotplug.as_raw_fd())];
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
        if fds[3].revents != 0 && hotplug::drain(&self.hotplug) {
            self.probe_at = Some(Instant::now() + SETTLE);
            (self.changed, self.looks) = (true, 0);
        }
        if fds[1].revents != 0 && self.output.flipped()? {
            (self.flip_pending, self.losses) = (false, 0);
            // The new mode is on screen: what was timed on the old one is opened again.
            if std::mem::take(&mut self.landing) {
                self.changed = true;
                self.announce();
            }
            if let Some(render) = self.shared.video.borrow().as_ref().and_then(|v| v.render.as_ref()) {
                render.report_swap();
            }
            if let Some(frame) = self.next.take().filter(|_| !self.shared.off.get()) {
                self.commit(frame)?;
            }
        }
        // Judged after the events were read: a loop held up is not a lost frame.
        if self.flip_pending && Instant::now() >= self.flip_due {
            self.losses += 1;
            if self.losses >= LOSSES {
                return Err(error("the display takes no frame any more"));
            }
            eprintln!("screen: no page flip, setting the mode again");
            (self.flip_pending, self.next) = (false, None);
            self.output.landed();
            self.output.wake();
            self.redraw();
        }
        Ok(false)
    }

    fn render(&mut self) -> Result<drm::Frame> {
        let request = drm::Request::new()?;
        if self.output.setting_mode() {
            self.output.leftovers_off(&request)?;
        }
        let surface = self.shared.video.borrow().as_ref().map(|v| v.surface.clone());
        surface.iter().for_each(|s| s.frame_start());
        let filming = surface.as_ref().is_some_and(|s| s.active.get());
        // The load that was too much may have been the film's.
        if std::mem::replace(&mut self.filming, filming) && !filming {
            if self.overlaid {
                self.hold(Some((Instant::now(), 0)));
            } else if self.held.is_none() {
                // Nothing to hold for a film the GPU drew: fading in from nothing would be a black step.
                self.backdrop.cover_now();
            }
            (self.bare, self.suspect) = (false, false);
            if self.output.forgive() {
                self.probe_at = Some(Instant::now());
            }
        }
        self.place_backdrop(&request)?;
        if let Some((since, frames)) = self.held.filter(|_| self.bare || self.backdrop.covers()) {
            eprintln!("screen: film covered after {} ms, {frames} frames held", since.elapsed().as_millis());
            self.hold(None);
            // The next film may already be waiting for the backdrop to leave.
            self.shared.dirty.set(true);
        }
        self.shared.egl.set_signal(self.output.signal().map(|s| s.transfer));
        // mpv adds its video plane to this request while the frame is drawn.
        self.shared.request.set(request.as_ptr().cast());
        let planned = request.len();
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
        self.overlaid = filming && request.len() > planned;
        surface.iter().for_each(|s| s.frame_end());
        let (mut film, mut cut) = (request.len() > planned, false);
        if film && self.suspect {
            if self.output.setting_mode() {
                // The mode is not to be blamed for the film's plane: it goes first, without it.
                request.truncate(planned);
                film = false;
                self.shared.dirty.set(true);
            } else if request.cut_refused(planned, |r| self.output.fits(r)) {
                (film, cut) = (false, true);
                eprintln!("screen: the film's plane is refused, the GPU draws it");
                self.shared.draw_on_gpu();
            }
        }
        // Stopped, or refused, the plane would keep showing its last picture.
        let off = !surface.is_some_and(|s| s.active.get()) && self.held.is_none();
        let mut frame = self.output.frame(request, cut || off)?;
        frame.film = film;
        Ok(frame)
    }

    fn hold(&mut self, since: Option<(Instant, u32)>) {
        self.held = since;
        self.shared.held.set(since.is_some());
    }

    /// Puts the backdrop on its planes; true when that shows or hides it, which the UI draws by.
    fn place_backdrop(&mut self, request: &drm::Request) -> Result<bool> {
        self.moving = false;
        if self.bare {
            self.output.place(request, 0, None, 0.0, 0.0)?;
            self.output.place(request, 1, None, 0.0, 0.0)?;
        } else {
            self.moving = self.backdrop.frame(&self.output, request, &self.shared.backdrop, self.held.is_some())?;
        }
        let visible = !self.bare && self.backdrop.visible();
        Ok(self.shared.backdrop_visible.replace(visible) != visible)
    }

    fn planes_alone(&self, video: bool) -> bool {
        let surface = self.shared.video.borrow().as_ref().map(|v| v.surface.clone());
        let same_film = surface.as_ref().is_some_and(|s| s.active.get()) == self.filming;
        let captions = surface.is_some_and(|s| s.captions.get());
        // A refused plane is sorted out on a whole frame.
        !self.suspect && ui_holds(self.output.showing(), self.output.setting_mode(), same_film, video, self.overlaid, captions)
    }

    /// A frame that leaves the UI's picture as it is: the video's next image, the backdrop's next step.
    fn move_planes(&mut self, video: bool) -> Result<drm::Frame> {
        let request = drm::Request::new()?;
        let surface = self.shared.video.borrow().as_ref().map(|v| v.surface.clone());
        surface.iter().for_each(|s| s.frame_start());
        if self.place_backdrop(&request)? {
            self.redraw();
        }
        // A hidden backdrop still fades: its steps would leave the request empty.
        self.output.keep_ui(&request)?;
        self.shared.request.set(request.as_ptr().cast());
        let planned = request.len();
        self.shared.draw_video();
        self.shared.request.set(std::ptr::null_mut());
        surface.iter().for_each(|s| s.frame_end());
        // Only a whole frame takes the held film off its plane.
        if self.held.is_some() && self.backdrop.covers() {
            self.redraw();
        }
        // mpv added no plane: the video is now drawn into the UI's picture, as in software decoding.
        if video && request.len() == planned {
            return self.render();
        }
        let film = request.len() > planned;
        let mut frame = drm::Frame::planes(request);
        frame.film = film;
        Ok(frame)
    }

    fn commit(&mut self, frame: drm::Frame) -> Result<()> {
        let film = frame.film;
        match self.output.commit(frame) {
            Ok(mode_set) => {
                if let Some((_, frames)) = &mut self.held {
                    *frames += 1;
                }
                (self.flip_pending, self.flip_due) = (true, Instant::now() + FLIP);
                self.shared.accepted.set(true);
                self.suspect &= !film;
                if mode_set {
                    self.shared.geometry.set(self.output.geometry());
                    self.landing = true;
                    self.announce();
                }
                Ok(())
            }
            // The last picture stays: a refused frame must never end the app.
            Err(e) => {
                eprintln!("screen: {e}");
                // A held film goes before anything else: the backdrop takes its place.
                if self.held.is_some() {
                    self.hold(None);
                    self.backdrop.cover_now();
                    self.redraw();
                    self.proxy.wake();
                    return Ok(());
                }
                // At once without the backdrop's planes, the usual load too many.
                let first = !std::mem::replace(&mut self.bare, true);
                // And a film's frame without the film's plane, before the mode is blamed.
                if first | (film && !std::mem::replace(&mut self.suspect, true)) {
                    self.redraw();
                    self.proxy.wake();
                    return Ok(());
                }
                match self.probe() {
                    // The screen just left.
                    Ok(true) => {}
                    // HDR is given up before a mode is.
                    Ok(false) if self.output.setting_mode() && self.output.drop_signal() => {
                        self.end_trial();
                        self.redraw();
                    }
                    Ok(false) if self.output.refuse() => {
                        self.end_trial();
                        self.changed_mode()?;
                    }
                    Ok(false) => self.retry_at = Some(Instant::now() + RETRY),
                    Err(e) => {
                        eprintln!("screen: {e}");
                        self.retry_at = Some(Instant::now() + RETRY);
                    }
                }
                Ok(())
            }
        }
    }

    /// What the display refused is never kept.
    fn end_trial(&self) {
        let mut asked = self.shared.asked.get();
        if asked.revert() {
            self.shared.asked.set(asked);
            self.shared.reconsider.set(true);
        }
    }

    fn redraw(&self) {
        self.adapter.redraw.set(true);
        self.shared.dirty.set(true);
    }

    fn look_again(&mut self) {
        if !self.output.described() && self.looks < DESCRIPTIONS {
            self.looks += 1;
            self.probe_at = Some(Instant::now() + DESCRIBE);
        }
    }

    /// Follows a plug or an unplug; true when there was one.
    fn probe(&mut self) -> Result<bool> {
        if !self.output.probe()? {
            return Ok(false);
        }
        self.changed = true;
        self.shared.plugged.set(self.output.plugged());
        self.shared.connector.set(self.output.connector());
        self.shared.hdmi.set(self.output.hdmi());
        self.shared.hdr10.set(self.output.offers_hdr());
        self.shared.described.set(self.output.described());
        if !self.output.plugged() {
            eprintln!("screen: unplugged");
            self.next = None;
            *self.shared.modes.borrow_mut() = self.output.modes();
            self.announce();
            return Ok(true);
        }
        self.changed_mode()?;
        Ok(true)
    }

    /// Takes what is asked of the screen, once it is due.
    fn reconsider(&mut self) -> Result<()> {
        let mut asked = self.shared.asked.get();
        let due = asked.tick(Instant::now());
        self.shared.asked.set(asked);
        if (self.shared.reconsider.replace(false) || due) && self.output.ask(asked.wanted, asked.shown_signal()) {
            self.changed_mode()?;
        }
        Ok(())
    }

    /// Lays everything out for the mode the next commit sets.
    fn changed_mode(&mut self) -> Result<()> {
        // Drawn for the mode that is gone.
        self.next = None;
        self.bare = false;
        self.hold(None);
        *self.shared.modes.borrow_mut() = self.output.modes();
        let mode = self.output.modes().1;
        eprintln!("screen: {}x{} at {:.3} Hz", mode.width, mode.height, mode.refresh);
        self.shared.drop_stale_render(self.output.geometry());
        if let Some(size) = self.output.new_ui_size() {
            self.shared.egl.resize(&mut self.output, |output| output.resize(size))?;
            self.shared.ui_size.set(size);
            self.adapter.size.set(PhysicalSize::new(size.0, size.1));
            let window = &self.adapter.window;
            window.dispatch_event(WindowEvent::Resized { size: self.adapter.size.get().to_logical(window.scale_factor()) });
        }
        self.redraw();
        Ok(())
    }

    /// Tells the app, once the screen is as it now says.
    fn announce(&mut self) {
        let video_reset = self.output.plugged() && self.shared.rebuild_render();
        if !std::mem::take(&mut self.changed) && !video_reset {
            return;
        }
        let told = self.shared.on_display.borrow().clone();
        if let Some(told) = told {
            let (plugged, hdmi, shown) = (self.output.plugged(), self.output.hdmi(), !self.landing);
            told(Display { plugged, hdmi, video_reset, shown });
        }
    }
}

/// Whether the UI on screen still holds, so that only the planes under it move. A video drawn by
/// the GPU, or with subtitles, is part of the UI's picture.
fn ui_holds(showing: bool, setting_mode: bool, same_film: bool, video: bool, overlaid: bool, captions: bool) -> bool {
    showing && !setting_mode && same_film && (!video || (overlaid && !captions))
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

pub fn install(shared: Rc<Shared>, output: drm::Output, signals: OwnedFd, hotplug: OwnedFd) -> Result<()> {
    // SAFETY: plain syscall, the fd is checked then owned.
    let wake = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
    if wake < 0 {
        return Err(error("eventfd failed"));
    }
    // SAFETY: a fresh fd that nothing else owns.
    let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(wake) });
    let proxy = Proxy { tasks: Arc::default(), quit: Arc::default(), wake };
    let renderer = FemtoVGRenderer::new(Gl(shared.egl.clone())).context("FemtoVG renderer")?;
    let (width, height) = shared.ui_size.get();
    let adapter = Rc::new_cyclic(|weak: &std::rc::Weak<Adapter>| Adapter {
        window: slint::Window::new(weak.clone()),
        renderer,
        size: Cell::new(PhysicalSize::new(width, height)),
        redraw: Cell::new(true),
    });
    let mut state = Loop {
        adapter: adapter.clone(),
        shared: shared.clone(),
        output,
        backdrop: Backdrop::new(),
        signals,
        hotplug,
        probe_at: None,
        changed: false,
        looks: 0,
        dark: false,
        retry_at: None,
        bare: false,
        filming: false,
        moving: false,
        overlaid: false,
        held: None,
        proxy: proxy.clone(),
        flip_pending: false,
        flip_due: Instant::now(),
        losses: 0,
        suspect: false,
        landing: false,
        next: None,
    };
    state.look_again();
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
    adapter.window.dispatch_event(WindowEvent::Resized { size: adapter.size.get().to_logical(1.0) });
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

#[cfg(test)]
mod tests {
    use super::ui_holds;

    #[test]
    fn the_ui_is_drawn_again_unless_only_planes_change() {
        assert!(ui_holds(true, false, true, true, true, false));
        assert!(ui_holds(true, false, true, false, false, true), "a backdrop step");
        assert!(!ui_holds(false, false, true, false, false, false), "nothing on screen yet");
        assert!(!ui_holds(true, true, true, false, false, false), "a new mode");
        assert!(!ui_holds(true, false, false, false, false, false), "a film came or went");
        assert!(!ui_holds(true, false, true, true, false, false), "video drawn by the GPU");
        assert!(!ui_holds(true, false, true, true, true, true), "subtitles");
    }
}
