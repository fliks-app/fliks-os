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
    let (mut setup, statuses) = match Config::system(client.clone()).and_then(Setup::start) {
        Ok(started) => started,
        Err(fault) => return println!("cannot start: {fault:?}"),
    };
    let approvals = setup.approvals();
    for status in statuses {
        if let Some(approval) = approvals.as_ref().and_then(|a| a.try_recv().ok()) {
            println!("signed in: {}", client.sign_in(approval).is_ok());
        }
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
