//! The one libmpv wrapper: the client API, and the render API under the UI of both outputs.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::rc::Rc;
use std::time::Instant;

#[repr(C)]
struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct InitParams {
    get_proc_address: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    context: *mut c_void,
}

#[repr(C)]
struct Fbo {
    fbo: c_int,
    width: c_int,
    height: c_int,
    format: c_int,
}

#[repr(C)]
struct DrmParams {
    fd: c_int,
    crtc_id: c_int,
    connector_id: c_int,
    request: *mut *mut c_void,
    render_fd: c_int,
}

#[repr(C)]
struct SurfaceSize {
    width: c_int,
    height: c_int,
}

#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    userdata: u64,
    data: *const c_void,
}

#[repr(C)]
struct LogMessage {
    prefix: *const c_char,
    level: *const c_char,
    text: *const c_char,
}

#[repr(C)]
struct Property {
    name: *const c_char,
    format: c_int,
    data: *const *const c_char,
}

#[repr(C)]
struct StartFile {
    entry: i64,
}

#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
    entry: i64,
}

#[repr(C)]
union NodeValue {
    int64: i64,
    list: *const NodeList,
}

#[repr(C)]
struct Node {
    value: NodeValue,
    format: c_int,
}

#[repr(C)]
struct NodeList {
    num: c_int,
    values: *const Node,
    keys: *const *const c_char,
}

#[repr(C)]
struct Hook {
    name: *const c_char,
    id: u64,
}

type Callback = Option<unsafe extern "C" fn(*mut c_void)>;

#[link(name = "mpv")]
unsafe extern "C" {
    fn mpv_create() -> *mut c_void;
    fn mpv_set_option_string(mpv: *mut c_void, name: *const c_char, value: *const c_char) -> c_int;
    fn mpv_initialize(mpv: *mut c_void) -> c_int;
    fn mpv_terminate_destroy(mpv: *mut c_void);
    fn mpv_command_async(mpv: *mut c_void, reply: u64, args: *const *const c_char) -> c_int;
    fn mpv_observe_property(mpv: *mut c_void, group: u64, name: *const c_char, format: c_int) -> c_int;
    fn mpv_unobserve_property(mpv: *mut c_void, group: u64) -> c_int;
    fn mpv_get_property_string(mpv: *mut c_void, name: *const c_char) -> *mut c_char;
    fn mpv_free(data: *mut c_void);
    fn mpv_request_log_messages(mpv: *mut c_void, level: *const c_char) -> c_int;
    fn mpv_wait_event(mpv: *mut c_void, timeout: f64) -> *const Event;
    fn mpv_set_wakeup_callback(mpv: *mut c_void, callback: Callback, data: *mut c_void);
    fn mpv_hook_add(mpv: *mut c_void, reply: u64, name: *const c_char, priority: c_int) -> c_int;
    fn mpv_hook_continue(mpv: *mut c_void, id: u64) -> c_int;
    fn mpv_error_string(error: c_int) -> *const c_char;
    fn mpv_render_context_create(context: *mut *mut c_void, mpv: *mut c_void, params: *mut RenderParam) -> c_int;
    fn mpv_render_context_set_update_callback(context: *mut c_void, callback: Callback, data: *mut c_void);
    fn mpv_render_context_update(context: *mut c_void) -> u64;
    fn mpv_render_context_render(context: *mut c_void, params: *mut RenderParam) -> c_int;
    fn mpv_render_context_report_swap(context: *mut c_void);
    fn mpv_render_context_free(context: *mut c_void);
}

unsafe extern "C" {
    fn setlocale(category: c_int, locale: *const c_char) -> *mut c_char;
}
const LC_NUMERIC: c_int = 1;
const FORMAT_STRING: c_int = 1;
const FORMAT_INT64: c_int = 4;
const FORMAT_NODE_MAP: c_int = 8;
const OPTION_NOT_FOUND: c_int = -5;
const UPDATE_FRAME: u64 = 1;

/// What `next` hands back.
pub enum Happened {
    /// The playlist entry of the `load` that returned `request`; -1 when it failed.
    Loaded {
        request: u64,
        entry: i64,
    },
    Started(i64),
    Restarted,
    /// `eof` or a failure; a stop or a replacement says nothing.
    Finished {
        entry: i64,
        failed: bool,
        left: Left,
    },
}

/// How far a file had got when it closed, in bytes and seconds.
#[derive(Clone, Copy, Default)]
pub struct Left {
    pub stream_pos: Option<u64>,
    pub file_size: Option<u64>,
    pub data_to: Option<f64>,
}

