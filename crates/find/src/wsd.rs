//! WS-Discovery, which Windows and `wsdd` answer: a question to everyone, then one to each machine for its name.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::time::{Duration, Instant};

use crate::{Kind, Machine, clean};

const WAIT: Duration = Duration::from_millis(1500);
// The usual prefixes: some machines look for them as they are.
const SPACES: &str = r#"xmlns:soap="http://www.w3.org/2003/05/soap-envelope" xmlns:wsa="http://schemas.xmlsoap.org/ws/2004/08/addressing""#;
const ANYONE: &str = "http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous";

/// Where a machine tells its name: on its own address, whatever it claims.
#[derive(Debug, PartialEq)]
pub struct Door {
    port: u16,
    path: String,
    id: String,
}

fn uuid() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/uuid").unwrap_or_default().trim().to_string()
}

pub fn probe() -> Vec<u8> {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><soap:Envelope {SPACES} xmlns:wsd="http://schemas.xmlsoap.org/ws/2005/04/discovery" xmlns:wsdp="http://schemas.xmlsoap.org/ws/2006/02/devprof"><soap:Header><wsa:To>urn:schemas-xmlsoap-org:ws:2005:04:discovery</wsa:To><wsa:Action>http://schemas.xmlsoap.org/ws/2005/04/discovery/Probe</wsa:Action><wsa:MessageID>urn:uuid:{}</wsa:MessageID></soap:Header><soap:Body><wsd:Probe><wsd:Types>wsdp:Device</wsd:Types></wsd:Probe></soap:Body></soap:Envelope>"#,
        uuid()
    )
    .into_bytes()
}

/// The text of the first element of this name, whatever its prefix.
fn text<'a>(xml: &'a str, element: &str) -> Option<&'a str> {
    let mut from = 0;
    while let Some(at) = xml[from..].find(element).map(|i| i + from) {
        from = at + element.len();
        let opens = xml[..at].rfind('<').is_some_and(|i| xml[i + 1..at].chars().all(|c| c.is_ascii_alphanumeric() || c == ':'));
        let Some(end) = xml[from..].find('>').filter(|_| opens) else { continue };
        if xml[from..].starts_with(['>', ' ']) {
            return xml[from + end + 1..].split('<').next().map(str::trim);
        }
    }
    None
}

pub fn door(xml: &str) -> Option<Door> {
    let id = xml.match_indices("urn:uuid:").find_map(|(at, _)| {
        let id = xml.get(at..at + 45)?;
        let before = &xml[..at].trim_end();
        (before.ends_with(":Address>") && id[9..].chars().all(|c| c.is_ascii_hexdigit() || c == '-')).then(|| id.to_string())
    })?;
    // Several addresses, IPv6 ones too: the port and the path are the same.
    text(xml, "XAddrs")?.split_whitespace().find_map(|url| {
        let (host, path) = url.strip_prefix("http://")?.split_once('/')?;
        let sound = path.len() < 128 && path.chars().all(|c| c.is_ascii_alphanumeric() || "-_/.".contains(c));
        let port = host.rsplit_once(':').filter(|(_, p)| !p.ends_with(']')).map_or(Some(80), |(_, p)| p.parse().ok())?;
        sound.then(|| Door { port, path: path.into(), id: id.clone() })
    })
}

