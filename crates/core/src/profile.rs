//! What an app tells the server it can play, built from what was detected on this setup.

use serde_json::{Value, json};

use crate::api::Identity;

#[derive(Clone, Debug)]
pub struct DeviceCaps {
    pub name: String,
    /// The TV's EDID says HDR10 and HLG.
    pub hdr10: bool,
    /// Its decoder takes H.264 above 1080p.
    pub h264_4k: bool,
    /// Its decoder takes HEVC.
    pub hevc: bool,
    /// And above 1080p.
    pub hevc_4k: bool,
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
pub fn device_profile(who: Identity, caps: &DeviceCaps) -> Value {
    let (width, height) = if caps.h264_4k { (4096, 2160) } else { (1920, 1080) };
    let mut videos = vec!["h264", "avc1"];
    let mut conditions = vec![json!({"codec": "h264", "profiles": ["baseline", "constrained baseline", "main", "high"],
        "maxBitDepth": 8, "maxWidth": width, "maxHeight": height})];
    if caps.hevc {
        videos.extend(["hevc", "h265", "hvc1", "hev1"]);
        let (width, height) = if caps.hevc_4k { (4096, 2160) } else { (1920, 1080) };
        conditions.push(json!({"codec": "hevc", "profiles": ["main", "main 10"],
            "maxBitDepth": 10, "maxWidth": width, "maxHeight": height}));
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
        "systemName": who.system,
        "appVersion": who.version,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::BOX;

    fn caps(hdr10: bool) -> DeviceCaps {
        DeviceCaps { name: "Box".into(), hdr10, h264_4k: false, hevc: true, hevc_4k: true, max_bitrate: 0 }
    }

    #[test]
    fn the_profile_follows_the_setup() {
        assert_eq!(device_profile(BOX, &caps(false))["supportsHdr"], false);
        let hdr = device_profile(BOX, &caps(true));
        assert_eq!(hdr["supportsHdr"], true);
        assert_eq!(hdr["maxAudioChannels"], 8);
        assert_eq!(hdr["cropsBlackBarsLocally"], true);
        let videos = hdr["directPlayProfiles"][0]["videoCodecs"].to_string();
        assert!(!videos.contains("av1") && !videos.contains("vp9"));
        assert_eq!(hdr["codecConditions"][0]["maxBitDepth"], 8);
        assert_eq!(hdr["codecConditions"][0]["maxHeight"], 1080);
        assert_eq!(hdr["codecConditions"][1]["maxHeight"], 2160);
        let able = device_profile(BOX, &DeviceCaps { h264_4k: true, ..caps(false) });
        assert_eq!(able["codecConditions"][0]["maxHeight"], 2160);
        let h264_only = device_profile(BOX, &DeviceCaps { hevc: false, ..caps(false) }).to_string();
        assert!(!h264_only.contains("hevc") && !h264_only.contains("h265"));
    }

    #[test]
    fn the_box_says_byte_for_byte_what_it_did() {
        let expected = r#"{"appVersion":"VERSION","codecConditions":[{"codec":"h264","maxBitDepth":8,"maxHeight":1080,"maxWidth":1920,"profiles":["baseline","constrained baseline","main","high"]},{"codec":"hevc","maxBitDepth":10,"maxHeight":2160,"maxWidth":4096,"profiles":["main","main 10"]}],"cropsBlackBarsLocally":true,"deviceName":"Box","deviceType":"desktop","directPlayProfiles":[{"audioCodecs":["aac","ac3","eac3","opus","flac","alac","mp3","dts","truehd","vorbis","mp2","pcm_s16le","pcm_s24le","pcm_bluray"],"containers":["mp4","mov","m4v","mkv","webm","ts","m2ts","mts","avi","flv","mpg","mpeg","wmv","ogm"],"videoCodecs":["h264","avc1","hevc","h265","hvc1","hev1"]},{"audioCodecs":["mp3","aac","alac","flac","vorbis","opus","pcm_s16le","pcm_s24le","pcm_s16be","pcm_s24be"],"containers":["mp3","aac","m4a","mp4","flac","ogg","opus","wav","aiff"],"videoCodecs":[]}],"dolbyVisionProfiles":[],"maxAudioChannels":8,"maxStreamingBitrate":0,"probesSegZero":true,"supportsAbr":false,"supportsDirectPlay":true,"supportsDolbyVision":false,"supportsHdr":false,"supportsHlsSubtitles":false,"supportsImageSubtitles":true,"switchesDirectPlayAudio":true,"systemName":"Fliks OS","useTs":false}"#.replace("VERSION", env!("CARGO_PKG_VERSION"));
        assert_eq!(device_profile(BOX, &caps(false)).to_string(), expected);
    }

    #[test]
    fn another_app_speaks_for_itself_and_bounds_hevc() {
        let who = Identity { platform: "other", version: "9.9", system: "Other", form_factor: "phone" };
        let profile = device_profile(who, &DeviceCaps { hevc_4k: false, ..caps(false) });
        assert_eq!((&profile["systemName"], &profile["appVersion"]), (&json!("Other"), &json!("9.9")));
        assert_eq!(profile["codecConditions"][1]["maxHeight"], 1080);
        assert!(!profile.to_string().contains("Fliks OS"));
    }
}