fn check(code: c_int, what: &str) -> Result<(), String> {
    if code >= 0 {
        return Ok(());
    }
    // SAFETY: mpv returns a static string for any code.
    let reason = unsafe { CStr::from_ptr(mpv_error_string(code)) }.to_string_lossy();
    Err(format!("mpv {what}: {reason}"))
}

/// The log goes into the problem report: no token, session number nor server address.
pub fn redact(text: &str) -> String {
    const QUOTES: [char; 3] = ['"', '\'', '\\'];
    // A key, and what ends its value besides a space or a quote.
    const HIDDEN: [(&str, &str); 7] =
        [("token=", "&"), ("sid=", "&"), ("://", "/?"), ("hostname ", ""), ("for name ", ";"), ("DnsName(", ")"), ("IpAddress(", ")")];
    let mut out = String::new();
    let mut rest = text;
    while let Some((at, key, ends)) = HIDDEN.iter().filter_map(|&(k, e)| Some((rest.find(k)?, k, e))).min_by_key(|h| h.0) {
        let value = rest[at + key.len()..].trim_start_matches(QUOTES);
        out.push_str(&rest[..rest.len() - value.len()]);
        out.push('…');
        let end = value.find(|c: char| ends.contains(c) || QUOTES.contains(&c) || c.is_whitespace()).unwrap_or(value.len());
        // "resolve hostname nas: …" keeps its colon; an IPv6 address has its own.
        if value[..end].ends_with(':') {
            out.push(':');
        }
        rest = &value[end..];
    }
    out + rest
}

fn c_strings(args: &[&str]) -> Option<Vec<CString>> {
    args.iter().map(|a| CString::new(*a).ok()).collect()
}

fn pointers(owned: &[CString]) -> Vec<*const c_char> {
    owned.iter().map(|a| a.as_ptr()).chain([std::ptr::null()]).collect()
}

pub struct Mpv {
    raw: *mut c_void,
    /// The last value of every observed property that has one.
    values: RefCell<HashMap<String, String>>,
    happened: RefCell<VecDeque<Happened>>,
    left: Cell<Left>,
    requests: Cell<u64>,
}

impl Mpv {
    /// An option this build of mpv does not have is left out.
    pub fn new(options: &[(&str, &str)]) -> Result<Self, String> {
        // SAFETY: mpv refuses any other decimal separator; then an allocation, checked for null.
        let raw = unsafe {
            setlocale(LC_NUMERIC, c"C".as_ptr());
            mpv_create()
        };
        if raw.is_null() {
            return Err("mpv_create failed".into());
        }
        let mpv = Self { raw, values: RefCell::default(), happened: RefCell::default(), left: Cell::default(), requests: Cell::default() };
        for (name, value) in options {
            let (n, v) = (CString::new(*name).unwrap_or_default(), CString::new(*value).unwrap_or_default());
            // SAFETY: live handle and C strings.
            let code = unsafe { mpv_set_option_string(raw, n.as_ptr(), v.as_ptr()) };
            if code != OPTION_NOT_FOUND {
                check(code, &format!("option {name}={value}"))?;
            }
        }
        // SAFETY: live handle and C strings.
        unsafe {
            check(mpv_initialize(raw), "initialise")?;
            mpv_request_log_messages(raw, c"warn".as_ptr());
            // Holds each file open until `drain` has read what only an open one knows.
            check(mpv_hook_add(raw, 0, c"on_unload".as_ptr(), 0), "hook")?;
        }
        Ok(mpv)
    }

    /// `notify` runs on mpv's threads, whenever there is something to `drain`. Leaked: set it once.
    pub fn on_wakeup(&self, notify: fn()) {
        unsafe extern "C" fn wakeup(data: *mut c_void) {
            // SAFETY: the function leaked by `on_wakeup`.
            unsafe { (*data.cast::<fn()>())() }
        }
        // SAFETY: live handle, and the data lives for ever.
        unsafe { mpv_set_wakeup_callback(self.raw, Some(wakeup), Box::into_raw(Box::new(notify)).cast()) }
    }

    /// Queued, so in the order given. No call that waits: it runs ahead of the queue, and the player
    /// may itself be waiting for this thread to draw.
    pub fn command(&self, args: &[&str]) {
        self.queue(0, args);
    }

