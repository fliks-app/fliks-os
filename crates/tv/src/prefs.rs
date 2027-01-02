//! What the user chose on this box, next to the session file.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;

use fliks_core::api::{Client, ZoneEntry};
use fliks_core::{memory, tracks};
use fliks_system::audio;
use fliks_system::cec::Tuner;
use fliks_system::remotes::UserMaps;
use fliks_system::tvs::{Brand, Offer, Tv, TvApp};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The languages of the interface in the order shown, by their own names.
pub const LANGUAGES: [(&str, &str); 2] = [("en", "English"), ("fr", "Français")];

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// `fr` or `en`; the system's when never chosen.
    pub language: Option<String>,
    pub name: Option<String>,
    /// Such as `Europe/Paris`; guessed from the language when never chosen.
    pub time_zone: Option<String>,
    pub sound: audio::Choice,
    /// The TV's own remote has worked here.
    #[serde(default)]
    pub tv_remote: bool,
    /// The level of before `sound.volumes`, until the TV output takes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<u8>,
    /// The TV has answered to the volume buttons.
    pub tv_takes_volume: bool,
    /// What the web client keeps in the browser; the server stores none of it.
    #[serde(default)]
    pub playback: Playback,
    pub power: crate::app::standby::Power,
    pub tv_apps: TvApps,
    pub fire_tv: FireTv,
    /// Without `fire_tv`: the TV's own channels have one tile on the home page.
    pub channels: Option<Channels>,
    /// Of episodes and audiobooks.
    pub listening_speed: Option<f64>,
    /// How the libraries are sorted, by [`fliks_core::memory::account`].
    pub sorts: BTreeMap<String, u8>,
    /// A mode chosen by hand and the screen it was kept on; automatic when absent.
    pub resolution: Option<fliks_screen::Choice>,
    /// Off when never chosen: the TV's sound after a change of rate is not proven.
    pub match_rate: Option<bool>,
    /// The TV HDR was tried and kept on.
    pub hdr: Option<u64>,
    /// Movements off, for those they make sick; a weak board has them off anyway.
    pub reduce_motion: bool,
    /// The home page as arranged here, by [`fliks_core::memory::account`]; unused while the account holds one.
    pub home_layouts: BTreeMap<String, Vec<ZoneEntry>>,
    /// Brighter text and a thicker focus ring.
    pub contrast: bool,

    /// The administrator's password is not asked before the library is destroyed, turned off or opened to writing.
    pub without_password: bool,
    /// What a newer version wrote, kept for when it comes back.
    #[serde(flatten)]
    pub other: serde_json::Map<String, Value>,
}

impl Settings {
    /// The TV whose apps or channels are opened over the network.
    pub fn tv(&self, offer: Offer) -> Option<&Tv> {
        let fire = self.fire_tv.tv.as_ref();
        if offer == Offer::Apps { self.tv_apps.tv.as_ref().or(fire) } else { fire }
    }

    /// Those of its apps or channels the home page shows.
    pub fn shown(&self, offer: Offer) -> &Vec<TvApp> {
        if offer == Offer::Apps { &self.tv_apps.shown } else { &self.fire_tv.channels }
    }

    pub fn shown_mut(&mut self, offer: Offer) -> &mut Vec<TvApp> {
        if offer == Offer::Apps { &mut self.tv_apps.shown } else { &mut self.fire_tv.channels }
    }

    pub fn keep_tv(&mut self, tv: Tv) {
        let kept = if tv.brand == Brand::Fire { &mut self.fire_tv.tv } else { &mut self.tv_apps.tv };
        *kept = Some(tv);
    }

    /// Lets go of the TV of `offer`, not of what was chosen on it.
    pub fn drop_tv(&mut self, offer: Offer) {
        let own = offer == Offer::Apps && self.tv_apps.tv.is_some();
        *(if own { &mut self.tv_apps.tv } else { &mut self.fire_tv.tv }) = None;
    }
}

/// An LG or Samsung connected to the box, and the apps the home page shows: those of the Fire TV without one.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TvApps {
    pub tv: Option<Tv>,
    pub shown: Vec<TvApp>,
    /// The setup has offered them: it does so once.
    pub offered: bool,
}

/// The Fire TV that accepted the box, and those of its channels the home page shows.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FireTv {
    pub tv: Option<Tv>,
    pub channels: Vec<TvApp>,
}

/// The TV this was tried on, when it says which it is, and what it took.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Channels {
    pub tv: Option<u64>,
    pub way: Tuner,
}

