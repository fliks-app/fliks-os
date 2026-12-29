//! Pictures: fetched, resized and rounded on worker threads, kept in a bounded cache.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::io::Cursor;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use fliks_core::api::Client;
use image::imageops::FilterType;
use image::{DynamicImage, RgbaImage};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode};

use crate::system::Abilities;

/// Between two hand-overs of new pictures: one per frame.
const FRAME: Duration = Duration::from_millis(16);
const QUEUE: usize = 96;
const BG: [u8; 3] = [0x14, 0x19, 0x1f];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fit {
    /// Fills the box, corners rounded by this radius.
    Cover(u32),
    /// `Cover`, darker at the bottom for the logo that goes over it.
    Wide(u32),
    /// Fits inside the box.
    Contain,
    /// The size of the screen: the picture at the top right, melting into the background beside the text.
    Backdrop,
    /// The size of the screen, dark enough to read a list on.
    Faint,
    /// A cover blurred to its colours, dark on the left and at the bottom.
    Glow,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Spec {
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub fit: Fit,
}

impl Spec {
    pub fn new(url: &str, width: u32, height: u32, fit: Fit) -> Self {
        Self { url: url.into(), width, height, fit }
    }

    fn size(&self, small: bool) -> &'static str {
        let thumb = if self.height > self.width { 185 } else { 304 };
        // A small board enlarges a little rather than decode seven times the pixels.
        let thumb = if small { thumb * 5 / 4 } else { thumb };
        // The picture of a backdrop covers part of it, and a faint one is hardly seen.
        let width = match self.fit {
            Fit::Backdrop => self.width * 2 / 3,
            Fit::Faint => self.width * 3 / 4,
            _ => self.width,
        };
        match width {
            w if w <= thumb => "thumb",
            w if w <= 780 => "medium",
            // 1280 wide; a server without it gives the original.
            _ if matches!(self.fit, Fit::Backdrop | Fit::Faint | Fit::Cover(0)) => "large",
            _ => "full",
        }
    }
}

/// RGBA even when opaque: the graphics driver converts anything else on the UI thread.
type Pixels = SharedPixelBuffer<Rgba8Pixel>;

/// Least recently used out, by byte weight.
struct Cache<K, V> {
    entries: HashMap<K, (V, usize, u64)>,
    bytes: usize,
    budget: usize,
    clock: u64,
}

impl<K: Eq + Hash + Clone, V: Clone> Cache<K, V> {
    fn new(budget: usize) -> Self {
        Self { entries: HashMap::new(), bytes: 0, budget, clock: 0 }
    }

    fn get(&mut self, key: &K) -> Option<V> {
        self.clock += 1;
        let entry = self.entries.get_mut(key)?;
        entry.2 = self.clock;
        Some(entry.0.clone())
    }

    fn put(&mut self, key: K, value: V, bytes: usize) {
        self.clock += 1;
        if let Some(old) = self.entries.insert(key, (value, bytes, self.clock)) {
            self.bytes -= old.1;
        }
        self.bytes += bytes;
        while self.bytes > self.budget && self.entries.len() > 1 {
            let Some(oldest) = self.entries.iter().min_by_key(|(_, e)| e.2).map(|(k, _)| k.clone()) else { return };
            if let Some(out) = self.entries.remove(&oldest) {
                self.bytes -= out.1;
            }
        }
    }

    fn remove(&mut self, gone: impl Fn(&K) -> bool) {
        self.entries.retain(|key, _| !gone(key));
        self.bytes = self.entries.values().map(|e| e.1).sum();
    }
}

type Queue = Arc<(Mutex<VecDeque<Spec>>, Condvar)>;

/// Every size a picture is asked in.
const SIZES: [&str; 4] = ["thumb", "medium", "large", "full"];

