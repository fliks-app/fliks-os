//! /switch/fliks-measure.csv: one line a second and one per event, each on the card before the next.

use crate::{console, player::Player};
use std::io::Write;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const PATH: &str = "/switch/fliks-measure.csv";
const HEADER: &str = "uptime_s,unix_s,item,position_s,dropped,dropped_total,decoder_dropped_total,hwdec,cache_s,buffering,\
                      audio_out,av_sync_s,ui_fps,mem_used_mb,mem_available_mb,mode,applet,focus,event";

pub struct Measures {
    started: Instant,
    /// The film and its drop count, as of the last line.
    last: (usize, u64),
    pub fps: u32,
}

impl Measures {
    pub fn new() -> Self {
        if !std::path::Path::new(PATH).exists() {
            append(HEADER);
        }
        Self { started: Instant::now(), last: (0, 0), fps: 0 }
    }

    pub fn line(&mut self, player: Option<&Player>, event: &str) {
        let get = |name| player.and_then(|p| p.get(name)).unwrap_or_default();
        let item = player.map_or(0, Player::item);
        let total: u64 = get("frame-drop-count").parse().unwrap_or(0);
        // The count starts again with each film.
        let since = if self.last.0 == item { total.saturating_sub(self.last.1) } else { total };
        self.last = (item, total);
        let (used, available) = console::memory();
        append(&format!(
            "{:.1},{},{item},{},{since},{total},{},{},{},{},{},{},{},{used},{available},{},{},{},{}",
            self.started.elapsed().as_secs_f64(),
            SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
            get("time-pos"),
            get("decoder-frame-drop-count"),
            get("hwdec-current"),
            get("demuxer-cache-duration"),
            get("paused-for-cache"),
            get("current-ao"),
            get("avsync"),
            self.fps,
            console::mode(),
            console::applet(),
            console::focus(),
            event.replace([',', '\n'], ";"),
        ));
    }
}

/// Opened and synced each time, so a crash or a forced close loses nothing.
fn append(line: &str) {
    let written = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(PATH)
        .and_then(|mut file| file.write_all(format!("{line}\n").as_bytes()).and_then(|()| file.sync_all()));
    if let Err(e) = written {
        eprintln!("{PATH}: {e}");
    }
}