impl Channels {
    /// A TV that is off may say nothing of itself: only another one is turned down.
    pub fn of(self, tv: Option<u64>) -> bool {
        tv.is_none() || self.tv.is_none() || tv == self.tv
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Playback {
    /// Preferred languages, by [`fliks_core::memory::account`].
    pub languages: BTreeMap<String, tracks::Prefs>,
    pub subtitles: SubtitleStyle,
    /// The quality picked in the player, for the whole box like the web's; absent is full quality.
    pub quality: Option<String>,
    pub skip_intro: bool,
    pub skip_credits: bool,
    pub next_episode: bool,
    /// Asks after episodes that chained with no key pressed.
    pub still_watching: bool,
}

impl Default for Playback {
    /// The web client's.
    fn default() -> Self {
        Self {
            languages: BTreeMap::new(),
            subtitles: SubtitleStyle::default(),
            quality: None,
            skip_intro: false,
            skip_credits: false,
            next_episode: true,
            still_watching: true,
        }
    }
}

/// Places in the tables below.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubtitleStyle {
    pub size: usize,
    pub color: usize,
    pub background: usize,
    /// In the order of [`EDGES`].
    pub edge: usize,
    /// Percent of the picture under the text.
    pub margin: u32,
    /// Percent of the picture over text placed at the top.
    pub top: u32,
}

impl Default for SubtitleStyle {
    /// The web client's on a TV.
    fn default() -> Self {
        Self { size: 4, color: 0, background: 0, edge: 1, margin: 5, top: 5 }
    }
}

pub const SIZES: [f32; 7] = [0.7, 0.85, 1.0, 1.15, 1.3, 1.6, 1.9];
pub const COLORS: [&str; 4] = ["#FFFFFF", "#FFFF00", "#00FF00", "#00FFFF"];
pub const BACKGROUNDS: [&str; 3] = ["", "#80000000", "#E6000000"];
pub const MARGIN_MAX: u32 = 20;
pub const TOP_MAX: u32 = 15;

/// None, drop shadow, outline, raised: the desktop client's outline size, outline colour, shadow offset and blur.
pub const EDGES: [(&str, &str, &str, &str); 4] =
    [("0", "#AA000000", "0", "0"), ("0.5", "#AA000000", "0", "1"), ("3", "#FF000000", "0", "0"), ("1", "#FF000000", "1", "0")];
/// The place of the raised edge, whose shadow is black.
const RAISED: usize = 3;

impl SubtitleStyle {
    /// The desktop client's mpv properties, sticky: every one is restated. `sub-scale` stays at 1, as it
    /// would also resize picture subtitles and styled ASS.
    pub fn properties(&self) -> Vec<(&'static str, String)> {
        let boxed = BACKGROUNDS.get(self.background).filter(|b| !b.is_empty());
        let color = COLORS.get(self.color).unwrap_or(&COLORS[0]);
        let (outline, outline_color, shadow, blur) = EDGES.get(self.edge).unwrap_or(&EDGES[1]);
        // mpv has one colour for the box and the shadow (`sub-shadow-color` is its alias).
        let back = boxed.map_or(if self.edge == RAISED { "#FF000000" } else { "#00000000" }, |b| b);
        vec![
            ("sub-font-size", (26.0 * SIZES.get(self.size).unwrap_or(&1.0)).round().to_string()),
            ("sub-color", (*color).into()),
            ("sub-border-style", if boxed.is_some() { "background-box" } else { "outline-and-shadow" }.into()),
            ("sub-back-color", back.into()),
            ("sub-outline-size", (*outline).into()),
            ("sub-outline-color", (*outline_color).into()),
            ("sub-shadow-offset", (*shadow).into()),
            ("sub-blur", (*blur).into()),
            ("sub-margin-y", self.margin_y().to_string()),
        ]
    }

    /// mpv's inset of both edges, in 720p pixels: 34, its default, at the default 5 %.
    fn margin_y(&self) -> u32 {
        (self.top.min(TOP_MAX) * 36 / 5).saturating_sub(2)
    }

