//! System settings of the box: network, Bluetooth, sound, remote key maps and input devices.

// Only Linux talks to the box's services: the rest is built elsewhere for its types.
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

pub mod audio;
pub mod bluetooth;
#[cfg(target_os = "linux")]
pub mod bus;
pub mod cec;
pub mod clock;
pub mod device;
pub mod fan;
#[cfg(target_os = "linux")]
mod firetv;
pub mod hardware;
pub mod health;
pub mod hosting;
pub mod input;
pub mod network;
pub mod power;
pub mod remotes;
pub mod storage;
#[cfg(target_os = "linux")]
mod tizen;
pub mod tvs;
pub mod updates;
#[cfg(target_os = "linux")]
mod webos;
