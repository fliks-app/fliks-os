//! Seek pictures: the server's sprite sheet, kept as small JPEG tiles, the one near the cursor decoded.

use std::cell::RefCell;
use std::io::Cursor;

use fliks_core::api::Client;
use image::ImageFormat;
use slint::{Image, Rgb8Pixel, SharedPixelBuffer};

/// Tiles kept in memory: a long film has thousands, and the steps are at least 10 s.
const KEPT: u32 = 600;

#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    interval: f64,
    columns: u32,
    thumb_width: u32,
    thumb_height: u32,
    count: u32,
}

pub struct Sheet {
    meta: Meta,
    stride: u32,
    /// JPEG: raw, the tiles of a film weigh tens of MiB.
    tiles: Vec<Vec<u8>>,
    /// The tile last shown, so that standing on it costs no decoding.
    shown: RefCell<Option<(usize, Image)>>,
}

impl Sheet {
    /// Slow: on a worker thread. `None` when the server has none for this file.
    pub fn load(client: &Client, file: i64) -> Option<Self> {
        let base = format!("/api/stream/{file}/thumbnails/sprite");
        let meta: Meta = client.get(&format!("{base}.json")).ok()?;
        if meta.count == 0 || meta.columns == 0 || meta.interval <= 0.0 {
            return None;
        }
        let sheet = image::load_from_memory(&client.bytes(&format!("{base}.jpg")).ok()?).ok()?.into_rgb8();
        let stride = meta.count.div_ceil(KEPT);
        let tiles = (0..meta.count).step_by(stride as usize).filter_map(|i| {
            let (x, y) = (i % meta.columns * meta.thumb_width, i / meta.columns * meta.thumb_height);
            if x + meta.thumb_width > sheet.width() || y + meta.thumb_height > sheet.height() {
                return None;
            }
            let tile = image::imageops::crop_imm(&sheet, x, y, meta.thumb_width, meta.thumb_height).to_image();
            let mut jpeg = Cursor::new(Vec::new());
            tile.write_to(&mut jpeg, ImageFormat::Jpeg).ok()?;
            Some(jpeg.into_inner())
        });
        Some(Self { meta, stride, tiles: tiles.collect(), shown: RefCell::default() })
    }

    pub fn aspect(&self) -> f32 {
        self.meta.thumb_height as f32 / self.meta.thumb_width.max(1) as f32
    }

    pub fn at(&self, seconds: f64) -> Option<Image> {
        let i = ((seconds / self.meta.interval) as u32 / self.stride) as usize;
        let i = i.min(self.tiles.len().checked_sub(1)?);
        let mut shown = self.shown.borrow_mut();
        if shown.as_ref().is_none_or(|(at, _)| *at != i) {
            let tile = image::load_from_memory(&self.tiles[i]).ok()?.into_rgb8();
            let pixels = SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(tile.as_raw(), tile.width(), tile.height());
            *shown = Some((i, Image::from_rgb8(pixels)));
        }
        shown.as_ref().map(|(_, image)| image.clone())
    }
}
