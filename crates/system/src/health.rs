//! The board's temperature and power supply, and the lines of the log worth showing.

use std::fs;
use std::path::Path;
use std::process::Command;

/// Degrees Celsius.
pub fn temperature() -> Option<u32> {
    let milli: u32 = fs::read_to_string("/sys/class/thermal/thermal_zone0/temp").ok()?.trim().parse().ok()?;
    Some(milli / 1000)
}

/// The Pi's firmware saw the voltage drop since the start.
pub fn weak_power() -> bool {
    weak(Path::new("/sys/class/hwmon"))
}

fn weak(hwmon: &Path) -> bool {
    let read = |p: &Path| fs::read_to_string(p).unwrap_or_default();
    fs::read_dir(hwmon)
        .into_iter()
        .flatten()
        .flatten()
        .any(|d| read(&d.path().join("name")).trim() == "rpi_volt" && read(&d.path().join("in0_lcrit_alarm")).trim() == "1")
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
