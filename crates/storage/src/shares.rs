//! Folders of a NAS or a PC, over SMB or NFS.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::time::Duration;

use rustix::io::Errno;

use crate::Error;
use crate::mount::attach;

/// No `Debug`: a password never reaches a log.
#[derive(Clone, Default, PartialEq)]
pub struct Share {
    pub name: String,
    /// `smb` or `nfs`.
    pub kind: String,
    pub host: String,
    pub path: String,
    /// `user` or `DOMAIN\user`; empty for a guest.
    pub user: String,
    pub password: String,
    pub writable: bool,
}

impl Share {
    /// What was typed, made regular, or refused.
    pub fn checked(mut self) -> Result<Self, Error> {
        self.host = self.host.trim().to_string();
        self.path = self.path.trim().replace('\\', "/").trim_matches('/').to_string();
        if self.kind == "nfs" {
            self.path.insert(0, '/');
        }
        let fields = [&self.name, &self.host, &self.path, &self.user, &self.password];
        let sound = fields.iter().all(|f| f.len() < 256 && !f.chars().any(char::is_control))
            && matches!(self.kind.as_str(), "smb" | "nfs")
            && !self.name.is_empty()
            && self.name.trim() == self.name
            && !self.name.starts_with('.')
            && !self.name.contains('/')
            && !self.host.is_empty()
            && self.host.chars().all(|c| c.is_ascii_alphanumeric() || "-._".contains(c))
            && !self.path.is_empty()
            && !self.path.split('/').any(|part| part == "..");
        if sound { Ok(self) } else { Err(Error::Invalid("share".into())) }
    }

    /// The address that answers, and ours as it sees it. Quick, where the kernel would wait much longer.
    fn reach(&self) -> Result<(IpAddr, IpAddr), Error> {
        let port = if self.kind == "nfs" { 2049 } else { 445 };
        let addresses = (self.host.as_str(), port).to_socket_addrs().map_err(|e| Error::Unreachable(e.to_string()))?;
        addresses
            .filter_map(|address| TcpStream::connect_timeout(&address, Duration::from_secs(3)).ok())
            .find_map(|stream| Some((stream.peer_addr().ok()?.ip(), stream.local_addr().ok()?.ip())))
            .ok_or_else(|| Error::Unreachable("no answer".into()))
    }

    pub fn mount(&self, folder: &Path, gid: &str) -> Result<(), Error> {
        let target = &folder.join(&self.name);
        let (there, here) = self.reach()?;
        let (there, here) = (there.to_string(), here.to_string());
        if self.kind == "nfs" {
            return self.nfs(&there, &here, target);
        }
        let source = format!("//{}/{}", self.host, self.path);
        let (domain, user) = self.user.split_once('\\').unwrap_or(("", &self.user));
        let mut options = vec![
            ("source", source.as_str()),
            ("ip", &there),
            ("user", if user.is_empty() { "guest" } else { user }),
            ("pass", &self.password),
            ("uid", "0"),
            ("gid", gid),
            ("forceuid", ""),
            ("forcegid", ""),
            ("file_mode", "0660"),
            ("dir_mode", "0770"),
            ("iocharset", "utf8"),
            // A NAS that sleeps gives errors, never a program stuck for good.
            ("soft", ""),
            ("echo_interval", "10"),
        ];
        if !domain.is_empty() {
            options.push(("domain", domain));
        }
        attach("cifs", &options, self.writable, target).map_err(reason)
    }

    fn nfs(&self, there: &str, here: &str, target: &Path) -> Result<(), Error> {
        let source = format!("{}:{}", self.host, self.path);
        let mut first = None;
        for version in ["4.2", "4.1", "3"] {
            let mut options = vec![
                ("source", source.as_str()),
                ("vers", version),
                ("addr", there),
                ("proto", "tcp"),
                ("soft", ""),
                ("timeo", "100"),
                ("retrans", "2"),
            ];
            // No lock service on the box, and version 3 needs one.
            options.push(if version == "3" { ("nolock", "") } else { ("clientaddr", here) });
            match attach("nfs", &options, self.writable, target) {
                Ok(()) => return Ok(()),
                // Not this version: only the last one tells.
                Err(Errno::PROTONOSUPPORT | Errno::OPNOTSUPP | Errno::INVAL) if version != "3" => {}
                Err(error) => drop(first.get_or_insert(error)),
            }
        }
        Err(reason(first.unwrap_or(Errno::PROTONOSUPPORT)))
    }

