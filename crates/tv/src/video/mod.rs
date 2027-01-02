//! libmpv as the core's `Player`, under the window on a PC and on its own plane on the box.

mod away;
mod jump;
mod stems;
mod underlay;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use away::Away;
use fliks_core::playback::{Crop, Load, Player, PlayerEvent, Position, SubtitleSource};
use fliks_screen::mpv::{Happened, Left, Mpv, Surface};
use fliks_screen::{Display, Screen, Signal, Transfer};
use fliks_system::audio::Mix;
use jump::Jumps;
use slint::{Timer, TimerMode};
pub use stems::Mixed;

use crate::AppWindow;
use crate::app::volume::Level;
use crate::prefs::SubtitleStyle;

/// An end of file this far before the end is a stream that broke off.
const CUT_SHORT: f64 = 30.0;

/// Whether a file broke off at `last`. Music that already stopped there is over: its length was wrong.
fn broke_off(last: Position, music: bool, before: Option<f64>) -> bool {
    let again = music && before.is_some_and(|at| (last.seconds - at).abs() < 1.0);
    last.duration - last.seconds > CUT_SHORT && !again
}

/// mpv's values over the last known ones: it drops the length before it says the file closed.
fn told(last: Position, seconds: Option<f64>, duration: Option<f64>, paused: Option<bool>) -> Position {
    Position {
        seconds: seconds.unwrap_or(last.seconds),
        duration: duration.unwrap_or(last.duration),
        paused: paused.unwrap_or(last.paused),
    }
}

/// What a restart leads to.
#[derive(Debug, PartialEq)]
enum Restart {
    /// The keyframe's picture was only on the way: ask exactly for this place.
    GoOn(f64),
    /// A picture shows at mpv's own place, which may not be the one asked for.
    Shows(f64),
    Nothing,
}

/// A restart: a picture shows once mpv is done seeking, at a place the file's data reaches.
fn restarted(
    (jumps, last, sought): (&mut Jumps, &mut Position, &mut bool),
    seeking: Option<&str>,
    at: Option<f64>,
    data_to: Option<f64>,
    now: Instant,
) -> Restart {
    // A newer seek on its way brings its own restart.
    let Some(at) = at.filter(|_| seeking == Some("no")) else { return Restart::Nothing };
    if let Some(to) = jumps.shown(at, data_to, now) {
        return Restart::GoOn(to);
    }
    // A last data unknown shows nothing: a stream refused restarts where it was asked.
    if data_to.is_none_or(|end| at > end + 1.0) {
        return Restart::Nothing;
    }
    (last.seconds, *sought) = (at, false);
    Restart::Shows(at)
}

/// What the end of a file means. `unshown`: the position asked for never showed.
/// A film that closes short is judged from what was read; an error after it `opened` ends a cut MP4.
fn ending(film: bool, failed: bool, opened: bool, unshown: bool, cut: bool, left: Left) -> PlayerEvent {
    // A stream refused gives a size of 0 or under the place read: it says nothing.
    let size = left.file_size.filter(|&size| size > 0 && left.stream_pos.is_none_or(|at| at <= size));
    let read = size.map(|size| left.stream_pos.is_some_and(|at| size - at <= 4 << 20));
    match (film && (unshown || cut || failed) && (opened || !failed), failed || cut) {
        (true, _) => PlayerEvent::Unreached { read, data_to: left.data_to },
        (false, false) => PlayerEvent::Ended,
        (false, true) => PlayerEvent::Failed,
    }
}

/// A transcode not ready yet answers 503: retried for about 30 s before the player gives up. `%7%` carries the comma.
/// The size and place read when a file closes depend on it too.
const RECONNECT: &str =
    "reconnect=1,reconnect_streamed=1,reconnect_on_network_error=1,reconnect_on_http_error=%7%4xx,5xx,reconnect_delay_max=30";

/// All a file may have the player open: no udp, rtp, proxy nor local file.
const PROTOCOLS: &str = "protocol_whitelist=%30%http,https,tcp,tls,crypto,data";

fn net_options() -> String {
    format!("{RECONNECT},{PROTOCOLS}")
}

/// Observation groups: what the player follows, and what the statistics panel shows.
const PLAYBACK: u64 = 1;
const HEALTH: u64 = 2;
const FOLLOWED: [&str; 5] = ["time-pos", "duration", "pause", "seeking", "paused-for-cache"];
/// What the UI's picture is drawn around: the subtitles, then the video's shape.
const AROUND: [&str; 15] = [
    "sid",
    "current-tracks/sub/codec",
    "sub-start",
    "sub-end",
    "sub-text",
    "sub-pos",
    "sub-font-size",
    "sub-color",
    "sub-back-color",
    "sub-outline-size",
    "sub-margin-y",
    "video-params/dw",
    "video-params/dh",
    "panscan",
    "track-list/count",
];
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
/// What a TV stays black for after its rate changed: the film waits for it.
const RESYNC: Duration = Duration::from_secs(2);

/// A file's place in mpv's playlist.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Entry {
    /// Its `loadfile` is still queued, under this number.
    Asked(u64),
    Id(i64),
}

impl Entry {
    const NONE: Self = Self::Id(-1);

    fn answer(&mut self, request: u64, id: i64) {
        if *self == Self::Asked(request) {
            *self = Self::Id(id);
        }
    }
}

/// Hands mpv's answer to the entry that waits for it; true when the file that should play was refused.
fn answer(entry: &mut Entry, chained: &mut Option<Entry>, request: u64, id: i64) -> bool {
    let waited = *entry == Entry::Asked(request);
    entry.answer(request, id);
    chained.iter_mut().for_each(|c| c.answer(request, id));
    waited && id < 0
}

