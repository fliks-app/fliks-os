//! The pictures of the TV's apps: their icon as large as the tile, kept as a file by the box.

use std::fs;
use std::io::{self, Cursor};
use std::path::PathBuf;

use fliks_system::tvs::{GUIDE, TvApp};
use image::imageops;
use image::{ImageFormat, Rgba, RgbaImage};

const SIDE: u32 = 220;
const SCHEME: &str = "tv-app:";

/// What `Images` is asked for.
pub fn url(app: &TvApp) -> String {
    format!("{SCHEME}{}", app.id)
}

/// The file behind an address of `url`.
pub fn read(url: &str) -> Option<io::Result<Vec<u8>>> {
    url.strip_prefix(SCHEME).map(|id| match id {
        GUIDE => Ok(include_bytes!("../ui/icons/channels.png").to_vec()),
        _ => fs::read(file(id)),
    })
}

/// The TV names its apps: letters, digits and dots, anything else could lead out of the folder.
fn file(id: &str) -> PathBuf {
    let name: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
    crate::config_dir().join("tv-apps").join(name + ".png")
}

pub fn keep(app: &TvApp, icon: &[u8]) -> io::Result<()> {
    let bytes = tile(icon, &app.color).ok_or(io::ErrorKind::InvalidData)?;
    let file = file(&app.id);
    fs::create_dir_all(file.parent().unwrap_or(&file))?;
    fs::write(file, bytes)
}

pub fn forget(app: &TvApp) {
    let _ = fs::remove_file(file(&app.id));
}

fn color(hex: &str) -> Option<[u8; 3]> {
    let value = u32::from_str_radix(hex.strip_prefix('#').filter(|h| h.len() == 6)?, 16).ok()?;
    let [_, r, g, b] = value.to_be_bytes();
    Some([r, g, b])
}

fn tile(icon: &[u8], hex: &str) -> Option<Vec<u8>> {
    let icon = crate::images::decode(icon, 16 << 20)?;
    // Never enlarged.
    let icon = if icon.width().max(icon.height()) > SIDE { icon.resize(SIDE, SIDE, imageops::FilterType::Lanczos3) } else { icon };
    let icon = icon.to_rgba8();
    // Around a wide icon, its own colour goes on.
    let edge = icon.get_pixel_checked(0, 0).filter(|p| p[3] == 255).map(|p| [p[0], p[1], p[2]]);
    let [r, g, b] = color(hex).or(edge).unwrap_or([0x28, 0x30, 0x3a]);
    let mut out = RgbaImage::from_pixel(SIDE, SIDE, Rgba([r, g, b, 255]));
    let middle = |side: u32| i64::from((SIDE - side) / 2);
    imageops::overlay(&mut out, &icon, middle(icon.width()), middle(icon.height()));
    let mut bytes = Cursor::new(Vec::new());
    out.write_to(&mut bytes, ImageFormat::Png).ok()?;
    Some(bytes.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_sits_in_the_middle_of_its_colour() {
        let mut icon = Cursor::new(Vec::new());
        RgbaImage::from_pixel(400, 200, Rgba([255, 0, 0, 255])).write_to(&mut icon, ImageFormat::Png).unwrap();
        let tile = image::load_from_memory(&tile(icon.get_ref(), "#1937ff").unwrap()).unwrap().to_rgba8();
        assert_eq!(tile.dimensions(), (SIDE, SIDE));
        assert_eq!((tile.get_pixel(110, 110).0, tile.get_pixel(5, 5).0), ([255, 0, 0, 255], [0x19, 0x37, 0xff, 255]));
        let plain = image::load_from_memory(&super::tile(icon.get_ref(), "").unwrap()).unwrap().to_rgba8();
        assert_eq!(plain.get_pixel(5, 5).0, [255, 0, 0, 255]);
        assert!(super::tile(b"no picture", "#000000").is_none());
    }

    #[test]
    fn an_app_cannot_name_a_file_elsewhere() {
        assert_eq!(file("../../session").file_name(), file("______session").file_name());
        assert_eq!(file("a/b").parent(), file("c").parent());
        assert_eq!(color("#12"), None);
    }
}
