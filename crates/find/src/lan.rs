//! The networks this box is plugged into, and the questions sent there.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use socket2::SockRef;

use crate::{MACHINES, Machine, dns, wsd};

/// How long the machines have to answer.
const LISTEN: Duration = Duration::from_millis(2000);
const PACKETS: usize = 512;

#[derive(Debug, PartialEq)]
struct Net {
    port: String,
    address: u32,
    mask: u32,
}

impl Net {
    fn holds(&self, a: Ipv4Addr) -> bool {
        let a = u32::from(a);
        // Neither the network itself nor everyone on it.
        a & self.mask == self.address && a != self.address && a | self.mask != u32::MAX
    }
}

/// `/proc/net/route`: a line without a gateway is a network the box is on.
fn nets(routes: &str) -> Vec<Net> {
    let number = |hex: &str| Some(u32::from_be_bytes(u32::from_str_radix(hex, 16).ok()?.to_ne_bytes()));
    let net = |line: &str| {
        let f: Vec<_> = line.split_whitespace().collect();
        let (address, gateway, mask) = (number(f.get(1)?)?, number(f.get(2)?)?, number(f.get(7)?)?);
        (gateway == 0 && mask != 0 && f[0] != "lo").then(|| Net { port: f[0].into(), address, mask })
    };
    routes.lines().skip(1).filter_map(net).collect()
}

fn mine() -> Vec<Net> {
    nets(&std::fs::read_to_string("/proc/net/route").unwrap_or_default())
}

pub fn here(address: Ipv4Addr) -> bool {
    mine().iter().any(|n| n.holds(address))
}

fn open(port: &str) -> std::io::Result<UdpSocket> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    SockRef::from(&socket).bind_device(Some(port.as_bytes()))?;
    socket.set_nonblocking(true)?;
    Ok(socket)
}

fn send(socket: &UdpSocket) {
    for (question, to, reach) in [(dns::question(), dns_group(), 255), (wsd::probe(), wsd_group(), 1)] {
        let sent = socket.set_multicast_ttl_v4(reach).and_then(|()| socket.send_to(&question, to));
        if let Err(e) = sent {
            eprintln!("not asked: {e}");
        }
    }
}

fn dns_group() -> SocketAddr {
    (Ipv4Addr::new(224, 0, 0, 251), 5353).into()
}

fn wsd_group() -> SocketAddr {
    (Ipv4Addr::new(239, 255, 255, 250), 3702).into()
}

