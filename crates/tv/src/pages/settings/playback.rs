use fliks_core::api::Error;
use fliks_core::focus::Key;
use fliks_core::tracks::{AudioMode, HearingImpaired, Prefs, SubtitleMode, language};

use super::{Pane, run};
use crate::cursor::Cursor;
use crate::pages::{ChoicePage, Cmd, Cx, choice};
use crate::prefs::{self, Playback as Settings, SubtitleStyle};
use crate::sheet::{Sheet, row};
use crate::{Head, Note, Row, Sub, Title};

/// The web client's list.
const LANGUAGES: [&str; 37] = [
    "en", "fr", "de", "es", "it", "pt", "ja", "ko", "zh", "ru", "ar", "nl", "pl", "tr", "sv", "da", "no", "fi", "hi", "cs", "ro", "hu",
    "th", "vi", "he", "el", "uk", "bg", "hr", "sr", "sl", "sk", "ca", "eu", "gl", "id", "ms",
];
const SUBTITLE_MODES: [(SubtitleMode, Title); 4] = [
    (SubtitleMode::Off, Title::Never),
    (SubtitleMode::OnlyForced, Title::ForcedOnly),
    (SubtitleMode::Intelligent, Title::WhenNeeded),
    (SubtitleMode::Always, Title::Always),
];
const HEARING: [(HearingImpaired, Title); 3] =
    [(HearingImpaired::Avoid, Title::Avoid), (HearingImpaired::Any, Title::Either), (HearingImpaired::Prefer, Title::Prefer)];
pub(crate) const SIZES: [Title; 7] =
    [Title::VerySmall, Title::Small, Title::Medium, Title::Large, Title::VeryLarge, Title::Huge, Title::Largest];
pub(crate) const COLORS: [Title; 4] = [Title::White, Title::Yellow, Title::Green, Title::Cyan];
pub(crate) const BACKGROUNDS: [Title; 3] = [Title::NoBackground, Title::Translucent, Title::Black];
pub(crate) const EDGES: [Title; 4] = [Title::NoEdge, Title::DropShadow, Title::Outline, Title::Raised];
const VISIBLE: usize = 7;

/// A subtitle margin one press further, `way` being -1 or 1.
pub(crate) fn raised(margin: u32, way: i32, max: u32) -> u32 {
    margin.saturating_add_signed(5 * way).min(max)
}

#[derive(Clone, Copy, PartialEq)]
enum Item {
    Quality,
    Audio,
    Described,
    Mode,
    Language,
    Replay,
    Hearing,
    Size,
    Color,
    Edge,
    Background,
    Height,
    Top,
    NextEpisode,
    SkipIntro,
    SkipCredits,
    StillWatching,
    Spoilers,
}

const ITEMS: [Item; 18] = [
    Item::Quality,
    Item::Audio,
    Item::Described,
    Item::Mode,
    Item::Language,
    Item::Replay,
    Item::Hearing,
    Item::Size,
    Item::Color,
    Item::Edge,
    Item::Background,
    Item::Height,
    Item::Top,
    Item::NextEpisode,
    Item::SkipIntro,
    Item::SkipCredits,
    Item::StillWatching,
    Item::Spoilers,
];

pub struct Playback {
    cursor: Cursor<Item>,
    /// The row whose choice page is open.
    open: Item,
    offset: f32,
    /// The spoiler choice sent and not yet answered: the next press sends the other one.
    asked: Option<bool>,
}

impl Default for Playback {
    fn default() -> Self {
        let mut cursor = Cursor::default();
        cursor.set(ITEMS.to_vec(), Vec::new());
        Self { cursor, open: Item::Audio, offset: 0.0, asked: None }
    }
}

fn switched(item: Item, settings: &mut Settings) -> Option<(Title, &mut bool)> {
    match item {
        Item::Replay => Some((Title::ReplaySubtitles, &mut settings.replay_subtitles)),
        Item::NextEpisode => Some((Title::NextEpisode, &mut settings.next_episode)),
        Item::SkipIntro => Some((Title::SkipIntro, &mut settings.skip_intro)),
        Item::SkipCredits => Some((Title::SkipCredits, &mut settings.skip_credits)),
        Item::StillWatching => Some((Title::StillWatching, &mut settings.still_watching)),
        _ => None,
    }
}

