//! What the local network tells without any sign-in: the Fliks servers announced on it, and whether
//! a sign-in page stands in front of the internet. Nothing secret is ever sent from here.

use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

const MDNS: ([u8; 4], u16) = ([224, 0, 0, 251], 5353);
const SERVICE: [&[u8]; 3] = [b"_fliks", b"_tcp", b"local"];
const PTR: u16 = 12;
const SRV: u16 = 33;
/// Answers 200 with a fixed line: anything else in its place is a sign-in page.
const CHECK: &str = "http://nmcheck.gnome.org/check_network_status.txt";

/// A server announced on the network. Its name proves nothing: anyone can announce it.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub name: String,
    pub address: String,
}

/// The `_fliks._tcp` servers that answer within `wait`.
pub fn discover(wait: Duration) -> Vec<Found> {
    browse(MDNS.into(), wait).unwrap_or_default()
}

// Asked from an ephemeral port, a responder answers that port alone (RFC 6762 section 6.7).
fn browse(to: SocketAddr, wait: Duration) -> io::Result<Vec<Found>> {
    let socket = UdpSocket::bind("0.0.0.0:0")?;
    socket.send_to(&query(&SERVICE, PTR), to)?;
    let end = Instant::now() + wait;
    let (mut found, mut asked) = (Vec::<Found>::new(), Vec::new());
    let mut packet = [0; 4096];
    while let Some(left) = end.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
        socket.set_read_timeout(Some(left))?;
        let Ok((len, from)) = socket.recv_from(&mut packet) else { break };
        for record in records(&packet[..len]).unwrap_or_default() {
            match record {
                Record::Server(name, port) => {
                    let server = Found { name, address: format!("http://{}", SocketAddr::new(from.ip(), port)) };
                    if !found.iter().any(|f| f.address == server.address) {
                        found.push(server);
                    }
                }
                // The port was not sent along: ask for it.
                Record::Instance(labels) if !asked.contains(&labels) => {
                    socket.send_to(&query(&labels.iter().map(Vec::as_slice).collect::<Vec<_>>(), SRV), to)?;
                    asked.push(labels);
                }
                Record::Instance(_) => {}
            }
        }
    }
    found.sort_by(|a, b| (&a.name, &a.address).cmp(&(&b.name, &b.address)));
    Ok(found)
}

fn query(name: &[&[u8]], kind: u16) -> Vec<u8> {
    let mut packet = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name {
        packet.push(label.len() as u8);
        packet.extend_from_slice(label);
    }
    packet.push(0);
    packet.extend_from_slice(&kind.to_be_bytes());
    packet.extend_from_slice(&[0, 1]);
    packet
}

enum Record {
    Instance(Vec<Vec<u8>>),
    /// Its name and port.
    Server(String, u16),
}

fn number(packet: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(packet.get(at..at + 2)?.try_into().ok()?))
}

/// The labels of the name at `at`, and where what follows it starts.
fn name(packet: &[u8], mut at: usize) -> Option<(Vec<Vec<u8>>, usize)> {
    let (mut labels, mut after, mut jumps) = (Vec::new(), None, 0);
    loop {
        let len = usize::from(*packet.get(at)?);
        match len {
            0 => return Some((labels, after.unwrap_or(at + 1))),
            1..=63 => {
                labels.push(packet.get(at + 1..at + 1 + len)?.to_vec());
                at += 1 + len;
            }
            // A pointer to a name written before.
            192.. if jumps < 8 => {
                after.get_or_insert(at + 2);
                at = usize::from(number(packet, at)? & 0x3fff);
                jumps += 1;
            }
            _ => return None,
        }
    }
}

/// Whether `labels` is one instance of the service.
fn instance(labels: &[Vec<u8>]) -> bool {
    labels.len() == SERVICE.len() + 1 && labels[1..].iter().zip(SERVICE).all(|(a, b)| a.eq_ignore_ascii_case(b))
}

