//! libmpv as the core's `Player`, under the window on a PC and on its own plane on the box.

mod underlay;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use fliks_core::playback::{Load, Player, PlayerEvent, Position, SubtitleSource};
use fliks_screen::Screen;
use fliks_screen::mpv::{Happened, Mpv, Surface};
use fliks_system::audio::Mix;
use slint::{Timer, TimerMode};

use crate::AppWindow;
use crate::app::volume::Level;
use crate::prefs::{MARGIN_MAX, SubtitleStyle};

/// An end of file this far before the end is a stream that broke off.
const CUT_SHORT: f64 = 30.0;

/// A transcode not ready yet answers 503: retried for about 30 s before the player gives up. `%7%` carries the comma.
const RECONNECT: &str =
    "reconnect=1,reconnect_streamed=1,reconnect_on_network_error=1,reconnect_on_http_error=%7%4xx,5xx,reconnect_delay_max=30";

/// Observation groups: what the player follows, and what the statistics panel shows.
const PLAYBACK: u64 = 1;
const HEALTH: u64 = 2;
const FOLLOWED: [&str; 5] = ["time-pos", "duration", "pause", "seeking", "paused-for-cache"];
const SHOWN: [&str; 8] = [
    "video-params/w",
    "video-params/h",
    "hwdec-current",
    "frame-drop-count",
    "decoder-frame-drop-count",
    "demuxer-cache-duration",
    "video-bitrate",
    "audio-bitrate",
];
/// Longer than any fade of the UI.
const FADE: Duration = Duration::from_millis(600);

pub struct Video {
    mpv: Rc<Mpv>,
    surface: Rc<Surface>,
    /// The box's display; `None` in a window.
    screen: Option<Screen>,
    hide: Timer,
    watching: Cell<bool>,
    /// Percent of the picture under plain subtitles.
    margin: Cell<u32>,
    /// The formats sent undecoded, and whether the speed stops that for now.
    spdif: RefCell<String>,
    resampled: Cell<bool>,
    /// mpv's playlist entry of the last `load`; events of any other are dropped.
    entry: i64,
    current: bool,
    ready: bool,
    last: Position,
}

/// How the player copes with what it gets.
#[derive(Default)]
pub struct Health {
    pub width: u32,
    pub height: u32,
    /// The hardware decoder; `None` in software.
    pub decoder: Option<String>,
    pub dropped: u64,
    /// Seconds ready ahead.
    pub buffer: f64,
    pub video_rate: Option<f64>,
    pub audio_rate: Option<f64>,
}

impl Video {
    /// `notify` runs on mpv's threads when there is something to `drain`.
    pub fn new(window: &AppWindow, screen: Option<Screen>, demuxer: (&str, &str), notify: fn()) -> Result<Self, String> {
        let mut options = vec![
            ("vo", "libmpv"),
            // Without it the picture stays black on some runs of GLES.
            ("gpu-dumb-mode", "yes"),
            ("config", "no"),
            ("load-scripts", "no"),
            ("ytdl", "no"),
            ("osc", "no"),
            ("input-default-bindings", "no"),
            ("input-vo-keyboard", "no"),
            ("audio-fallback-to-null", "yes"),
            // Off by default, and the address carries a token.
            ("tls-verify", "yes"),
            ("demuxer-lavf-o", RECONNECT),
            ("stream-lavf-o", RECONNECT),
        ];
        if screen.is_some() {
            options.extend([
                ("hwdec", "drm,v4l2m2m"),
                ("gpu-hwdec-interop", "drmprime-overlay"),
                ("drm-drmprime-video-plane", "primary"),
                ("gpu-shader-cache", "no"),
                // mpv's default keeps 200 MiB of stream.
                ("demuxer-max-bytes", demuxer.0),
                ("demuxer-max-back-bytes", demuxer.1),
            ]);
        } else {
            options.push(("hwdec", "auto-safe"));
        }
        #[cfg(feature = "dev")]
        let socket = std::env::var("FLIKS_TV_MPV_SOCKET").ok();
        #[cfg(feature = "dev")]
        options.extend(socket.as_deref().map(|path| ("input-ipc-server", path)));
        let mpv = Rc::new(Mpv::new(&options)?);
        mpv.on_wakeup(notify);
        FOLLOWED.iter().for_each(|name| mpv.observe(PLAYBACK, name));
        let surface = match &screen {
            Some(screen) => screen.show_video(mpv.clone()).map_err(|e| e.to_string())?,
            None => underlay::attach(window, mpv.clone())?,
        };
        let (hide, watching, margin) = (Timer::default(), Cell::new(false), Cell::new(0));
        let (spdif, resampled) = (RefCell::default(), Cell::new(false));
        Ok(Self {
            mpv,
            surface,
            screen,
            hide,
            watching,
            margin,
            spdif,
            resampled,
            entry: -1,
            current: false,
            ready: false,
            last: Position::default(),
        })
    }

