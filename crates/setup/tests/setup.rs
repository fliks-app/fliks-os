//! The whole setup against a fake BlueZ and NetworkManager on a private bus, and a fake server.

mod fakes;

use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use fakes::{Brought, FakeBox, Reason};
use fliks_core::api::PairingStatus;
use fliks_setup::{Code, Fault, Progress, Status, Step};
use serde_json::{Value, json};

/// The next status at this step, whatever comes before.
fn until(statuses: &Receiver<Status>, wanted: impl Fn(&Status) -> bool) -> Status {
    loop {
        let status = statuses.recv_timeout(Duration::from_secs(10)).expect("no such status");
        if wanted(&status) {
            return status;
        }
    }
}

fn setup(id: u32, server: &str, wifi: Option<(&str, &str)>) -> Value {
    let mut command = json!({"v": 1, "id": id, "cmd": "setup", "server": server, "lang": "fr", "name": "Salon"});
    if let Some((ssid, password)) = wifi {
        command["wifi"] = json!({"ssid": ssid, "password": password});
    }
    command
}

#[test]
fn a_box_is_set_up_from_the_phone() {
    let fake = FakeBox::start(Default::default());
    let (mut handle, statuses) = fake.setup(Default::default());

    let waiting = until(&statuses, |_| true);
    assert_eq!((waiting.step, waiting.name.as_str()), (Step::Waiting, "Fliks Box 4F2A"));
    assert_eq!(fake.flags(), [["secure-write"], ["secure-read"]]);
    assert_eq!(fake.registered(), ["agent DisplayOnly", "default agent", "application", "advertisement Fliks Box 4F2A"]);
    assert!(!fake.accepts_just_works());

    fake.passkey(12345);
    until(&statuses, |s| matches!(&s.step, Step::PairingCode(code, _) if *code == Code("012345".into())));
    assert!(fake.pairable());

    let state = fake.read();
    assert_eq!((&state["step"], &state["id"]), (&json!("ready"), &json!(0)));
    assert_eq!(state["nets"], json!([{"ssid": "home", "signal": 70, "secure": true}, {"ssid": "cafe", "signal": 30, "secure": false}]));
    let connected = until(&statuses, |s| s.step == Step::Connected);
    assert_eq!(state["check"].as_str().unwrap(), connected.check.0);

    // A wrong password: said on both sides, the box stays where it was.
    fake.outcome(120, 7);
    fake.write(&setup(1, &fake.server, Some(("home", "bad password"))));
    let joining = until(&statuses, |s| s.step == Step::Joining);
    assert_eq!(joining.progress, [Progress::Running, Progress::Waiting, Progress::Waiting]);
    assert!(joining.remote_allowed() && joining.chosen.is_some());
    let refused = until(&statuses, |s| s.error == Some(Fault::WrongPassword));
    assert_eq!(refused.progress[0], Progress::Failed(Fault::WrongPassword));
    assert_eq!(fake.read()["error"], "wrong_password");

    // The same id again is the phone not knowing its write arrived.
    fake.write(&setup(1, &fake.server, Some(("home", "bad password"))));
    // In two pieces, as a phone with a small MTU does.
    fake.write_in_pieces(&setup(2, &fake.server, Some(("home", "good password"))));
    until(&statuses, |s| s.step == Step::Checking);
    let approve = until(&statuses, |s| matches!(s.step, Step::Approval(_)));
    assert_eq!(approve.step, Step::Approval(Code("012345".into())));
    assert_eq!((approve.progress[2], approve.wifi.as_deref()), (Progress::Running, Some("home")));
    assert!(!approve.remote_allowed());
    // A second phone pairing keeps its code while the first one reads on, until it reads itself.
    fake.pairing("other", 7);
    let shown = |s: &Status| matches!(s.step, Step::PairingCode(..));
    until(&statuses, shown);
    fake.read();
    std::thread::sleep(Duration::from_millis(200));
    assert!(statuses.try_iter().all(|s| shown(&s)));
    fake.read_as("other");
    until(&statuses, |s| matches!(s.step, Step::Approval(_)));
    let state = fake.read();
    assert_eq!((&state["step"], &state["code"], &state["wifi"]), (&json!("approve"), &json!("012345"), &json!("home")));
    assert_eq!(fake.activations(), 2);
    assert!(!fake.client.signed_in());

    fake.approve("approved");
    let done = until(&statuses, |s| s.step == Step::Done);
    let chosen = done.chosen.unwrap();
    assert_eq!((chosen.lang.as_str(), chosen.name.as_str()), ("fr", "Salon"));
    // The setup stores nothing: the interface does.
    assert!(!fake.client.signed_in());
    fake.client.sign_in(handle.approvals().unwrap().try_recv().unwrap()).unwrap();
    assert!(fake.client.signed_in());
    assert_eq!(fake.read()["step"], "done");
    // Nothing hides the success.
    fake.pairing("late", 9);
    std::thread::sleep(Duration::from_millis(200));
    assert!(statuses.try_iter().all(|s| s.step == Step::Done));

    let stopped = until(&statuses, |s| s.step == Step::Stopped);
    assert_eq!(stopped.error, None);
    assert_eq!(fake.registered()[4..], ["advertisement gone", "application gone", "agent gone"]);
    assert!(!fake.pairable());
    drop(handle);
}