/// The servers of an answer, and the instances it names without their port. `None` if it is broken.
fn records(packet: &[u8]) -> Option<Vec<Record>> {
    let count = |at| number(packet, at).map(usize::from);
    let mut at = 12;
    for _ in 0..count(4)? {
        at = name(packet, at)?.1 + 4;
    }
    let (mut named, mut served, mut out) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..count(6)? + count(8)? + count(10)? {
        let (owner, fixed) = name(packet, at)?;
        let (kind, len) = (number(packet, fixed)?, usize::from(number(packet, fixed + 8)?));
        let data = fixed + 10;
        at = data + len;
        packet.get(data..at)?;
        match kind {
            PTR => named.push(name(packet, data)?.0),
            SRV if instance(&owner) => {
                let text: String = String::from_utf8_lossy(&owner[0]).chars().filter(|c| !c.is_control()).take(32).collect();
                out.push(Record::Server(text, number(packet, data + 4)?));
                served.push(owner);
            }
            _ => {}
        }
    }
    out.extend(named.into_iter().filter(|n| instance(n) && !served.contains(n)).map(Record::Instance));
    Some(out)
}

/// Whether the network answers for the internet with its own page, as a hotel's or a guest's does.
pub fn sign_in_page() -> bool {
    intercepted(CHECK)
}

/// No answer at all is not a sign-in page: the check server may be the one away.
fn intercepted(url: &str) -> bool {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(5)))
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .into();
    let Ok(mut answer) = agent.get(url).call() else { return false };
    match answer.status().as_u16() {
        200 => answer.body_mut().read_to_string().is_ok_and(|body| !body.starts_with("NetworkManager is online")),
        300..400 | 511 => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::serve;

    fn record(owner: &[u8], kind: u16, data: &[u8]) -> Vec<u8> {
        let mut out = owner.to_vec();
        out.extend_from_slice(&kind.to_be_bytes());
        out.extend_from_slice(&[0, 1, 0, 0, 0, 120]);
        out.extend_from_slice(&(data.len() as u16).to_be_bytes());
        out.extend_from_slice(data);
        out
    }

    fn answer(records: &[Vec<u8>]) -> Vec<u8> {
        let mut packet = vec![0, 0, 0x84, 0, 0, 0, 0, records.len() as u8, 0, 0, 0, 0];
        records.iter().for_each(|r| packet.extend_from_slice(r));
        packet
    }

    const OWNER: &[u8] = b"\x06_fliks\x04_tcp\x05local\x00";
    const SALON: &[u8] = b"\x05Salon\x06_fliks\x04_tcp\x05local\x00";

    /// Answers each question with the next packet.
    fn responder(packets: Vec<Vec<u8>>) -> SocketAddr {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let at = socket.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut question = [0; 512];
            for packet in packets {
                let Ok((_, from)) = socket.recv_from(&mut question) else { return };
                socket.send_to(&packet, from).unwrap();
            }
        });
        at
    }

    fn salon() -> Vec<Found> {
        vec![Found { name: "Salon".into(), address: "http://127.0.0.1:4848".into() }]
    }

    #[test]
    fn a_server_is_found_at_the_address_that_answers() {
        // Priority, weight, port 4848, and a target that is not believed.
        let srv = [&[0, 0, 0, 0, 0x12, 0xf0][..], b"\x03box\x00"].concat();
        let both = answer(&[record(OWNER, PTR, SALON), record(SALON, SRV, &srv)]);
        assert_eq!(browse(responder(vec![both]), Duration::from_millis(500)).unwrap(), salon());
        let apart = vec![answer(&[record(OWNER, PTR, SALON)]), answer(&[record(SALON, SRV, &srv)])];
        assert_eq!(browse(responder(apart), Duration::from_millis(500)).unwrap(), salon());
    }

    #[test]
    fn a_broken_answer_is_ignored() {
        assert!(records(&[0; 5]).is_none());
        let loops = answer(&[record(b"\xc0\x0c", PTR, SALON)]);
        assert!(records(&loops).is_none());
        let whole = answer(&[record(OWNER, PTR, SALON)]);
        (0..whole.len()).for_each(|end| assert!(records(&whole[..end]).is_none()));
    }

    #[test]
    fn only_a_page_in_the_way_is_a_sign_in_page() {
        let answers = |status: u16, body: &'static str| intercepted(&serve(move |_, _, _| (status, body.into())));
        assert!(answers(200, "<html>Welcome</html>") && answers(302, "") && answers(511, ""));
        assert!(!answers(200, "NetworkManager is online\n") && !answers(503, "") && !answers(404, ""));
        assert!(!intercepted("http://127.0.0.1:9/"));
    }
}