/// Downloaded files by address and size.
type Files = Arc<Mutex<Cache<(String, &'static str), Arc<Vec<u8>>>>>;

/// What the workers made, and whether a hand-over to the UI thread is already on its way.
type Inbox = Arc<Mutex<(Vec<(Spec, Option<Pixels>)>, bool)>>;

/// Before a failed picture is asked for again, doubled at each failure.
const RETRY: Duration = Duration::from_secs(120);
const RETRY_MAX: Duration = Duration::from_secs(3600);
/// Those that failed together come due together, for one redraw.
const SLACK: Duration = Duration::from_secs(10);

/// The pictures that did not come: when to ask again, and how often it was tried.
#[derive(Default)]
struct Failures(HashMap<Spec, (Instant, u32)>);

impl Failures {
    fn waiting(&self, spec: &Spec, now: Instant) -> bool {
        self.0.get(spec).is_some_and(|&(again, _)| now < again)
    }

    fn add(&mut self, spec: Spec, now: Instant) -> Duration {
        let entry = self.0.entry(spec).or_insert((now, 0));
        entry.1 += 1;
        let wait = RETRY.saturating_mul(1 << (entry.1 - 1).min(8)).min(RETRY_MAX);
        entry.0 = now + wait;
        wait
    }

    /// How long until the next ones are worth a redraw.
    fn next(&self, now: Instant) -> Option<Duration> {
        self.0.values().filter(|(again, _)| *again > now).map(|(again, _)| *again - now + SLACK).min()
    }

    /// Every one may be asked for again now; one that fails again still waits longer.
    fn retry_now(&mut self, now: Instant) {
        self.0.values_mut().for_each(|(again, _)| *again = now);
    }
}

pub struct Downloaded(Files);

impl Downloaded {
    /// Every size downloaded of `url`.
    pub fn of(&self, url: &str) -> Vec<(&'static str, Arc<Vec<u8>>)> {
        let mut files = lock(&self.0);
        SIZES.into_iter().filter_map(|size| Some((size, files.get(&(url.to_string(), size))?))).collect()
    }
}

pub struct Images {
    cache: Cache<Spec, Image>,
    /// Asked for and not there yet, numbered in the order asked.
    pending: HashMap<Spec, u64>,
    failed: Failures,
    files: Files,
    queue: Queue,
    inbox: Inbox,
    budget: usize,
    upload: usize,
    clock: u64,
    next: Timer,
    /// For the failed pictures, all of them.
    again: Timer,
    deliver: fn(),
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Images {
    /// `deliver` runs on the UI thread and calls `Images::deliver`.
    pub fn new(client: Arc<Client>, able: &Abilities, deliver: fn()) -> Self {
        let (queue, inbox) = (Queue::default(), Inbox::default());
        let files = Files::new(Mutex::new(Cache::new(able.file_bytes)));
        let (small, most) = (able.small_pictures, able.decoded_bytes);
        for _ in 0..able.picture_workers {
            let (queue, inbox, client, files) = (queue.clone(), inbox.clone(), client.clone(), files.clone());
            std::thread::spawn(move || {
                loop {
                    let spec = {
                        let mut jobs = lock(&queue.0);
                        loop {
                            // Newest first: it is what is on screen now.
                            match jobs.pop_back() {
                                Some(spec) => break spec,
                                None => jobs = queue.1.wait(jobs).unwrap_or_else(PoisonError::into_inner),
                            }
                        }
                    };
                    let pixels = load(&client, &files, &spec, small, most);
                    let wake = {
                        let mut inbox = lock(&inbox);
                        inbox.0.push((spec, pixels));
                        !std::mem::replace(&mut inbox.1, true)
                    };
                    if wake && slint::invoke_from_event_loop(deliver).is_err() {
                        break;
                    }
                }
            });
        }
        Self {
            cache: Cache::new(able.picture_bytes),
            pending: HashMap::new(),
            failed: Failures::default(),
            files,
            queue,
            inbox,
            budget: able.picture_bytes,
            upload: able.upload_bytes,
            clock: 0,
            next: Timer::default(),
            again: Timer::default(),
            deliver,
        }
    }

    /// The picture if it is ready; otherwise it is asked for.
    pub fn get(&mut self, spec: Spec) -> Option<Image> {
        if let Some(image) = self.cache.get(&spec) {
            return Some(image);
        }
        if self.failed.waiting(&spec, Instant::now()) {
            return None;
        }
        // A redraw asks again for all that is missing: the first ask keeps its turn.
        if self.pending.contains_key(&spec) {
            return None;
        }
        self.clock += 1;
        self.pending.insert(spec.clone(), self.clock);
        let mut jobs = lock(&self.queue.0);
        jobs.push_back(spec);
        if jobs.len() > QUEUE
            && let Some(dropped) = jobs.pop_front()
        {
            self.pending.remove(&dropped);
        }
        self.queue.1.notify_one();
        None
    }

    /// The picture if it is ready, without asking for it.
    pub fn cached(&mut self, spec: &Spec) -> Option<Image> {
        self.cache.get(spec)
    }

    pub fn failed(&self, spec: &Spec) -> bool {
        self.failed.0.contains_key(spec)
    }

    /// Lets every picture go, to be asked for again when a page shows it.
    pub fn clear(&mut self) {
        self.cache = Cache::new(self.budget);
        self.failed = Failures::default();
    }

    /// The files downloaded, for the copy of the home page.
    pub fn downloaded(&self) -> Downloaded {
        Downloaded(self.files.clone())
    }

    /// Puts back a file read from the card.
    pub fn seed(&mut self, url: String, size: &str, bytes: Arc<Vec<u8>>) {
        if let Some(size) = SIZES.into_iter().find(|&s| s == size) {
            let length = bytes.len();
            lock(&self.files).put((url, size), bytes, length);
        }
    }

    /// Another server's files can have the same addresses.
    pub fn forget_files(&mut self) {
        let mut files = lock(&self.files);
        *files = Cache::new(files.budget);
    }

    /// Another picture is now at this address.
    pub fn changed(&mut self, url: &str) {
        self.cache.remove(|spec| spec.url == url);
        self.failed.0.retain(|spec, _| spec.url != url);
        lock(&self.files).remove(|(of, _)| of == url);
    }

    pub fn retry_failed(&mut self) {
        self.failed.retry_now(Instant::now());
    }

    /// Takes in what arrived, the last asked first, up to one frame's uploads; the rest comes next frame.
    pub fn deliver(&mut self) {
        let mut arrived = std::mem::take(&mut lock(&self.inbox).0);
        arrived.sort_by_key(|(spec, _)| self.pending.get(spec).copied().unwrap_or(0));
        let mut bytes = 0;
        while bytes < self.upload
            && let Some((spec, pixels)) = arrived.pop()
        {
            bytes += self.store(spec, pixels);
        }
        // A page drawn then asks for them again.
        if let Some(wait) = self.failed.next(Instant::now()) {
            self.again.start(TimerMode::SingleShot, wait, self.deliver);
        }
        let mut inbox = lock(&self.inbox);
        inbox.0.extend(arrived);
        // Awake for one more frame after the last picture, so that a burst is taken in together.
        inbox.1 = bytes > 0 || !inbox.0.is_empty();
        if inbox.1 {
            let deliver = self.deliver;
            self.next.start(TimerMode::SingleShot, FRAME, deliver);
        }
    }

    fn store(&mut self, spec: Spec, pixels: Option<Pixels>) -> usize {
        self.pending.remove(&spec);
        let Some(pixels) = pixels else {
            self.failed.add(spec, Instant::now());
            return 1;
        };
        self.failed.0.remove(&spec);
        let bytes = pixels.as_bytes().len();
        self.cache.put(spec, Image::from_rgba8(pixels), bytes);
        bytes
    }
}

fn load(client: &Client, files: &Files, spec: &Spec, small: bool, most: u64) -> Option<Pixels> {
    let mut spec = spec.clone();
    // The display or the GPU stretches it back.
    if small && matches!(spec.fit, Fit::Backdrop | Fit::Faint) {
        (spec.width, spec.height) = (spec.width / 2, spec.height / 2);
    }
    let one = |url: &str| {
        let key = (url.to_string(), spec.size(small));
        let kept = lock(files).get(&key);
        let bytes = match kept {
            Some(bytes) => bytes,
            None => {
                let bytes = match crate::tiles::read(url) {
                    Some(tile) => tile.ok()?,
                    None => client.image(&key.0, key.1).ok()?,
                };
                let bytes = Arc::new(bytes);
                lock(files).put(key, bytes.clone(), bytes.len());
                bytes
            }
        };
        decode(&bytes, most)
    };
    let source = match spec.url.split('\n').collect::<Vec<_>>()[..] {
        [a, b, c, d] => four([one(a)?, one(b)?, one(c)?, one(d)?]),
        _ => one(&spec.url)?,
    };
    Some(process(source, &spec))
}

/// The longest side a picture may have.
const SIDE: u32 = 8192;

/// A picture too big for the board reads as none, rather than have the app killed.
pub fn decode(bytes: &[u8], most: u64) -> Option<DynamicImage> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(SIDE), Some(SIDE), Some(most));
    reader.limits(limits);
    reader.decode().ok()
}