pub fn machine(address: Ipv4Addr, door: &Door) -> Option<Machine> {
    let body = format!(
        r#"<?xml version="1.0" encoding="utf-8"?><soap:Envelope {SPACES}><soap:Header><wsa:To>{}</wsa:To><wsa:Action>http://schemas.xmlsoap.org/ws/2004/09/transfer/Get</wsa:Action><wsa:MessageID>urn:uuid:{}</wsa:MessageID><wsa:ReplyTo><wsa:Address>{ANYONE}</wsa:Address></wsa:ReplyTo></soap:Header><soap:Body/></soap:Envelope>"#,
        door.id,
        uuid()
    );
    let start = Instant::now();
    let mut stream = TcpStream::connect_timeout(&(address, door.port).into(), WAIT).ok()?;
    stream.set_write_timeout(Some(WAIT)).ok()?;
    let head = format!(
        "POST /{} HTTP/1.1\r\nHost: {address}:{}\r\nContent-Type: application/soap+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        door.path,
        door.port,
        body.len()
    );
    stream.write_all((head + &body).as_bytes()).ok()?;
    let (mut got, mut buffer) = (Vec::new(), [0; 4096]);
    // Until it closes, or has said enough; one byte at a time does not hold us.
    while got.len() < 64 * 1024 {
        let left = WAIT.checked_sub(start.elapsed()).filter(|left| !left.is_zero())?;
        stream.set_read_timeout(Some(left)).ok()?;
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => got.extend(&buffer[..n]),
        }
        if got.windows(9).any(|w| w == b"Envelope>") {
            break;
        }
    }
    named(&String::from_utf8_lossy(&got), address)
}

/// `NAME/Workgroup:HOME`. A printer has no such line.
fn named(xml: &str, address: Ipv4Addr) -> Option<Machine> {
    let name = clean(text(xml, "Computer")?.split(['/', '\\']).next()?);
    let windows = text(xml, "Manufacturer").is_some_and(|m| m.starts_with("Microsoft"));
    let kind = if windows { Kind::Computer } else { Kind::Unknown };
    (!name.is_empty()).then(|| Machine { address: address.to_string(), name, kind })
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    const ID: &str = "urn:uuid:3f2504e0-4f89-11d3-9a0c-0305e82c3301";

    fn matched(url: &str) -> String {
        format!(
            "<?xml?><s:Envelope><d:ProbeMatch><a:EndpointReference><a:Address>{ID}</a:Address></a:EndpointReference><d:XAddrs>{url}</d:XAddrs></d:ProbeMatch></s:Envelope>"
        )
    }

    #[test]
    fn only_the_port_and_the_path_are_believed() {
        let got = door(&matched("http://203.0.113.5:5357/3f2504e0/ http://[fe80::1]:5357/x")).unwrap();
        assert_eq!(got, Door { port: 5357, path: "3f2504e0/".into(), id: ID.into() });
        for bad in
            ["https://192.0.2.1/a", "http://192.0.2.1:99999/a", "http://192.0.2.1:80/a\r\nX: y", "http://192.0.2.1/a?b", "", "http://"]
        {
            assert!(door(&matched(bad)).is_none_or(|d| d.path == "a"), "{bad}");
        }
        assert_eq!(door("<d:XAddrs>http://192.0.2.1/a</d:XAddrs>"), None);
        assert_eq!(door(&"<".repeat(5000)), None);
    }

    #[test]
    fn a_computer_tells_its_name_and_a_printer_does_not() {
        let at = Ipv4Addr::new(192, 0, 2, 7);
        let pc = "<wsdp:Manufacturer>Microsoft Corporation</wsdp:Manufacturer><pub:Computer>DESK-1/Workgroup:HOME</pub:Computer>";
        assert_eq!(named(pc, at).unwrap(), Machine { address: "192.0.2.7".into(), name: "DESK-1".into(), kind: Kind::Computer });
        assert_eq!(named("<p:Types>pub:Computer</p:Types><pub:Computer>BOX/Domain:X</pub:Computer>", at).unwrap().name, "BOX");
        assert_eq!(named("<wsdp:Manufacturer>Printers</wsdp:Manufacturer>", at), None);
    }

    /// Answers without end, or not at all: over in time either way.
    #[test]
    fn a_machine_that_never_ends_is_left() {
        for floods in [true, false] {
            let door_of = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = door_of.local_addr().unwrap().port();
            std::thread::spawn(move || {
                let (mut peer, _) = door_of.accept().unwrap();
                while floods && peer.write_all(&[b'x'; 4096]).is_ok() {}
                std::thread::sleep(WAIT * 2);
            });
            let start = Instant::now();
            assert_eq!(machine(Ipv4Addr::LOCALHOST, &Door { port, path: "a".into(), id: ID.into() }), None);
            assert!(start.elapsed() < WAIT * 2);
        }
    }
}