    /// mpv's `sub-pos`: 100 is where the subtitle's author put it. It takes back what the top adds under the text.
    pub fn sub_pos(&self, plain: bool) -> u32 {
        if !plain {
            return 100;
        }
        (95 + self.top.min(TOP_MAX)).saturating_sub(self.margin.min(MARGIN_MAX))
    }
}

pub struct Prefs {
    dir: PathBuf,
    product: String,
    /// Whether the TV's menus are in French, once it says so.
    tv_french: Option<bool>,
    pub settings: Settings,
}

impl Settings {
    /// Keeps the choices of a server whose address changed.
    fn moved(&mut self, old: &str, new: &str) {
        memory::rekey(&mut self.playback.languages, old, new);
        memory::rekey(&mut self.sorts, old, new);
        memory::rekey(&mut self.home_layouts, old, new);
    }
}

fn system_french() -> bool {
    let set = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|v| std::env::var(v).ok().filter(|v| !v.is_empty()));
    set.is_some_and(|v| v.starts_with("fr"))
}

impl Prefs {
    pub fn moved(&mut self, old: &str, new: &str) {
        self.settings.moved(old, new);
    }

    pub fn open(dir: PathBuf, product: &str) -> Self {
        let settings = load(&dir.join("settings.json"));
        Self { dir, product: product.into(), tv_french: None, settings }
    }

    pub fn name(&self) -> &str {
        self.settings.name.as_deref().unwrap_or(&self.product)
    }

    /// Whether a film gets the screen's rate to match its own.
    pub fn match_rate(&self) -> bool {
        self.settings.match_rate.unwrap_or(false)
    }

    pub fn french(&self) -> bool {
        match &self.settings.language {
            Some(language) => language == "fr",
            None => self.tv_french.unwrap_or_else(system_french),
        }
    }

    /// The TV's language, for the pages before the choice.
    pub fn tv_speaks(&mut self, language: [u8; 3]) {
        self.tv_french = Some(matches!(&language, b"fre" | b"fra"));
        self.apply_language();
    }

    pub fn time_zone(&self) -> &str {
        self.settings.time_zone.as_deref().unwrap_or_else(|| fliks_system::clock::guess(self.french()))
    }

    /// The account's preferred languages, else the app's.
    pub fn tracks(&self, account: &str) -> tracks::Prefs {
        let chosen = self.settings.playback.languages.get(account).cloned();
        chosen.unwrap_or_else(|| tracks::Prefs::for_language(if self.french() { "fr" } else { "en" }))
    }

    pub fn apply_language(&self) {
        crate::draw::TWELVE_HOURS.store(!self.french(), std::sync::atomic::Ordering::Relaxed);
        // Only fails for a language that is not bundled.
        let _ = slint::select_bundled_translation(if self.french() { "fr" } else { "" });
    }

    pub fn save(&self) -> io::Result<()> {
        store(&self.dir.join("settings.json"), &self.settings)
    }

    pub fn maps(&self) -> UserMaps {
        load(&self.dir.join("remotes.json"))
    }

    pub fn save_maps(&self, maps: &UserMaps) -> io::Result<()> {
        store(&self.dir.join("remotes.json"), maps)
    }
}

/// An entry this version cannot read is left out on its own, and the file kept aside.
fn load<T: DeserializeOwned + Default>(file: &std::path::Path) -> T {
    let Ok(bytes) = fs::read(file) else { return T::default() };
    if let Ok(value) = serde_json::from_slice(&bytes) {
        return value;
    }
    let _ = fs::copy(file, file.with_extension("bad"));
    let fits = |v: &Value| serde_json::from_value::<T>(v.clone()).is_ok();
    serde_json::from_slice(&bytes)
        .ok()
        .and_then(|v: Value| salvage(&v, &fits))
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

/// The largest part of `from` that `fits`, adding its entries one at a time.
fn salvage(from: &Value, fits: &dyn Fn(&Value) -> bool) -> Option<Value> {
    if fits(from) {
        return Some(from.clone());
    }
    let mut kept = serde_json::Map::new();
    for (key, value) in from.as_object()? {
        let with = |part: &Value| {
            let mut all = kept.clone();
            all.insert(key.clone(), part.clone());
            Value::Object(all)
        };
        if let Some(part) = salvage(value, &|part| fits(&with(part))) {
            kept.insert(key.clone(), part);
        }
    }
    let kept = Value::Object(kept);
    fits(&kept).then_some(kept)
}

/// Written aside then renamed, so a power cut leaves the old file or the new one.
fn store(file: &std::path::Path, value: &impl Serialize) -> io::Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec(value)?)?;
    fs::rename(tmp, file)
}

