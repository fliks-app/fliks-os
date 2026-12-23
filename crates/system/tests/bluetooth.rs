mod common;

use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use common::{Bus, Managed, object, path, props, v};
use fliks_system::bluetooth::{Bluetooth, Error, Kind, Step};
use zbus::interface;
use zbus::message::Header;
use zbus::zvariant::OwnedObjectPath;

const REMOTE: &str = "/org/bluez/hci0/dev_AA";
const KEYBOARD: &str = "/org/bluez/hci0/dev_BB";

#[derive(Default)]
struct Bluez {
    paired: Vec<String>,
    connected: Vec<String>,
    log: Vec<String>,
    agent: Option<(String, String)>,
    refuse: bool,
    /// Where the input device appears, a moment after the connection.
    sys: Option<PathBuf>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Bluez>>);

struct Manager(Fake);
struct Agents(Fake);
struct Adapter(Fake);
struct Device(Fake, &'static str, &'static str);

#[interface(name = "org.freedesktop.DBus.ObjectManager")]
impl Manager {
    fn get_managed_objects(&self) -> Managed {
        let bluez = self.0.0.lock().unwrap();
        let mut all = Managed::new();
        object(&mut all, "/org/bluez/hci0", [("org.bluez.Adapter1", props([("Powered", v(true)), ("Discovering", v(false))]))]);
        let flag = |list: &[String], path: &str| v(list.iter().any(|p| p == path));
        for (path, address, name, icon, modalias) in [
            (REMOTE, "AA:00:00:00:00:01", "AR", "input-keyboard", "usb:v0171p043Ed0100"),
            (KEYBOARD, "BB:00:00:00:00:02", "Keys", "input-keyboard", ""),
        ] {
            object(
                &mut all,
                path,
                [
                    (
                        "org.bluez.Device1",
                        props([
                            ("Address", v(address)),
                            ("Name", v(name)),
                            ("Alias", v(name)),
                            ("Icon", v(icon)),
                            ("Modalias", v(modalias)),
                            ("Paired", flag(&bluez.paired, path)),
                            ("Connected", flag(&bluez.connected, path)),
                        ]),
                    ),
                    ("org.bluez.Battery1", props([("Percentage", v(80u8))])),
                ],
            );
        }
        all
    }
}

#[interface(name = "org.bluez.AgentManager1")]
impl Agents {
    fn register_agent(&self, _agent: OwnedObjectPath, capability: String, #[zbus(header)] header: Header<'_>) {
        let sender = header.sender().unwrap().to_string();
        let mut bluez = self.0.0.lock().unwrap();
        bluez.log.push(format!("agent {capability}"));
        bluez.agent = Some((sender, capability));
    }

    fn unregister_agent(&self, _agent: OwnedObjectPath) {
        self.0.0.lock().unwrap().log.push("agent gone".into());
    }
}

#[interface(name = "org.bluez.Adapter1")]
impl Adapter {
    fn start_discovery(&self) {
        self.0.0.lock().unwrap().log.push("search".into());
    }

    fn stop_discovery(&self) {
        self.0.0.lock().unwrap().log.push("search over".into());
    }

    fn remove_device(&self, device: OwnedObjectPath) {
        self.0.0.lock().unwrap().log.push(format!("remove {}", device.as_str()));
    }

    #[zbus(property)]
    fn set_powered(&mut self, on: bool) {
        self.0.0.lock().unwrap().log.push(format!("powered {on}"));
    }

    #[zbus(property)]
    fn powered(&self) -> bool {
        true
    }
}

#[interface(name = "org.bluez.Device1")]
impl Device {
    async fn pair(&self, #[zbus(connection)] conn: &zbus::Connection) -> zbus::fdo::Result<()> {
        let (refuse, agent) = {
            let bluez = self.0.0.lock().unwrap();
            (bluez.refuse, bluez.agent.clone())
        };
        if refuse {
            return Err(zbus::fdo::Error::AuthFailed("no".into()));
        }
        let (client, capability) = agent.expect("an agent");
        let agent = |method| (Some(client.clone()), "/org/fliks/agent", Some("org.bluez.Agent1"), method);
        if capability == "DisplayOnly" {
            let (dest, at, iface, method) = agent("DisplayPasskey");
            conn.call_method(dest, at, iface, method, &(path(self.1), 4242u32, 0u16)).await?;
            // Another device gets no answer out of this agent.
            let (dest, at, iface, method) = agent("RequestAuthorization");
            assert!(conn.call_method(dest, at, iface, method, &(path(REMOTE),)).await.is_err());
        } else {
            let (dest, at, iface, method) = agent("RequestAuthorization");
            conn.call_method(dest, at, iface, method, &(path(self.1),)).await?;
        }
        self.0.0.lock().unwrap().paired.push(self.1.into());
        Ok(())
    }

    fn cancel_pairing(&self) {
        self.0.0.lock().unwrap().log.push("cancel".into());
    }

    fn connect(&self) {
        let mut bluez = self.0.0.lock().unwrap();
        bluez.connected.push(self.1.into());
        if let Some(sys) = bluez.sys.clone() {
            let address = self.2;
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(500));
                let info = sys.join("event0/device");
                fs::create_dir_all(&info).unwrap();
                fs::write(info.join("uniq"), format!("{}\n", address.to_lowercase())).unwrap();
            });
        }
    }

    #[zbus(property)]
    fn set_trusted(&mut self, trusted: bool) {
        self.0.0.lock().unwrap().log.push(format!("trusted {trusted}"));
    }

    #[zbus(property)]
    fn trusted(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn set_alias(&mut self, name: String) {
        self.0.0.lock().unwrap().log.push(format!("alias {name}"));
    }

    #[zbus(property)]
    fn alias(&self) -> String {
        String::new()
    }
}