fn checked(titles: &[Title], current: usize) -> Vec<Row> {
    titles.iter().enumerate().map(|(i, &title)| Row { title, check: i == current, ..row() }).collect()
}

fn language_row(code: &str, check: bool) -> Row {
    Row { title: Title::LanguageCode, text: code.into(), check, ..row() }
}

/// Default, original, the languages, then a kept "first track".
fn audio_languages(audio: &AudioMode) -> Vec<Row> {
    // A "preferred" without a language plays the original.
    let current = match audio {
        AudioMode::Language(l) => language(Some(l)),
        _ => None,
    };
    let original = *audio == AudioMode::Original || matches!(audio, AudioMode::Language(_)) && current.is_none();
    let mut rows = vec![
        Row { title: Title::AudioDefault, check: *audio == AudioMode::Default, ..row() },
        Row { title: Title::AudioOriginal, check: original, ..row() },
    ];
    rows.extend(LANGUAGES.iter().map(|&code| language_row(code, current.as_deref() == Some(code))));
    if *audio == AudioMode::First {
        rows.push(Row { title: Title::FirstTrack, check: true, ..row() });
    }
    rows
}

/// The languages; "not chosen" only while it is what is kept.
fn subtitle_languages(current: Option<&str>) -> Vec<Row> {
    let current = language(current);
    let mut rows: Vec<Row> = LANGUAGES.iter().map(|&code| language_row(code, current.as_deref() == Some(code))).collect();
    if current.is_none() {
        rows.push(Row { title: Title::NotChosen, check: true, ..row() });
    }
    rows
}

/// Automatic, three heights the server maps to what a film has, and the kept one when it is another.
fn qualities(kept: Option<&str>) -> Vec<Option<&str>> {
    let mut all = vec![None, Some("1080p"), Some("720p"), Some("480p")];
    if !all.contains(&kept) {
        all.push(kept);
    }
    all
}

/// `eco-720p-hdr` is named like the player does: its height, then "Slow connection".
fn quality_row(id: Option<&str>) -> Row {
    let Some(id) = id else { return Row { title: Title::Automatic, ..row() } };
    let id = id.strip_suffix("-hdr").unwrap_or(id);
    let (title, height) = id.strip_prefix("eco-").map_or((Title::None, id), |height| (Title::QualityEco, height));
    Row { title, text: height.into(), ..row() }
}

fn options(item: Item, tracks: &Prefs, style: &SubtitleStyle, quality: Option<&str>) -> (Title, Vec<Row>) {
    match item {
        Item::Quality => {
            let rows = qualities(quality).into_iter().map(|q| Row { check: q == quality, ..quality_row(q) });
            (Title::Quality, rows.collect())
        }
        Item::Audio => (Title::AudioLanguage, audio_languages(&tracks.audio)),
        Item::Mode => {
            let current = SUBTITLE_MODES.iter().position(|m| m.0 == tracks.subtitle_mode).unwrap_or(0);
            (Title::SubtitleMode, checked(&SUBTITLE_MODES.map(|m| m.1), current))
        }
        Item::Language => (Title::SubtitleLanguage, subtitle_languages(tracks.subtitle_language.as_deref())),
        Item::Hearing => {
            let current = HEARING.iter().position(|h| h.0 == tracks.hearing_impaired).unwrap_or(0);
            (Title::Hearing, checked(&HEARING.map(|h| h.1), current))
        }
        Item::Size => (Title::SubSize, checked(&SIZES, style.size)),
        Item::Color => (Title::SubColor, checked(&COLORS, style.color)),
        Item::Edge => (Title::SubEdge, checked(&EDGES, style.edge)),
        Item::Background => (Title::SubBackground, checked(&BACKGROUNDS, style.background)),
        Item::Top => (Title::SubTop, Vec::new()),
        _ => (Title::SubHeight, Vec::new()),
    }
}

