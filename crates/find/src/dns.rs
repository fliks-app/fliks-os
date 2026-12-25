//! Multicast DNS, asked once: machines answer straight to us, no daemon needed.

use crate::{Kind, clean};

const ID: u16 = 0x464b;
const SERVICES: [&str; 5] = ["_smb", "_nfs", "_device-info", "_http", "_qdiscover"];
const A: u16 = 1;
const PTR: u16 = 12;
const TXT: u16 = 16;

pub fn question() -> Vec<u8> {
    let mut q = Vec::new();
    for word in [ID, 0, SERVICES.len() as u16, 0, 0, 0] {
        q.extend(word.to_be_bytes());
    }
    for service in SERVICES {
        ask(&mut q, [service, "_tcp", "local"], PTR);
    }
    q
}

fn ask<'a>(q: &mut Vec<u8>, labels: impl IntoIterator<Item = &'a str>, kind: u16) {
    for label in labels {
        q.push(label.len() as u8);
        q.extend(label.as_bytes());
    }
    q.push(0);
    q.extend(kind.to_be_bytes());
    // Internet class, answer to the asker alone.
    q.extend(0x8001u16.to_be_bytes());
}

/// The address of `name`, `None` when it is no name of one.
pub fn address_question(name: &str) -> Option<Vec<u8>> {
    let labels: Vec<&str> = name.trim_end_matches('.').split('.').collect();
    let sound = labels.len() > 1 && labels.iter().all(|l| (1..=63).contains(&l.len()));
    sound.then(|| {
        let mut q: Vec<u8> = [ID, 0, 1, 0, 0, 0].iter().flat_map(|w| w.to_be_bytes()).collect();
        ask(&mut q, labels, A);
        q
    })
}

/// The address an answer gives for `name`.
pub fn address(p: &[u8], wanted: &str) -> Option<std::net::Ipv4Addr> {
    if word(p, 0)? != ID || word(p, 2)? & 0x8000 == 0 {
        return None;
    }
    let mut at = 12;
    for _ in 0..word(p, 4)?.min(16) {
        at = name(p, at)?.1 + 4;
    }
    let wanted: Vec<&[u8]> = wanted.trim_end_matches('.').split('.').map(str::as_bytes).collect();
    for _ in 0..(usize::from(word(p, 6)?) + usize::from(word(p, 8)?) + usize::from(word(p, 10)?)).min(64) {
        let (owner, next) = name(p, at)?;
        let (kind, size) = (word(p, next)?, usize::from(word(p, next + 8)?));
        let data = p.get(next + 10..next + 10 + size)?;
        let same = owner.len() == wanted.len() && owner.iter().zip(&wanted).all(|(a, b)| a.eq_ignore_ascii_case(b));
        if kind == A && same {
            return <[u8; 4]>::try_from(data).ok().map(Into::into);
        }
        at = next + 10 + size;
    }
    None
}

/// One packet of a machine. It shares folders only if `shares`.
#[derive(Debug, Default, PartialEq)]
pub struct Heard {
    pub shares: bool,
    pub name: String,
    pub kind: Kind,
}

fn word(p: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(p.get(at..at + 2)?.try_into().ok()?))
}

/// The labels of a name, and where the text after it starts. Each jump goes back, so it ends.
fn name(p: &[u8], mut at: usize) -> Option<(Vec<&[u8]>, usize)> {
    let (mut labels, mut after, mut limit) = (Vec::new(), None, at);
    loop {
        let size = *p.get(at)? as usize;
        match size {
            0 => return Some((labels, after.unwrap_or(at + 1))),
            1..=63 => {
                labels.push(p.get(at + 1..at + 1 + size)?);
                at += 1 + size;
                if labels.len() > 16 {
                    return None;
                }
            }
            0xc0.. => {
                let to = (word(p, at)? & 0x3fff) as usize;
                if to >= limit {
                    return None;
                }
                after.get_or_insert(at + 2);
                (at, limit) = (to, to);
            }
            _ => return None,
        }
    }
}

pub fn read(p: &[u8]) -> Option<Heard> {
    if word(p, 0)? != ID || word(p, 2)? & 0x8000 == 0 {
        return None;
    }
    let mut at = 12;
    for _ in 0..word(p, 4)?.min(16) {
        at = name(p, at)?.1 + 4;
    }
    let records = usize::from(word(p, 6)?) + usize::from(word(p, 8)?) + usize::from(word(p, 10)?);
    let mut heard = Heard::default();
    for _ in 0..records.min(64) {
        let Some((owner, next)) = name(p, at) else { break };
        let (Some(kind), Some(size)) = (word(p, next), word(p, next + 8)) else { break };
        let (start, end) = (next + 10, next + 10 + usize::from(size));
        let Some(data) = p.get(start..end) else { break };
        let is = |service: &str| owner.iter().any(|l| l.eq_ignore_ascii_case(service.as_bytes()));
        match kind {
            PTR if is("_qdiscover") => heard.kind = Kind::Nas,
            PTR if is("_smb") || is("_nfs") => {
                heard.shares = true;
                if let Some((labels, _)) = name(p, start).filter(|(l, _)| l.len() > 1) {
                    heard.name = clean(&String::from_utf8_lossy(labels[0]));
                }
            }
            TXT => heard.kind = told(data).unwrap_or(heard.kind),
            _ => {}
        }
        at = end;
    }
    Some(heard)
}

