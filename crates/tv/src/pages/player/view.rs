//! The player's state, as `PlayerData` shows it.

use std::ops::Range;
use std::time::Instant;

use fliks_core::api::User;
use fliks_core::playback::{Playback, PlaybackError, Quality};
use fliks_core::tracks::{Subtitle, language};
use slint::{ComponentHandle, ModelRc};

use super::controls::Menu;
use super::{More, SPEEDS, STATS, Session, Trouble, stats};
use crate::draw::{clock, sync};
use crate::pages::report;
use crate::pages::settings::{BACKGROUNDS, COLORS, EDGES, SIZES};
use crate::video::Video;
use crate::{AppWindow, PlayerChoice, PlayerData, Title};

/// How many rows the panel has room for, and how many with a picture.
const MENU_ROWS: usize = 8;
const PICTURE_ROWS: usize = 5;

/// The row a list starts at; `first` is where the list before it was left.
/// The first and last rows shown fade when more follow, so the focus stays between them.
fn first_shown(first: usize, focus: usize, total: usize, visible: usize) -> usize {
    first.clamp((focus + 2).saturating_sub(visible), focus.saturating_sub(1)).min(total.saturating_sub(visible))
}

/// `1×`, `1.25×`.
fn speed(speed: f64) -> String {
    format!("{speed}×")
}

/// A kept quality this film lacks is served as another one, which is then the one marked.
fn marked<'a>(picked: Option<&'a str>, served: Option<&'a str>, rungs: &[Quality]) -> Option<&'a str> {
    let picked = picked?;
    if rungs.iter().any(|r| r.id == picked) { Some(picked) } else { served }
}

/// What a subtitle says about itself besides its language.
fn flags(s: &Subtitle) -> i32 {
    i32::from(s.forced) + 2 * i32::from(s.hearing_impaired) + 4 * i32::from(s.machine_made)
}

/// `PlayerData.trouble`, which names why nothing plays.
pub fn trouble(trouble: Option<&Trouble>) -> i32 {
    match trouble {
        None => 0,
        Some(Trouble::Superseded) => 8,
        Some(Trouble::Failed(e)) => match e {
            PlaybackError::Offline => 1,
            PlaybackError::FileMissing => 2,
            PlaybackError::Unplayable => 3,
            PlaybackError::Capacity { .. } => 4,
            PlaybackError::NoNode => 5,
            PlaybackError::Unavailable => 6,
            PlaybackError::Lost => 7,
            PlaybackError::Truncated => 10,
            PlaybackError::ConversionOff => 11,
            PlaybackError::SignedOut | PlaybackError::Server(_) => 9,
        },
    }
}

pub fn hidden(window: &AppWindow) {
    let data = window.global::<PlayerData>();
    data.set_shown(false);
    data.set_menu(0);
    data.set_trouble(0);
    data.set_skip(false);
    data.set_next_in(-1);
    data.set_next_waits(0);
    data.set_lower("".into());
    data.set_loading(false);
    data.set_reconnecting(false);
    data.set_live(false);
}

impl Session {
    /// The rows of the open menu, or what each button says when none is.
    pub(super) fn choices(&self) -> Vec<PlayerChoice> {
        let Some((menu, _)) = self.controls.menu else { return Vec::new() };
        self.list(menu)
    }

