//! Drives the write paths by hand, on the box only.
//! A network change is undone after 60 s unless `--keep` is given.

use std::io::{Write, stdin, stdout};
use std::process::{Command, ExitCode};
use std::sync::mpsc::channel;
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use fliks_system::bluetooth::Bluetooth;
use fliks_system::input;
use fliks_system::network::{Address, Link, Network, Security};
use zbus::blocking::Connection;
use zbus::zvariant::{ObjectPath, OwnedObjectPath};

const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
/// Delete the profiles made since the checkpoint.
const DELETE_NEW: u32 = 2;

/// Writing to a closed SSH session must not stop a change halfway, which `println!` would.
macro_rules! say {
    ($($t:tt)*) => {{ let _ = writeln!(stdout(), $($t)*); }};
}

unsafe extern "C" {
    fn signal(number: i32, handler: usize) -> usize;
}

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() -> ExitCode {
    if fliks_system::device::product().is_none() {
        eprintln!("refused: not a Fliks device");
        return ExitCode::from(2);
    }
    // SIGHUP (1) ignored (SIG_IGN is 1).
    unsafe { signal(1, 1) };
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut flag = |name: &str| {
        let before = args.len();
        args.retain(|a| a != name);
        args.len() != before
    };
    let (keep, hidden) = (flag("--keep"), flag("--hidden"));
    match run(&args.iter().map(String::as_str).collect::<Vec<_>>(), keep, hidden) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            say!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[&str], keep: bool, hidden: bool) -> Result {
    let network = || Network::system().map_err(debug);
    let bluetooth = || Bluetooth::system().map_err(debug);
    match *args {
        ["scan"] => {
            let network = network()?;
            network.scan().map_err(debug)?;
            thread::sleep(Duration::from_secs(5));
            for n in network.nearby().map_err(debug)? {
                let name = String::from_utf8_lossy(&n.ssid);
                say!("{:3} {:?} known {} connected {} {name}", n.signal, n.security, n.known, n.connected);
            }
        }
        ["join", ssid] => {
            let network = network()?;
            let password = read_password()?;
            let security = if hidden {
                if password.is_some() { Security::Wpa2 } else { Security::Open }
            } else {
                let nearby = network.nearby().map_err(debug)?;
                nearby.iter().find(|n| n.ssid == ssid.as_bytes()).ok_or("NotFound")?.security
            };
            guarded(keep, || network.join(ssid.as_bytes(), security, password.as_deref(), hidden).map_err(debug))?;
        }
        ["forget-net", ssid] => {
            let network = network()?;
            guarded(keep, || network.forget(ssid.as_bytes()).map_err(debug))?;
        }
        ["address", link, ref rest @ ..] => {
            let link = match link {
                "wifi" => Link::Wifi,
                "ethernet" => Link::Ethernet,
                _ => return Err("wifi or ethernet".into()),
            };
            let address = parse_address(rest)?;
            let network = network()?;
            guarded(keep, || network.set_address(link, &address).map_err(debug))?;
        }
        ["discover", seconds] => {
            let bluetooth = bluetooth()?;
            let limit = Duration::from_secs(seconds.parse()?);
            bluetooth.start_discovery(limit).map_err(debug)?;
            thread::sleep(limit);
            for d in bluetooth.state().map_err(debug)?.devices {
                say!("{} {:?} paired {} connected {} {}", d.address, d.kind, d.paired, d.connected, d.name);
            }
        }
        ["setup", mac] => {
            let bluetooth = bluetooth()?;
            let (tx, rx) = channel();
            let start = Instant::now();
            let address = mac.to_uppercase();
            let setup = thread::spawn(move || bluetooth.setup(&address, &tx));
            for step in rx {
                say!("{:6.1} s {step:?}", start.elapsed().as_secs_f32());
            }
            setup.join().map_err(|_| "setup panicked")?.map_err(debug)?;
        }
        ["forget-bt", mac] => {
            let bluetooth = bluetooth()?;
            let controls = controls(&bluetooth)?;
            let controls: Vec<&str> = controls.iter().map(String::as_str).collect();
            bluetooth.forget(&mac.to_uppercase(), &controls).map_err(debug)?;
        }
        ["power", state @ ("on" | "off")] => {
            let bluetooth = bluetooth()?;
            let controls = controls(&bluetooth)?;
            let controls: Vec<&str> = controls.iter().map(String::as_str).collect();
            bluetooth.set_powered(state == "on", &controls).map_err(debug)?;
        }
        ["keys"] => {
            for event in input::watch(Arc::new(RwLock::default())).map_err(debug)? {
                say!("{event:?}");
            }
        }
        _ => {
            return Err("scan | join <ssid> [--hidden] | forget-net <ssid> | address <wifi|ethernet> auto|<ip/prefix> <gateway> <dns> \
                         | discover <seconds> | setup <mac> | forget-bt <mac> | power on|off | keys; network changes take --keep"
                .into());
        }
    }
    Ok(())
}