/// NAS pass for these old Apple machines, so that a Mac shows them well.
fn told(mut text: &[u8]) -> Option<Kind> {
    while let Some((&size, rest)) = text.split_first() {
        let entry = rest.get(..usize::from(size))?;
        text = &rest[usize::from(size)..];
        let entry = String::from_utf8_lossy(entry);
        if entry == "vendor=Synology" {
            return Some(Kind::Nas);
        }
        let Some(model) = entry.strip_prefix("model=") else { continue };
        if ["Xserve", "RackMac", "TimeCapsule"].iter().any(|m| model.starts_with(m)) {
            return Some(Kind::Nas);
        }
        if model != "MacSamba" && (model.starts_with("Mac") || model.starts_with("iMac")) {
            return Some(Kind::Computer);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(text: &str) -> Vec<u8> {
        let mut v: Vec<u8> = text.split('|').flat_map(|l| [&[l.len() as u8], l.as_bytes()].concat()).collect();
        v.push(0);
        v
    }

    fn packet(records: &[(&str, u16, Vec<u8>)]) -> Vec<u8> {
        let mut p: Vec<u8> = [ID, 0x8400, 0, records.len() as u16, 0, 0].iter().flat_map(|w| w.to_be_bytes()).collect();
        for (owner, kind, data) in records {
            p.extend(labels(owner));
            p.extend(kind.to_be_bytes());
            p.extend([0, 1, 0, 0, 0, 10]);
            p.extend((data.len() as u16).to_be_bytes());
            p.extend(data);
        }
        p
    }

    #[test]
    fn a_nas_says_its_name_and_what_it_is() {
        let smb = ("_smb|_tcp|local", PTR, labels("NAS. du salon|_smb|_tcp|local"));
        let model = ("NAS|_device-info|_tcp|local", TXT, b"\x0cmodel=Xserve".to_vec());
        let heard = read(&packet(&[smb.clone(), model])).unwrap();
        assert_eq!(heard, Heard { shares: true, name: "NAS. du salon".into(), kind: Kind::Nas });
        let mac = ("Mac|_device-info|_tcp|local", TXT, b"\x14model=MacBookPro18,3".to_vec());
        assert_eq!(read(&packet(&[smb.clone(), mac])).unwrap().kind, Kind::Computer);
        let samba = ("x|_device-info|_tcp|local", TXT, b"\x0emodel=MacSamba".to_vec());
        assert_eq!(read(&packet(&[smb, samba])).unwrap().kind, Kind::Unknown);
        let printer = ("_http|_tcp|local", PTR, labels("Printer|_http|_tcp|local"));
        assert!(!read(&packet(&[printer])).unwrap().shares);
    }

    #[test]
    fn a_machine_that_lies_gives_nothing() {
        // A name that points at itself, then two that point at each other.
        let header = packet(&[("_smb|_tcp|local", PTR, vec![])]);
        let start = header.len() as u16;
        for loops in [vec![0xc000 | start], vec![0xc000 | (start + 2), 0xc000 | start]] {
            let mut p = header.clone();
            p[7] = 2;
            p.extend(loops.iter().flat_map(|w| w.to_be_bytes()));
            p.extend([0; 12]);
            assert_eq!(read(&p).unwrap().name, "");
        }
        let good = packet(&[("_smb|_tcp|local", PTR, labels("NAS|_smb|_tcp|local"))]);
        // Cut anywhere, or with any byte wrong: never a panic.
        for i in 0..good.len() {
            read(&good[..i]);
            for b in [0, 0x3f, 0x40, 0xc0, 0xff] {
                let mut p = good.clone();
                p[i] = b;
                read(&p);
            }
        }
        // Not an answer to our question.
        let mut other = good;
        other[0] ^= 1;
        assert_eq!(read(&other), None);
    }

    #[test]
    fn the_question_can_be_read_back() {
        let q = question();
        let (first, _) = name(&q, 12).unwrap();
        assert_eq!(first, [&b"_smb"[..], b"_tcp", b"local"]);
    }

    #[test]
    fn a_local_name_gives_its_address() {
        let answer = packet(&[("nas|local", A, vec![192, 0, 2, 7])]);
        assert_eq!(address(&answer, "NAS.local."), Some([192, 0, 2, 7].into()));
        assert_eq!(address(&answer, "other.local"), None);
        assert_eq!(address(&address_question("nas.local").unwrap(), "nas.local"), None, "a question");
        assert_eq!(address_question("nas"), None);
    }
}