fn pick(item: Item, index: usize, tracks: &mut Prefs, style: &mut SubtitleStyle) {
    let code = |i: usize| LANGUAGES.get(i).map(|l| l.to_string());
    match item {
        Item::Audio => match index {
            0 => tracks.audio = AudioMode::Default,
            1 => tracks.audio = AudioMode::Original,
            // Past the languages is the kept "first track".
            _ => tracks.audio = code(index - 2).map_or(AudioMode::First, AudioMode::Language),
        },
        Item::Mode => tracks.subtitle_mode = SUBTITLE_MODES.get(index).map_or_else(Default::default, |m| m.0),
        Item::Language => tracks.subtitle_language = code(index).or(tracks.subtitle_language.take()),
        Item::Hearing => tracks.hearing_impaired = HEARING.get(index).map_or_else(Default::default, |h| h.0),
        Item::Size => style.size = index,
        Item::Color => style.color = index,
        Item::Edge => style.edge = index,
        Item::Background => style.background = index,
        _ => {}
    }
}

impl Playback {
    fn hide_spoilers(&mut self, cx: &mut Cx) {
        let client = cx.client.clone();
        let Some(user) = client.user() else { return };
        let on = !self.asked.unwrap_or(user.hide_spoilers);
        self.asked = Some(on);
        let (path, body) = (format!("/api/users/{}", user.id), serde_json::json!({"hideSpoilers": on}));
        let change = move || {
            client.call("PUT", &path, &body)?;
            client.identify()
        };
        run(cx, change, move |pane: &mut Playback, cx, done| {
            pane.asked.take_if(|asked| *asked == on);
            match done {
                Ok(_) => {}
                Err(Error::SignedOut) => cx.cmds.push(Cmd::SignIn),
                Err(_) => cx.cmds.push(Cmd::ActionFailed),
            }
        });
    }
}

