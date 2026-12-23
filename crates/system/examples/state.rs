//! Prints what the box sees, names masked. Reads only.

use fliks_system::{bluetooth::Bluetooth, input, network::Network};

fn main() {
    match Network::system() {
        Ok(network) => {
            match network.state() {
                Ok(s) => {
                    println!("active: {:?}", s.active);
                    if let Some(e) = s.ethernet {
                        println!("ethernet: plugged {} connected {} addresses {}", e.plugged, e.connected, e.ip.addresses.len());
                    }
                    if let Some(w) = s.wifi {
                        let signal = w.connected.map(|c| c.signal);
                        println!("wifi: enabled {} signal {signal:?} addresses {}", w.enabled, w.ip.addresses.len());
                    }
                }
                Err(e) => println!("network: {e:?}"),
            }
            match network.nearby() {
                Ok(list) => {
                    for n in list {
                        println!("  *** {:3} {:?} known {} connected {}", n.signal, n.security, n.known, n.connected);
                    }
                }
                Err(e) => println!("nearby: {e:?}"),
            }
        }
        Err(e) => println!("network: {e:?}"),
    }
    match Bluetooth::system().and_then(|b| b.state()) {
        Ok(s) => {
            println!("bluetooth: powered {:?} discovering {}", s.powered, s.discovering);
            for d in s.devices {
                println!("  *** {:?} paired {} connected {} ready {} battery {:?}", d.kind, d.paired, d.connected, d.ready, d.battery);
            }
        }
        Err(e) => println!("bluetooth: {e:?}"),
    }
    for d in input::devices() {
        let readable = std::fs::File::open(&d.node).is_ok();
        println!("input {} {} readable {readable}", d.node.display(), d.id);
    }
}