/// An audio or subtitle track of the file, as mpv lists it.
pub struct Track {
    pub id: i64,
    pub language: Option<String>,
    pub title: String,
    pub channels: i64,
    pub selected: bool,
}

pub struct Video {
    /// What `new` was given to keep of a stream, ahead and behind, on a box.
    demuxer: (String, String),
    mpv: Rc<Mpv>,
    surface: Rc<Surface>,
    /// The subtitle file to show once mpv has it.
    wanted: RefCell<Option<String>>,
    /// The last values of [`AROUND`].
    around: RefCell<[Option<String>; AROUND.len()]>,
    /// The box's display; `None` in a window.
    screen: Option<Screen>,
    hide: Timer,
    /// Holds the film while the TV takes its rate.
    settle: Timer,
    /// Stops a film closed in a window, once the page covers it.
    late: Timer,
    watching: Cell<bool>,
    /// The margins place the plain subtitles.
    style: Cell<SubtitleStyle>,
    /// The subtitle picked is plain text, which the margins move.
    plain: Cell<bool>,
    /// The formats sent undecoded, and whether the speed stops that for now.
    spdif: RefCell<String>,
    resampled: Cell<bool>,
    /// The comfort filters, and whether music plays, which goes without them.
    filters: RefCell<String>,
    music: Cell<bool>,
    /// What mpv was last told: telling it again would cut the sound.
    mix: RefCell<Option<Mix>>,
    jumps: Jumps,
    stemmed: Option<stems::Stemmed>,
    /// The last `load`'s; events of any other are dropped.
    entry: Entry,
    /// The entry chained behind it.
    chained: Option<Entry>,
    /// The entry whose turn came was refused.
    refused: bool,
    /// Where the file last broke off.
    broke: Option<f64>,
    current: bool,
    ready: bool,
    /// A position asked for that no picture or sound has come from yet.
    sought: bool,
    last: Position,
    /// What was last loaded, to load it again when the screen changes.
    loaded: Option<Load>,
    /// Fill the screen.
    zoom: Cell<bool>,
    away: Away,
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
        let net = net_options();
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
            // Opens a chained file before the current one ends.
            ("prefetch-playlist", "yes"),
            // Off by default, and the address carries a token.
            ("tls-verify", "yes"),
            ("demuxer-lavf-o", &net),
            ("stream-lavf-o", &net),
        ];
        if screen.as_ref().is_some_and(Screen::layered) {
            options.extend([
                ("hwdec", "drm,v4l2m2m"),
                ("gpu-hwdec-interop", "drmprime-overlay"),
                ("drm-drmprime-video-plane", "primary"),
                // mpv calls every Dolby Vision picture PQ; the plane shows its base layer, HLG on an iPhone.
                ("vf", "format:dolbyvision=no"),
            ]);
        } else if screen.is_some() {
            options.extend([
                ("hwdec", "vaapi,vaapi-copy"),
                ("gpu-hwdec-interop", "vaapi"),
                // The GPU also brings HDR down to SDR, which the simple way of drawing cannot.
                ("gpu-dumb-mode", "auto"),
            ]);
        } else {
            options.push(("hwdec", "auto-safe"));
        }
        if screen.is_some() {
            options.extend([
                ("gpu-shader-cache", "no"),
                // mpv's default keeps 200 MiB of stream.
                ("demuxer-max-bytes", demuxer.0),
                ("demuxer-max-back-bytes", demuxer.1),
            ]);
        }
        #[cfg(feature = "dev")]
        let socket = std::env::var("FLIKS_TV_MPV_SOCKET").ok();
        #[cfg(feature = "dev")]
        options.extend(socket.as_deref().map(|path| ("input-ipc-server", path)));
        let mpv = Rc::new(Mpv::new(&options)?);
        mpv.on_wakeup(notify);
        FOLLOWED.iter().chain(&AROUND).for_each(|name| mpv.observe(PLAYBACK, name));
        let surface = match &screen {
            Some(screen) => screen.show_video(mpv.clone()).map_err(|e| e.to_string())?,
            None => underlay::attach(window, mpv.clone())?,
        };
        let (hide, watching, style, plain) = (Timer::default(), Cell::new(false), Cell::default(), Cell::default());
        let (spdif, resampled) = (RefCell::default(), Cell::new(false));
        let mut away = Away::default();
        away.held = screen.as_ref().is_some_and(|s| !s.plugged());
        Ok(Self {
            demuxer: (demuxer.0.into(), demuxer.1.into()),
            mpv,
            surface,
            screen,
            hide,
            settle: Timer::default(),
            late: Timer::default(),
            watching,
            style,
            plain,
            spdif,
            wanted: RefCell::default(),
            around: RefCell::default(),
            resampled,
            filters: RefCell::default(),
            music: Cell::new(false),
            mix: RefCell::default(),
            jumps: Jumps::default(),
            stemmed: None,
            entry: Entry::NONE,
            chained: None,
            refused: false,
            broke: None,
            current: false,
            ready: false,
            sought: false,
            last: Position::default(),
            loaded: None,
            zoom: Cell::new(false),
            away,
        })
    }

    /// A live channel can be gone back in only as far as the player holds it: as much behind as ahead.
    pub fn time_shift(&self, on: bool) {
        if self.screen.is_none() {
            return;
        }
        let mib = |size: &str| size.trim_end_matches("MiB").parse().unwrap_or(0);
        let half = format!("{}MiB", (mib(&self.demuxer.0) + mib(&self.demuxer.1)) / 2);
        let (ahead, behind) = if on { (&half, &half) } else { (&self.demuxer.0, &self.demuxer.1) };
        self.mpv.command(&["set", "demuxer-max-bytes", ahead]);
        self.mpv.command(&["set", "demuxer-max-back-bytes", behind]);
    }

    /// The seconds that can be gone to without asking the server again.
    pub fn cached(&self) -> Option<(f64, f64)> {
        cached(&self.mpv.ask("demuxer-cache-state")?, self.position().seconds)
    }

    /// `kind` is `audio` or `sub`.
    pub fn tracks(&self, kind: &str) -> Vec<Track> {
        let count: usize = self.mpv.ask("track-list/count").and_then(|c| c.parse().ok()).unwrap_or(0);
        let track = |i| {
            let get = |key: &str| self.mpv.ask(&format!("track-list/{i}/{key}"));
            (get("type")? == kind).then_some(())?;
            Some(Track {
                id: get("id")?.parse().ok()?,
                language: get("lang"),
                title: get("title").unwrap_or_default(),
                channels: get("demux-channel-count").and_then(|c| c.parse().ok()).unwrap_or(0),
                selected: get("selected").is_some_and(|s| s == "yes"),
            })
        };
        (0..count).filter_map(track).collect()
    }

    /// Plays this track of the list, by `aid` or `sid`; `None` is no track.
    pub fn pick(&self, property: &str, id: Option<i64>) {
        if property == "sid" {
            self.plain.set(id.is_some());
            self.place_subtitles();
            self.surface.captions.set(id.is_some());
        }
        self.mpv.command(&["set", property, &id.map_or_else(|| "no".into(), |i| i.to_string())]);
    }

    /// Leaves a film for good: the screen's rate goes back at once, and nothing waits for mpv.
    pub fn close(&mut self) {
        self.release();
        if self.layered() || !self.surface.active.get() {
            return self.halt();
        }
        // The film is drawn with the UI: it stays, paused, under the page as it arrives.
        self.pause(true);
        self.forget();
        let (mpv, surface) = (self.mpv.clone(), self.surface.clone());
        self.late.start(TimerMode::SingleShot, fliks_screen::MOVE, move || {
            surface.active.set(false);
            mpv.command(&["stop"]);
        });
    }

    /// Stops the file and keeps the screen's rate: another one follows, or the player stays.
    pub fn halt(&mut self) {
        self.forget();
        self.surface.active.set(false);
        self.mpv.command(&["stop"]);
    }

    fn release(&self) {
        if let Some(screen) = &self.screen {
            screen.film(None);
        }
    }

    fn forget(&mut self) {
        (self.entry, self.chained, self.current, self.ready, self.broke) = (Entry::NONE, None, false, false, None);
        self.refused = false;
        self.loaded = None;
        self.jumps.cancel();
        self.away.stop();
        self.settle.stop();
    }

    /// Asks the screen for the film's rate and HDR signal, and holds the film while it changes.
    fn match_rate(&mut self) {
        let Some(screen) = &self.screen else { return };
        // Asked of mpv: they are not among the followed values. "out" is after the filters.
        let rate = self.mpv.ask("container-fps").and_then(|v| v.parse().ok());
        let transfer = match self.mpv.ask("video-out-params/gamma").as_deref() {
            Some("pq") => Some(Transfer::Pq),
            Some("hlg") => Some(Transfer::Hlg),
            _ => None,
        };
        let signal = transfer.map(|transfer| {
            let light = match transfer {
                Transfer::Pq => light(|name| self.mpv.ask(name)?.parse().ok()),
                // HLG has no mastering values of its own.
                Transfer::Hlg => [0; 4],
            };
            Signal { transfer, light }
        });
        if !screen.film(Some((rate, signal))) || self.position().paused {
            return;
        }
        self.set_paused(true);
        let mpv = self.mpv.clone();
        self.settle.start(TimerMode::SingleShot, RESYNC, move || {
            mpv.expect("pause", "no".into());
            mpv.command(&["set", "pause", "no"]);
        });
    }

    /// The TV was plugged in, pulled out or swapped.
    pub fn display(&mut self, display: Display) {
        if !display.plugged {
            let playing = self.surface.active.get() && (self.settle.running() || !self.position().paused);
            if self.away.leave(playing, Instant::now()) {
                self.settle.stop();
                self.pause(true);
            }
            return;
        }
        let resume = self.away.back(Instant::now());
        if display.video_reset
            && self.surface.active.get()
            && let Some(load) = self.loaded.clone()
        {
            let at = self.position();
            self.load(&Load { start: at.seconds, paused: at.paused && !resume, ..load });
        } else if resume {
            self.set_paused(false);
        }
    }

    /// An output that lost its screen, or whose clock changed, stays silent until it is opened again.
    pub fn reload_sound(&self) {
        self.mpv.command(&["ao-reload"]);
    }

    fn pause(&mut self, paused: bool) {
        self.last.paused = paused;
        self.mpv.expect("pause", if paused { "yes" } else { "no" }.into());
        self.mpv.command(&["set", "pause", if paused { "yes" } else { "no" }]);
    }

    pub fn set_volume(&self, level: Level) {
        self.mpv.command(&["set", "volume", &level.value.to_string()]);
        self.mpv.command(&["set", "mute", if level.muted { "yes" } else { "no" }]);
    }

    /// Whether the sound goes to the amplifier as it is, which no level here changes. Asks the player.
    pub fn sends_sound_raw(&self) -> bool {
        raw(self.mpv.ask("audio-out-params/format").as_deref())
    }

    /// Where the sound goes and how: a film goes on while it moves.
    pub fn set_sound(&self, mix: Mix) {
        if self.mix.borrow().as_ref() == Some(&mix) {
            return;
        }
        let delay = format!("{:.3}", mix.delay);
        for (name, value) in [("audio-device", mix.device.as_str()), ("audio-channels", mix.channels), ("audio-delay", &delay)] {
            self.mpv.command(&["set", name, value]);
        }
        self.spdif.replace(mix.spdif.clone());
        self.passthrough();
        self.filters.replace(mix.filters.clone());
        self.filter();
        self.mix.replace(Some(mix));
    }

    /// The one writer of `af`: a film's filters, or the karaoke blend over the music.
    fn filter(&self) {
        let (filters, blend) = (self.filters.borrow(), self.blend());
        let film = if self.music.get() { "" } else { &filters };
        self.mpv.command(&["set", "af", blend.as_deref().unwrap_or(film)]);
    }

    pub fn set_subtitle_style(&self, style: &SubtitleStyle) {
        self.style.set(*style);
        style.properties().iter().for_each(|(name, value)| self.mpv.command(&["set", name, value]));
        self.place_subtitles();
    }

    /// Sticky: styled text and pictures stay where their author put them.
    fn place_subtitles(&self) {
        self.mpv.command(&["set", "sub-pos", &self.style.get().sub_pos(self.plain.get()).to_string()]);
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
        self.zoom.set(fill);
        self.mpv.command(&["set", "panscan", if fill { "1" } else { "0" }]);
        self.cut_bars();
    }

    /// Only when filling: the picture is right with its bars, whatever the video plane makes of a crop.
    fn cut_bars(&self) {
        let crop = self.loaded.as_ref().and_then(|l| l.crop).filter(|_| self.zoom.get());
        self.mpv.command(&["set", "video-crop", &video_crop(crop)]);
    }

    fn go(&mut self, seconds: f64, how: &str) {
        (self.last.seconds, self.sought) = (seconds, true);
        self.mpv.expect("time-pos", seconds.to_string());
        self.mpv.command(&["seek", &format!("{seconds:.3}"), how]);
    }

    /// Pixels in a second of film, when the Pi's H.264 decoder has it: it is slow to reach a place.
    fn slow_load(&self) -> Option<f64> {
        self.screen.as_ref()?;
        (self.mpv.ask("hwdec-current")? == "v4l2m2m").then_some(())?;
        let number = |name| self.mpv.ask(name)?.parse::<f64>().ok();
        Some(number("video-params/w")? * number("video-params/h")? * number("container-fps")?)
    }

    fn layered(&self) -> bool {
        self.screen.as_ref().is_some_and(Screen::layered)
    }

    pub fn on_box(&self) -> bool {
        self.screen.is_some()
    }

    /// Takes in mpv's news; true when the player has events to act on.
    pub fn drain(&self) -> bool {
        let happened = self.mpv.drain();
        let around = AROUND.map(|name| self.mpv.get(name));
        if *self.around.borrow() != around {
            if let Some(sid) = &around[0] {
                self.surface.captions.set(moving_subtitle(sid, around[1].as_deref()));
            }
            self.surface.changed();
            *self.around.borrow_mut() = around;
            // A file asked for may have come.
            let wanted = self.wanted.take();
            *self.wanted.borrow_mut() = wanted.filter(|name| !show_file(&self.mpv, name));
        }
        happened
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

    /// Out of film while playing: not a load, nor a jump.
    pub fn stalled(&self) -> bool {
        let is = |p| self.mpv.get(p).is_some_and(|v| v == "yes");
        self.ready && !is("seeking") && is("paused-for-cache")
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

/// The stretch of `demuxer-cache-state` that holds `at`, else the last one.
fn cached(state: &str, at: f64) -> Option<(f64, f64)> {
    let state: serde_json::Value = serde_json::from_str(state).ok()?;
    let ranges = state["seekable-ranges"].as_array()?;
    let ends = |r: &serde_json::Value| Some((r["start"].as_f64()?, r["end"].as_f64()?));
    let around = |&(start, end): &(f64, f64)| (start..=end).contains(&at);
    ranges.iter().filter_map(ends).find(around).or_else(|| ranges.last().and_then(ends))
}

/// mpv's `video-crop`; empty shows the whole picture.
fn video_crop(crop: Option<Crop>) -> String {
    crop.map_or_else(String::new, |c| format!("{}x{}+{}+{}", c.width, c.height, c.x, c.y))
}

/// mpv names a bitstream format `spdif-ac3`, `spdif-dtshd`…
fn raw(format: Option<&str>) -> bool {
    format.is_some_and(|f| f.starts_with("spdif"))
}

/// A subtitle file made to look like a playlist opens nothing either. It is not selected: `sub-add`
/// runs beside the other commands, and would take over an order given after it.
fn add_subtitle(mpv: &Mpv, url: &str, name: &str) {
    mpv.command(&["set", "access-references", "no"]);
    mpv.command(&["sub-add", url, "auto", name]);
}

/// The name a subtitle file is added under: its address without the token.
fn file_name(url: &str) -> &str {
    url.split('?').next().unwrap_or(url)
}

/// Shows the file added under `name`; false while it is not there.
fn show_file(mpv: &Mpv, name: &str) -> bool {
    let count: usize = mpv.ask("track-list/count").and_then(|c| c.parse().ok()).unwrap_or(0);
    let id = (0..count).find_map(|i| {
        let get = |key: &str| mpv.ask(&format!("track-list/{i}/{key}"));
        (get("type")? == "sub" && get("title")? == name).then(|| get("id"))?
    });
    id.inspect(|id| mpv.command(&["set", "sid", id])).is_some()
}

/// mpv's options for one file.
fn options(load: &Load) -> String {
    let mut options = format!("sid=no,pause={}", if load.paused { "yes" } else { "no" });
    // A file made to look like a playlist opens nothing; the server's own playlists are followed.
    // Always written: a subtitle of the file before turned it off.
    options += if load.direct { ",access-references=no" } else { ",access-references=yes" };
    // For the subtitles added later too; its length first, so that nothing in it splits the list.
    if let Some(host) = &load.host {
        let header = format!("Host: {host}");
        options += &format!(",http-header-fields=%{}%{header}", header.len());
    }
    // Even to 0 it is a seek, which drops the end of the track a chained one follows.
    if load.start > 0.0 {
        // No demuxer offset: it asks for a segment before the transcode's start, where opening stalls.
        options += &format!(",start={:.3}", load.start);
    }
    // Keeps the matching audio rendition across reconfigurations.
    if let Some(language) = load.audio_language.as_deref().filter(|l| l.bytes().all(|b| b.is_ascii_lowercase())) {
        options += &format!(",alang={language}");
    }
    if let Some(level) = load.music {
        // A cover inside the file would open as a picture.
        options += &format!(",vid=no,volume-gain={level:.2}");
    }
    options
}

impl Player for Video {
    fn load(&mut self, load: &Load) {
        self.late.stop();
        self.settle.stop();
        self.music.set(load.music.is_some());
        // The file to come has no stems.
        self.stemmed = None;
        self.filter();
        self.loaded = Some(load.clone());
        self.cut_bars();
        let paused = self.away.load(load.music.is_none(), load.paused);
        let options = options(&Load { paused, ..load.clone() });
        self.entry = Entry::Asked(self.mpv.load(&["loadfile", &load.url, "replace", "-1", &options]));
        (self.chained, self.refused) = (None, false);
        (self.current, self.ready, self.sought) = (false, false, true);
        self.jumps = Jumps::default();
        self.last = Position { seconds: load.start, duration: 0.0, paused };
        self.surface.active.set(load.music.is_none());
    }

    fn line_up(&mut self, load: Option<&Load>) {
        // Keeps the current file only.
        self.mpv.command(&["playlist-clear"]);
        self.chained = load.map(|load| Entry::Asked(self.mpv.load(&["loadfile", &load.url, "append-play", "-1", &options(load)])));
    }

    /// With no TV the film stays paused: this then says whether it plays once the TV is back.
    fn set_paused(&mut self, paused: bool) {
        // Held while the TV changes rate: it plays when that is over.
        if !paused && self.settle.running() {
            return;
        }
        self.settle.stop();
        let paused = self.away.set_paused(self.surface.active.get(), paused);
        self.pause(paused);
    }

    fn seek(&mut self, seconds: f64) {
        let from = self.position().seconds;
        match self.ready.then(|| self.slow_load()).flatten() {
            Some(load) => {
                self.jumps.begin(from, seconds, load, Instant::now());
                self.go(seconds, "absolute+keyframes");
            }
            None => self.seek_exact(seconds),
        }
    }

    fn seek_exact(&mut self, seconds: f64) {
        self.jumps.cancel();
        self.go(seconds, "absolute+exact");
    }

    fn stop(&mut self) {
        self.halt();
        self.release();
    }

    fn set_audio(&mut self, index: usize) {
        self.mpv.command(&["set", "aid", &(index + 1).to_string()]);
    }

    fn set_subtitle(&mut self, source: Option<&SubtitleSource>, plain: bool) {
        self.plain.set(plain);
        self.place_subtitles();
        // Off is taken from mpv, once the line is gone.
        if source.is_some() {
            self.surface.captions.set(true);
        }
        // The last order wins over a file still on its way.
        self.wanted.replace(None);
        match source {
            None => self.mpv.command(&["set", "sid", "no"]),
            Some(SubtitleSource::Url(url)) => {
                let name = file_name(url);
                if !show_file(&self.mpv, name) {
                    add_subtitle(&self.mpv, url, name);
                    self.wanted.replace(Some(name.into()));
                }
            }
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
        let paused = self.mpv.get("pause").map(|p| p == "yes");
        let seconds = self.jumps.target().or_else(|| self.mpv.number("time-pos"));
        let mut position = told(self.last, seconds, self.mpv.number("duration"), paused);
        // Held for the TV's rate change, not paused by anyone.
        position.paused &= !self.settle.running();
        position
    }

    fn seeking(&self) -> bool {
        self.sought
    }

    fn poll(&mut self) -> Option<PlayerEvent> {
        if self.ready {
            self.last = self.position();
        }
        if std::mem::take(&mut self.refused) {
            return Some(PlayerEvent::Failed);
        }
        while let Some(happened) = self.mpv.next() {
            match happened {
                Happened::Loaded { request, entry } => {
                    if answer(&mut self.entry, &mut self.chained, request, entry) {
                        (self.current, self.ready, self.sought) = (false, false, false);
                        return Some(PlayerEvent::Failed);
                    }
                }
                Happened::Started(entry) => self.current = self.entry == Entry::Id(entry),
                Happened::Restarted if self.current => {
                    let seeking = self.mpv.ask("seeking");
                    let at = self.mpv.ask("time-pos").and_then(|v| v.parse().ok());
                    let data_to = self.mpv.data_to();
                    let place = (&mut self.jumps, &mut self.last, &mut self.sought);
                    match restarted(place, seeking.as_deref(), at, data_to, Instant::now()) {
                        Restart::GoOn(to) => self.go(to, "absolute+exact"),
                        // The observed value may still be the one asked for.
                        Restart::Shows(at) => self.mpv.expect("time-pos", at.to_string()),
                        Restart::Nothing => {}
                    }
                    if self.ready {
                        continue;
                    }
                    self.ready = true;
                    // The TV left while this was loading.
                    if self.away.held {
                        self.pause(true);
                    }
                    let number = |name| self.mpv.ask(name).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
                    let size = (number("video-params/w") as u32, number("video-params/h") as u32);
                    let turn = turn(number("video-params/rotate"), size);
                    if let Some(screen) = self.screen.as_ref().filter(|s| s.layered() && turn != Turn::Plane) {
                        if turn == Turn::Never {
                            self.mpv.command(&["stop"]);
                            (self.current, self.ready) = (false, false);
                            return Some(PlayerEvent::Unplayable);
                        }
                        screen.draw_on_gpu();
                    }
                    self.match_rate();
                    return Some(PlayerEvent::Ready);
                }
                Happened::Finished { entry, failed, left } if self.entry == Entry::Id(entry) => {
                    self.jumps = Jumps::default();
                    let cut = broke_off(self.last, !self.surface.active.get(), self.broke);
                    self.broke = cut.then_some(self.last.seconds);
                    let opened = self.ready;
                    (self.current, self.ready) = (false, false);
                    let next = self.chained.take();
                    let unshown = std::mem::take(&mut self.sought);
                    let end = ending(self.surface.active.get(), failed, opened, unshown, cut, left);
                    if end != PlayerEvent::Ended {
                        // The session opens this file again: the chained one must not start.
                        next.inspect(|_| self.mpv.command(&["stop"]));
                        return Some(end);
                    }
                    if self.stemmed.take().is_some() {
                        self.filter();
                    }
                    if let Some(next) = next {
                        (self.entry, self.last) = (next, Position::default());
                        // mpv refused it: nothing will start.
                        self.refused = next == Entry::NONE;
                    }
                    return Some(PlayerEvent::Ended);
                }
                _ => {}
            }
        }
        None
    }
}

/// Who shows a picture of this rotation and size.
#[derive(Debug, PartialEq)]
enum Turn {
    Plane,
    Gpu,
    Never,
}

/// The video plane cannot turn a picture, and the GPU keeps up with a turned one up to 1080p only.
fn turn(degrees: f64, (width, height): (u32, u32)) -> Turn {
    match (degrees == 0.0, width * height <= 1920 * 1080) {
        (true, _) => Turn::Plane,
        (false, true) => Turn::Gpu,
        (false, false) => Turn::Never,
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        if let Some(screen) = &self.screen {
            screen.close_video();
        }
    }
}

/// The film's mastering values as [`Signal::light`] takes them.
fn light(value: impl Fn(&str) -> Option<f64>) -> [u16; 4] {
    let [max, min, cll, fall] =
        ["max-luma", "min-luma", "max-cll", "max-fall"].map(|n| value(&format!("video-out-params/{n}")).unwrap_or(0.0));
    // mpv puts PQ's own ceiling where the film says nothing.
    let max = if max < 9999.0 { max } else { 0.0 };
    [max, min * 10000.0, cll, fall].map(|v| v.round() as u16)
}

/// Styled text moves within a line; the other kinds change only when mpv says so.
fn moving_subtitle(sid: &str, codec: Option<&str>) -> bool {
    sid != "no" && matches!(codec, None | Some("ass" | "ssa"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cache_in_use_is_the_one_that_holds_the_place() {
        let state = r#"{"seekable-ranges":[{"start":0.0,"end":10.0},{"start":20.0,"end":40.0}]}"#;
        assert_eq!(cached(state, 5.0), Some((0.0, 10.0)));
        assert_eq!(cached(state, 15.0), Some((20.0, 40.0)));
        assert_eq!(cached("{}", 5.0), None);
    }

    #[test]
    fn a_refused_load_is_a_failure_and_not_a_wait() {
        let (mut entry, mut chained) = (Entry::Asked(1), Some(Entry::Asked(2)));
        assert!(!answer(&mut entry, &mut chained, 2, -1), "the chained one waits for its turn");
        assert_eq!((entry, chained), (Entry::Asked(1), Some(Entry::NONE)));
        assert!(answer(&mut entry, &mut chained, 1, -1));
        assert!(!answer(&mut Entry::Asked(3), &mut None, 3, 7));
    }

    #[test]
    fn the_bars_are_cut_as_mpv_writes_a_crop() {
        assert_eq!(video_crop(Some(Crop { width: 1920, height: 800, x: 0, y: 140 })), "1920x800+0+140");
        assert_eq!(video_crop(None), "");
    }

    #[test]
    fn only_a_bitstream_is_beyond_the_level() {
        assert!(raw(Some("spdif-ac3")) && raw(Some("spdif-dtshd")));
        assert!(!raw(Some("s16")) && !raw(None));
    }

    /// A server that says `body` with `HOST` as itself at `/film` and `/sub.m3u8`, and notes what is asked.
    fn server(body: &'static str) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = server.local_addr().unwrap().to_string();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (log, host) = (seen.clone(), at.clone());
        std::thread::spawn(move || {
            for mut stream in server.incoming().flatten() {
                let head: Vec<_> = BufReader::new(&stream).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
                let path = head.first().and_then(|l| l.split(' ').nth(1)).unwrap_or_default().to_string();
                // Asked by another name than its address: logged with it.
                let named = head.iter().find_map(|l| l.strip_prefix("Host: ").filter(|h| *h != host));
                let body = match path.as_str() {
                    "/film" | "/sub.m3u8" => body.replace("HOST", &host),
                    _ => String::new(),
                };
                log.lock().unwrap().push(named.map_or_else(|| path.clone(), |h| format!("{path} {h}")));
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        (at, seen)
    }

    /// Opens `url` as the app does.
    fn open(url: String, direct: bool) -> Mpv {
        open_as(url, direct, None)
    }

    fn open_as(url: String, direct: bool, host: Option<&str>) -> Mpv {
        let net = net_options();
        let options_of_mpv = [("config", "no"), ("load-scripts", "no"), ("ytdl", "no"), ("vo", "null"), ("ao", "null")];
        let lavf = [("demuxer-lavf-o", net.as_str()), ("stream-lavf-o", net.as_str())];
        let mpv = Mpv::new(&[options_of_mpv.as_slice(), &lavf].concat()).unwrap();
        let load =
            Load { url, host: host.map(Into::into), start: 0.0, paused: false, audio_language: None, music: None, direct, crop: None };
        // CI's libmpv predates the index argument of the box's.
        let old = mpv.ask("mpv-version").is_some_and(|v| v.split('.').nth(1).is_some_and(|minor| minor < "38"));
        let options = options(&load);
        let mut command = vec!["loadfile", &load.url, "replace", "-1", &options];
        if old {
            command.remove(3);
        }
        mpv.load(&command);
        mpv
    }

    /// Ten seconds of silence, as 8 kHz bytes.
    fn silence() -> Vec<u8> {
        let mut wav = b"RIFF\xa4\x38\x01\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data\x80\x38\x01\0".to_vec();
        wav.resize(wav.len() + 80_000, 128);
        wav
    }

    /// Drained as the app does: mpv holds each file open until then.
    fn run(mpv: &Mpv) {
        for _ in 0..40 {
            mpv.drain();
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The paths mpv asked of a server while opening `file`.
    fn asked(direct: bool, file: &'static str) -> Vec<String> {
        let (at, seen) = server(file);
        let mpv = open(format!("http://{at}/film"), direct);
        run(&mpv);
        drop(mpv);
        seen.lock().unwrap().clone()
    }

    #[test]
    fn a_subtitle_posing_as_a_playlist_opens_nothing_in_a_converted_film() {
        let (at, seen) = server("#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\nhttp://HOST/named.vtt\n#EXT-X-ENDLIST\n");
        // A film that plays: ten seconds of silence, as 8 kHz bytes.
        let film = std::env::temp_dir().join(format!("fliks-silence-{}.wav", std::process::id()));
        std::fs::write(&film, silence()).unwrap();
        let mpv = open(film.to_string_lossy().into_owned(), false);
        run(&mpv);
        let named = || seen.lock().unwrap().iter().any(|p| p == "/named.vtt");
        let url = format!("http://{at}/sub.m3u8");
        add_subtitle(&mpv, &url, "sub");
        run(&mpv);
        assert!(!named(), "followed");
        // The same file does name an address.
        mpv.command(&["set", "access-references", "yes"]);
        mpv.command(&["sub-add", &url, "select"]);
        run(&mpv);
        assert!(named(), "the test proves nothing");
        std::fs::remove_file(film).unwrap();
    }

    #[test]
    fn a_file_posing_as_a_playlist_opens_nothing_and_the_server_playlists_still_play() {
        let hls = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\nhttp://HOST/segment.ts\n#EXT-X-ENDLIST\n";
        let list = "#EXTM3U\nhttp://HOST/other\n";
        for (file, named) in [(hls, "/segment.ts"), (list, "/other")] {
            assert!(!asked(true, file).iter().any(|p| p == named), "{named} followed");
            assert!(asked(false, file).iter().any(|p| p == named), "{named} not followed");
        }
    }

    #[test]
    fn a_server_reached_by_its_address_is_asked_by_its_name() {
        let (at, seen) = server("#EXTM3U\n");
        run(&open_as(format!("http://{at}/film"), false, Some("fliks.local:4848")));
        // A subtitle added to a film that plays gets it too.
        let film = std::env::temp_dir().join(format!("fliks-named-{}.wav", std::process::id()));
        std::fs::write(&film, silence()).unwrap();
        let mpv = open_as(film.to_string_lossy().into_owned(), false, Some("fliks.local:4848"));
        run(&mpv);
        add_subtitle(&mpv, &format!("http://{at}/sub.m3u8"), "sub");
        run(&mpv);
        let seen = seen.lock().unwrap();
        for asked in ["/film fliks.local:4848", "/sub.m3u8 fliks.local:4848"] {
            assert!(seen.iter().any(|p| p == asked), "{asked} missing from {seen:?}");
        }
        std::fs::remove_file(film).unwrap();
    }

    #[test]
    fn a_subtitle_file_is_shown_only_when_asked_and_added_once() {
        let dir = std::env::temp_dir().join(format!("fliks-sub-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (film, sub) = (dir.join("film.wav"), dir.join("full.srt"));
        std::fs::write(&film, silence()).unwrap();
        std::fs::write(&sub, "1\n00:00:00,000 --> 00:00:09,000\nLine\n").unwrap();
        let mpv = open(film.to_string_lossy().into_owned(), false);
        run(&mpv);
        assert!(!show_file(&mpv, "full"), "not there");
        add_subtitle(&mpv, &sub.to_string_lossy(), "full");
        run(&mpv);
        assert_eq!(mpv.ask("sid").as_deref(), Some("no"), "its arrival selects nothing");
        assert!(show_file(&mpv, "full"));
        run(&mpv);
        assert_eq!(mpv.ask("sid").as_deref(), Some("1"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_a_subtitle_that_may_move_is_drawn_at_each_frame() {
        assert!(moving_subtitle("1", Some("ass")));
        assert!(moving_subtitle("1", None), "not known yet");
        assert!(!moving_subtitle("1", Some("subrip")));
        assert!(!moving_subtitle("1", Some("hdmv_pgs_subtitle")));
        assert!(!moving_subtitle("no", Some("ass")));
    }

    #[test]
    fn a_film_that_says_nothing_of_its_light_gets_none_made_up() {
        let said = |values: [f64; 4]| {
            light(move |name| ["max-luma", "min-luma", "max-cll", "max-fall"].iter().position(|n| name.ends_with(n)).map(|i| values[i]))
        };
        assert_eq!(said([4000.0, 0.005, 3800.0, 400.0]), [4000, 50, 3800, 400]);
        // What mpv reports for a PQ film with no metadata.
        assert_eq!(said([10000.0, 0.000001, 0.0, 0.0]), [0; 4]);
        assert_eq!(light(|_| None), [0; 4]);
    }

    #[test]
    fn a_turned_film_leaves_the_plane() {
        assert_eq!(turn(0.0, (3840, 2160)), Turn::Plane);
        assert_eq!(turn(90.0, (1440, 1080)), Turn::Gpu);
        assert_eq!(turn(180.0, (1920, 1080)), Turn::Gpu);
        assert_eq!(turn(90.0, (3840, 2160)), Turn::Never);
    }

    fn at(seconds: f64) -> Position {
        Position { seconds, duration: 300.0, paused: false }
    }

    fn shows(seeking: Option<&str>, place: Option<f64>, data_to: Option<f64>) -> bool {
        let state = (&mut Jumps::default(), &mut at(0.0), &mut true);
        matches!(restarted(state, seeking, place, data_to, Instant::now()), Restart::Shows(_))
    }

    #[test]
    fn the_position_moves_after_a_jump_that_stays_on_the_keyframe() {
        const LOAD: f64 = 1920.0 * 1080.0 * 24.0;
        let (mut jumps, mut last, mut sought) = (Jumps::default(), at(0.0), true);
        let start = Instant::now();
        let soon = start + Duration::from_millis(100);
        // The first jump goes on exactly and tells the decoder's pace: 3 s of film a second.
        jumps.begin(0.0, 100.0, LOAD, start);
        let state = (&mut jumps, &mut last, &mut sought);
        assert_eq!(restarted(state, Some("no"), Some(91.0), Some(120.0), soon), Restart::GoOn(100.0));
        assert!(sought && jumps.target() == Some(100.0), "nothing to tell while the exact seek runs");
        let state = (&mut jumps, &mut last, &mut sought);
        let landed = soon + Duration::from_millis(3100);
        assert_eq!(restarted(state, Some("no"), Some(100.0), Some(120.0), landed), Restart::Shows(100.0));
        // The next one would take too long: the keyframe is the place, and the film goes on from it.
        (sought, last.seconds) = (true, 200.0);
        jumps.begin(100.0, 200.0, LOAD, start);
        let state = (&mut jumps, &mut last, &mut sought);
        assert_eq!(restarted(state, Some("no"), Some(191.0), Some(220.0), soon), Restart::Shows(191.0));
        assert_eq!((jumps.target(), sought, last.seconds), (None, false, 191.0));
    }

    #[test]
    fn a_restart_past_the_data_shows_nothing() {
        assert!(shows(Some("no"), Some(2990.0), Some(3000.1)));
        assert!(!shows(Some("no"), Some(6000.0), Some(3000.3)), "past the data");
        assert!(!shows(None, None, None), "the file is gone");
        assert!(!shows(Some("no"), None, None), "nowhere");
        assert!(!shows(Some("yes"), Some(10.0), None), "another seek waits");
        assert!(!shows(Some("no"), Some(10.0), None), "no data known");
        assert!(shows(Some("no"), Some(10.0), Some(12.0)));
    }

    #[test]
    fn a_restart_on_the_last_picture_is_that_place_and_no_end_of_film() {
        // Cut at 180 s of 300: asked for 290, mpv restarts on its last picture.
        let (mut last, mut sought) = (at(290.0), true);
        let state = (&mut Jumps::default(), &mut last, &mut sought);
        assert_eq!(restarted(state, Some("no"), Some(179.9), Some(180.0), Instant::now()), Restart::Shows(179.9));
        assert_eq!((last.seconds, sought), (179.9, false), "the place asked is told to nobody");
        let left = Left { stream_pos: Some(995), file_size: Some(1000), data_to: Some(180.0) };
        let cut = broke_off(last, false, None);
        let end = ending(true, false, true, sought, cut, left);
        assert_eq!(end, PlayerEvent::Unreached { read: Some(true), data_to: Some(180.0) });
    }

    #[test]
    fn a_file_closing_with_no_length_left_is_judged_on_the_last_one() {
        let closing = told(at(178.8), Some(178.8), None, None);
        assert_eq!(closing.duration, 300.0);
        assert!(broke_off(closing, false, None), "not the end of the film");
    }

    #[test]
    fn a_film_that_runs_out_before_the_position_asked_for_has_not_ended() {
        let left = |stream_pos, file_size| Left { stream_pos, file_size, data_to: Some(199.0) };
        let (all, part, unknown) = (left(Some(995), Some(1000)), left(Some(10), Some(900 << 20)), left(None, None));
        let unreached = |read| PlayerEvent::Unreached { read, data_to: Some(199.0) };
        assert_eq!(ending(true, false, true, true, true, all), unreached(Some(true)));
        assert_eq!(ending(true, false, true, true, false, part), unreached(Some(false)), "broken off");
        assert_eq!(ending(true, true, true, true, true, unknown), unreached(None), "gone");
        assert_eq!(ending(true, true, true, true, true, left(Some(9_600_000), Some(0))), unreached(None), "refused");
        assert_eq!(ending(true, true, true, true, true, left(Some(995), Some(10))), unreached(None), "under the place");
        assert_eq!(ending(true, true, false, true, true, all), PlayerEvent::Failed, "never opened: the server's to explain");
        assert_eq!(ending(true, false, true, false, true, all), unreached(Some(true)), "short, though it showed");
        assert_eq!(ending(true, false, true, false, false, all), PlayerEvent::Ended);
        assert_eq!(ending(false, false, true, false, true, all), PlayerEvent::Failed, "a song");
    }

    #[test]
    fn a_song_with_a_wrong_length_ends_where_it_stops_twice() {
        let at = |seconds| Position { seconds, duration: 130.0, paused: false };
        assert!(broke_off(at(40.0), true, None) && !broke_off(at(40.1), true, Some(40.0)));
        assert!(broke_off(at(60.0), true, Some(40.0)), "it went on");
        assert!(broke_off(at(40.1), false, Some(40.0)), "a film");
        assert!(!broke_off(at(125.0), true, None));
    }
}