    /// A `loadfile`, whose playlist entry comes as [`Happened::Loaded`] with the number returned.
    pub fn load(&self, args: &[&str]) -> u64 {
        self.requests.set(self.requests.get() + 1);
        self.queue(self.requests.get(), args);
        self.requests.get()
    }

    fn queue(&self, request: u64, args: &[&str]) {
        let queued = c_strings(args).is_some_and(|owned| {
            // SAFETY: a NULL-terminated array of C strings, which mpv copies.
            let code = unsafe { mpv_command_async(self.raw, request, pointers(&owned).as_mut_ptr()) };
            // Never says what the arguments were: a URL holds a token.
            check(code, args.first().unwrap_or(&"")).map_err(|e| eprintln!("{e}")).is_ok()
        });
        // No reply will come for a load: it is answered here.
        if !queued && request != 0 {
            self.happened.borrow_mut().push_back(Happened::Loaded { request, entry: -1 });
        }
    }

    /// Keeps `get` up to date for a property; `group` is what `unobserve` takes.
    pub fn observe(&self, group: u64, name: &str) {
        let Ok(name) = CString::new(name) else { return };
        // SAFETY: live handle and C string.
        unsafe { mpv_observe_property(self.raw, group, name.as_ptr(), FORMAT_STRING) };
    }

    pub fn unobserve(&self, group: u64) {
        // SAFETY: live handle.
        unsafe { mpv_unobserve_property(self.raw, group) };
    }

    /// An observed property as of the last `drain`.
    pub fn get(&self, name: &str) -> Option<String> {
        self.values.borrow().get(name).cloned()
    }

    pub fn number<T: std::str::FromStr>(&self, name: &str) -> Option<T> {
        self.values.borrow().get(name)?.parse().ok()
    }

    /// What a command about to be run will make of a property, until mpv says.
    pub fn expect(&self, name: &str, value: String) {
        self.values.borrow_mut().insert(name.into(), value);
    }

    /// Asks the player and waits: for one-off questions, never per tick.
    pub fn ask(&self, name: &str) -> Option<String> {
        let name = CString::new(name).ok()?;
        // SAFETY: the returned string is copied then freed with mpv_free.
        unsafe {
            let value = mpv_get_property_string(self.raw, name.as_ptr());
            if value.is_null() {
                return None;
            }
            let copy = CStr::from_ptr(value).to_string_lossy().into_owned();
            mpv_free(value.cast());
            Some(copy)
        }
    }

    /// The time of the last data read, of whichever stream goes furthest.
    pub fn data_to(&self) -> Option<f64> {
        last_data(&self.ask("demuxer-cache-state")?)
    }

    /// Takes in what mpv has to say, without waiting; true when `next` has something.
    pub fn drain(&self) -> bool {
        loop {
            // SAFETY: live handle; the event is valid until the next call, its data follows its id.
            unsafe {
                let event = &*mpv_wait_event(self.raw, 0.0);
                let happened = match event.id {
                    0 => break,
                    2 => {
                        let m = &*event.data.cast::<LogMessage>();
                        let s = |p| CStr::from_ptr(p).to_string_lossy();
                        eprint!("mpv {} [{}] {}", s(m.level), s(m.prefix), redact(&s(m.text)));
                        continue;
                    }
                    5 if event.userdata != 0 => {
                        if let Err(e) = check(event.error, "loadfile") {
                            eprintln!("{e}");
                        }
                        let entry = if event.error < 0 { None } else { entry_of(&*event.data.cast::<Node>()) };
                        Happened::Loaded { request: event.userdata, entry: entry.unwrap_or(-1) }
                    }
                    6 => Happened::Started((*event.data.cast::<StartFile>()).entry),
                    7 => {
                        let end = &*event.data.cast::<EndFile>();
                        // 0: end of file, 4: error.
                        if end.reason != 0 && end.reason != 4 {
                            continue;
                        }
                        Happened::Finished { entry: end.entry, failed: end.reason == 4, left: self.left.take() }
                    }
                    21 => Happened::Restarted,
                    25 => {
                        // The player waits for us here, so these answer at once.
                        let number = |name| self.ask(name).and_then(|v| v.parse().ok());
                        self.left.set(Left { stream_pos: number("stream-pos"), file_size: number("file-size"), data_to: self.data_to() });
                        mpv_hook_continue(self.raw, (*event.data.cast::<Hook>()).id);
                        continue;
                    }
                    22 => {
                        let p = &*event.data.cast::<Property>();
                        let name = CStr::from_ptr(p.name).to_string_lossy().into_owned();
                        if p.format == FORMAT_STRING {
                            self.values.borrow_mut().insert(name, CStr::from_ptr(*p.data).to_string_lossy().into_owned());
                        } else {
                            self.values.borrow_mut().remove(&name);
                        }
                        continue;
                    }
                    _ => continue,
                };
                self.happened.borrow_mut().push_back(happened);
            }
        }
        !self.happened.borrow().is_empty()
    }