    pub(super) fn list(&self, menu: Menu) -> Vec<PlayerChoice> {
        let Some(info) = self.playback.as_ref().map(Playback::info) else { return Vec::new() };
        match menu {
            Menu::Audio => {
                let tracks = info.audio.iter().enumerate().map(|(i, a)| PlayerChoice {
                    language: language(a.language.as_deref()).unwrap_or_default().into(),
                    channels: a.channels.unwrap_or(0) as i32,
                    title: a.title.as_deref().unwrap_or_default().into(),
                    current: info.audio_index == Some(i),
                    ..PlayerChoice::default()
                });
                tracks.collect()
            }
            Menu::AudioSettings => {
                let delay = PlayerChoice { kind: 7, label: format!("{:+} ms", self.sound_delay).into(), ..PlayerChoice::default() };
                let night = PlayerChoice { kind: 9, flags: i32::from(self.night), ..PlayerChoice::default() };
                let voices = PlayerChoice { kind: 15, flags: i32::from(self.voices), ..PlayerChoice::default() };
                vec![delay, night, voices]
            }
            Menu::Subtitles => {
                let off = PlayerChoice { off: true, current: info.subtitle_index.is_none(), ..PlayerChoice::default() };
                let subs = info.subtitles.iter().enumerate().map(|(i, s)| PlayerChoice {
                    language: s.language.as_deref().unwrap_or_default().into(),
                    flags: flags(s),
                    title: s.title.as_deref().unwrap_or_default().into(),
                    current: info.subtitle_index == Some(i),
                    ..PlayerChoice::default()
                });
                std::iter::once(off).chain(subs).collect()
            }
            Menu::SubtitleSettings => {
                let delay = self.has_delay().then(|| PlayerChoice { kind: 1, channels: self.delay, ..PlayerChoice::default() });
                let style = self.style;
                let named = |kind, titles: &[Title], at: usize| PlayerChoice {
                    kind,
                    value: titles.get(at).copied().unwrap_or(Title::None),
                    ..PlayerChoice::default()
                };
                let look = info.plain_subtitle().then(|| {
                    let percent = |kind, at| PlayerChoice { kind, label: format!("{at} %").into(), ..PlayerChoice::default() };
                    let (size, color) = (named(8, &SIZES, style.size), named(12, &COLORS, style.color));
                    let (edge, background) = (named(16, &EDGES, style.edge), named(13, &BACKGROUNDS, style.background));
                    [size, color, edge, background, percent(14, style.margin), percent(17, style.top)]
                });
                delay.into_iter().chain(look.into_iter().flatten()).collect()
            }
            Menu::Quality => {
                let automatic = PlayerChoice { automatic: true, current: self.quality.is_none(), ..PlayerChoice::default() };
                let picked = marked(self.quality.as_deref(), info.quality.as_deref(), &info.qualities);
                let rungs = info.qualities.iter().map(|q| PlayerChoice {
                    label: q.label.as_str().into(),
                    eco: q.low_bandwidth == Some(true),
                    current: picked == Some(q.id.as_str()),
                    ..PlayerChoice::default()
                });
                std::iter::once(automatic).chain(rungs).collect()
            }
            Menu::More => self
                .more()
                .into_iter()
                .map(|item| match item {
                    More::Quality => {
                        let quality = self.current(Menu::Quality);
                        PlayerChoice { kind: 20, current: false, ..quality }
                    }
                    More::Queue => PlayerChoice { kind: 22, label: self.waiting().to_string().into(), ..PlayerChoice::default() },
                    More::Speed => PlayerChoice { kind: 2, label: speed(SPEEDS[self.speed]).into(), ..PlayerChoice::default() },
                    More::Zoom => PlayerChoice { kind: 3, current: self.zoom, ..PlayerChoice::default() },
                    More::Chapters => PlayerChoice { kind: 4, ..PlayerChoice::default() },
                    More::Versions => PlayerChoice { kind: 5, ..PlayerChoice::default() },
                    More::Report => PlayerChoice { kind: 18, ..PlayerChoice::default() },
                    More::Stats => PlayerChoice { kind: 21, current: self.stats.is_some(), ..PlayerChoice::default() },
                    More::Party => PlayerChoice { kind: 23, ..PlayerChoice::default() },
                })
                .collect(),
            Menu::Speed => SPEEDS
                .iter()
                .enumerate()
                .map(|(i, &s)| PlayerChoice { label: speed(s).into(), current: i == self.speed, ..PlayerChoice::default() })
                .collect(),
            Menu::Chapters => {
                let at = self.context().position;
                let playing = info.chapters.iter().rposition(|c| c.start_seconds <= at);
                info.chapters
                    .iter()
                    .enumerate()
                    .map(|(i, c)| PlayerChoice {
                        kind: 6,
                        label: c.title.as_deref().unwrap_or_default().into(),
                        channels: i as i32 + 1,
                        flags: c.start_seconds as i32,
                        current: playing == Some(i),
                        ..PlayerChoice::default()
                    })
                    .collect()
            }
            Menu::Versions => info
                .versions
                .iter()
                .map(|v| PlayerChoice { label: v.label.as_str().into(), current: v.file_id == info.file_id, ..PlayerChoice::default() })
                .collect(),
            Menu::Report => {
                let reason = |&(_, value): &(&str, Title)| PlayerChoice { kind: 19, value, ..PlayerChoice::default() };
                report::REASONS.iter().map(reason).collect()
            }
        }
    }

    /// Season, number and name of what follows, as the card says it; a film's season is -1.
    fn upcoming(&self, account: Option<&User>) -> Option<(i32, i32, String)> {
        let after = self.upnext()?;
        Some(match &after.episode {
            // Whether it was seen is not known here: an account that hides titles hides this one.
            Some((season, number, name)) if after.target.media == self.target.media => {
                (*season, *number, next_title(name.as_deref(), account).into())
            }
            // Of another show, its name says more than the episode's.
            Some((season, number, _)) => (*season, *number, after.name.clone()),
            None => (-1, 0, after.name.clone()),
        })
    }

