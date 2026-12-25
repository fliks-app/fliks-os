//! Audio and subtitle choice, the rules of the web and tvOS clients. No I/O.

use serde::{Deserialize, Serialize};

use crate::models::List;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioTrack {
    pub language: Option<String>,
    pub language_tag: Option<String>,
    pub title: Option<String>,
    pub codec: Option<String>,
    pub channels: Option<u32>,
    pub is_default: Option<bool>,
    pub commentary: Option<bool>,
    pub audio_description: Option<bool>,
    pub track_markers: Option<List<String>>,
}

impl AudioTrack {
    fn marked(&self, marker: &str) -> bool {
        self.track_markers.as_ref().is_some_and(|m| m.0.iter().any(|m| m == marker))
    }

    fn role(&self) -> &'static str {
        if self.commentary == Some(true) || self.marked("commentary") {
            "commentary"
        } else if self.audio_description == Some(true) || self.marked("audioDescription") {
            "ad"
        } else {
            "main"
        }
    }

    /// Not the film's sound as everyone hears it.
    fn side(&self) -> bool {
        self.role() != "main" || self.marked("karaoke") || self.marked("musicAndEffects")
    }
}

/// A row of `GET /api/media/:id/subtitles`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SubtitleRow {
    pub id: i64,
    pub media_file_id: i64,
    pub language: Option<String>,
    pub forced: Option<bool>,
    pub hearing_impaired: Option<bool>,
    pub provider_type: Option<String>,
    pub codec: Option<String>,
    pub relative_path: Option<String>,
    pub stream_index: Option<u32>,
    pub burn_in: Option<bool>,
}

/// An in-container subtitle stream of `streamInfo`: titles, variants and markers the row lacks.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SubtitleStream {
    pub stream_index: u32,
    pub language_tag: Option<String>,
    pub title: Option<String>,
    pub track_markers: Option<List<String>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Subtitle {
    /// The row id, what a burn-in names.
    pub id: i64,
    /// Set for an in-container track, `None` for a sidecar file.
    pub stream_index: Option<u32>,
    pub language: Option<String>,
    pub language_tag: Option<String>,
    pub title: Option<String>,
    pub codec: String,
    pub forced: bool,
    pub hearing_impaired: bool,
    pub machine_made: bool,
    pub image: bool,
    /// Text the server offers to burn in to keep its styling.
    pub styled: bool,
}

impl Subtitle {
    /// The name every Fliks app gives this track.
    pub fn key(&self) -> String {
        self.stream_index.map_or_else(|| format!("ext-{}", self.id), |i| format!("emb-{i}"))
    }

    /// mpv draws all of them from the container in direct play, and sidecar text and PGS files.
    pub fn needs_burn_in(&self, direct_play: bool) -> bool {
        let embedded = self.stream_index.is_some();
        if self.image { !(direct_play && (embedded || self.codec == "hdmv_pgs_subtitle")) } else { self.styled && embedded && !direct_play }
    }
}

pub fn subtitles(rows: &[SubtitleRow], file_id: i64, streams: &[SubtitleStream]) -> Vec<Subtitle> {
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for row in rows.iter().filter(|r| r.media_file_id == file_id) {
        let sidecar = row.relative_path.as_ref().is_some_and(|p| !p.is_empty());
        let stream_index = if sidecar { None } else { row.stream_index };
        if !sidecar && (stream_index.is_none() || seen.contains(&stream_index)) {
            continue;
        }
        seen.push(stream_index);
        let stream = streams.iter().find(|s| Some(s.stream_index) == stream_index);
        let marked = |m: &str| stream.and_then(|s| s.track_markers.as_ref()).is_some_and(|l| l.0.iter().any(|x| x == m));
        let codec = row.codec.clone().unwrap_or_default();
        let image = matches!(codec.as_str(), "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" | "xsub");
        out.push(Subtitle {
            id: row.id,
            stream_index,
            language: language(row.language.as_deref()),
            language_tag: stream.and_then(|s| s.language_tag.clone()),
            title: stream.and_then(|s| s.title.clone()),
            forced: row.forced == Some(true) || marked("forced"),
            hearing_impaired: row.hearing_impaired == Some(true) || marked("hearingImpaired"),
            machine_made: matches!(row.provider_type.as_deref(), Some("translated" | "ocr" | "whisper")),
            styled: !image && row.burn_in == Some(true),
            image,
            codec,
        });
    }
    out
}