    pub fn next(&self) -> Option<Happened> {
        self.drain();
        self.happened.borrow_mut().pop_front()
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        // SAFETY: created by mpv_create, destroyed once.
        unsafe { mpv_terminate_destroy(self.raw) }
    }
}

/// What a player page reads and writes about the picture; the output does the rest.
#[derive(Default)]
pub struct Surface {
    /// A file is loaded: its frames cover the window's background.
    pub active: Cell<bool>,
    /// A subtitle that may move is shown: mpv draws it with the UI, again at each frame.
    pub captions: Cell<bool>,
    /// The UI's picture no longer fits the video: draw it again, in full.
    pub(crate) stale: Cell<bool>,
    /// Film images still to be drawn with the whole picture.
    owed: Cell<u8>,
    /// Start and end of every frame drawn, while the dev script measures.
    pub frames: RefCell<Option<Vec<(Instant, Instant)>>>,
}

impl Surface {
    /// What is drawn over the film changed: mpv says so up to two images before the one that shows it.
    pub fn changed(&self) {
        self.stale.set(true);
        self.owed.set(2);
    }

    /// Whether this film image is drawn with the whole picture.
    pub(crate) fn redraws(&self) -> bool {
        let owed = self.owed.get();
        self.owed.set(owed.saturating_sub(1));
        owed > 0
    }

    pub fn frame_start(&self) {
        if let Some(frames) = &mut *self.frames.borrow_mut() {
            let now = Instant::now();
            frames.push((now, now));
        }
    }

    pub fn frame_end(&self) {
        if let Some(frame) = self.frames.borrow_mut().as_mut().and_then(|f| f.last_mut()) {
            frame.1 = Instant::now();
        }
    }
}

/// Where the box's hardware planes are, for mpv to add the video to our atomic request.
pub(crate) struct Planes {
    pub fd: c_int,
    pub crtc: u32,
    pub connector: u32,
    pub request: *mut *mut c_void,
    pub size: (u32, u32),
    /// Where VA-API decodes.
    pub gpu: Option<c_int>,
}

const FRAMEBUFFER_BINDING: u32 = 0x8CA6;
const TEXTURE0: u32 = 0x84C0;
/// What Slint's renderer leaves on and mpv expects off: cull face, stencil, blend, scissor.
const LEFT_ON: [u32; 4] = [0x0B44, 0x0B90, 0x0BE2, 0x0C11];

pub type GetProc<'a> = &'a dyn Fn(&CStr) -> *const c_void;
type Update = Box<dyn Fn() + Send + Sync>;

/// An mpv render context on the current GL context.
pub struct Render {
    context: *mut c_void,
    get_integer: unsafe extern "C" fn(u32, *mut c_int),
    disable: unsafe extern "C" fn(u32),
    active_texture: unsafe extern "C" fn(u32),
    get_error: unsafe extern "C" fn() -> u32,
    update: *mut Update,
    _mpv: Rc<Mpv>,
}

unsafe extern "C" fn proc_address(get: *mut c_void, name: *const c_char) -> *mut c_void {
    // SAFETY: `get` is the loader `Render::create` was given, `name` a C string from mpv.
    unsafe { (*get.cast::<GetProc>())(CStr::from_ptr(name)).cast_mut() }
}

unsafe extern "C" fn updated(data: *mut c_void) {
    // SAFETY: the box lives until the callback is removed.
    unsafe { (*data.cast::<Update>())() }
}

impl Render {
    /// `on_update` runs on mpv's threads when a frame may be waiting.
    pub fn new(mpv: Rc<Mpv>, get: GetProc, on_update: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        Self::create(mpv, get, None, Box::new(on_update))
    }

