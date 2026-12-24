//! Pictures: fetched, resized and rounded on worker threads, kept in a bounded cache.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use fliks_core::api::Client;
use image::imageops::FilterType;
use image::{DynamicImage, RgbaImage};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

const BUDGET: usize = 64 * 1024 * 1024;
const WORKERS: usize = 4;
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

    fn size(&self) -> &'static str {
        let thumb = if self.height > self.width { 185 } else { 304 };
        match self.width {
            w if w <= thumb => "thumb",
            w if w <= 780 => "medium",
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
}

type Queue = Arc<(Mutex<VecDeque<Spec>>, Condvar)>;

pub struct Images {
    cache: Cache<Spec, Image>,
    pending: HashSet<Spec>,
    failed: HashSet<Spec>,
    queue: Queue,
}

/// What a worker hands back to the UI thread.
pub struct Loaded(Spec, Option<Pixels>);

impl Images {
    pub fn new(client: Arc<Client>, deliver: fn(Loaded)) -> Self {
        let queue = Queue::default();
        for _ in 0..WORKERS {
            let (queue, client) = (queue.clone(), client.clone());
            std::thread::spawn(move || {
                loop {
                    let spec = {
                        let mut jobs = queue.0.lock().unwrap_or_else(PoisonError::into_inner);
                        loop {
                            // Newest first: it is what is on screen now.
                            match jobs.pop_back() {
                                Some(spec) => break spec,
                                None => jobs = queue.1.wait(jobs).unwrap_or_else(PoisonError::into_inner),
                            }
                        }
                    };
                    let pixels = load(&client, &spec);
                    let loaded = Loaded(spec, pixels);
                    if slint::invoke_from_event_loop(move || deliver(loaded)).is_err() {
                        break;
                    }
                }
            });
        }
        Self { cache: Cache::new(BUDGET), pending: HashSet::new(), failed: HashSet::new(), queue }
    }

    /// The picture if it is ready; otherwise it is asked for.
    pub fn get(&mut self, spec: Spec) -> Option<Image> {
        if let Some(image) = self.cache.get(&spec) {
            return Some(image);
        }
        if !self.failed.contains(&spec) && self.pending.insert(spec.clone()) {
            let mut jobs = self.queue.0.lock().unwrap_or_else(PoisonError::into_inner);
            jobs.push_back(spec);
            if jobs.len() > QUEUE
                && let Some(dropped) = jobs.pop_front()
            {
                self.pending.remove(&dropped);
            }
            self.queue.1.notify_one();
        }
        None
    }

    /// The picture if it is ready, without asking for it.
    pub fn cached(&mut self, spec: &Spec) -> Option<Image> {
        self.cache.get(spec)
    }

    pub fn failed(&self, spec: &Spec) -> bool {
        self.failed.contains(spec)
    }

    /// Lets every picture go, to be asked for again when a page shows it.
    pub fn clear(&mut self) {
        self.cache = Cache::new(BUDGET);
    }

    pub fn retry_failed(&mut self) {
        self.failed.clear();
    }

    pub fn store(&mut self, Loaded(spec, pixels): Loaded) {
        self.pending.remove(&spec);
        let Some(pixels) = pixels else {
            self.failed.insert(spec);
            return;
        };
        let bytes = pixels.as_bytes().len();
        self.cache.put(spec, Image::from_rgba8(pixels), bytes);
    }
}

fn load(client: &Client, spec: &Spec) -> Option<Pixels> {
    let one = |url| image::load_from_memory(&client.image(url, spec.size()).ok()?).ok();
    let source = match spec.url.split('\n').collect::<Vec<_>>()[..] {
        [a, b, c, d] => four([one(a)?, one(b)?, one(c)?, one(d)?]),
        _ => one(&spec.url)?,
    };
    Some(process(source, spec))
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
}