/// ISO 639-2 (both forms) and 639-1 to the 639-1 code.
const LANGUAGES: &str = "ar ara ara,bg bul bul,ca cat cat,cs cze ces,da dan dan,de ger deu,el gre ell,en eng eng,es spa spa,\
et est est,eu baq eus,fa per fas,fi fin fin,fr fre fra,he heb heb,hi hin hin,hr hrv hrv,hu hun hun,id ind ind,is ice isl,\
it ita ita,ja jpn jpn,ko kor kor,lt lit lit,lv lav lav,mk mac mkd,ms may msa,nl dut nld,no nor nor,pl pol pol,pt por por,\
ro rum ron,ru rus rus,sk slo slk,sl slv slv,sq alb sqi,sr srp srp,sv swe swe,ta tam tam,te tel tel,th tha tha,tr tur tur,\
uk ukr ukr,vi vie vie,zh chi zho";

/// Canonical code of any tag (`fre`, `fra`, `fr-CA`); `None` when unknown, so it never matches.
pub fn language(tag: Option<&str>) -> Option<String> {
    let base = tag?.split(['-', '_']).next()?.to_ascii_lowercase();
    if base.is_empty() || base == "und" {
        return None;
    }
    let known = LANGUAGES.split(',').find(|row| row.split(' ').any(|code| code == base));
    Some(known.map_or(base, |row| row[..2].to_string()))
}

