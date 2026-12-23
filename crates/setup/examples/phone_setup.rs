//! Puts this box on the air and prints what the TV would show. For the real-device checklist; run on the box.

use std::sync::Arc;

use fliks_core::api::Client;
use fliks_setup::{Config, Setup, Step};

fn main() {
    if fliks_system::device::product().is_none() {
        return eprintln!("refused: not a Fliks device");
    }
    let session = std::env::temp_dir().join("fliks-setup-example/session.json");
    let client = Arc::new(Client::open(session).expect("session file"));
    let (_setup, statuses) = match Config::system(client).and_then(Setup::start) {
        Ok(started) => started,
        Err(fault) => return println!("cannot start: {fault:?}"),
    };
    for status in statuses {
        // The codes are what the TV displays: printed here, never logged by the box.
        let shown = match &status.step {
            Step::PairingCode(code, _) => format!("type this on the phone: {}", code.0),
            Step::Connected => format!("check number: {}", status.check.0),
            Step::Approval(code) => format!("quick-connect code: {}", code.0),
            step => format!("{step:?}"),
        };
        println!("{} | {shown} | {:?} {:?} {:?}", status.name, status.progress, status.error, status.chosen);
        if status.step == Step::Stopped {
            break;
        }
    }
}
