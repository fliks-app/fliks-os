//! The kernel's mount calls, and its list of what is mounted.

use std::fs;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::CWD;
use rustix::io::Errno;
use rustix::mount::{
    FsMountFlags, FsOpenFlags, FsPickFlags, MountAttrFlags, MoveMountFlags, UnmountFlags, fsconfig_create, fsconfig_reconfigure,
    fsconfig_set_flag, fsconfig_set_string, fsmount, fsopen, fspick, move_mount, unmount,
};

#[derive(Debug, PartialEq)]
pub struct Mount {
    /// `major:minor`, never given to another disk while this one is mounted.
    pub dev: String,
    pub target: PathBuf,
    pub writable: bool,
    /// The machine a network folder was mounted from.
    pub address: Option<IpAddr>,
}

/// What is mounted right under this folder.
pub fn under(folder: &Path) -> Vec<Mount> {
    parse(&fs::read_to_string("/proc/self/mountinfo").unwrap_or_default(), folder)
}

fn parse(mountinfo: &str, folder: &Path) -> Vec<Mount> {
    mountinfo
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(' ');
            let dev = fields.nth(2)?.to_string();
            let target = PathBuf::from(unescape(fields.nth(1)?, b'\\', 8));
            let superblock = line.rsplit(' ').next()?;
            let options = || superblock.split(',');
            let address = options().find_map(|o| o.strip_prefix("addr=")?.parse().ok());
            (target.parent() == Some(folder)).then(|| Mount { dev, target, writable: options().any(|o| o == "rw"), address })
        })
        .collect()
}

/// `\040` of the kernel (octal) and `\x20` of udev (hexadecimal).
pub fn unescape(text: &str, mark: u8, radix: u32) -> String {
    let (bytes, mut out, mut i) = (text.as_bytes(), Vec::new(), 0);
    while i < bytes.len() {
        let code = (bytes[i] == mark)
            .then(|| text.get(i + 1..i + 4))
            .flatten()
            .and_then(|code| u8::from_str_radix(code.trim_start_matches('x'), radix).ok());
        out.push(code.unwrap_or(bytes[i]));
        i += if code.is_some() { 4 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What was mounted at `target` goes only once this one has connected: a failure changes nothing.
pub fn attach(kind: &str, options: &[(&str, &str)], writable: bool, target: &Path) -> Result<(), Errno> {
    let context = fsopen(kind, FsOpenFlags::FSOPEN_CLOEXEC)?;
    configure(&context, options, writable).and_then(|()| fsconfig_create(context.as_fd())).inspect_err(|_| explain(&context))?;
    let mut attributes = MountAttrFlags::MOUNT_ATTR_NOSUID | MountAttrFlags::MOUNT_ATTR_NODEV | MountAttrFlags::MOUNT_ATTR_NOEXEC;
    if !writable && matches!(kind, "cifs" | "nfs") {
        // SMB ignores it on the filesystem, and this never changes for a network folder.
        attributes |= MountAttrFlags::MOUNT_ATTR_RDONLY;
    }
    let mount = fsmount(context.as_fd(), FsMountFlags::FSMOUNT_CLOEXEC, attributes)?;
    // Refused when nothing is mounted there.
    let _ = unmount(target, UnmountFlags::DETACH);
    fs::create_dir_all(target).map_err(errno)?;
    move_mount(mount.as_fd(), "", CWD, target, MoveMountFlags::MOVE_MOUNT_F_EMPTY_PATH).inspect_err(|_| drop(fs::remove_dir(target)))
}

pub fn set_writable(target: &Path, options: &[(&str, &str)], writable: bool) -> Result<(), Errno> {
    let context = fspick(CWD, target, FsPickFlags::FSPICK_CLOEXEC)?;
    configure(&context, options, writable).and_then(|()| fsconfig_reconfigure(context.as_fd())).inspect_err(|_| explain(&context))
}

/// An option with an empty value is a flag, except the password, which a guest may leave empty.
fn configure(context: &OwnedFd, options: &[(&str, &str)], writable: bool) -> Result<(), Errno> {
    for &(key, value) in options {
        if value.is_empty() && key != "pass" {
            fsconfig_set_flag(context.as_fd(), key)?;
        } else {
            fsconfig_set_string(context.as_fd(), key, value)?;
        }
    }
    // On the filesystem and not on this mount: the server's own view of it follows.
    fsconfig_set_flag(context.as_fd(), if writable { "rw" } else { "ro" })
}

/// `now`: whoever still reads it gets errors. Otherwise `EBUSY` while someone does.
pub fn detach(target: &Path, now: bool) -> Result<(), Errno> {
    unmount(target, if now { UnmountFlags::DETACH } else { UnmountFlags::empty() })?;
    // Never recursive: only the empty folder it was mounted on.
    let _ = fs::remove_dir(target);
    Ok(())
}

/// The reasons the kernel gives, for the journal.
fn explain(context: &OwnedFd) {
    let mut line = [0; 512];
    while let Ok(n @ 1..) = rustix::io::read(context, &mut line) {
        eprintln!("{}", String::from_utf8_lossy(&line[..n]).trim_end());
    }
}

fn errno(error: io::Error) -> Errno {
    Errno::from_io_error(&error).unwrap_or(Errno::IO)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_kernel_lists() {
        let info = "\
36 25 0:32 / /media rw,nosuid shared:9 - tmpfs tmpfs rw,size=1024k
90 36 8:17 / /media/usb/My\\040Films-1A2B3C4D rw,nosuid,nodev shared:40 - exfat /dev/sdb1 ro,gid=101
91 36 0:55 / /media/net/nas rw,nosuid,nodev shared:41 master:3 - cifs //nas/films rw,vers=3.1.1
";
        let usb = parse(info, Path::new("/media/usb"));
        assert_eq!(usb, [Mount { dev: "8:17".into(), target: "/media/usb/My Films-1A2B3C4D".into(), writable: false, address: None }]);
        assert!(parse(info, Path::new("/media/net"))[0].writable);
        let nas = info.replace("vers=3.1.1", "vers=3.1.1,addr=192.0.2.7");
        assert_eq!(parse(&nas, Path::new("/media/net"))[0].address, Some("192.0.2.7".parse().unwrap()));
    }

    #[test]
    fn unescapes_both_ways() {
        assert_eq!(unescape("Vid\\303\\251os\\040\\134", b'\\', 8), "Vidéos \\");
        assert_eq!(unescape("Vid\\xc3\\xa9os\\x20\\x2f", b'\\', 16), "Vidéos /");
        assert_eq!(unescape("a\\", b'\\', 8), "a\\");
    }
}