    pub fn set_volume(&self, level: Level) {
        self.mpv.command(&["set", "volume", &level.value.to_string()]);
        self.mpv.command(&["set", "mute", if level.muted { "yes" } else { "no" }]);
    }

    /// Where the sound goes and how: a film goes on while it moves.
    pub fn set_sound(&self, mix: &Mix) {
        let delay = format!("{:.3}", mix.delay);
        for (name, value) in
            [("audio-device", mix.device.as_str()), ("audio-channels", mix.channels), ("audio-delay", &delay), ("af", &mix.filters)]
        {
            self.mpv.command(&["set", name, value]);
        }
        self.spdif.replace(mix.spdif.clone());
        self.passthrough();
    }

    pub fn set_subtitle_style(&self, style: &SubtitleStyle) {
        self.margin.set(style.margin);
        style.properties().iter().for_each(|(name, value)| self.mpv.command(&["set", name, value]));
    }

    /// Seconds later the subtitles show; negative for earlier.
    pub fn set_subtitle_delay(&self, seconds: f64) {
        self.mpv.command(&["set", "sub-delay", &format!("{seconds:.1}")]);
    }

    pub fn set_speed(&self, speed: f64) {
        self.mpv.command(&["set", "speed", &speed.to_string()]);
        self.resampled.set(speed != 1.0);
        self.passthrough();
    }

    /// Sound sent as it is to the amplifier cannot change speed, so it is decoded here meanwhile.
    fn passthrough(&self) {
        let spdif = self.spdif.borrow();
        self.mpv.command(&["set", "audio-spdif", if self.resampled.get() { "" } else { &spdif }]);
    }

    /// Crops the picture to fill the screen instead of leaving black bars.
    pub fn set_zoom(&self, fill: bool) {
        self.mpv.command(&["set", "panscan", if fill { "1" } else { "0" }]);
    }

    pub fn on_box(&self) -> bool {
        self.screen.is_some()
    }

    /// Takes in mpv's news; true when the player has events to act on.
    pub fn drain(&self) -> bool {
        self.mpv.drain()
    }

    /// Whether anything is drawn over the video: the box stops drawing the UI once it has faded.
    pub fn overlay(&mut self, drawn: bool) {
        let Some(screen) = &self.screen else { return };
        if drawn {
            self.hide.stop();
            screen.set_ui_visible(true);
        } else if screen.ui_visible() && !self.hide.running() {
            let screen = screen.clone();
            self.hide.start(TimerMode::SingleShot, FADE, move || screen.set_ui_visible(false));
        }
    }

    /// Follows what `health` reads only while it is shown; true once its values are in.
    pub fn watch_health(&self, shown: bool) -> bool {
        let was = self.watching.replace(shown);
        if shown && !was {
            SHOWN.iter().for_each(|name| self.mpv.observe(HEALTH, name));
        } else if was && !shown {
            self.mpv.unobserve(HEALTH);
        }
        was && shown
    }

    /// The last load shows its picture.
    pub fn has_picture(&self) -> bool {
        self.ready
    }

    /// Opening, seeking or filling its cache: the picture is not moving on.
    pub fn waiting(&self) -> bool {
        !self.ready || ["seeking", "paused-for-cache"].iter().any(|p| self.mpv.get(p).is_some_and(|v| v == "yes"))
    }

    pub fn health(&self) -> Health {
        let count = |name| self.mpv.number::<u64>(name).unwrap_or(0);
        Health {
            width: self.mpv.number("video-params/w").unwrap_or(0),
            height: self.mpv.number("video-params/h").unwrap_or(0),
            decoder: self.mpv.get("hwdec-current").filter(|d| !d.is_empty() && d != "no"),
            dropped: count("frame-drop-count") + count("decoder-frame-drop-count"),
            buffer: self.mpv.number("demuxer-cache-duration").unwrap_or(0.0),
            video_rate: self.mpv.number("video-bitrate"),
            audio_rate: self.mpv.number("audio-bitrate"),
        }
    }

    #[cfg(feature = "dev")]
    pub fn counters(&self) -> String {
        const NAMES: [&str; 7] = [
            "hwdec-current",
            "frame-drop-count",
            "decoder-frame-drop-count",
            "vo-delayed-frame-count",
            "mistimed-frame-count",
            "container-fps",
            "video-params/w",
        ];
        NAMES.map(|name| format!("{name}={}", self.mpv.ask(name).unwrap_or_else(|| "-".into()))).join(" ")
    }