/// Four covers in a square, for a playlist: their addresses are the lines of the `url`.
fn four(covers: [DynamicImage; 4]) -> DynamicImage {
    const SIDE: u32 = 300;
    let mut out = RgbaImage::new(2 * SIDE, 2 * SIDE);
    for (i, cover) in (0..).zip(covers) {
        let cover = cover.resize_to_fill(SIDE, SIDE, FilterType::Triangle).into_rgba8();
        image::imageops::replace(&mut out, &cover, i64::from(i % 2 * SIDE), i64::from(i / 2 * SIDE));
    }
    out.into()
}

fn process(source: DynamicImage, spec: &Spec) -> Pixels {
    let (w, h) = (spec.width, spec.height);
    match spec.fit {
        Fit::Contain => rgba(&source.resize(w, h, FilterType::Triangle).into_rgba8()),
        Fit::Cover(radius) => {
            let mut out = source.resize_to_fill(w, h, FilterType::Triangle).into_rgba8();
            round_corners(&mut out, radius);
            rgba(&out)
        }
        Fit::Wide(radius) => {
            let mut out = source.resize_to_fill(w, h, FilterType::Triangle).into_rgba8();
            darken(&mut out, |_, y| 0.75 * ramp(y, 0.45, 1.0));
            round_corners(&mut out, radius);
            rgba(&out)
        }
        Fit::Glow => {
            // Blurred small, then grown, in decimals: whole levels would show as stripes in such a soft picture.
            let small = image::imageops::fast_blur(&source.resize_to_fill(w / 8, h / 8, FilterType::Triangle).into_rgb32f(), 7.0);
            let light = image::imageops::resize(&small, w, h, FilterType::CatmullRom);
            let out = RgbaImage::from_fn(w, h, |x, y| {
                let (across, down) = (x as f32 / w as f32, y as f32 / h as f32);
                let kept = (0.2 + 0.35 * smooth(ramp(across, 0.1, 0.9))) * (1.0 - 0.9 * smooth(ramp(down, 0.2, 1.0)));
                let grain = (52.982_918 * (0.067_110_56 * x as f32 + 0.005_837_15 * y as f32).fract()).fract();
                let level = |c: usize| {
                    let ground = f32::from(BG[c]);
                    (ground + (light.get_pixel(x, y)[c] * 255.0 - ground) * kept + grain) as u8
                };
                image::Rgba([level(0), level(1), level(2), 255])
            });
            rgba(&out)
        }
        Fit::Faint => {
            let mut out = source.resize_to_fill(w, h, FilterType::Triangle).into_rgba8();
            darken(&mut out, |_, _| 0.886);
            rgba(&out)
        }
        Fit::Backdrop => {
            let (across, down) = (w * 2 / 3, h * 2 / 3);
            let mut picture = source.resize_to_fill(across, down, FilterType::Triangle).into_rgba8();
            darken(&mut picture, |x, y| 1.0 - smooth(ramp(x, 0.0, 0.52)) * (1.0 - smooth(ramp(y, 0.5, 1.0))));
            let mut out = RgbaImage::from_pixel(w, h, image::Rgba([BG[0], BG[1], BG[2], 255]));
            image::imageops::replace(&mut out, &picture, i64::from(w - across), 0);
            rgba(&out)
        }
    }
}