    /// Gives the chapters `shown` their picture, each decoded once.
    fn picture(&mut self, shown: Range<usize>, rows: &mut [PlayerChoice]) {
        self.pictures.resize(rows.len(), None);
        for (i, (row, picture)) in rows.iter_mut().zip(&mut self.pictures).enumerate() {
            if picture.is_none() && shown.contains(&i) {
                *picture = self.sheet.as_ref().and_then(|s| s.at(row.flags.into()));
            }
            row.picture = picture.clone().unwrap_or_default();
        }
    }

    fn current(&self, menu: Menu) -> PlayerChoice {
        self.list(menu).into_iter().find(|c| c.current).unwrap_or_else(|| PlayerChoice { off: true, ..PlayerChoice::default() })
    }

    pub(super) fn render(&mut self, window: &AppWindow, video: &Video, account: Option<&User>) {
        if let Some(mut live) = self.live.take() {
            live.render(self, window, video);
            self.live = Some(live);
            return;
        }
        let picture = video.has_picture();
        let data = window.global::<PlayerData>();
        data.set_live(false);
        let trouble = self.trouble.as_ref();
        data.set_loading(trouble.is_none() && !self.ended && (self.reopening || self.reconnecting || video.waiting()));
        let starved = video.waiting() && self.playback.as_ref().is_some_and(|p| p.unanswered());
        data.set_reconnecting(trouble.is_none() && !self.ended && (self.reconnecting || starved));
        data.set_trouble(self::trouble(trouble));
        data.set_trouble_focus(self.trouble_focus as i32);
        if let Some(Trouble::Failed(PlaybackError::Capacity { limit, sessions, .. })) = trouble {
            data.set_limit(*limit as i32);
            let busy = sessions.first().cloned().unwrap_or_default();
            data.set_busy_device(busy.device.into());
            data.set_busy_title(busy.title.unwrap_or_default().into());
        }

        let cx = self.context();
        let next = self.controls.countdown.seconds();
        let offered = self.ended || self.controls.countdown.offered();
        data.set_next_in(next.map_or(-1, |s| s as i32));
        data.set_next_waits(if offered { self.waits().unwrap_or(1) } else { 0 });
        data.set_stop_focused(self.stop_focused);
        let card = next.is_some() || offered;
        let lower = self.lower().filter(|_| self.offer.is_some() && !card && picture);
        data.set_lower_same_name(lower.as_ref().is_some_and(|l| l.same_name));
        let label = lower.as_ref().and_then(|l| Some(self.playback.as_ref()?.info().qualities.get(l.row - 1)?.label.clone()));
        data.set_lower(label.unwrap_or_default().into());
        data.set_skip(cx.skip && !self.controls.skip_dismissed() && !card && lower.is_none() && self.controls.menu.is_none());
        data.set_shown(self.controls.shown && picture);
        let title = self.title.as_ref();
        data.set_title(title.map_or("", |t| t.title.as_str()).into());
        if let Some((season, number, name)) = self.upcoming(account) {
            data.set_next_season(season);
            data.set_next_episode(number);
            data.set_next_title(name.into());
        }
        data.set_stats(self.stats.is_some() && picture);
        let measured = video.watch_health(self.stats.is_some() && picture);
        if let Some(read) = self.stats.as_mut().filter(|read| measured && read.elapsed() >= STATS)
            && let Some(playback) = &self.playback
        {
            *read = Instant::now();
            sync(&self.stat_lines, stats::lines(&playback.info().delivery, &video.health()));
            data.set_stat_lines(ModelRc::from(self.stat_lines.clone()));
        }
        // Hidden controls are left alone, so that nothing is redrawn for them.
        if !self.controls.shown {
            data.set_menu(0);
            return;
        }
        let episode = title.and_then(|t| {
            t.seasons.iter().find_map(|s| s.episodes.iter().find(|e| Some(e.id) == self.target.episode).map(|e| (s.season_number, e)))
        });
        data.set_season(episode.map_or(-1, |(s, _)| s));
        data.set_episode(episode.map_or(0, |(_, e)| e.episode_number));
        data.set_episode_title(episode.and_then(|(_, e)| e.title.as_deref()).unwrap_or_default().into());
        data.set_year(title.and_then(|t| t.year).unwrap_or(0));
        let duration = cx.duration.max(1.0);
        // Whole seconds: a finer place redraws the bar at every tick.
        let at = cx.position.floor();
        let shown_at = self.controls.cursor.unwrap_or(at);
        data.set_position(at as i32);
        data.set_duration(cx.duration as i32);
        data.set_progress((at / duration) as f32);
        data.set_cursor(self.controls.cursor.map_or(-1, |c| c as i32));
        data.set_cursor_progress((shown_at / duration) as f32);
        data.set_ends(clock((cx.duration - cx.position).max(0.0)).into());
        data.set_paused(self.position.paused);
        data.set_button(self.controls.button.map_or(-1, |b| b as i32));
        let chapters = self.playback.as_ref().map(|p| p.info().chapters.as_slice()).unwrap_or_default();
        let marks = chapters.iter().skip(1).map(|c| (c.start_seconds / duration) as f32).collect::<Vec<_>>();
        sync(&self.marks, marks);
        data.set_marks(ModelRc::from(self.marks.clone()));
        let seen = self.controls.cursor.filter(|_| chapters.len() > 1).and_then(|at| chapters.iter().rposition(|c| c.start_seconds <= at));
        data.set_cursor_chapter(seen.map_or_else(PlayerChoice::default, |i| PlayerChoice {
            label: chapters[i].title.as_deref().unwrap_or_default().into(),
            channels: i as i32 + 1,
            ..PlayerChoice::default()
        }));
        data.set_has_next(cx.next);
        data.set_next_queued(self.queued_next().is_some());
        data.set_audio(self.current(Menu::Audio));
        data.set_subtitle(self.current(Menu::Subtitles));
        let preview = self.controls.cursor.and_then(|at| {
            let sheet = self.sheet.as_ref()?;
            data.set_preview_ratio(sheet.aspect());
            sheet.at(at)
        });
        data.set_has_preview(preview.is_some());
        if let Some(image) = preview {
            data.set_preview(image);
        }
        // A phone's pick may have taken the open settings away.
        if let Some(parent) = self.controls.menu.and_then(|(menu, _)| menu.parent())
            && self.choices().is_empty()
        {
            self.controls.menu = Some((parent, 0));
        }
        let before = data.get_menu();
        data.set_menu(self.controls.menu.map_or(0, |(m, _)| m as i32 + 1));
        if let Some((menu, row)) = self.controls.menu {
            let mut rows = self.choices();
            let (gear, back) = (self.has_settings(), menu.parent().is_some());
            // Or shortened the list under the focus.
            let row = row.min((rows.len() + usize::from(gear || back)).saturating_sub(1));
            self.controls.menu = Some((menu, row));
            // The gear and the arrow are over the first row.
            let focus = if row < rows.len() { row } else { 0 };
            let pictures = menu == Menu::Chapters && self.sheet.is_some();
            let visible = if pictures { PICTURE_ROWS } else { MENU_ROWS };
            let first = first_shown(data.get_menu_first().max(0) as usize, focus, rows.len(), visible);
            if pictures {
                self.picture(first..first + visible, &mut rows);
            }
            if (before, data.get_menu_first()) != (menu as i32 + 1, first as i32) {
                data.set_menu_moves(before != 0);
            }
            data.set_menu_list(menu as i32 + 1);
            data.set_has_settings(gear);
            data.set_has_parent(back);
            data.set_menu_pictures(pictures);
            data.set_menu_visible(visible as i32);
            data.set_menu_first(first as i32);
            data.set_menu_row(row as i32);
            sync(&self.rows, rows);
            data.set_rows(ModelRc::from(self.rows.clone()));
        }
    }
}

