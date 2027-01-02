//! The board's temperature, power supply and USB disks, and the lines of the log worth showing and keeping.

use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard, Once, PoisonError};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use rustix::event::{PollFd, PollFlags, poll};
#[cfg(target_os = "linux")]
use rustix::io::Errno;

/// The journal is in memory: the warnings of the last few starts are kept here.
const KEPT: &str = "/data/fliks/config/fliks-tv/starts.log";
/// What `fliks-update` saved before it went back.
const WENT_BACK: &str = "/data/update/journal.log";
/// One line from `fliks-data` for each start that found a fault on the card.
const CARD_FAULTS: &str = "/data/card-faults";
/// Created once, then only opened: a read-only card refuses that without a write.
const CARD_PROBE: &str = "/data/fliks/config/fliks-tv/.card";
const STARTS: usize = 3;
const WIDE: usize = 240;
/// Often enough to have them after a hang, seldom enough for the card.
const KEEP_EVERY: Duration = Duration::from_secs(5 * 60);
/// Set once the app is told to stop: nothing is written after that.
static CLOSED: Mutex<bool> = Mutex::new(false);

/// What the memory card is like. A card gives no wear figure: only faults met are told.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Card {
    #[default]
    Ok,
    Worn,
    ReadOnly,
}

impl Card {
    /// The word of a box's state.
    pub fn name(self) -> &'static str {
        match self {
            Card::Ok => "ok",
            Card::Worn => "worn",
            Card::ReadOnly => "readonly",
        }
    }
}

pub fn card() -> Card {
    card_at(Path::new(CARD_FAULTS), Path::new(CARD_PROBE))
}

fn card_at(faults: &Path, probe: &Path) -> Card {
    let opened = fs::OpenOptions::new().write(true).create(true).truncate(false).open(probe);
    if opened.is_err_and(|e| unwritable(&e)) {
        return Card::ReadOnly;
    }
    // One may be chance.
    match fs::read_to_string(faults).is_ok_and(|f| f.lines().count() >= 2) {
        true => Card::Worn,
        false => Card::Ok,
    }
}

/// `EROFS`, or `EIO` once ext4 has shut the file system down.
fn unwritable(e: &io::Error) -> bool {
    #[cfg(target_os = "linux")]
    if e.raw_os_error() == Some(Errno::IO.raw_os_error()) {
        return true;
    }
    e.kind() == io::ErrorKind::ReadOnlyFilesystem
}

/// How long the box has been on.
pub fn uptime() -> Option<Duration> {
    let text = fs::read_to_string("/proc/uptime").ok()?;
    Duration::try_from_secs_f64(text.split(' ').next()?.parse().ok()?).ok()
}

/// One start of the box, as kept.
#[derive(Debug, PartialEq)]
pub struct Start {
    boot: String,
    /// It was asked to stop; false: cut off or frozen.
    pub clean: bool,
    pub lines: Vec<String>,
}

/// Headed by `# BOOT clean|cut`; a line of the journal never starts with `#`.
fn starts(text: &str) -> Vec<Start> {
    let mut all: Vec<Start> = Vec::new();
    for line in text.lines() {
        if let Some((boot, end)) = line.strip_prefix("# ").and_then(|h| h.split_once(' ')) {
            all.push(Start { boot: boot.into(), clean: end == "clean", lines: Vec::new() });
        } else if let Some(start) = all.last_mut() {
            start.lines.push(line.into());
        }
    }
    all
}

fn written(all: &[Start]) -> String {
    let start = |s: &Start| {
        let end = if s.clean { "clean" } else { "cut" };
        std::iter::once(format!("# {} {end}\n", s.boot)).chain(s.lines.iter().map(|l| format!("{l}\n"))).collect::<String>()
    };
    all.iter().map(start).collect()
}

/// This start put in its place, the oldest one dropped.
fn recorded(mut all: Vec<Start>, boot: &str, clean: bool, lines: Vec<String>) -> Vec<Start> {
    all.retain(|s| s.boot != boot);
    all.push(Start { boot: boot.into(), clean, lines });
    all.drain(..all.len().saturating_sub(STARTS));
    all
}

fn boot_id() -> io::Result<String> {
    Ok(fs::read_to_string("/proc/sys/kernel/random/boot_id")?.trim().into())
}

