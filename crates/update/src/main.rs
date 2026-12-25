//! fliks-fetch: brings the next system image to /data; `fliks-update` installs it.
//!
//! `fliks-fetch` does one step (run every minute), `fliks-fetch server` one for the box's own server,
//! `fliks-fetch probe` says if a source answers, `fliks-fetch ask` what the box's own server says
//! (0 yes, 1 no, 2 it does not say).

use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::{SystemTime, UNIX_EPOCH};

mod fetch;
#[cfg(test)]
mod tests;

use fetch::{Config, Now};

fn main() -> ExitCode {
    if let Some("ask") = std::env::args().nth(1).as_deref() {
        let said = fetch::ask(&Config::server().server, &std::env::args().nth(2).unwrap_or_default());
        return ExitCode::from(said.map_or(2, |yes| u8::from(!yes)));
    }
    let server = std::env::args().nth(1).is_some_and(|a| a == "server");
    let cfg = if server { Config::server() } else { Config::default() };
    let probe =
        std::env::args().next().is_some_and(|a| a.ends_with("fliks-probe")) || std::env::args().nth(1).is_some_and(|a| a == "probe");
    if probe {
        return probe_as_owner(&cfg);
    }
    let uptime = std::fs::read_to_string("/proc/uptime").unwrap_or_default();
    let now = Now {
        uptime: uptime.split('.').next().and_then(|s| s.parse().ok()).unwrap_or(0),
        time: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        // Only the system can repair the app.
        app_failed: !server
            && Command::new("systemctl")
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
