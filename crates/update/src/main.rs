//! fliks-fetch: brings the next system image to /data; `fliks-update` installs it.
//!
//! `fliks-fetch` does one step (run every minute), `fliks-fetch probe` says if a source answers.

use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitCode};

mod fetch;
#[cfg(test)]
mod tests;

use fetch::{Config, Now};

fn main() -> ExitCode {
    let cfg = Config::default();
    let probe =
        std::env::args().next().is_some_and(|a| a.ends_with("fliks-probe")) || std::env::args().nth(1).is_some_and(|a| a == "probe");
    if probe {
        return probe_as_owner(&cfg);
    }
    let uptime = std::fs::read_to_string("/proc/uptime").unwrap_or_default();
    let now = Now {
        uptime: uptime.split('.').next().and_then(|s| s.parse().ok()).unwrap_or(0),
        app_failed: Command::new("systemctl")
            .args(["show", "-P", "ActiveState", "fliks-app"])
            .output()
            .is_ok_and(|o| o.stdout.starts_with(b"failed")),
    };
    match fetch::step(&cfg, &now) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("<3>fliks-fetch: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The updater asks as root: a session refreshed by root would be unreadable to the app.
fn probe_as_owner(cfg: &Config) -> ExitCode {
    if rustix::process::geteuid().is_root()
        && let Ok(owner) = std::fs::metadata(Path::new(&cfg.data))
        && owner.uid() != 0
    {
        let status = Command::new("/proc/self/exe").arg("probe").uid(owner.uid()).gid(owner.gid()).status();
        return if status.is_ok_and(|s| s.success()) { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    if fetch::probe(cfg) { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
