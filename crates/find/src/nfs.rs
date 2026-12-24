//! The folders a machine exports over NFS: its `MOUNT` service, version 3. One with NFS 4 alone has no such list.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(3);
const MOST: usize = 64 * 1024;
const PORTMAP: u32 = 100_000;
const MOUNT: u32 = 100_005;

fn broken() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, size: usize) -> io::Result<&'a [u8]> {
        let (now, rest) = self.0.split_at_checked(size).ok_or_else(broken)?;
        self.0 = rest;
        Ok(now)
    }

    fn number(&mut self) -> io::Result<u32> {
        Ok(u32::from_be_bytes(self.bytes(4)?.try_into().map_err(|_| broken())?))
    }

    /// Padded to four bytes.
    fn text(&mut self) -> io::Result<&'a [u8]> {
        let size = self.number()? as usize;
        let text = self.bytes(size)?;
        self.bytes(size.wrapping_neg() % 4)?;
        Ok(text)
    }
}

fn call(address: Ipv4Addr, port: u16, program: u32, version: u32, procedure: u32, args: &[u32]) -> io::Result<Vec<u8>> {
    let mut stream = TcpStream::connect_timeout(&(address, port).into(), WAIT)?;
    stream.set_read_timeout(Some(WAIT))?;
    let id = 0x464b;
    // A call of RPC 2, without a name nor a proof.
    let words: Vec<u32> = [id, 0, 2, program, version, procedure, 0, 0, 0, 0].into_iter().chain(args.iter().copied()).collect();
    let last = 0x8000_0000 | (words.len() as u32 * 4);
    let sent: Vec<u8> = std::iter::once(last).chain(words).flat_map(u32::to_be_bytes).collect();
    stream.write_all(&sent)?;
    let mut got = Vec::new();
    loop {
        let mut mark = [0; 4];
        stream.read_exact(&mut mark)?;
        let mark = u32::from_be_bytes(mark);
        let size = (mark & 0x7fff_ffff) as usize;
        if size == 0 || got.len() + size > MOST {
            return Err(broken());
        }
        let start = got.len();
        got.resize(start + size, 0);
        stream.read_exact(&mut got[start..])?;
        if mark & 0x8000_0000 != 0 {
            break;
        }
    }
    let mut r = Reader(&got);
    // Our call, answered, accepted, then done.
    let ours = r.number()? == id && r.number()? == 1 && r.number()? == 0;
    r.number()?;
    r.text()?;
    if !ours || r.number()? != 0 {
        return Err(broken());
    }
    Ok(r.0.to_vec())
}

fn exports(answer: &[u8]) -> io::Result<Vec<String>> {
    let mut r = Reader(answer);
    let mut paths = Vec::new();
    while r.number()? != 0 {
        paths.push(String::from_utf8_lossy(r.text()?).into_owned());
        // Who may read it.
        while r.number()? != 0 {
            r.text()?;
        }
    }
    Ok(paths)
}

pub fn list(address: Ipv4Addr) -> io::Result<Vec<String>> {
    let port = call(address, 111, PORTMAP, 2, 3, &[MOUNT, 3, 6, 0])?;
    let port = u16::try_from(Reader(&port).number()?).ok().filter(|p| *p != 0).ok_or_else(broken)?;
    exports(&call(address, port, MOUNT, 3, 5, &[])?)
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    fn text(t: &str) -> Vec<u8> {
        let mut v = (t.len() as u32).to_be_bytes().to_vec();
        v.extend(t.as_bytes());
        v.resize(v.len().next_multiple_of(4), 0);
        v
    }

    #[test]
    fn the_exports_are_read_whoever_they_are_for() {
        let one = 1u32.to_be_bytes();
        let end = [0; 4];
        let list = [&one[..], &text("/volume1/films"), &one, &text("192.0.2.0/24"), &end, &one, &text("/music"), &end, &end].concat();
        assert_eq!(exports(&list).unwrap(), ["/volume1/films", "/music"]);
        for cut in 0..list.len() {
            assert!(exports(&list[..cut]).is_err());
        }
        assert!(exports(&[0, 0, 0, 1, 0xff, 0xff, 0xff, 0xff]).is_err());
    }

    #[test]
    fn an_answer_too_big_or_not_ours_is_refused() {
        for reply in [vec![0x7f, 0xff, 0xff, 0xff], [&[0x80, 0, 0, 24][..], &[0; 24]].concat(), vec![0, 0, 0, 0]] {
            let there = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = there.local_addr().unwrap().port();
            std::thread::spawn(move || {
                let (mut peer, _) = there.accept().unwrap();
                let _ = peer.write_all(&reply);
                let _ = peer.read(&mut [0; 256]);
            });
            assert!(call(Ipv4Addr::LOCALHOST, port, MOUNT, 3, 5, &[]).is_err());
        }
    }
}
