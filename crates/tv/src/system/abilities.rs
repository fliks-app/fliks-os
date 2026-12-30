//! What this device can do, from its device file and the hardware found. Nothing else decides by board.

use std::fs;

const MIB: usize = 1024 * 1024;
/// Under this much memory the budgets are small: a 1 GB board against a 2 GB one.
const LOW_MEMORY_MIB: u64 = 1536;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Abilities {
    /// HEVC decodes in hardware.
    pub hevc: bool,
    /// H.264 above 1080p plays.
    pub h264_4k: bool,
    /// No full-screen fade and no scaled picture.
    pub calm: bool,
    /// The most lines the UI is drawn with.
    pub ui_lines: u32,
    pub picture_workers: usize,
    /// Decoded pictures kept by the app.
    pub picture_bytes: usize,
    /// Unused textures each of the renderer's two caches keeps.
    pub spare_texture_bytes: usize,
    /// New pictures handed to the screen per frame, at least one.
    pub upload_bytes: usize,
    /// mpv's stream cache, ahead and behind.
    pub demuxer: (&'static str, &'static str),
    /// Pictures asked and made smaller, a little soft: half-size backdrops, the small poster.
    pub small_pictures: bool,
    /// Downloaded picture files kept, for the way back from a film.
    pub file_bytes: usize,
    /// A picture that decodes to more than this is left out.
    pub decoded_bytes: u64,
    /// What the network carries, told to the server; 0 is no limit.
    pub max_bitrate: u64,
    /// Pictures while seeking: their whole sheet is decoded at once, 100 MiB and more for a long film.
    pub seek_pictures: bool,
    /// The page and its pictures stay in memory under a film.
    pub keep_page: bool,
}

impl Default for Abilities {
    fn default() -> Self {
        Self {
            hevc: true,
            h264_4k: false,
            calm: false,
            ui_lines: 1080,
            picture_workers: 4,
            picture_bytes: 64 * MIB,
            spare_texture_bytes: 64 * MIB,
            upload_bytes: 3 * MIB,
            demuxer: ("48MiB", "16MiB"),
            seek_pictures: true,
            keep_page: true,
            small_pictures: false,
            file_bytes: 4 * MIB,
            max_bitrate: 0,
            decoded_bytes: 64 * MIB as u64,
        }
    }
}

impl Abilities {
    /// What a box has: `/etc/fliks-device`, its board, its memory and its video decoders.
    pub fn of_box() -> Self {
        let file = fs::read_to_string("/etc/fliks-device").unwrap_or_default();
        let board = fs::read_to_string("/proc/device-tree/compatible").unwrap_or_default();
        // ponytail: taken for granted on a PC; an old one with no HEVC decoder drops images in 4K. Ask VA-API if that matters.
        let pc = cfg!(target_arch = "x86_64");
        Self { h264_4k: pc, ..Self::from(&file, &board, memory_mib(), pc || has_hevc_decoder()) }.overridden()
    }

    /// `FLIKS_TV_DEVICE`, "key=value;...", wins over the file: one board plays another for measures.
    pub fn overridden(self) -> Self {
        match std::env::var("FLIKS_TV_DEVICE") {
            Ok(lines) => self.with(&lines.replace(';', "\n")),
            Err(_) => self,
        }
    }

    fn from(file: &str, board: &str, memory_mib: u64, hevc: bool) -> Self {
        // The Pi 3's chip: its GPU is too slow for full-screen fades.
        let mut all = Self { hevc, calm: board.contains("brcm,bcm2837"), ..Self::default() };
        if memory_mib > 0 && memory_mib < LOW_MEMORY_MIB {
            all.low_memory();
        }
        all.with(file)
    }

    fn low_memory(&mut self) {
        self.ui_lines = 720;
        self.picture_workers = 2;
        self.picture_bytes = 48 * MIB;
        self.spare_texture_bytes = 24 * MIB;
        self.upload_bytes = MIB;
        self.demuxer = ("24MiB", "8MiB");
        self.seek_pictures = false;
        self.keep_page = false;
        self.small_pictures = true;
        // A 4K original still passes.
        self.decoded_bytes = 32 * MIB as u64;
        self.file_bytes = 2 * MIB;
        // 100 Mb/s Ethernet and 2.4 GHz Wi-Fi.
        self.max_bitrate = 20_000_000;
    }

    fn with(mut self, lines: &str) -> Self {
        for line in lines.lines().map(str::trim) {
            match line {
                "motion=calm" => self.calm = true,
                "memory=low" => self.low_memory(),
                "hevc=no" => self.hevc = false,
                _ => {}
            }
        }
        self
    }
}

/// 0 when it cannot be told.
fn memory_mib() -> u64 {
    let info = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let total = info.lines().find_map(|l| l.strip_prefix("MemTotal:"));
    total.and_then(|v| v.trim().trim_end_matches(" kB").parse::<u64>().ok()).map_or(0, |kib| kib / 1024)
}

fn has_hevc_decoder() -> bool {
    let Ok(devices) = fs::read_dir("/sys/class/video4linux") else { return false };
    devices.flatten().any(|d| fs::read_to_string(d.path().join("name")).is_ok_and(|name| name.contains("hevc")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_2_gb_board_keeps_everything() {
        for board in ["raspberrypi,4-model-b\0brcm,bcm2711\0", "raspberrypi,5-model-b\0brcm,bcm2712\0"] {
            assert_eq!(Abilities::from("model=rpi\nname=Box\n", board, 1845, true), Abilities::default());
        }
    }

    #[test]
    fn a_pi_3_gets_small_budgets_and_calm_motion() {
        let small = Abilities::from("model=rpi\nname=Box\n", "raspberrypi,3-model-b\0brcm,bcm2837\0", 920, false);
        assert!(small.calm && !small.hevc);
        assert_eq!(small.ui_lines, 720);
        assert_eq!((small.picture_workers, small.picture_bytes), (2, 48 * MIB));
        assert!(!small.keep_page);
    }
}