/// `pt_pt` -> `pt-PT`, `zh-hant` -> `zh-Hant`; empty when the tag names no variant.
fn variant(tag: Option<&str>) -> String {
    let mut parts = tag.unwrap_or_default().split(['-', '_']).filter(|p| !p.is_empty());
    let first = parts.next().unwrap_or_default().to_ascii_lowercase();
    let rest: Vec<String> = parts
        .map(|p| match p.len() {
            4 => p[..1].to_ascii_uppercase() + &p[1..].to_ascii_lowercase(),
            _ => p.to_ascii_uppercase(),
        })
        .collect();
    if rest.is_empty() { String::new() } else { format!("{first}-{}", rest.join("-")) }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AudioMode {
    /// The file's default track.
    #[default]
    Default,
    First,
    Language(String),
    /// The title's original language.
    Original,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SubtitleMode {
    Off,
    OnlyForced,
    #[default]
    Intelligent,
    Always,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HearingImpaired {
    #[default]
    Avoid,
    Any,
    Prefer,
}

/// The account's choices on this box. The server stores none of them.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Prefs {
    pub audio: AudioMode,
    pub subtitle_mode: SubtitleMode,
    pub subtitle_language: Option<String>,
    pub hearing_impaired: HearingImpaired,
    /// The described track of the person's language comes first.
    pub audio_description: bool,
}

impl Prefs {
    /// For someone who chose nothing: sound in the app's language, else subtitles in it.
    pub fn for_language(language: &str) -> Self {
        let audio = AudioMode::Language(language.into());
        Self { audio, subtitle_language: Some(language.into()), ..Self::default() }
    }
}

/// The stored form of an audio pick, `language:role:channels[:variant]`: it survives another track order.
pub fn remembered_audio(track: &AudioTrack) -> String {
    let language = language(track.language.as_deref()).unwrap_or_else(|| "und".into());
    let channels = track.channels.map(|c| c.to_string()).unwrap_or_default();
    let key = format!("{language}:{}:{channels}", track.role());
    match variant(track.language_tag.as_deref()) {
        v if v.is_empty() => key,
        v => format!("{key}:{v}"),
    }
}

/// Same language (and variant when some track has it), then role, then channels. Never another language.
fn matching_audio(saved: &str, tracks: &[AudioTrack]) -> Option<usize> {
    let parts: Vec<&str> = saved.split(':').collect();
    let wanted = language(parts.first().copied());
    let mut pool: Vec<usize> = (0..tracks.len()).filter(|&i| language(tracks[i].language.as_deref()) == wanted).collect();
    let role = parts.get(1).copied().unwrap_or("main");
    // A side track comes back only as the role remembered; karaoke and music-only call themselves "main".
    let full = |i: &usize| !tracks[*i].side() || (role != "main" && tracks[*i].role() == role);
    if pool.iter().any(full) {
        pool.retain(full);
    }
    let tag = variant(parts.get(3).copied());
    if !tag.is_empty() && pool.iter().any(|&i| variant(tracks[i].language_tag.as_deref()) == tag) {
        pool.retain(|&i| variant(tracks[i].language_tag.as_deref()) == tag);
    }
    if pool.iter().any(|&i| tracks[i].role() == role) {
        pool.retain(|&i| tracks[i].role() == role);
    }
    let channels = parts.get(2).copied().unwrap_or_default();
    let exact = pool.iter().find(|&&i| tracks[i].channels.map(|c| c.to_string()).unwrap_or_default() == channels);
    exact.or(pool.first()).copied()
}

/// Position in the file's audio list to start with; `None` only when it has none.
pub fn pick_audio(tracks: &[AudioTrack], mode: &AudioMode, described: bool, original: Option<&str>, saved: Option<&str>) -> Option<usize> {
    if tracks.is_empty() {
        return None;
    }
    if let Some(index) = saved.and_then(|s| matching_audio(s, tracks)) {
        return Some(index);
    }
    let wanted = match mode {
        AudioMode::Language(l) => language(Some(l)),
        AudioMode::Original => language(original),
        _ => None,
    };
    let spoken = |w: String| {
        (0..tracks.len()).filter(|&i| language(tracks[i].language.as_deref()).as_ref() == Some(&w)).min_by_key(|&i| {
            let t = &tracks[i];
            let dubbed = *mode == AudioMode::Original && !t.marked("original");
            (t.side(), dubbed, t.is_default != Some(true))
        })
    };
    // A wanted language the file lacks gives the original sound.
    let in_language =
        wanted.clone().and_then(spoken).or_else(|| matches!(mode, AudioMode::Language(_)).then(|| language(original).and_then(spoken))?);
    let by_default = || (*mode == AudioMode::Default).then(|| tracks.iter().position(|t| t.is_default == Some(true)));
    let usual = in_language.or_else(|| by_default().flatten()).unwrap_or(0);
    if !described {
        return Some(usual);
    }
    // Their language: the one the rule asks for, else the one it would play.
    let theirs = wanted.or_else(|| language(tracks[usual].language.as_deref()));
    let in_theirs = |i: &usize| tracks[*i].role() == "ad" && language(tracks[*i].language.as_deref()) == theirs;
    (0..tracks.len()).filter(in_theirs).min_by_key(|&i| tracks[i].is_default != Some(true)).or(Some(usual))
}

/// The stored form of a subtitle pick, `language[:forced][:embedded][:image][:hi][:variant]`, or `off`.
pub fn remembered_subtitle(pick: Option<&Subtitle>) -> String {
    let Some(s) = pick else { return "off".into() };
    let mut value = s.language.clone().unwrap_or_else(|| "und".into());
    let flags = [(s.forced, "forced"), (s.stream_index.is_some(), "embedded"), (s.image, "image"), (s.hearing_impaired, "hi")];
    for (_, flag) in flags.iter().filter(|f| f.0) {
        value = value + ":" + flag;
    }
    match variant(s.language_tag.as_deref()) {
        v if v.is_empty() => value,
        v => value + ":" + &v,
    }
}

/// Forced-ness always holds; embedded, hearing-impaired and image are relaxed in turn.
fn matching_subtitle(saved: &str, subs: &[Subtitle]) -> Option<usize> {
    let mut parts = saved.split(':');
    let wanted = language(parts.next());
    let flags: Vec<&str> = parts.collect();
    let has = |f: &str| flags.contains(&f);
    let (forced, embedded, image, hi) = (has("forced"), has("embedded"), has("image"), has("hi"));
    let tag = variant(flags.iter().copied().find(|f| f.contains(['-', '_'])));
    let find = |variant_of: Option<&str>| {
        (0..subs.len())
            .filter(|&i| {
                let s = &subs[i];
                s.language == wanted && s.forced == forced && (image || !s.image)
            })
            .filter(|&i| variant_of.is_none_or(|v| variant(subs[i].language_tag.as_deref()) == v))
            .min_by_key(|&i| {
                let s = &subs[i];
                (s.image != image, s.hearing_impaired != hi, s.stream_index.is_some() != embedded)
            })
    };
    (!tag.is_empty()).then(|| find(Some(&tag))).flatten().or_else(|| find(None))
}

/// The subtitle to show at start; `None` shows none, never another language.
/// `audio` is the language of the chosen audio track, `direct` whether the player gets the file itself.
pub fn pick_subtitle(subs: &[Subtitle], prefs: &Prefs, audio: Option<&str>, saved: Option<&str>, direct: bool) -> Option<usize> {
    if let Some(saved) = saved {
        if saved == "off" {
            return None;
        }
        if let Some(index) = matching_subtitle(saved, subs) {
            return Some(index);
        }
    }
    let audio = language(audio);
    let preferred = language(prefs.subtitle_language.as_deref());
    let (wanted, forced, only) = match prefs.subtitle_mode {
        SubtitleMode::Off => return None,
        SubtitleMode::OnlyForced => (preferred.or(audio)?, true, true),
        SubtitleMode::Always => (preferred?, false, false),
        SubtitleMode::Intelligent => {
            let wanted = preferred?;
            let understood = audio.as_ref() == Some(&wanted);
            (wanted, understood, understood)
        }
    };
    // A picture that needs a burn-in is only ever a remembered pick.
    let drawn = |s: &Subtitle| !(s.image && s.needs_burn_in(direct));
    (0..subs.len()).filter(|&i| subs[i].language.as_ref() == Some(&wanted) && (!only || subs[i].forced) && drawn(&subs[i])).min_by_key(
        |&i| {
            let s = &subs[i];
            let hearing = match prefs.hearing_impaired {
                HearingImpaired::Avoid => s.hearing_impaired,
                HearingImpaired::Prefer => !s.hearing_impaired,
                HearingImpaired::Any => false,
            };
            (s.forced != forced, s.image, hearing, s.machine_made)
        },
    )
}

/// What to show for a passage seen again, `current` being off or forced: a full track in the forced
/// one's language, else in the sound's, else in the account's.
pub fn pick_replay(subs: &[Subtitle], current: Option<usize>, prefs: &Prefs, audio: Option<&str>, direct: bool) -> Option<usize> {
    let current = current.and_then(|i| subs.get(i));
    // A full one shows already, and a burned one stays in the picture.
    if current.is_some_and(|s| !s.forced || s.needs_burn_in(direct)) {
        return None;
    }
    // Never one that needs a burn-in: that would open the film again.
    let usable = |s: &Subtitle| !s.forced && !s.needs_burn_in(direct);
    let languages = match current {
        Some(forced) => [forced.language.clone(), None],
        None => [language(audio), language(prefs.subtitle_language.as_deref())],
    };
    languages.into_iter().flatten().find_map(|wanted| {
        (0..subs.len()).filter(|&i| subs[i].language.as_ref() == Some(&wanted) && usable(&subs[i])).min_by_key(|&i| {
            let s = &subs[i];
            let hearing = match prefs.hearing_impaired {
                HearingImpaired::Avoid => s.hearing_impaired,
                HearingImpaired::Prefer => !s.hearing_impaired,
                HearingImpaired::Any => false,
            };
            (s.image, hearing, s.machine_made)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn audio(lang: &str, channels: u32) -> AudioTrack {
        AudioTrack { language: Some(lang.into()), channels: Some(channels), ..Default::default() }
    }

    fn sub(lang: &str) -> Subtitle {
        Subtitle { language: language(Some(lang)), codec: "subrip".into(), ..Default::default() }
    }

    fn prefs(mode: SubtitleMode, lang: &str) -> Prefs {
        Prefs { subtitle_mode: mode, subtitle_language: Some(lang.into()), ..Default::default() }
    }

    #[test]
    fn nothing_chosen_follows_the_app_language() {
        let prefs = Prefs::for_language("fr");
        let audio = |l: &str| AudioTrack { language: Some(l.into()), ..Default::default() };
        let subs = [Subtitle { language: Some("fr".into()), ..Default::default() }];
        let both = [audio("eng"), audio("fre")];
        assert_eq!(pick_audio(&both, &prefs.audio, false, Some("en"), None), Some(1));
        assert_eq!(pick_subtitle(&subs, &prefs, Some("fre"), None, true), None);
        // No French sound: the original, with French subtitles.
        let dubbed = [audio("ger"), audio("jpn")];
        assert_eq!(pick_audio(&dubbed, &prefs.audio, false, Some("ja"), None), Some(1));
        assert_eq!(pick_subtitle(&subs, &prefs, Some("jpn"), None, true), Some(0));
    }

    #[test]
    fn languages_and_variants_are_canonical() {
        for tag in ["fr", "fre", "fra", "fr-CA"] {
            assert_eq!(language(Some(tag)).as_deref(), Some("fr"));
        }
        assert_eq!(language(Some("und")), None);
        assert_eq!(variant(Some("zh_hant")), "zh-Hant");
        assert_eq!(variant(Some("por")), "");
    }

    #[test]
    fn a_side_track_is_not_the_film_sound_and_the_described_one_is_asked_for() {
        let marked = |lang: &str, marker: &str| AudioTrack { track_markers: Some(List(vec![marker.into()])), ..audio(lang, 2) };
        let french = AudioMode::Language("fr".into());
        for marker in ["musicAndEffects", "karaoke", "audioDescription"] {
            let tracks = [marked("fre", marker), audio("fre", 2)];
            assert_eq!(pick_audio(&tracks, &french, false, None, None), Some(1), "{marker}");
            assert_eq!(pick_audio(&tracks, &french, false, None, Some("fr:main:2")), Some(1), "nor by memory, {marker}");
        }
        let undescribed = [marked("fre", "karaoke"), audio("fre", 2)];
        assert_eq!(pick_audio(&undescribed, &french, false, None, Some("fr:ad:2")), Some(1), "no described track");
        let only = [audio("eng", 2), marked("fre", "karaoke")];
        assert_eq!(pick_audio(&only, &french, false, None, Some("fr:main:2")), Some(1), "the one track of the language");
        let tracks = [audio("eng", 6), marked("eng", "audioDescription"), audio("fre", 6), marked("fre", "audioDescription")];
        assert_eq!(pick_audio(&tracks, &french, true, None, None), Some(3));
        assert_eq!(pick_audio(&tracks, &french, false, None, None), Some(2), "off by default");
        assert_eq!(pick_audio(&tracks, &french, true, None, Some("fr:main:6")), Some(2), "picked by hand");
        assert_eq!(pick_audio(&tracks, &AudioMode::Default, true, None, None), Some(1), "the language it would play");
        assert_eq!(pick_audio(&tracks[..3], &french, true, None, None), Some(2), "none in their language");
    }

    #[test]
    fn audio_follows_the_memory_then_the_mode_then_the_first() {
        let mut tracks = vec![audio("eng", 6), audio("fre", 2), audio("fre", 6), audio("fre", 2)];
        tracks[1].commentary = Some(true);
        tracks[0].is_default = Some(true);
        let french = AudioMode::Language("fr".into());
        assert_eq!(pick_audio(&tracks, &AudioMode::Default, false, None, None), Some(0));
        assert_eq!(pick_audio(&tracks, &french, false, None, None), Some(2));
        assert_eq!(pick_audio(&tracks, &AudioMode::Original, false, Some("fr"), None), Some(2));
        assert_eq!(pick_audio(&tracks, &AudioMode::Language("de".into()), false, None, None), Some(0));
        assert_eq!(pick_audio(&tracks, &french, false, None, Some("fr:main:2")), Some(3));
        assert_eq!(pick_audio(&tracks, &french, false, None, Some(&remembered_audio(&tracks[1]))), Some(1));
        assert_eq!(pick_audio(&tracks, &french, false, None, Some("de:main:2")), Some(2));
        assert_eq!(pick_audio(&[], &french, false, None, None), None);
    }

    #[test]
    fn subtitles_follow_the_mode() {
        let mut subs = vec![sub("fr"), sub("fr"), sub("fr"), sub("en")];
        subs[0].hearing_impaired = true;
        subs[2].forced = true;
        let pick = |mode, audio, saved| pick_subtitle(&subs, &prefs(mode, "fre"), audio, saved, true);
        assert_eq!(pick(SubtitleMode::Intelligent, Some("eng"), None), Some(1));
        assert_eq!(pick(SubtitleMode::Intelligent, Some("fra"), None), Some(2));
        assert_eq!(pick(SubtitleMode::Always, Some("fra"), None), Some(1));
        assert_eq!(pick(SubtitleMode::OnlyForced, Some("eng"), None), Some(2));
        assert_eq!(pick(SubtitleMode::Off, Some("eng"), None), None);
        assert_eq!(pick(SubtitleMode::Always, None, Some("off")), None);
        assert_eq!(pick(SubtitleMode::Off, None, Some("en")), Some(3));
        assert_eq!(pick(SubtitleMode::Off, None, Some("fr:hi")), Some(0));
        assert_eq!(pick(SubtitleMode::Off, None, Some("fr:forced")), Some(2));
    }

    #[test]
    fn a_picture_track_follows_the_language_rules_after_the_text() {
        let image = |codec: &str, stream| Subtitle { image: true, codec: codec.into(), stream_index: stream, ..sub("fr") };
        let mut subs = vec![image("hdmv_pgs_subtitle", Some(2)), sub("fr"), image("hdmv_pgs_subtitle", Some(3))];
        subs[2].forced = true;
        let pick = |subs: &[Subtitle], audio| pick_subtitle(subs, &prefs(SubtitleMode::Intelligent, "fr"), Some(audio), None, true);
        assert_eq!(pick(&subs, "eng"), Some(1), "text first");
        assert_eq!(pick(&subs, "fre"), Some(2), "a forced picture");
        assert_eq!(pick(&subs[..1], "eng"), Some(0));
        let converted = |subs: &[Subtitle], saved| pick_subtitle(subs, &prefs(SubtitleMode::Intelligent, "fr"), Some("eng"), saved, false);
        assert_eq!((converted(&subs[..1], None), converted(&subs[..1], Some("de:embedded:image"))), (None, None));
        // A forced text track stands where the full picture cannot.
        let forced_text = [subs[0].clone(), Subtitle { forced: true, ..sub("fr") }];
        assert_eq!((pick(&forced_text, "eng"), converted(&forced_text, None)), (Some(0), Some(1)));
        assert_eq!(converted(&subs[..1], Some("fr:embedded:image")), Some(0), "a remembered one is burned in");
        // A VobSub beside the file needs a conversion even in direct play.
        assert_eq!(pick(&[image("dvd_subtitle", None)], "eng"), None);
    }

    #[test]
    fn a_replay_shows_a_full_track_of_the_sound_s_language_else_the_account_s() {
        let mut subs = vec![sub("fr"), sub("en"), sub("en"), sub("en")];
        subs[1].forced = true;
        subs[2].hearing_impaired = true;
        let pick = |subs: &[Subtitle], audio| pick_replay(subs, None, &prefs(SubtitleMode::Off, "fr"), audio, true);
        let with = |current| pick_replay(&subs, Some(current), &prefs(SubtitleMode::Off, "fr"), Some("ger"), true);
        assert_eq!((with(1), with(0)), (Some(3), None), "forced gives its language's full one; a full one is left");
        assert_eq!(pick(&subs, Some("eng")), Some(3), "not the forced one, nor the one for the deaf");
        assert_eq!(pick(&subs, Some("ger")), Some(0), "the account's");
        assert_eq!(pick(&subs, None), Some(0));
        assert_eq!(pick(&subs[1..2], Some("eng")), None, "forced only");
        let picture = Subtitle { image: true, codec: "hdmv_pgs_subtitle".into(), stream_index: Some(2), ..sub("fr") };
        assert_eq!(pick(std::slice::from_ref(&picture), None), Some(0));
        assert_eq!(pick_replay(&[picture], None, &prefs(SubtitleMode::Off, "fr"), None, false), None, "would be burned in");
    }

    #[test]
    fn a_bitmap_is_picked_after_text_and_burned_when_the_player_cannot_get_it() {
        let rows: Vec<SubtitleRow> = serde_json::from_str(
            r#"[{"id":1,"mediaFileId":7,"language":"fre","codec":"hdmv_pgs_subtitle","streamIndex":2,"burnIn":true},
                {"id":2,"mediaFileId":7,"language":"eng","codec":"ass","streamIndex":3,"burnIn":true},
                {"id":3,"mediaFileId":7,"language":"eng","codec":"ass","relativePath":"a.ass","burnIn":true},
                {"id":4,"mediaFileId":8,"language":"eng","codec":"subrip","relativePath":"b.srt"}]"#,
        )
        .unwrap();
        let subs = subtitles(&rows, 7, &[]);
        assert_eq!(subs.iter().map(|s| s.id).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(pick_subtitle(&subs, &prefs(SubtitleMode::Always, "fr"), None, None, true), Some(0));
        assert_eq!(pick_subtitle(&subs, &Prefs::default(), None, Some(&remembered_subtitle(Some(&subs[0]))), true), Some(0));
        assert_eq!(subs.iter().map(|s| s.needs_burn_in(true)).collect::<Vec<_>>(), [false, false, false]);
        assert_eq!(subs.iter().map(|s| s.needs_burn_in(false)).collect::<Vec<_>>(), [true, true, false]);
    }
}