/// The background with no picture on it.
pub fn plain() -> Pixels {
    rgba(&RgbaImage::from_pixel(320, 180, image::Rgba([BG[0], BG[1], BG[2], 255])))
}

fn rgba(image: &RgbaImage) -> Pixels {
    SharedPixelBuffer::clone_from_slice(image.as_raw(), image.width(), image.height())
}

fn round_corners(image: &mut RgbaImage, radius: u32) {
    let (w, h) = image.dimensions();
    let radius = radius.min(w / 2).min(h / 2);
    let r = radius as f32;
    for y in 0..radius {
        for x in 0..radius {
            let distance = (r - x as f32 - 0.5).hypot(r - y as f32 - 0.5);
            let cover = (r - distance + 0.5).clamp(0.0, 1.0);
            if cover < 1.0 {
                for (px, py) in [(x, y), (w - 1 - x, y), (x, h - 1 - y), (w - 1 - x, h - 1 - y)] {
                    let alpha = &mut image.get_pixel_mut(px, py).0[3];
                    *alpha = (f32::from(*alpha) * cover).round() as u8;
                }
            }
        }
    }
}

/// 0 at `from` and before, 1 at `to` and after.
fn ramp(v: f32, from: f32, to: f32) -> f32 {
    ((v - from) / (to - from)).clamp(0.0, 1.0)
}

