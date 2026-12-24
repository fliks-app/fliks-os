//! The board's temperature, power supply and USB disks, and the lines of the log worth showing.

use std::fs::{self, File};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard, Once, PoisonError};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;

/// Degrees Celsius.
pub fn temperature() -> Option<u32> {
    let milli: u32 = fs::read_to_string("/sys/class/thermal/thermal_zone0/temp").ok()?.trim().parse().ok()?;
    Some(milli / 1000)
}

/// A drop stays worth showing this long.
const REMEMBERED: Duration = Duration::from_secs(3600);

/// What the alarm said so far, the driver itself keeping it for 2 s only.
#[derive(Default)]
struct Drops {
    low: bool,
    /// When the voltage was last seen low.
    last: Option<Instant>,
}

impl Drops {
    fn alarm(&mut self, low: bool, now: Instant) {
        if low || self.low {
            self.last = Some(now);
        }
        self.low = low;
    }

    fn weak(&self, now: Instant) -> bool {
        self.low || self.last.is_some_and(|at| now.saturating_duration_since(at) < REMEMBERED)
    }
}

static DROPS: Mutex<Drops> = Mutex::new(Drops { low: false, last: None });

/// The one place that keeps them, fed once asked for.
fn drops() -> MutexGuard<'static, Drops> {
    static WATCH: Once = Once::new();
    WATCH.call_once(|| drop(std::thread::spawn(wait_for_drops)));
    DROPS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The voltage dropped within the last hour of this start.
pub fn weak_power() -> bool {
    drops().weak(Instant::now())
}

fn alarm(hwmon: &Path) -> Option<PathBuf> {
    let devices = fs::read_dir(hwmon).into_iter().flatten().flatten().map(|d| d.path());
    let mut volt = devices.filter(|d| fs::read_to_string(d.join("name")).unwrap_or_default().trim() == "rpi_volt");
    volt.next().map(|d| d.join("in0_lcrit_alarm"))
}

/// How long after the start of the box its log last told of a drop.
fn logged_drop(log: &str) -> Option<Duration> {
    let line = log.lines().rfind(|l| l.contains("Undervoltage detected"))?;
    Duration::try_from_secs_f64(line.trim_start_matches('[').split(']').next()?.trim().parse().ok()?).ok()
}

/// One from before the app started.
fn earlier_drop() -> Option<Instant> {
    let log = Command::new("journalctl").args(["-k", "-b", "-q", "--no-pager", "-o", "short-monotonic"]).output().ok()?;
    let up = fs::read_to_string("/proc/uptime").ok()?.split(' ').next()?.parse().ok()?;
    let ago = Duration::try_from_secs_f64(up).ok()?.saturating_sub(logged_drop(&String::from_utf8_lossy(&log.stdout))?);
    Instant::now().checked_sub(ago)
}

/// The driver wakes a `poll` at each change of the alarm. Without the file, as on a PC, nothing waits.
fn wait_for_drops() {
    let Some(Ok(mut file)) = alarm(Path::new("/sys/class/hwmon")).map(File::open) else { return };
    let earlier = earlier_drop();
    DROPS.lock().unwrap_or_else(PoisonError::into_inner).last = earlier;
    let mut value = String::new();
    loop {
        value.clear();
        if file.rewind().and_then(|()| file.read_to_string(&mut value)).is_err() {
            return;
        }
        DROPS.lock().unwrap_or_else(PoisonError::into_inner).alarm(value.trim() == "1", Instant::now());
        match poll(&mut [PollFd::new(&file, PollFlags::PRI)], None) {
            Err(e) if e != Errno::INTR => return,
            _ => {}
        }
    }
}

/// What tells that a disk lacks current.
#[derive(Debug, Default)]
pub struct Current {
    /// When the voltage was last seen low.
    pub dropped: Option<Instant>,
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
    Current {
        dropped: drops().last,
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
    fn a_drop_is_shown_for_an_hour() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut drops = Drops::default();
        drops.alarm(false, at(0));
        assert!(!drops.weak(at(0)));
        drops.alarm(true, at(1));
        assert!(drops.weak(at(9000)), "still low");
        drops.alarm(false, at(9001));
        assert!(drops.weak(at(9001 + 3599)));
        assert!(!drops.weak(at(9001 + 3600)));
    }

    #[test]
    fn the_last_drop_of_the_log_is_read() {
        let log = "[    3.100000] fliks-box kernel: hwmon hwmon1: Undervoltage detected!\n\
                   [    9.200000] fliks-box kernel: hwmon hwmon1: Voltage normalised\n\
                   [ 1234.500000] fliks-box kernel: hwmon hwmon1: Undervoltage detected!\n\
                   [ 1300.000000] fliks-box kernel: usb 2-2: USB disconnect, device number 2\n";
        assert_eq!(logged_drop(log), Some(Duration::from_millis(1_234_500)));
        assert_eq!(logged_drop("[    1.000000] fliks-box kernel: ready\n"), None);
    }

    #[test]
    fn only_the_voltage_sensor_is_waited_on() {
        let root = std::env::temp_dir().join(format!("fliks-hwmon-{}", std::process::id()));
        let device = root.join("hwmon0");
        fs::create_dir_all(&device).unwrap();
        fs::write(device.join("name"), "cpu_thermal\n").unwrap();
        assert_eq!(alarm(&root), None);
        fs::write(device.join("name"), "rpi_volt\n").unwrap();
        assert_eq!(alarm(&root), Some(device.join("in0_lcrit_alarm")));
        fs::remove_dir_all(root).unwrap();
    }
}