    pub(crate) fn create(mpv: Rc<Mpv>, mut get: GetProc, planes: Option<Planes>, on_update: Update) -> Result<Self, String> {
        let [get_integer, disable, active_texture, get_error] =
            [c"glGetIntegerv", c"glDisable", c"glActiveTexture", c"glGetError"].map(get);
        if [get_integer, disable, active_texture, get_error].iter().any(|f| f.is_null()) {
            return Err("no OpenGL functions".into());
        }
        let mut init = InitParams { get_proc_address: proc_address, context: (&raw mut get).cast() };
        let mut drm = planes.as_ref().map(|p| DrmParams {
            fd: p.fd,
            crtc_id: p.crtc as c_int,
            connector_id: p.connector as c_int,
            request: p.request,
            render_fd: p.gpu.unwrap_or(-1),
        });
        let mut size = planes.as_ref().map(|p| SurfaceSize { width: p.size.0 as c_int, height: p.size.1 as c_int });
        let mut params = vec![
            RenderParam { kind: 1, data: c"opengl".as_ptr().cast_mut().cast() },
            RenderParam { kind: 2, data: (&raw mut init).cast() },
        ];
        if let (Some(size), Some(drm)) = (&mut size, &mut drm) {
            params.push(RenderParam { kind: 15, data: std::ptr::from_mut(size).cast() });
            params.push(RenderParam { kind: 16, data: std::ptr::from_mut(drm).cast() });
        }
        params.push(RenderParam { kind: 0, data: std::ptr::null_mut() });
        let mut context = std::ptr::null_mut();
        // SAFETY: the parameters outlive the call, which copies the DRM structures; the GL context is current.
        check(unsafe { mpv_render_context_create(&mut context, mpv.raw, params.as_mut_ptr()) }, "render context")?;
        let update = Box::into_raw(Box::new(on_update));
        // SAFETY: the box is freed only after the callback is removed; the GL symbols have these signatures.
        unsafe {
            mpv_render_context_set_update_callback(context, Some(updated), update.cast());
            Ok(Self {
                context,
                get_integer: std::mem::transmute::<*const c_void, unsafe extern "C" fn(u32, *mut c_int)>(get_integer),
                disable: std::mem::transmute::<*const c_void, unsafe extern "C" fn(u32)>(disable),
                active_texture: std::mem::transmute::<*const c_void, unsafe extern "C" fn(u32)>(active_texture),
                get_error: std::mem::transmute::<*const c_void, unsafe extern "C" fn() -> u32>(get_error),
                update,
                _mpv: mpv,
            })
        }
    }

    /// Draws the current video frame into the bound framebuffer.
    pub fn draw(&self, (width, height): (u32, u32)) {
        let mut bound = 0;
        // SAFETY: the GL context is current where this is called.
        unsafe {
            (self.get_integer)(FRAMEBUFFER_BINDING, &mut bound);
            LEFT_ON.iter().for_each(|&capability| (self.disable)(capability));
            (self.active_texture)(TEXTURE0);
            // mpv would take an error Slint left behind for its own and give up on the file.
            for _ in 0..8 {
                if (self.get_error)() == 0 {
                    break;
                }
            }
        }
        let mut fbo = Fbo { fbo: bound, width: width as c_int, height: height as c_int, format: 0 };
        // Screenshots render into a texture laid out like the window, so both want the flip.
        let (mut flip, mut block): (c_int, c_int) = (1, 0);
        let mut params = [
            RenderParam { kind: 3, data: (&raw mut fbo).cast() },
            RenderParam { kind: 4, data: (&raw mut flip).cast() },
            // Waiting for the frame's time would stall the UI.
            RenderParam { kind: 12, data: (&raw mut block).cast() },
            RenderParam { kind: 0, data: std::ptr::null_mut() },
        ];
        // SAFETY: live context and current GL context.
        if let Err(e) = check(unsafe { mpv_render_context_render(self.context, params.as_mut_ptr()) }, "render") {
            eprintln!("{e}");
        }
    }

    pub fn report_swap(&self) {
        // SAFETY: live context.
        unsafe { mpv_render_context_report_swap(self.context) }
    }

    /// Whether a new video frame waits to be drawn.
    pub fn has_frame(&self) -> bool {
        // SAFETY: live context.
        unsafe { mpv_render_context_update(self.context) & UPDATE_FRAME != 0 }
    }
}

impl Drop for Render {
    fn drop(&mut self) {
        // SAFETY: created once, freed once, with the GL context current; then nothing calls the box.
        unsafe {
            mpv_render_context_set_update_callback(self.context, None, std::ptr::null_mut());
            mpv_render_context_free(self.context);
            drop(Box::from_raw(self.update));
        }
    }
}