    fn to_text(&self) -> String {
        let Self { kind, host, path, user, password, writable, .. } = self;
        format!("kind={kind}\nhost={host}\npath={path}\nuser={user}\npassword={password}\nwritable={writable}\n")
    }

    fn from_text(name: &str, text: &str) -> Self {
        let get = |key: &str| text.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix('=')).unwrap_or_default().to_string();
        Self {
            name: name.into(),
            kind: get("kind"),
            host: get("host"),
            path: get("path"),
            user: get("user"),
            password: get("password"),
            writable: get("writable") == "true",
        }
    }

    pub fn save(&self, folder: &Path) -> io::Result<()> {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
        // A name never starts with a dot: this one is nobody's.
        let new = folder.join(".new");
        let mut file = OpenOptions::new().create(true).truncate(true).write(true).mode(0o600).open(&new)?;
        file.write_all(self.to_text().as_bytes())?;
        file.sync_all()?;
        fs::rename(new, folder.join(&self.name))?;
        File::open(folder)?.sync_all()
    }
}

pub fn all(folder: &Path) -> Vec<Share> {
    let mut shares: Vec<_> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|file| Some((file.file_name().into_string().ok()?, fs::read_to_string(file.path()).ok()?)))
        .filter(|(name, _)| !name.starts_with('.'))
        .map(|(name, text)| Share::from_text(&name, &text))
        .collect();
    shares.sort_by(|a, b| a.name.cmp(&b.name));
    shares
}

fn reason(error: Errno) -> Error {
    let text = error.to_string();
    match error {
        Errno::ACCESS | Errno::PERM | Errno::KEYREJECTED | Errno::KEYEXPIRED | Errno::NOKEY => Error::Denied(text),
        Errno::NOENT | Errno::NOTDIR | Errno::NXIO => Error::NotFound(text),
        Errno::HOSTDOWN
        | Errno::HOSTUNREACH
        | Errno::NETUNREACH
        | Errno::TIMEDOUT
        | Errno::CONNREFUSED
        | Errno::CONNRESET
        | Errno::AGAIN => Error::Unreachable(text),
        Errno::OPNOTSUPP | Errno::PROTONOSUPPORT => Error::Unsupported(text),
        _ => Error::Failed(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn share(kind: &str, host: &str, path: &str) -> Share {
        Share { name: "Films".into(), kind: kind.into(), host: host.into(), path: path.into(), ..Share::default() }
    }

    #[test]
    fn makes_what_was_typed_regular() {
        let path = |kind, typed| share(kind, " nas.local ", typed).checked().map(|s| (s.host, s.path)).ok().unwrap();
        assert_eq!(path("smb", "\\Films\\4K\\"), ("nas.local".into(), "Films/4K".into()));
        assert_eq!(path("nfs", "volume1/films/"), ("nas.local".into(), "/volume1/films".into()));
    }

    #[test]
    fn refuses_what_could_escape() {
        let refused = |share: Share| matches!(share.checked(), Err(Error::Invalid(_)));
        assert!(refused(share("smb", "nas", "../etc")));
        assert!(refused(share("smb", "nas/x", "films")));
        assert!(refused(share("smb", "", "films")));
        assert!(refused(share("smb", "nas", "")));
        assert!(refused(share("ftp", "nas", "films")));
        for name in ["", ".new", "a/b", " a", "a\nb"] {
            assert!(refused(Share { name: name.into(), ..share("smb", "nas", "films") }), "{name:?}");
        }
        // A second line in the file would be another setting.
        assert!(refused(Share { password: "a\nwritable=true".into(), ..share("smb", "nas", "films") }));
    }

    #[test]
    fn keeps_shares_for_root_only() {
        use std::os::unix::fs::PermissionsExt;
        let folder = std::env::temp_dir().join(format!("fliks-shares-{}", std::process::id()));
        let saved = Share { user: "HOME\\me".into(), password: "a=b, c".into(), writable: true, ..share("smb", "nas", "films") };
        saved.save(&folder).unwrap();
        fs::write(folder.join(".new"), "kind=smb").unwrap();
        let (read, mode) = (all(&folder), fs::metadata(folder.join("Films")).unwrap().permissions().mode());
        fs::remove_dir_all(&folder).unwrap();
        assert!(read == [saved]);
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn says_why_in_words_the_app_knows() {
        assert!(matches!(reason(Errno::ACCESS), Error::Denied(_)));
        assert!(matches!(reason(Errno::NOENT), Error::NotFound(_)));
        assert!(matches!(reason(Errno::HOSTDOWN), Error::Unreachable(_)));
    }
}
