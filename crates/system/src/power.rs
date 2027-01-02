//! Restarting, asked of logind; polkit lets the app do that and no more.

use std::fs::{self, OpenOptions};
use std::path::Path;
#[cfg(target_os = "linux")]
use zbus::blocking::Connection;

#[cfg(target_os = "linux")]
pub fn restart() -> zbus::Result<()> {
    Connection::system()?.call_method(
        Some("org.freedesktop.login1"),
        "/org/freedesktop/login1",
        Some("org.freedesktop.login1.Manager"),
        "Reboot",
        &(false,),
    )?;
    Ok(())
}

/// The first start of the app since the box was powered on or restarted by someone, not by an
/// update on trial or by the app coming back.
pub fn powered_on(run: &Path, update: &Path) -> bool {
    let first = OpenOptions::new().write(true).create_new(true).open(run.join("started")).is_ok();
    let state = fs::read_to_string(update).unwrap_or_default();
    let has = |key| state.lines().any(|l| l.starts_with(key));
    first && !(has("version=") && !has("result="))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_first_start_of_a_settled_system_counts() {
        let run = std::env::temp_dir().join(format!("fliks-started-{}", std::process::id()));
        fs::create_dir_all(&run).unwrap();
        let update = run.join("state");
        assert!(powered_on(&run, &update));
        assert!(!powered_on(&run, &update), "the app came back");
        fs::remove_file(run.join("started")).unwrap();
        fs::write(&update, "version=1.1.0\ntries=1\n").unwrap();
        assert!(!powered_on(&run, &update), "an update on trial");
        fs::remove_dir_all(run).unwrap();
    }
}