#[test]
fn with_a_cable_no_wifi_is_needed_and_failures_are_retried() {
    let fake = FakeBox::start(fakes::Options { ethernet: true, ..Default::default() });
    let (_handle, statuses) = fake.setup(Default::default());
    assert_eq!(fake.read()["ethernet"], true);

    fake.write(&setup(1, "http://127.0.0.1:9", None));
    until(&statuses, |s| s.error == Some(Fault::ServerUnreachable));

    fake.write(&setup(2, &fake.server, None));
    until(&statuses, |s| matches!(s.step, Step::Approval(_)));
    fake.approve("expired");
    until(&statuses, |s| s.error == Some(Fault::CodeExpired));
    assert!(fake.read().get("code").is_none());

    fake.approve("pending");
    fake.write(&setup(3, &fake.server, None));
    until(&statuses, |s| matches!(s.step, Step::Approval(_)));
    assert_eq!(fake.activations(), 0);

    fake.write(&json!({"v": 2, "id": 4, "cmd": "scan"}));
    until(&statuses, |s| s.error == Some(Fault::Version));
}

fn host(id: u32) -> Value {
    json!({"v": 1, "id": id, "cmd": "setup", "host": true, "lang": "fr", "name": "Salon"})
}

#[test]
fn a_box_becomes_the_server_the_phone_asked_for() {
    let hosts = vec![Brought::Downloading(45), Brought::Installing];
    let fake = FakeBox::start(fakes::Options { ethernet: true, hosts });
    let (mut handle, statuses) = fake.setup(Default::default());
    assert_eq!(fake.read()["host"], true);

    fake.write(&host(1));
    until(&statuses, |s| s.step == Step::Checking);
    until(&statuses, |s| matches!(s.step, Step::Approval(_)));
    let state = fake.read();
    assert_eq!(
        (&state["step"], &state["code"], &state["url"], &state["setup"]),
        (&json!("approve"), &json!("012345"), &json!("http://10.0.0.5:4848"), &json!("305871"))
    );
    assert!(state.get("pct").is_none());

    fake.approve("approved");
    until(&statuses, |s| s.step == Step::Done);
    let state = fake.read();
    assert!(state.get("url").is_none() && state.get("setup").is_none());
    // The box reaches its own server from inside.
    fake.client.sign_in(handle.approvals().unwrap().try_recv().unwrap()).unwrap();
    assert_eq!(fake.client.server().as_deref(), Some(fake.server.as_str()));
}

#[test]
fn a_server_that_cannot_come_is_said_to_the_phone() {
    let fake = FakeBox::start(fakes::Options { ethernet: true, hosts: vec![Brought::Failed(Reason::Space)] });
    let (_handle, statuses) = fake.setup(Default::default());
    fake.write(&host(1));
    let failed = until(&statuses, |s| s.error == Some(Fault::NoSpace));
    assert_eq!(failed.progress, [Progress::Done, Progress::Failed(Fault::NoSpace), Progress::Waiting]);

    // An older box says nothing of it.
    let fake = FakeBox::start(Default::default());
    let (_handle, _statuses) = fake.setup(Default::default());
    assert!(fake.read().get("host").is_none());
}

#[test]
fn a_phone_gone_is_said_on_the_tv() {
    let fake = FakeBox::start(Default::default());
    let timing = fliks_setup::Timing { phone_lost: Duration::from_millis(300), ..Default::default() };
    let (handle, statuses) = fake.setup(timing);
    fake.read();
    until(&statuses, |s| s.step == Step::Connected);
    let lost = until(&statuses, |s| s.error == Some(Fault::PhoneLost));
    assert_eq!(lost.step, Step::Waiting);
    fake.read();
    until(&statuses, |s| s.step == Step::Connected && s.error.is_none());

    drop(handle);
    until(&statuses, |s| s.step == Step::Stopped);
    assert!(fake.registered().contains(&"advertisement gone".to_string()));
}