struct Test {
    fake: Fake,
    bluetooth: Bluetooth,
    sys: PathBuf,
    _server: zbus::blocking::Connection,
    _bus: Bus,
}

impl Drop for Test {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.sys);
    }
}

impl Test {
    fn new(name: &str) -> Self {
        let bus = Bus::start();
        let fake = Fake::default();
        let conn = bus
            .builder()
            .serve_at("/", Manager(fake.clone()))
            .and_then(|b| b.serve_at("/org/bluez", Agents(fake.clone())))
            .and_then(|b| b.serve_at("/org/bluez/hci0", Adapter(fake.clone())))
            .and_then(|b| b.serve_at(REMOTE, Device(fake.clone(), REMOTE, "AA:00:00:00:00:01")))
            .and_then(|b| b.serve_at(KEYBOARD, Device(fake.clone(), KEYBOARD, "BB:00:00:00:00:02")))
            .and_then(|b| b.name("org.bluez"))
            .and_then(|b| b.build())
            .unwrap();
        let sys = std::env::temp_dir().join(format!("fliks-bt-{name}-{}", std::process::id()));
        fs::create_dir_all(&sys).unwrap();
        let bluetooth = Bluetooth::new(bus.connect(), &sys);
        Self { fake, bluetooth, sys, _server: conn, _bus: bus }
    }

    fn log(&self) -> Vec<String> {
        std::mem::take(&mut self.fake.0.lock().unwrap().log)
    }

    fn setup(&self, address: &str) -> (Result<(), Error>, Vec<Step>) {
        let (tx, rx) = channel();
        let result = self.bluetooth.setup(address, &tx);
        drop(tx);
        (result, rx.try_iter().collect())
    }
}

#[test]
fn a_remote_is_ready_once_its_input_device_exists() {
    let t = Test::new("remote");
    t.fake.0.lock().unwrap().sys = Some(t.sys.clone());
    let state = t.bluetooth.state().unwrap();
    assert_eq!((state.powered, state.devices[0].kind, state.devices[0].battery), (Some(true), Kind::Remote, Some(80)));
    let (result, steps) = t.setup("AA:00:00:00:00:01");
    result.unwrap();
    assert_eq!(steps, [Step::Pairing, Step::Trusting, Step::Connecting, Step::WaitingInput, Step::Ready]);
    assert_eq!(t.log(), ["agent NoInputNoOutput", "agent gone", "trusted true"]);
    assert!(t.bluetooth.state().unwrap().devices[0].ready);
}

#[test]
fn a_keyboard_shows_its_passkey() {
    let mut t = Test::new("keyboard");
    t.bluetooth.input_timeout = Duration::from_millis(300);
    let (result, steps) = t.setup("BB:00:00:00:00:02");
    // No input device ever appears here.
    assert_eq!(result, Err(Error::NoInput));
    assert_eq!(steps[..2], [Step::Pairing, Step::ShowPasskey("004242".into())]);
    assert_eq!(t.log()[0], "agent DisplayOnly");
    assert!(!t.bluetooth.state().unwrap().devices[1].ready);
}

#[test]
fn a_refused_pairing_is_cancelled() {
    let t = Test::new("refused");
    t.fake.0.lock().unwrap().refuse = true;
    assert_eq!(t.setup("AA:00:00:00:00:01").0, Err(Error::Bus("org.freedesktop.DBus.Error.AuthFailed".into())));
    assert_eq!(t.log(), ["agent NoInputNoOutput", "cancel", "agent gone"]);
    assert_eq!(t.setup("CC:00:00:00:00:03").0, Err(Error::NotFound));
}

#[test]
fn rename_power_search_and_forget() {
    let t = Test::new("manage");
    let remote = "AA:00:00:00:00:01";
    t.bluetooth.rename(remote, "Sofa").unwrap();
    assert_eq!(t.bluetooth.set_powered(false, &[remote]), Err(Error::LastControl));
    t.bluetooth.set_powered(false, &[remote, "cec"]).unwrap();
    t.bluetooth.start_discovery(Duration::from_millis(200)).unwrap();
    thread::sleep(Duration::from_millis(800));
    assert_eq!(t.log(), ["alias Sofa", "powered false", "search", "search over"]);
    assert_eq!(t.bluetooth.forget(remote, &[remote]), Err(Error::LastControl));
    t.bluetooth.forget(remote, &[remote, "cec"]).unwrap();
    assert_eq!(t.log(), [format!("remove {REMOTE}")]);
}

#[test]
fn a_connected_remote_is_ready_once_its_input_device_arrives() {
    let t = Test::new("arrive");
    t.fake.0.lock().unwrap().connected.push(REMOTE.into());
    assert!(!t.bluetooth.state().unwrap().devices[0].ready);
    fs::create_dir_all(t.sys.join("event0/device")).unwrap();
    fs::write(t.sys.join("event0/device/uniq"), "aa:00:00:00:00:01\n").unwrap();
    assert!(t.bluetooth.state().unwrap().devices[0].ready);
}

#[test]
fn a_cancel_removes_what_this_run_paired() {
    let t = Test::new("cancel");
    let (tx, rx) = channel();
    let remote = "AA:00:00:00:00:01";
    thread::scope(|scope| {
        let setup = scope.spawn(|| t.bluetooth.setup(remote, &tx));
        while rx.recv_timeout(Duration::from_secs(5)).unwrap() != Step::WaitingInput {}
        t.bluetooth.cancel_setup(remote).unwrap();
        assert!(setup.join().unwrap().is_err());
    });
    assert!(t.log().contains(&format!("remove {REMOTE}")));
}