/// The name the signed-in account's choices are kept under.
pub fn account(client: &Client) -> String {
    memory::account(&client.server().unwrap_or_default(), client.user().map(|u| u.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_settings_file_keeps_the_tv_subtitles() {
        let settings: Settings = serde_json::from_str(r#"{"volume":50}"#).unwrap();
        assert_eq!(settings.playback.subtitles, SubtitleStyle::default());
        let style = SubtitleStyle { background: 1, margin: 10, ..Default::default() };
        let older: SubtitleStyle = serde_json::from_str(r#"{"size":4,"color":0,"background":0,"margin":5}"#).unwrap();
        assert_eq!(older, SubtitleStyle::default(), "the look of before the edge and the top");
        let props = style.properties();
        assert!(props.contains(&("sub-font-size", "34".into())));
        assert!(!props.iter().any(|p| p.0 == "sub-scale" || p.0 == "sub-pos"));
        assert!(props.contains(&("sub-border-style", "background-box".into())));
    }

    #[test]
    fn the_channels_are_those_of_the_tv_they_were_tried_on() {
        let kept: Settings = serde_json::from_str(r#"{"channels":{"tv":7,"way":"channel-up"}}"#).unwrap();
        let channels = kept.channels.unwrap();
        assert!(channels.way == Tuner::ChannelUp && channels.of(Some(7)) && channels.of(None) && !channels.of(Some(8)));
        assert!(Settings::default().channels.is_none(), "off until tried");
    }

    #[test]
    fn the_edge_and_the_margins_say_what_mpv_is_told() {
        let prop = |style: SubtitleStyle, name| style.properties().into_iter().find(|p| p.0 == name).map(|p| p.1);
        let base = SubtitleStyle::default();
        // What a file without these had: mpv's own margin, raised by the height.
        assert_eq!((prop(base, "sub-margin-y").as_deref(), base.sub_pos(true)), (Some("34"), 95));
        assert_eq!((base.sub_pos(false), SubtitleStyle { margin: 10, ..base }.sub_pos(true)), (100, 90));
        // The top moves the other edge only: the text placed at the bottom stays.
        let low = SubtitleStyle { top: 15, ..base };
        assert_eq!((prop(low, "sub-margin-y").as_deref(), low.sub_pos(true)), (Some("106"), 105));
        assert_eq!(prop(SubtitleStyle { top: 0, ..base }, "sub-margin-y").as_deref(), Some("0"));
        let raised = SubtitleStyle { edge: 3, ..base };
        assert_eq!(prop(raised, "sub-shadow-offset").as_deref(), Some("1"));
        assert_eq!(prop(raised, "sub-back-color").as_deref(), Some("#FF000000"), "a black shadow");
        assert_eq!(prop(SubtitleStyle { background: 1, ..raised }, "sub-back-color").as_deref(), Some("#80000000"), "the box");
    }

    #[test]
    fn languages_and_sort_follow_a_server_that_moves() {
        let mut settings = Settings::default();
        settings.sorts.insert(memory::account("http://a.test", Some(1)), 2);
        settings.sorts.insert(memory::account("http://a.test.other", Some(1)), 3);
        settings.playback.languages.insert(memory::account("http://a.test", None), Default::default());
        settings.moved("http://a.test", "https://a.test");
        assert_eq!(settings.sorts.get("https://a.test#1"), Some(&2));
        assert_eq!(settings.sorts.get("http://a.test.other#1"), Some(&3));
        assert!(settings.playback.languages.contains_key("https://a.test#"));
    }

    #[test]
    fn a_file_of_another_version_loses_only_what_this_one_cannot_read() {
        let file = std::env::temp_dir().join(format!("fliks-prefs-{}.json", std::process::id()));
        fs::write(&file, r#"{"language":"fr","name":"Salon"}"#).unwrap();
        let old: Settings = load(&file);
        assert_eq!((old.language.as_deref(), old.name.as_deref(), old.power.saver), (Some("fr"), Some("Salon"), 5));
        fs::write(&file, r#"{"language":"fr","name":7,"sound":{"channels":"Atmos","passthrough":true},"new":1}"#).unwrap();
        let newer: Settings = load(&file);
        assert_eq!((newer.language.as_deref(), newer.name.as_deref(), newer.sound.passthrough), (Some("fr"), None, true));
        assert_eq!(newer.other.get("new"), Some(&Value::from(1)), "kept when saved again");
        assert!(file.with_extension("bad").exists());
        let _ = (fs::remove_file(file.with_extension("bad")), fs::remove_file(file));
    }
}
