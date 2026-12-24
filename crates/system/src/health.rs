//! The board's temperature, power supply and USB disks, and the lines of the log worth showing.

use std::fs::{self, File};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;

/// Degrees Celsius.
pub fn temperature() -> Option<u32> {
    let milli: u32 = fs::read_to_string("/sys/class/thermal/thermal_zone0/temp").ok()?.trim().parse().ok()?;
    Some(milli / 1000)
}

/// The voltage dropped in the last 2 s: the driver reads and clears the firmware's flag that often.
pub fn weak_power() -> bool {
    weak(Path::new("/sys/class/hwmon"))
}

fn weak(hwmon: &Path) -> bool {
    alarm(hwmon).is_some_and(|a| fs::read_to_string(a).unwrap_or_default().trim() == "1")
}

fn alarm(hwmon: &Path) -> Option<PathBuf> {
    let devices = fs::read_dir(hwmon).into_iter().flatten().flatten().map(|d| d.path());
    let mut volt = devices.filter(|d| fs::read_to_string(d.join("name")).unwrap_or_default().trim() == "rpi_volt");
    volt.next().map(|d| d.join("in0_lcrit_alarm"))
}

static DROPPED: AtomicBool = AtomicBool::new(false);

/// The driver wakes a `poll` at each change of the alarm: a timer could miss the 2 s it stays up.
fn wait_for_drops() {
    let Some(Ok(mut file)) = alarm(Path::new("/sys/class/hwmon")).map(File::open) else { return };
    let mut value = String::new();
    loop {
        value.clear();
        if file.rewind().and_then(|()| file.read_to_string(&mut value)).is_err() {
            return;
        }
        if value.trim() == "1" {
            DROPPED.store(true, Ordering::Relaxed);
        }
        match poll(&mut [PollFd::new(&file, PollFlags::PRI)], None) {
            Err(e) if e != Errno::INTR => return,
            _ => {}
        }
    }
}

/// What tells that a disk lacks current.
#[derive(Debug, Default)]
pub struct Current {
    /// The voltage dropped since the last look.
    pub weak: bool,
    /// The USB disks, as "sda".
    pub disks: Vec<String>,
    /// The system's last restart of a dead USB controller.
    pub reset: Option<Reset>,
}

#[derive(Debug, PartialEq)]
pub struct Reset {
    pub dead: bool,
    /// The kernel saw the voltage drop just before.
    pub power: bool,
    /// Uptime: another one is another event.
    pub at: String,
}

pub fn current() -> Current {
    static WATCH: Once = Once::new();
    WATCH.call_once(|| drop(std::thread::spawn(wait_for_drops)));
    Current {
        weak: DROPPED.swap(false, Ordering::Relaxed),
        disks: usb_disks(Path::new("/sys/block")),
        reset: fs::read_to_string("/run/fliks-usb.state").ok().and_then(|text| reset(&text)),
    }
}

fn usb_disks(block: &Path) -> Vec<String> {
    fs::read_dir(block)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|d| fs::read_link(d.path()).is_ok_and(|to| to.to_string_lossy().contains("/usb")))
        .map(|d| d.file_name().to_string_lossy().into_owned())
        .collect()
}

/// `result=ok|dead`, `power=0|1` and `at=UPTIME`, a line each.
fn reset(text: &str) -> Option<Reset> {
    let value = |key: &str| text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='));
    Some(Reset { dead: value("result")? == "dead", power: value("power")? == "1", at: value("at")?.into() })
}

/// The app's last lines, then the system's warnings, of this start.
pub fn log() -> Vec<String> {
    let journal = |args: &[&str]| {
        let out = Command::new("journalctl").args(["-b", "--no-pager", "-o", "short", "-n", "60"]).args(args).output();
        out.map(|o| String::from_utf8_lossy(&o.stdout).lines().map(str::to_string).collect::<Vec<_>>()).unwrap_or_default()
    };
    let mut lines = journal(&["-u", "fliks-app"]);
    lines.extend(journal(&["-p", "warning"]));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_usb_state_and_disks_are_read() {
        let read = reset("result=dead\npower=1\ncount=3\nat=500\n");
        assert_eq!(read, Some(Reset { dead: true, power: true, at: "500".into() }));
        assert_eq!(reset("result=ok\n"), None);

        let root = std::env::temp_dir().join(format!("fliks-block-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink("../devices/pci/usb2/2-1/block/sda", root.join("sda")).unwrap();
        std::os::unix::fs::symlink("../devices/mmc/block/mmcblk0", root.join("mmcblk0")).unwrap();
        assert_eq!(usb_disks(&root), ["sda"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_the_voltage_alarm_counts() {
        let root = std::env::temp_dir().join(format!("fliks-hwmon-{}", std::process::id()));
        let device = root.join("hwmon0");
        fs::create_dir_all(&device).unwrap();
        fs::write(device.join("name"), "rpi_volt\n").unwrap();
        fs::write(device.join("in0_lcrit_alarm"), "0\n").unwrap();
        assert!(!weak(&root));
        fs::write(device.join("in0_lcrit_alarm"), "1\n").unwrap();
        assert!(weak(&root));
        fs::remove_dir_all(root).unwrap();
    }
}