    #[cfg(feature = "dev")]
    pub fn command(&self, args: &[&str]) {
        self.mpv.command(args);
    }

    /// Start and end of the frames drawn since the last call, for the dev script; the first call starts the record.
    #[cfg(feature = "dev")]
    pub fn frames(&self) -> Vec<(std::time::Instant, std::time::Instant)> {
        self.surface.frames.replace(Some(Vec::new())).unwrap_or_default()
    }

    fn sub_track(&self, stream: u32) -> Option<i64> {
        let count: usize = self.mpv.ask("track-list/count")?.parse().ok()?;
        (0..count).find_map(|i| {
            let get = |key: &str| self.mpv.ask(&format!("track-list/{i}/{key}"));
            (get("type")? == "sub" && get("ff-index")?.parse() == Ok(stream)).then(|| get("id")?.parse().ok())?
        })
    }
}

impl Player for Video {
    fn load(&mut self, load: &Load) {
        // No demuxer offset: it asks for a segment before the transcode's start, where opening stalls.
        let mut options = format!("sid=no,pause={},start={:.3}", if load.paused { "yes" } else { "no" }, load.start);
        // Keeps the matching audio rendition across reconfigurations.
        if let Some(language) = load.audio_language.as_deref().filter(|l| l.bytes().all(|b| b.is_ascii_lowercase())) {
            options += &format!(",alang={language}");
        }
        self.mpv.command_now(&["loadfile", &load.url, "replace", "-1", &options]);
        self.entry = self.mpv.ask("playlist/0/id").and_then(|id| id.parse().ok()).unwrap_or(-1);
        (self.current, self.ready) = (false, false);
        self.last = Position { seconds: load.start, duration: 0.0, paused: load.paused };
        self.surface.active.set(true);
    }

    fn set_paused(&mut self, paused: bool) {
        self.last.paused = paused;
        self.mpv.expect("pause", if paused { "yes" } else { "no" }.into());
        self.mpv.command(&["set", "pause", if paused { "yes" } else { "no" }]);
    }

    fn seek(&mut self, seconds: f64) {
        self.last.seconds = seconds;
        self.mpv.expect("time-pos", seconds.to_string());
        self.mpv.command(&["seek", &format!("{seconds:.3}"), "absolute"]);
    }

    fn stop(&mut self) {
        (self.entry, self.current, self.ready) = (-1, false, false);
        self.surface.active.set(false);
        self.mpv.command(&["stop"]);
    }

    fn set_audio(&mut self, index: usize) {
        self.mpv.command(&["set", "aid", &(index + 1).to_string()]);
    }

    fn set_subtitle(&mut self, source: Option<&SubtitleSource>, plain: bool) {
        // Sticky: styled text and pictures stay where their author put them.
        let margin = if plain { self.margin.get().min(MARGIN_MAX) } else { 0 };
        self.mpv.command(&["set", "sub-pos", &(100 - margin).to_string()]);
        match source {
            None => self.mpv.command(&["set", "sid", "no"]),
            Some(SubtitleSource::Url(url)) => self.mpv.command(&["sub-add", url, "select"]),
            Some(SubtitleSource::Embedded(stream)) => match self.sub_track(*stream) {
                Some(id) => self.mpv.command(&["set", "sid", &id.to_string()]),
                None => eprintln!("no subtitle track for stream {stream}"),
            },
        }
    }

    fn position(&self) -> Position {
        if !self.ready {
            return self.last;
        }
        Position {
            seconds: self.mpv.number("time-pos").unwrap_or(self.last.seconds),
            duration: self.mpv.number("duration").unwrap_or(0.0),
            paused: self.mpv.get("pause").map_or(self.last.paused, |p| p == "yes"),
        }
    }

    fn poll(&mut self) -> Option<PlayerEvent> {
        if self.ready {
            self.last = self.position();
        }
        while let Some(happened) = self.mpv.next() {
            match happened {
                Happened::Started(entry) => self.current = entry == self.entry,
                Happened::Restarted if self.current && !self.ready => {
                    self.ready = true;
                    return Some(PlayerEvent::Ready);
                }
                Happened::Finished { entry, failed } if entry == self.entry => {
                    let cut = self.last.duration - self.last.seconds > CUT_SHORT;
                    (self.current, self.ready) = (false, false);
                    return Some(if failed || cut { PlayerEvent::Failed } else { PlayerEvent::Ended });
                }
                _ => {}
            }
        }
        None
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        if let Some(screen) = &self.screen {
            screen.close_video();
        }
    }
}
