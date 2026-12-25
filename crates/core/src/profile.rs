//! What the box tells the server it can play, built from what was detected on this setup.

use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub struct DeviceCaps {
    pub name: String,
    /// The TV's EDID says HDR10 and HLG.
    pub hdr10: bool,
    /// Its decoder takes H.264 above 1080p.
    pub h264_4k: bool,
    /// Its decoder takes HEVC.
    pub hevc: bool,
    /// Bits per second the network carries; 0 is no limit.
    pub max_bitrate: u64,
}

/// The decoders are mpv's, so every one of these can at least be mixed down to PCM.
const AUDIO: [&str; 14] =
    ["aac", "ac3", "eac3", "opus", "flac", "alac", "mp3", "dts", "truehd", "vorbis", "mp2", "pcm_s16le", "pcm_s24le", "pcm_bluray"];
/// Files with sound only, which mpv reads whole.
const SOUND_FILES: [&str; 9] = ["mp3", "aac", "m4a", "mp4", "flac", "ogg", "opus", "wav", "aiff"];
const SOUND: [&str; 10] = ["mp3", "aac", "alac", "flac", "vorbis", "opus", "pcm_s16le", "pcm_s24le", "pcm_s16be", "pcm_s24be"];
const CONTAINERS: [&str; 14] = ["mp4", "mov", "m4v", "mkv", "webm", "ts", "m2ts", "mts", "avi", "flv", "mpg", "mpeg", "wmv", "ogm"];

/// Body of `playback-info`, the same for a film and a track: the server keeps one profile per device.
pub fn device_profile(caps: &DeviceCaps) -> Value {
    let (width, height) = if caps.h264_4k { (4096, 2160) } else { (1920, 1080) };
    let mut videos = vec!["h264", "avc1"];
    let mut conditions = vec![json!({"codec": "h264", "profiles": ["baseline", "constrained baseline", "main", "high"],
        "maxBitDepth": 8, "maxWidth": width, "maxHeight": height})];
    if caps.hevc {
        videos.extend(["hevc", "h265", "hvc1", "hev1"]);
        conditions.push(json!({"codec": "hevc", "profiles": ["main", "main 10"],
            "maxBitDepth": 10, "maxWidth": 4096, "maxHeight": 2160}));
    }
    json!({
        "directPlayProfiles": [{
            "containers": CONTAINERS,
            "videoCodecs": videos,
            "audioCodecs": AUDIO,
        }, {
            "containers": SOUND_FILES,
            "videoCodecs": [],
            "audioCodecs": SOUND,
        }],
        "codecConditions": conditions,
        "maxStreamingBitrate": caps.max_bitrate,
        // mpv mixes down to whatever the output takes, so the server never has to.
        "maxAudioChannels": 8,
        "supportsHdr": caps.hdr10,
        "supportsDolbyVision": false,
        "dolbyVisionProfiles": [],
        "supportsDirectPlay": true,
        "switchesDirectPlayAudio": true,
        "supportsHlsSubtitles": false,
        "supportsImageSubtitles": true,
        // The player cuts them itself, so the file is not converted for them.
        "cropsBlackBarsLocally": true,
        "probesSegZero": true,
        "supportsAbr": false,
        "useTs": false,
        "deviceType": "desktop",
        "deviceName": caps.name,
        "systemName": "Fliks OS",
        "appVersion": env!("CARGO_PKG_VERSION"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(hdr10: bool) -> DeviceCaps {
        DeviceCaps { name: "Box".into(), hdr10, h264_4k: false, hevc: true, max_bitrate: 0 }
    }

    #[test]
    fn the_profile_follows_the_setup() {
        assert_eq!(device_profile(&caps(false))["supportsHdr"], false);
        let hdr = device_profile(&caps(true));
        assert_eq!(hdr["supportsHdr"], true);
        assert_eq!(hdr["maxAudioChannels"], 8);
        assert_eq!(hdr["cropsBlackBarsLocally"], true);
        let videos = hdr["directPlayProfiles"][0]["videoCodecs"].to_string();
        assert!(!videos.contains("av1") && !videos.contains("vp9"));
        assert_eq!(hdr["codecConditions"][0]["maxBitDepth"], 8);
        assert_eq!(hdr["codecConditions"][0]["maxHeight"], 1080);
        assert_eq!(hdr["codecConditions"][1]["maxHeight"], 2160);
        let able = device_profile(&DeviceCaps { h264_4k: true, ..caps(false) });
        assert_eq!(able["codecConditions"][0]["maxHeight"], 2160);
        let h264_only = device_profile(&DeviceCaps { hevc: false, ..caps(false) }).to_string();
        assert!(!h264_only.contains("hevc") && !h264_only.contains("h265"));
    }
}