/// Slow at both ends.
fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

/// Mixes in as much background as `cover` says for the point (x, y), both from 0 to 1.
fn darken(image: &mut RgbaImage, cover: impl Fn(f32, f32) -> f32) {
    let (w, h) = image.dimensions();
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        let a = (cover(x as f32 / w as f32, y as f32 / h as f32) * 256.0) as u32;
        for (c, bg) in pixel.0.iter_mut().zip(BG) {
            *c = ((u32::from(*c) * (256 - a) + u32::from(bg) * a) >> 8) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_least_recently_used_picture_leaves_first() {
        let mut cache = Cache::new(100);
        cache.put("a", 1, 40);
        cache.put("b", 2, 40);
        assert_eq!(cache.get(&"a"), Some(1));
        cache.put("c", 3, 40);
        assert_eq!((cache.get(&"a"), cache.get(&"b"), cache.get(&"c"), cache.bytes), (Some(1), None, Some(3), 80));
        cache.put("c", 4, 10);
        assert_eq!(cache.bytes, 50);
        cache.remove(|&key| key == "a");
        assert_eq!((cache.get(&"a"), cache.get(&"c"), cache.bytes), (None, Some(4), 10));
    }

    #[test]
    fn corners_are_cut_and_the_rest_is_kept() {
        let mut image = RgbaImage::from_pixel(20, 30, image::Rgba([9, 9, 9, 255]));
        round_corners(&mut image, 8);
        for (x, y) in [(0, 0), (19, 0), (0, 29), (19, 29)] {
            assert_eq!(image.get_pixel(x, y).0[3], 0);
        }
        assert_eq!(image.get_pixel(10, 0).0[3], 255);
        assert_eq!(image.get_pixel(8, 8).0, [9, 9, 9, 255]);
    }

    #[test]
    fn a_failed_picture_is_asked_again_later_and_later() {
        let (mut failed, spec, now) = (Failures::default(), Spec::new("/a", 1, 1, Fit::Contain), Instant::now());
        assert_eq!(failed.add(spec.clone(), now), RETRY);
        assert!(failed.waiting(&spec, now) && !failed.waiting(&spec, now + RETRY));
        assert_eq!(failed.add(spec.clone(), now), RETRY * 2);
        failed.retry_now(now);
        assert!(!failed.waiting(&spec, now) && failed.next(now).is_none());
        for _ in 0..40 {
            failed.add(spec.clone(), now);
        }
        assert_eq!(failed.add(spec, now), RETRY_MAX);
        assert_eq!(failed.next(now), Some(RETRY_MAX + SLACK));
    }

    #[test]
    fn a_small_board_never_asks_for_the_original() {
        let size = |width, height, fit, small| Spec::new("/a", width, height, fit).size(small);
        assert_eq!(size(1920, 1080, Fit::Backdrop, false), "large");
        assert_eq!(size(960, 540, Fit::Backdrop, true), "medium");
        assert_eq!(size(960, 540, Fit::Faint, true), "medium");
        assert_eq!((size(200, 300, Fit::Cover(14), false), size(200, 300, Fit::Cover(14), true)), ("medium", "thumb"));
    }

    #[test]
    fn a_picture_too_big_to_decode_is_left_out() {
        let png = |w, h| {
            let mut out = Cursor::new(Vec::new());
            RgbaImage::new(w, h).write_to(&mut out, image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        assert!(decode(&png(100, 100), 1 << 20).is_some());
        assert!(decode(&png(100, 100), 39_999).is_none());
        assert!(decode(&png(SIDE + 1, 1), u64::MAX).is_none());
    }
}
