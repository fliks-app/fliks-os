//! The statistics panel: what the server sends and how the player copes.

use fliks_core::playback::Delivery;

use crate::video::Health;
use crate::{Stat, StatLine};

fn line(label: Stat, value: impl Into<String>) -> StatLine {
    StatLine { label, value: value.into().into(), rate: 0 }
}

/// A bit rate, in tenths of Mb/s.
fn rate(label: Stat, value: &str, bits: Option<f64>) -> Option<StatLine> {
    let rate = bits.map_or(0, |b| (b / 100_000.0).round() as i32);
    (rate > 0).then(|| StatLine { rate, ..line(label, value) })
}

fn join(parts: &[Option<String>]) -> String {
    parts.iter().flatten().map(String::as_str).collect::<Vec<_>>().join(" · ")
}

fn reason(flag: &str) -> StatLine {
    let label = match flag {
        "VideoCodecNotSupported" => Stat::VideoCodec,
        "VideoResolutionNotSupported" => Stat::VideoResolution,
        "VideoHdrNotSupported" => Stat::VideoHdr,
        "VideoBitDepthNotSupported" | "VideoProfileNotSupported" | "VideoLevelNotSupported" => Stat::VideoProfile,
        "VideoQualityReduced" => Stat::VideoQuality,
        "SubtitleBurnIn" => Stat::BurnIn,
        "AudioCodecNotSupported" => Stat::AudioCodec,
        _ => return line(Stat::Text, flag),
    };
    line(label, "")
}

pub fn lines(delivery: &Delivery, health: &Health) -> Vec<StatLine> {
    let source = &delivery.source;
    let upper = |s: &Option<String>| s.as_deref().map(str::to_uppercase);
    let copied = |from: &Option<String>, to: &Option<String>| to.is_none() || from == to;
    let mut lines = vec![line(Stat::Stream, "")];
    let container = upper(&source.container).unwrap_or_default();
    lines.push(rate(Stat::Text, &container, source.format_bit_rate).unwrap_or_else(|| line(Stat::Text, container)));
    lines.push(match delivery.play_method.as_str() {
        "DirectPlay" => line(Stat::Direct, ""),
        "DirectStream" => line(Stat::Remux, ""),
        _ => line(Stat::Transcode, delivery.hw_accel.as_deref().filter(|h| *h != "none").unwrap_or_default().to_uppercase()),
    });
    lines.extend(delivery.transcode_reasons.iter().map(|r| reason(&r.flag)));
    lines.push(line(Stat::Buffer, format!("{:.0} s", health.buffer)));

    lines.push(line(Stat::Video, ""));
    let size = |w: u32, h: u32| (h > 0).then(|| format!("{w} × {h}"));
    lines.push(line(
        Stat::Text,
        join(&[
            upper(&source.video_codec),
            size(source.width, source.height),
            source.video_profile.clone(),
            source.video_bit_depth.map(|b| format!("{b} bits")),
        ]),
    ));
    let sent = size(health.width, health.height).filter(|_| (health.width, health.height) != (source.width, source.height));
    if sent.is_some() || !copied(&source.video_codec, &delivery.output_video_codec) {
        lines.push(line(Stat::Received, join(&[upper(&delivery.output_video_codec), sent])));
    }
    lines.extend(rate(Stat::Rate, "", health.video_rate));
    lines.push(match &health.decoder {
        Some(decoder) => line(Stat::Hardware, decoder.as_str()),
        None => line(Stat::Software, ""),
    });
    lines.push(line(Stat::Dropped, health.dropped.to_string()));

    if source.audio_codec.is_some() {
        lines.push(line(Stat::Audio, ""));
        let channels = source.audio_channels.map(|n| match n {
            6 => "5.1".into(),
            8 => "7.1".into(),
            n => format!("{n}.0"),
        });
        let sampling = source.audio_sample_rate.map(|r| format!("{} kHz", f64::from(r / 100) / 10.0));
        lines.push(line(Stat::Text, join(&[upper(&source.audio_codec), channels, sampling])));
        if !copied(&source.audio_codec, &delivery.output_audio_codec) {
            lines.push(line(Stat::Received, upper(&delivery.output_audio_codec).unwrap_or_default()));
        }
        lines.extend(rate(Stat::Rate, "", health.audio_rate));
    }
    // What the server does not know takes no line.
    lines.retain(|l| l.label != Stat::Text || !l.value.is_empty() || l.rate > 0);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transcode_says_why_and_what_arrives() {
        let delivery: Delivery = serde_json::from_value(serde_json::json!({
            "playMethod": "Transcode", "hwAccel": "vaapi", "outputVideoCodec": "hevc", "outputAudioCodec": "aac",
            "transcodeReasons": [{"flag": "VideoResolutionNotSupported"}, {"flag": "Other"}],
            "source": {"container": "mkv", "videoCodec": "h264", "width": 3840, "height": 1608, "audioCodec": "aac", "audioChannels": 6},
        }))
        .unwrap();
        let health = Health { width: 1920, height: 804, video_rate: Some(5_260_000.0), ..Health::default() };
        let lines = lines(&delivery, &health);
        let value = |label| lines.iter().find(|l| l.label == label).map(|l| l.value.to_string());
        assert_eq!(value(Stat::Transcode).as_deref(), Some("VAAPI"));
        assert_eq!(value(Stat::Received).as_deref(), Some("HEVC · 1920 × 804"));
        assert!(value(Stat::VideoResolution).is_some() && lines.iter().any(|l| l.value == "Other"));
        assert_eq!(lines.iter().find(|l| l.label == Stat::Rate).map(|l| l.rate), Some(53));
    }

    #[test]
    fn a_direct_play_receives_what_the_file_holds() {
        let delivery = Delivery { play_method: "DirectPlay".into(), ..Delivery::default() };
        let lines = lines(&delivery, &Health::default());
        assert!(lines.iter().any(|l| l.label == Stat::Direct) && !lines.iter().any(|l| l.label == Stat::Received));
        assert!(!lines.iter().any(|l| l.label == Stat::Text && l.value.is_empty() && l.rate == 0));
    }
}