/// Written only when something is new, then aside and renamed.
fn keep_now(file: &Path, clean: bool) -> io::Result<()> {
    let cut = |l: String| l.chars().take(WIDE).collect();
    let lines = journal(&["-p", "warning", "-n", "40"]).into_iter().map(cut).collect();
    let before = fs::read_to_string(file).unwrap_or_default();
    let after = written(&recorded(starts(&before), &boot_id()?, clean, lines));
    if after == before {
        return Ok(());
    }
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("tmp");
    fs::write(&tmp, after)?;
    fs::rename(tmp, file)
}

/// Keeps this start's warnings, now and as they come.
pub fn keep() {
    std::thread::spawn(|| {
        loop {
            {
                let closed = CLOSED.lock().unwrap_or_else(PoisonError::into_inner);
                if *closed {
                    return;
                }
                let _ = keep_now(Path::new(KEPT), false);
            }
            std::thread::sleep(KEEP_EVERY);
        }
    });
}

/// The app was asked to stop: this start did not end on its own.
pub fn closed() {
    let mut closed = CLOSED.lock().unwrap_or_else(PoisonError::into_inner);
    *closed = true;
    let _ = keep_now(Path::new(KEPT), true);
}

/// The starts before this one, the latest last.
pub fn earlier_starts() -> Vec<Start> {
    let boot = boot_id().unwrap_or_default();
    let mut all = starts(&fs::read_to_string(KEPT).unwrap_or_default());
    all.retain(|s| s.boot != boot);
    all
}

/// The last lines of the log of an update that was gone back from.
pub fn went_back_log() -> Vec<String> {
    let text = fs::read_to_string(WENT_BACK).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(30)..].iter().map(|l| l.to_string()).collect()
}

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
    #[cfg(target_os = "linux")]
    static WATCH: Once = Once::new();
    #[cfg(target_os = "linux")]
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
    let ago = uptime()?.saturating_sub(logged_drop(&String::from_utf8_lossy(&log.stdout))?);
    Instant::now().checked_sub(ago)
}

/// The driver wakes a `poll` at each change of the alarm. Without the file, as on a PC, nothing waits.
#[cfg(target_os = "linux")]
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

/// Lines of the log of this start.
fn journal(args: &[&str]) -> Vec<String> {
    let out = Command::new("journalctl").args(["-b", "--no-pager", "-o", "short"]).args(args).output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).lines().map(str::to_string).collect()).unwrap_or_default()
}

/// The app's last lines, then the system's warnings, of this start.
pub fn log() -> Vec<String> {
    let mut lines = journal(&["-u", "fliks-app", "-n", "60"]);
    lines.extend(journal(&["-p", "warning", "-n", "60"]));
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
    fn the_last_three_starts_are_kept_and_this_one_replaced() {
        let line = |s: &str| vec![s.to_string()];
        let mut all = Vec::new();
        for boot in ["a", "b", "c", "d"] {
            all = recorded(starts(&written(&all)), boot, false, line(boot));
        }
        all = recorded(all, "d", true, line("end"));
        assert_eq!(all.iter().map(|s| (s.boot.as_str(), s.clean)).collect::<Vec<_>>(), [("b", false), ("c", false), ("d", true)]);
        assert_eq!(all[2].lines, ["end"]);
        assert_eq!(starts(&written(&all)), all);
        assert_eq!(starts("junk before any start\n"), []);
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

    #[test]
    fn a_card_is_worn_from_the_second_fault_and_read_only_when_it_refuses() {
        let dir = std::env::temp_dir().join(format!("fliks-card-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (faults, probe) = (dir.join("card-faults"), dir.join(".card"));
        assert_eq!(card_at(&faults, &probe), Card::Ok, "nothing said of it");
        fs::write(&faults, "fault\n").unwrap();
        assert_eq!(card_at(&faults, &probe), Card::Ok);
        fs::write(&faults, "fault\nfault\n").unwrap();
        assert_eq!(card_at(&faults, &probe), Card::Worn);
        assert!(unwritable(&Errno::ROFS.into()) && unwritable(&Errno::IO.into()));
        assert!(!unwritable(&Errno::ACCESS.into()) && !unwritable(&Errno::NOSPC.into()));
        fs::remove_dir_all(dir).unwrap();
    }
}