/// The machines that answered, by the address they answered from: what they say theirs is counts for nothing.
pub fn ask() -> BTreeMap<Ipv4Addr, Machine> {
    let nets = mine();
    let sockets: Vec<_> =
        nets.iter().filter_map(|n| open(&n.port).map_err(|e| eprintln!("{}: {e}", n.port)).ok().map(|s| (n, s))).collect();
    let (mut told, mut to_ask) = (BTreeMap::new(), BTreeMap::new());
    let (start, mut asked, mut packets) = (Instant::now(), 0, 0);
    let mut buffer = vec![0; 16 * 1024];
    while start.elapsed() < LISTEN && !sockets.is_empty() {
        // Twice: a packet to everyone is easily lost over Wi-Fi.
        if start.elapsed() >= LISTEN / 2 * asked {
            sockets.iter().for_each(|(_, s)| send(s));
            asked += 1;
        }
        for (net, socket) in &sockets {
            // One that never stops talking holds nothing back.
            while start.elapsed() < LISTEN {
                let Ok((size, SocketAddr::V4(from))) = socket.recv_from(&mut buffer) else { break };
                packets += 1;
                let from = *from.ip();
                if packets > PACKETS || !net.holds(from) {
                    break;
                }
                heard(&buffer[..size], from, &mut told, &mut to_ask);
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut found = told;
    // The name of a Windows machine takes one more question.
    let named: Vec<_> = std::thread::scope(|s| {
        let asks: Vec<_> = to_ask.into_iter().map(|(a, door)| s.spawn(move || Some((a, wsd::machine(a, &door)?)))).collect();
        asks.into_iter().filter_map(|t| t.join().ok()?).collect()
    });
    for (address, machine) in named {
        named_too(found.entry(address).or_default(), machine);
    }
    found.retain(|_, m| !m.address.is_empty());
    found
}

/// What a machine said by itself comes first.
fn named_too(told: &mut Machine, machine: Machine) {
    let kind = if told.kind == Default::default() { machine.kind } else { told.kind };
    if told.address.is_empty() {
        *told = machine;
    }
    told.kind = kind;
}

/// The address a neighbour answers with for a `.local` name.
pub fn resolve(name: &str) -> Option<Ipv4Addr> {
    let question = dns::address_question(name)?;
    let nets = mine();
    let sockets: Vec<_> = nets.iter().filter_map(|n| open(&n.port).ok().map(|s| (n, s))).collect();
    let (start, mut asked, mut buffer) = (Instant::now(), 0, [0; 4096]);
    while start.elapsed() < LISTEN && !sockets.is_empty() {
        if start.elapsed() >= LISTEN / 2 * asked {
            for (_, socket) in &sockets {
                let _ = socket.set_multicast_ttl_v4(255).and_then(|()| socket.send_to(&question, dns_group()));
            }
            asked += 1;
        }
        for (net, socket) in &sockets {
            while let Ok((size, SocketAddr::V4(from))) = socket.recv_from(&mut buffer) {
                let found = dns::address(&buffer[..size], name).filter(|&a| net.holds(*from.ip()) && net.holds(a));
                if found.is_some() || start.elapsed() >= LISTEN {
                    return found;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

/// An entry of `told` without an address is a machine that has not said it shares anything.
fn heard(packet: &[u8], from: Ipv4Addr, told: &mut BTreeMap<Ipv4Addr, Machine>, to_ask: &mut BTreeMap<Ipv4Addr, wsd::Door>) {
    if packet.first() == Some(&b'<') || packet.starts_with(b"\xef\xbb\xbf<") {
        if let Some(door) = wsd::door(&String::from_utf8_lossy(packet)).filter(|_| to_ask.len() < MACHINES) {
            to_ask.insert(from, door);
        }
        return;
    }
    let Some(said) = dns::read(packet) else { return };
    if told.len() >= 4 * MACHINES && !told.contains_key(&from) {
        return;
    }
    let machine = told.entry(from).or_default();
    if said.kind != Default::default() {
        machine.kind = said.kind;
    }
    if said.shares && !said.name.is_empty() {
        machine.name = said.name;
        machine.address = from.to_string();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Kind;

    const ROUTES: &str = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
        wlan0\t00000000\t010200C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
        wlan0\t000200C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0\n";

    #[test]
    fn only_neighbours_are_here() {
        let nets = nets(ROUTES);
        assert_eq!(nets.len(), 1);
        assert_eq!(nets[0].port, "wlan0");
        let holds = |a: [u8; 4]| nets[0].holds(a.into());
        assert!(holds([192, 0, 2, 7]) && holds([192, 0, 2, 254]));
        assert!(!holds([192, 0, 2, 0]) && !holds([192, 0, 2, 255]) && !holds([192, 0, 3, 7]) && !holds([127, 0, 0, 1]));
    }

    #[test]
    fn a_machine_that_told_nothing_of_its_folders_is_kept_once_named() {
        let named = || Machine { address: "192.0.2.7".into(), name: "PC".into(), kind: Kind::Computer };
        let mut web_only = Machine { kind: Kind::Nas, ..Machine::default() };
        named_too(&mut web_only, named());
        assert_eq!(web_only, Machine { kind: Kind::Nas, ..named() });
        let mut told = Machine { address: "192.0.2.7".into(), name: "NAS".into(), kind: Kind::Unknown };
        named_too(&mut told, named());
        assert_eq!((told.name.as_str(), told.kind), ("NAS", Kind::Computer));
    }

    #[test]
    fn a_crowd_of_answers_stays_small() {
        let (mut told, mut to_ask) = Default::default();
        let probe = "<d:XAddrs>http://192.0.2.9:5357/a</d:XAddrs><a:Address>urn:uuid:00000000-0000-0000-0000-000000000000</a:Address>";
        for n in 0..10_000u32 {
            heard(probe.as_bytes(), n.into(), &mut told, &mut to_ask);
        }
        assert_eq!(to_ask.len(), MACHINES);
        assert!(told.is_empty());
    }
}