#[test]
fn a_pairing_code_expires_and_an_outcome_outlives_the_time_limit() {
    let fake = FakeBox::start(Default::default());
    let timing = fliks_setup::Timing {
        pairing: Duration::from_millis(200),
        service: Duration::from_millis(1500),
        server_retry: Duration::from_millis(1000),
        phone_lost: Duration::from_millis(300),
        ..Default::default()
    };
    let (_handle, statuses) = fake.setup_as(timing);
    fake.passkey(1);
    until(&statuses, |s| matches!(s.step, Step::PairingCode(..)));
    until(&statuses, |s| s.step == Step::Waiting);
    // Still being tried when the 1.5 s are up.
    fake.write(&setup(1, "http://127.0.0.1:9", None));
    until(&statuses, |s| s.error == Some(Fault::ServerUnreachable));
    assert_eq!(fake.read()["error"], "server_unreachable");
    assert_eq!(until(&statuses, |s| s.step == Step::Stopped).error, Some(Fault::TimedOut));
}

#[test]
fn past_five_codes_new_phones_are_refused_and_the_bonded_one_carries_on() {
    let fake = FakeBox::start(Default::default());
    let (_handle, statuses) = fake.setup(Default::default());
    until(&statuses, |_| true);
    for code in 0..6 {
        fake.pairing("neighbour", code);
    }
    let refused = until(&statuses, |s| s.error == Some(Fault::TooManyCodes));
    assert_eq!((&refused.step, fake.pairable()), (&Step::Waiting, false));
    assert!(!format!("{refused:?}").contains(&refused.check.0));
    fake.write(&setup(1, &fake.server, None));
    until(&statuses, |s| matches!(s.step, Step::Approval(_)));
}

#[test]
fn the_time_limit_waits_for_a_phone_that_is_there() {
    let fake = FakeBox::start(Default::default());
    let timing = fliks_setup::Timing { service: Duration::from_millis(300), phone_lost: Duration::from_millis(500), ..Default::default() };
    let (_handle, statuses) = fake.setup(timing);
    for _ in 0..10 {
        fake.read();
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(statuses.try_iter().all(|s| s.step != Step::Stopped));
    assert_eq!(until(&statuses, |s| s.step == Step::Stopped).error, Some(Fault::TimedOut));
}

#[test]
fn a_box_taken_off_the_air_changes_nothing_afterwards() {
    let fake = FakeBox::start(Default::default());
    fake.delay(Duration::from_millis(500), Duration::ZERO);
    let (handle, statuses) = fake.setup(Default::default());
    fake.write(&setup(1, &fake.server, Some(("home", "good password"))));
    until(&statuses, |s| s.step == Step::Joining);
    drop(handle);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!((fake.requests("/api/"), fake.client.server()), (0, None));
}

#[test]
fn another_server_replaces_the_session_only_once_approved() {
    let fake = FakeBox::start(Default::default());
    fake.client.use_server(fake.server.clone()).unwrap();
    fake.approve("approved");
    let Ok(PairingStatus::Approved(approval)) = fake.client.pairing_status("p1") else { panic!("not approved") };
    fake.client.sign_in(approval).unwrap();
    fake.approve("pending");
    let other = fake.other_server();

    let (mut handle, statuses) = fake.setup(Default::default());
    fake.write(&setup(1, &other, None));
    until(&statuses, |s| matches!(s.step, Step::Approval(_)));
    assert_eq!((fake.client.server().as_deref(), fake.client.signed_in()), (Some(fake.server.as_str()), true));

    fake.approve("approved");
    until(&statuses, |s| s.step == Step::Done);
    fake.client.sign_in(handle.approvals().unwrap().try_recv().unwrap()).unwrap();
    assert_eq!((fake.client.server().as_deref(), fake.client.signed_in()), (Some(other.as_str()), true));
}

#[test]
fn a_slow_server_does_not_hold_the_box_on_the_air() {
    let fake = FakeBox::start(Default::default());
    fake.delay(Duration::ZERO, Duration::from_secs(3));
    let (handle, statuses) = fake.setup(Default::default());
    fake.write(&setup(1, &fake.server, None));
    until(&statuses, |s| matches!(s.step, Step::Approval(_)));
    std::thread::sleep(Duration::from_millis(300));
    assert!(fake.requests("/pairing/status") > 0 && fake.pairable());

    let asked = std::time::Instant::now();
    drop(handle);
    assert!(asked.elapsed() < Duration::from_secs(1));
    assert!(!fake.pairable());
}

#[test]
fn without_bluetooth_it_says_so() {
    let bus = fakes::common::Bus::start();
    let config = fliks_setup::Config {
        product: "Fliks Box".into(),
        bus: bus.connect(),
        network: fliks_system::network::Network::new(bus.connect()),
        client: Arc::new(fliks_core::api::Client::open(fakes::session_file("none")).unwrap()),
        host: Arc::<fakes::FakeHost>::default(),
        timing: Default::default(),
    };
    assert_eq!(fliks_setup::Setup::start(config).err(), Some(Fault::Unavailable));
}
