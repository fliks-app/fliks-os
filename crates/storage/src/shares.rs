//! Folders of a NAS or a PC, over SMB or NFS.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::time::Duration;

use fliks_files::{mac_of, resolve_local};
use rustix::io::Errno;

use crate::mount::attach;
use crate::{Error, find};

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
    /// The hardware address of the machine it was last mounted from, empty when unknown.
    pub mac: String,
    /// The name that machine announced when the folder was added, empty when unknown.
    pub machine: String,
}

impl Share {
    /// Without what is known of its machine: whoever answers there is taken.
    pub fn anyone(&self) -> Self {
        Self { mac: String::new(), machine: String::new(), ..self.clone() }
    }

    /// Where the kept machine may be now: the machines of its name, or what its own name leads to.
    pub fn hosts<'a>(&self, machines: impl FnOnce() -> &'a [find::Machine]) -> Vec<String> {
        if self.host.parse::<Ipv4Addr>().is_err() {
            return vec![self.host.clone()];
        }
        let named = |m: &&find::Machine| self.machine.is_empty() || m.name.eq_ignore_ascii_case(&self.machine);
        machines().iter().filter(named).map(|m| m.address.clone()).collect()
    }

    /// Kept by its address alone: whatever shows its hardware address could be taken for it.
    pub fn nameless(&self) -> bool {
        self.machine.is_empty() && self.host.parse::<Ipv4Addr>().is_ok()
    }

    /// Whether the kept machine answers there, and it is not at `from`.
    pub fn is_at(&self, from: Option<IpAddr>) -> bool {
        self.reach().is_ok_and(|(there, _)| Some(there) != from && !self.mac.is_empty() && mac_at(there) == self.mac)
    }

    /// Whether this folder's service answers at `address`.
    pub fn answers(&self, address: IpAddr) -> bool {
        TcpStream::connect_timeout(&SocketAddr::new(address, self.port()), PATIENCE).is_ok()
    }

    fn port(&self) -> u16 {
        if self.kind == "nfs" { 2049 } else { 445 }
    }

    /// The same folder of the same machine, whatever its name here.
    pub fn same_folder(&self, other: &Self) -> bool {
        self.host.eq_ignore_ascii_case(&other.host) && self.path.trim_matches('/') == other.path.trim_matches('/')
    }

    /// `name`, or the first of `name 2`, `name 3`… that none of `taken` has.
    pub fn free_name(name: &str, taken: &[Self]) -> String {
        let used = |name: &str| taken.iter().any(|s| s.name == name);
        let numbered = (2..).map(|n| format!("{name} {n}"));
        std::iter::once(name.to_string()).chain(numbered).find(|n| !used(n)).unwrap_or_default()
    }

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
        let port = self.port();
        let found = (self.host.as_str(), port).to_socket_addrs().map(Iterator::collect::<Vec<_>>);
        let mut addresses = found.or_else(|e| {
            let local = self.host.to_ascii_lowercase().ends_with(".local");
            let ip = local.then(|| resolve_local(&self.host)).flatten().ok_or_else(|| Error::Unreachable(e.to_string()))?;
            Ok::<_, Error>(vec![SocketAddr::new(ip.into(), port)])
        })?;
        // A hardware address is known over IPv4 only, and it is what a moved machine is followed by.
        addresses.sort_by_key(SocketAddr::is_ipv6);
        addresses
            .into_iter()
            .filter_map(|address| TcpStream::connect_timeout(&address, PATIENCE).ok())
            .find_map(|stream| Some((stream.peer_addr().ok()?.ip(), stream.local_addr().ok()?.ip())))
            .ok_or_else(|| Error::Unreachable("no answer".into()))
    }

    /// Gives back the machine's hardware address. The password never goes to another machine than the one kept.
    pub fn mount(&self, folder: &Path, gid: &str) -> Result<String, Error> {
        let target = &folder.join(&self.name);
        let (there, here) = self.reach()?;
        let mac = mac_at(there);
        if !self.may_answer(&mac) {
            return Err(Error::OtherDevice("another machine at this address".into()));
        }
        let (there, here) = (there.to_string(), here.to_string());
        if self.kind == "nfs" {
            return self.nfs(&there, &here, target).map(|()| mac);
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
        attach("cifs", &options, self.writable, target).map_err(reason).map(|()| mac)
    }

    /// An address that cannot be read is unknown, not another.
    fn may_answer(&self, mac: &str) -> bool {
        self.mac.is_empty() || mac.is_empty() || self.mac == mac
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
        let Self { kind, host, path, user, password, writable, mac, machine, .. } = self;
        let text = format!("kind={kind}\nhost={host}\npath={path}\nuser={user}\npassword={password}\nwritable={writable}\n");
        format!("{text}mac={mac}\nmachine={machine}\n")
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
            mac: get("mac"),
            machine: get("machine"),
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

const PATIENCE: Duration = Duration::from_secs(3);

fn mac_at(address: IpAddr) -> String {
    match address {
        IpAddr::V4(ip) => mac_of(ip).unwrap_or_default(),
        IpAddr::V6(_) => String::new(),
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
        let kept = Share { mac: "aa:bb:cc:00:11:22".into(), ..share("smb", "nas", "films") };
        let saved = Share { user: "HOME\\me".into(), password: "a=b, c".into(), writable: true, ..kept };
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

    #[test]
    fn two_folders_of_one_name_both_fit() {
        let films = share("smb", "192.0.2.5", "volume1/Films");
        assert!(films.same_folder(&share("smb", "192.0.2.5", "volume1/Films")));
        assert!(!films.same_folder(&share("smb", "192.0.2.6", "volume1/Films")));
        let taken = [films, Share { name: "Films 2".into(), ..share("smb", "192.0.2.6", "Films") }];
        assert_eq!(Share::free_name("Films", &taken), "Films 3");
        assert_eq!(Share::free_name("Photos", &taken), "Photos");
    }

    #[test]
    fn the_password_goes_to_the_kept_machine_only() {
        let known = Share { mac: "aa".into(), ..share("smb", "nas", "films") };
        assert!(known.may_answer("aa") && !known.may_answer("bb"));
        assert!(known.may_answer(""), "unreadable is not another");
        assert!(share("smb", "nas", "films").may_answer("bb"), "nothing known yet");
    }

    #[test]
    fn a_moved_machine_is_searched_by_its_name() {
        let found = [("192.0.2.7", "NAS"), ("192.0.2.8", "PC")].map(|(a, n)| find::Machine { address: a.into(), name: n.into() });
        let kept = Share { machine: "nas".into(), ..share("smb", "192.0.2.5", "films") };
        assert_eq!(kept.hosts(|| &found), ["192.0.2.7"]);
        assert_eq!(kept.anyone().hosts(|| &found), ["192.0.2.7", "192.0.2.8"], "no name kept: any of them");
        assert_eq!(share("smb", "nas.local", "films").hosts(|| panic!("searched")), ["nas.local"]);
        assert!(kept.anyone().nameless() && !kept.nameless() && !share("smb", "nas.local", "films").nameless());
    }
}