/// The next episode's name, on the card that offers it.
fn next_title<'a>(title: Option<&'a str>, account: Option<&User>) -> &'a str {
    title.filter(|_| !fliks_core::spoiler::hidden(account, false).title).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_list_after_a_long_one_hides_no_row() {
        assert_eq!(first_shown(6, 1, 2, 5), 0);
        assert_eq!(first_shown(0, 9, 10, 5), 5);
        assert_eq!(first_shown(3, 0, 0, 5), 0, "nor does an empty one stop there");
    }

    #[test]
    fn the_focus_is_never_on_a_row_that_fades() {
        for visible in [PICTURE_ROWS, MENU_ROWS] {
            for total in 0..20usize {
                let mut first = 0;
                for focus in (0..total).chain((0..total).rev()).chain([0, total.saturating_sub(1)]) {
                    first = first_shown(first, focus, total, visible);
                    assert!(first == 0 || focus > first, "{focus} of {total} from {first}");
                    assert!(first + visible >= total || focus + 1 < first + visible, "{focus} of {total} from {first}");
                }
            }
        }
    }

    #[test]
    fn the_quality_served_is_marked_when_the_kept_one_is_missing() {
        let rungs = [Quality { id: "original".into(), ..Default::default() }, Quality { id: "720p".into(), ..Default::default() }];
        assert_eq!(marked(Some("720p"), Some("original"), &rungs), Some("720p"));
        assert_eq!(marked(Some("1080p"), Some("720p"), &rungs), Some("720p"));
        assert_eq!(marked(None, Some("original"), &rungs), None);
    }

    #[test]
    fn the_next_card_names_no_episode_for_an_account_that_hides_titles() {
        let asks: User = serde_json::from_value(serde_json::json!({"id": 1, "username": "a", "hideSpoilers": true})).unwrap();
        assert_eq!(next_title(Some("The traitor"), Some(&asks)), "");
        assert_eq!(next_title(Some("The traitor"), Some(&User::default())), "The traitor");
    }
}