impl Pane for Playback {
    fn key(&mut self, key: Key, cx: &mut Cx) -> bool {
        let Some(&item) = self.cursor.current() else { return false };
        match key {
            Key::Left | Key::Right if matches!(item, Item::Height | Item::Top) => {
                let style = &mut cx.prefs.settings.playback.subtitles;
                let (margin, max) = match item {
                    Item::Top => (&mut style.top, prefs::TOP_MAX),
                    _ => (&mut style.margin, prefs::MARGIN_MAX),
                };
                let next = raised(*margin, if key == Key::Left { -1 } else { 1 }, max);
                // Nothing to write at either end.
                if std::mem::replace(margin, next) != next {
                    cx.save_prefs();
                }
                true
            }
            Key::Ok if switched(item, &mut cx.prefs.settings.playback).is_some() => {
                if let Some((_, on)) = switched(item, &mut cx.prefs.settings.playback) {
                    *on = !*on;
                }
                cx.save_prefs();
                true
            }
            Key::Ok if item == Item::Described => {
                let account = prefs::account(&cx.client);
                let mut tracks = cx.prefs.tracks(&account);
                tracks.audio_description = !tracks.audio_description;
                cx.prefs.settings.playback.languages.insert(account, tracks);
                cx.save_prefs();
                true
            }
            Key::Ok if item == Item::Spoilers => {
                self.hide_spoilers(cx);
                true
            }
            Key::Ok if !matches!(item, Item::Height | Item::Top) => {
                let (tracks, playback) = (cx.prefs.tracks(&prefs::account(&cx.client)), &cx.prefs.settings.playback);
                let (title, rows) = options(item, &tracks, &playback.subtitles, playback.quality.as_deref());
                self.open = item;
                cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(title, rows))));
                true
            }
            Key::Ok => true,
            _ => self.cursor.press(key),
        }
    }

    fn draw(&mut self, sheet: &mut Sheet, focused: bool, cx: &mut Cx) -> Note {
        let tracks = cx.prefs.tracks(&prefs::account(&cx.client));
        let mut settings = cx.prefs.settings.playback.clone();
        let style = settings.subtitles;
        let current = self.cursor.current().filter(|_| focused);
        let mut rows = Vec::new();
        let mut focus = None;
        for item in ITEMS {
            let head = match item {
                Item::Audio => Some(Head::AudioTrack),
                Item::Mode => Some(Head::Subtitles),
                Item::NextEpisode => Some(Head::Episodes),
                _ => None,
            };
            rows.extend(head.map(|head| Row { kind: crate::RowKind::Header, head, ..row() }));
            if current == Some(&item) {
                focus = Some(rows.len());
            }
            // The account's own choice, not the box's: it is kept on the server.
            if item == Item::Spoilers {
                let on = self.asked.unwrap_or_else(|| cx.client.user().is_some_and(|u| u.hide_spoilers));
                rows.push(Row { title: Title::HideSpoilers, sub: Sub::HidesSpoilers, switch: true, on, ..row() });
                continue;
            }
            if item == Item::Described {
                rows.push(Row { title: Title::AudioDescription, switch: true, on: tracks.audio_description, ..row() });
                continue;
            }
            if let Some((title, &mut on)) = switched(item, &mut settings) {
                // With no idle delay the box stays on, and only the playback stops.
                let sub = match item {
                    Item::Replay => Sub::Replay,
                    Item::StillWatching if cx.prefs.settings.power.sleep_idle > 0 => Sub::AsksThenSleeps,
                    Item::StillWatching => Sub::AsksThenStops,
                    _ => Sub::None,
                };
                rows.push(Row { title, switch: true, on, sub, ..row() });
                continue;
            }
            let (title, choices) = options(item, &tracks, &style, settings.quality.as_deref());
            rows.push(match item {
                Item::Height => Row { title, stepper: true, value_text: format!("{} %", style.margin).into(), ..row() },
                Item::Top => Row { title, stepper: true, value_text: format!("{} %", style.top).into(), ..row() },
                _ => choice(title, &choices),
            });
        }
        sheet.list(rows, focus, VISIBLE, &mut self.offset);
        Note::None
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        let account = prefs::account(&cx.client);
        let shown = cx.prefs.tracks(&account);
        let playback = &mut cx.prefs.settings.playback;
        if self.open == Item::Quality {
            let kept = qualities(playback.quality.as_deref()).get(index).copied().flatten().map(str::to_owned);
            playback.quality = kept;
            return cx.save_prefs();
        }
        pick(self.open, index, playback.languages.entry(account).or_insert(shown), &mut playback.subtitles);
        cx.save_prefs();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_picked_is_what_stays_checked() {
        let (mut tracks, mut style) = (Prefs::default(), SubtitleStyle::default());
        for item in ITEMS.into_iter().skip(1).take_while(|&i| i != Item::Height) {
            let count = options(item, &tracks, &style, None).1.len();
            for index in 0..count {
                // "Not chosen" leaves the list once a language is.
                if index >= options(item, &tracks, &style, None).1.len() {
                    continue;
                }
                pick(item, index, &mut tracks, &mut style);
                let checked = options(item, &tracks, &style, None).1.iter().position(|o| o.check);
                assert_eq!(checked, Some(index), "item {} index {index}", item as usize);
            }
        }
    }

    #[test]
    fn what_an_older_choice_kept_is_shown_and_left_alone() {
        let kept = |audio| Prefs { audio, ..Prefs::default() };
        let shown = |tracks: &Prefs| {
            let rows = options(Item::Audio, tracks, &SubtitleStyle::default(), None).1;
            (rows.iter().position(|r| r.check), rows.len())
        };
        let mut first = kept(AudioMode::First);
        let (checked, rows) = shown(&first);
        assert_eq!((checked, rows), (Some(rows - 1), LANGUAGES.len() + 3));
        pick(Item::Audio, rows - 1, &mut first, &mut SubtitleStyle::default());
        assert_eq!(first.audio, AudioMode::First);
        assert_eq!(shown(&kept(AudioMode::Language(String::new()))).0, Some(1), "the original version");
    }

    #[test]
    fn the_kept_quality_is_shown_and_can_be_left() {
        let checked = |kept| {
            let rows = options(Item::Quality, &Prefs::default(), &SubtitleStyle::default(), kept).1;
            (rows.iter().position(|r| r.check), rows.len())
        };
        assert_eq!((checked(None), checked(Some("720p")), checked(Some("eco-720p"))), ((Some(0), 4), (Some(2), 4), (Some(4), 5)));
        assert_eq!(qualities(Some("720p"))[0], None);
        let eco = quality_row(Some("eco-720p-hdr"));
        assert!(eco.title == Title::QualityEco && eco.text == "720p");
    }
}
