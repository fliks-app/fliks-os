//! Everything the box does that needs neither a screen nor a device: API, session, focus, text entry.

pub mod api;
pub mod boxes;
pub mod focus;
pub mod karaoke;
pub mod keyboard;
pub mod livetv;
pub mod memory;
pub mod models;
pub mod music;
pub mod party;
pub mod playback;
pub mod profile;
pub mod redact;
pub mod remote;
pub mod spoiler;
pub mod spoken;
pub mod tracks;
pub mod watch_queue;

/// Where a box asks for its updates.
pub const UPDATE_SITE: &str = "https://fliksos-ota-manifest.fliks.media";