/// `playlist_entry_id` of what `loadfile` answers.
///
/// # Safety
/// `result` is a node as mpv built it, still valid.
unsafe fn entry_of(result: &Node) -> Option<i64> {
    if result.format != FORMAT_NODE_MAP {
        return None;
    }
    // SAFETY: a map holds `num` keys and as many values.
    unsafe {
        let list = &*result.value.list;
        let at = (0..list.num.max(0) as usize).find(|&i| CStr::from_ptr(*list.keys.add(i)) == c"playlist_entry_id");
        let value = &*list.values.add(at?);
        if value.format == FORMAT_INT64 { Some(value.value.int64) } else { None }
    }
}

/// The largest `cache-end` of the state: `demuxer-cache-time` is that of the stream with the least.
fn last_data(state: &str) -> Option<f64> {
    let ends = state.split("\"cache-end\":").skip(1);
    ends.filter_map(|end| end.split([',', '}']).next()?.parse().ok()).reduce(f64::max)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_load_refused_on_the_spot_is_answered_too() {
        let mpv = super::Mpv::new(&[("config", "no"), ("vo", "null"), ("ao", "null")]).unwrap();
        let request = mpv.load(&["loadfile"]);
        let answered =
            std::iter::from_fn(|| mpv.next()).any(|h| matches!(h, super::Happened::Loaded { request: r, entry: -1 } if r == request));
        assert!(answered);
    }

    #[test]
    fn a_file_loaded_behind_a_stop_still_plays() {
        let film = std::env::temp_dir().join(format!("fliks-order-{}.wav", std::process::id()));
        let mut wav = b"RIFF\xa4\x38\x01\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data\x80\x38\x01\0".to_vec();
        wav.resize(wav.len() + 80_000, 128);
        std::fs::write(&film, wav).unwrap();
        let mpv = super::Mpv::new(&[("config", "no"), ("vo", "null"), ("ao", "null")]).unwrap();
        // The core is busy with what is queued: a call that waits for it would run ahead of the stop.
        let list = film.with_extension("m3u");
        std::fs::write(&list, "a.wav\n".repeat(20_000)).unwrap();
        mpv.command(&["loadlist", &list.to_string_lossy(), "append"]);
        (0..200).for_each(|_| mpv.command(&["playlist-shuffle"]));
        mpv.command(&["stop"]);
        let request = mpv.load(&["loadfile", &film.to_string_lossy()]);
        let (mut asked, mut started) = (None, None);
        for _ in 0..40 {
            while let Some(happened) = mpv.next() {
                match happened {
                    super::Happened::Loaded { request: r, entry } if r == request => asked = Some(entry),
                    super::Happened::Started(entry) => started = Some(entry),
                    _ => {}
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(mpv.ask("path").is_some(), "the late stop closed the new file");
        assert!(asked.is_some() && asked == started, "{asked:?} {started:?}");
        std::fs::remove_file(&list).unwrap();
        std::fs::remove_file(&film).unwrap();
    }

    #[test]
    fn a_change_over_the_film_is_drawn_with_the_next_two_images() {
        let surface = super::Surface::default();
        assert!(!surface.redraws());
        surface.changed();
        assert!(surface.stale.take());
        assert_eq!([surface.redraws(), surface.redraws(), surface.redraws()], [true, true, false]);
    }

    #[test]
    fn the_last_data_is_the_furthest_of_the_streams() {
        let state =
            r#"{"cache-end":180.000000,"ts-per-stream":[{"type":"video","cache-end":299.900000},{"type":"audio","cache-end":180.000000}]}"#;
        assert_eq!(super::last_data(state), Some(299.9));
        assert_eq!(super::last_data(r#"{"eof":true,"ts-per-stream":[]}"#), None);
    }

    #[test]
    fn a_token_or_the_server_never_reaches_the_log() {
        let line = super::redact("Failed to open http://192.168.1.5:3000/b?token=abc.def&sid=1 and 'x?token=zz'.");
        assert_eq!(line, "Failed to open http://…/b?token=…&sid=… and 'x?token=…'.");
        let line = super::redact("Failed to resolve hostname nas.local: unknown, tcp://[fe80::1]:80?a");
        assert_eq!(line, "Failed to resolve hostname …: unknown, tcp://…?a");
        assert_eq!(super::redact("does not match hostname nas.local"), "does not match hostname …");
        let line = super::redact(r#"Offline("certificate not valid for name \"nas\"; only valid for DnsName(\"a.lan\")")"#);
        assert_eq!(line, r#"Offline("certificate not valid for name \"…\"; only valid for DnsName(\"…\")")"#);
    }
}