fn debug(error: impl std::fmt::Debug) -> String {
    format!("{error:?}")
}

/// The Bluetooth controls usable now; others (USB, CEC) are not counted, so this errs towards refusing.
fn controls(bluetooth: &Bluetooth) -> Result<Vec<String>> {
    let devices = bluetooth.state().map_err(debug)?.devices;
    Ok(devices.into_iter().filter(|d| d.ready && d.kind.is_control()).map(|d| d.address).collect())
}

fn read_password() -> Result<Option<String>> {
    let _ = write!(stdout(), "password (empty: saved or none): ");
    stdout().flush()?;
    let echo = |mode| Command::new("stty").arg(mode).status();
    let hidden = echo("-echo")?.success();
    let mut line = String::new();
    let read = stdin().read_line(&mut line);
    if hidden {
        echo("echo")?;
        say!();
    }
    read?;
    let password = line.trim_end_matches(['\r', '\n']);
    Ok((!password.is_empty()).then(|| password.to_string()))
}

fn parse_address(args: &[&str]) -> Result<Address> {
    Ok(match *args {
        ["auto"] => Address::Auto,
        [address, gateway, dns] => {
            let (address, prefix) = address.split_once('/').ok_or("address as ip/prefix")?;
            Address::Manual {
                address: address.parse()?,
                prefix: prefix.parse()?,
                gateway: gateway.parse()?,
                dns: dns.split(',').map(str::parse).collect::<std::result::Result<_, _>>()?,
            }
        }
        _ => return Err("auto, or <ip/prefix> <gateway> <dns>".into()),
    })
}

/// NetworkManager holds the undo itself, so it happens even if this process or the SSH session dies.
fn guarded(keep: bool, change: impl FnOnce() -> std::result::Result<(), String>) -> Result {
    if keep {
        change()?;
        say!("done, kept");
        return Ok(());
    }
    let conn = Connection::system()?;
    // Long enough for the change itself; no device listed means all of them.
    let all: Vec<ObjectPath> = Vec::new();
    let checkpoint: OwnedObjectPath =
        conn.call_method(Some(NM), NM_PATH, Some(NM), "CheckpointCreate", &(all, 180u32, DELETE_NEW))?.body().deserialize()?;
    let result = change();
    conn.call_method(Some(NM), NM_PATH, Some(NM), "CheckpointAdjustRollbackTimeout", &(&checkpoint, 60u32))?;
    result?;
    say!("done, undone in 60 s (--keep to keep)");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(parse_address(&["auto"]).unwrap(), Address::Auto);
        assert!(matches!(parse_address(&["10.0.0.9/24", "10.0.0.1", "10.0.0.2,10.0.0.3"]), Ok(Address::Manual { prefix: 24, .. })));
        assert!(parse_address(&["10.0.0.9", "10.0.0.1", "10.0.0.2"]).is_err());
    }
}
