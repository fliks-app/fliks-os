//! USB disks: which are plugged in, and the folder each one always gets.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rustix::io::Errno;

use crate::mount::{self, unescape};

const SYS: &str = "/sys/class/block";
const EFI: &str = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b";

/// One filesystem of a USB disk.
#[derive(Clone, Debug, PartialEq)]
pub struct Disk {
    /// Its folder in `/media/usb`: same disk, same folder, whatever the port.
    pub name: String,
    pub label: String,
    /// The kernel's name, `sdb1`.
    pub node: String,
    pub dev: String,
    pub size: u64,
    pub format: String,
}

impl Disk {
    /// Why it cannot be read at all, known before trying.
    pub fn unreadable(&self) -> Option<&'static str> {
        match self.format.as_str() {
            "vfat" | "exfat" | "ntfs" | "ext2" | "ext3" | "ext4" => None,
            "BitLocker" | "crypto_LUKS" => Some("encrypted"),
            _ => Some("format"),
        }
    }

    /// The kernel's name of the format, and what it is mounted with.
    fn options<'a>(&self, gid: &'a str) -> (&'static str, Vec<(&'static str, &'a str)>) {
        // These formats have no owners: the media group alone gets the files.
        let ours =
            |more: &[(&'static str, &'static str)]| [&[("uid", "0"), ("gid", gid), ("fmask", "0117"), ("dmask", "0007")], more].concat();
        match self.format.as_str() {
            "vfat" => ("vfat", ours(&[("utf8", "")])),
            "exfat" => ("exfat", ours(&[("iocharset", "utf8")])),
            "ntfs" => ("ntfs3", ours(&[("iocharset", "utf8"), ("windows_names", "")])),
            _ => ("ext4", vec![("errors", "remount-ro")]),
        }
    }

    pub fn mount(&self, target: &Path, gid: &str, writable: bool) -> Result<(), Errno> {
        let node = format!("/dev/{}", self.node);
        let (kind, mut options) = self.options(gid);
        options.push(("source", &node));
        mount::attach(kind, &options, writable, target)
    }

    pub fn set_writable(&self, target: &Path, gid: &str, writable: bool) -> Result<(), Errno> {
        // All of them again: NTFS would go back to its defaults for the others.
        mount::set_writable(target, &self.options(gid).1, writable)
    }

    /// The disk this is a part of, itself when it has no partitions.
    pub fn whole(&self) -> Option<PathBuf> {
        let node = fs::canonicalize(Path::new(SYS).join(&self.node)).ok()?;
        if node.join("partition").exists() { node.parent().map(Path::to_path_buf) } else { Some(node) }
    }

    /// Writes what is left, stops the disk and takes it off the list until it is plugged in again.
    pub fn power_off(&self) {
        let done = self.whole().map(|disk| fs::write(disk.join("device/delete"), "1"));
        if !matches!(done, Some(Ok(()))) {
            eprintln!("{}: not stopped", self.node);
        }
    }
}

pub fn all() -> Vec<Disk> {
    let nodes = fs::read_dir(SYS).into_iter().flatten().flatten();
    let mut disks: Vec<_> = nodes.filter_map(|node| read(&node.path())).collect();
    disks.sort_by(|a, b| a.name.cmp(&b.name));
    disks
}

fn read(node: &Path) -> Option<Disk> {
    let sys = fs::canonicalize(node).ok()?;
    sys.components().any(|part| part.as_os_str().to_string_lossy().starts_with("usb")).then_some(())?;
    let text = |file: &str| Some(fs::read_to_string(sys.join(file)).ok()?.trim().to_string());
    let size = text("size")?.parse::<u64>().ok()? * 512;
    let name = sys.file_name()?.to_str()?.to_string();
    let udev = Command::new("udevadm").args(["info", "--query=property", "--name", &name]).output().ok()?;
    describe(&String::from_utf8_lossy(&udev.stdout), name, text("dev")?, size, sys.join("partition").exists())
}

/// `None` for what is not worth showing: one udev has not read yet, an empty card reader, a disk with partitions, Windows' own ones.
fn describe(udev: &str, node: String, dev: String, size: u64, partition: bool) -> Option<Disk> {
    let get = |key: &str| udev.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix('=')).unwrap_or_default();
    let format = get("ID_FS_TYPE");
    let blank_disk = !partition && get("ID_PART_TABLE_TYPE").is_empty();
    if get("USEC_INITIALIZED").is_empty() || size == 0 || get("ID_PART_ENTRY_TYPE") == EFI || (format.is_empty() && !blank_disk) {
        return None;
    }
    let label = [unescape(get("ID_FS_LABEL_ENC"), b'\\', 16), get("ID_MODEL").replace('_', " "), "Disk".into()]
        .into_iter()
        .map(|label| clean(&label))
        .find(|label| !label.is_empty())?;
    let id: String = get("ID_FS_UUID").chars().filter(char::is_ascii_alphanumeric).take(8).collect();
    let name = if id.is_empty() { label.clone() } else { format!("{label}-{id}") };
    Some(Disk { name, label, node, dev, size, format: format.to_string() })
}

/// A label as a folder name: the disk's owner chose it, or whoever lent the disk.
fn clean(label: &str) -> String {
    let safe: String = label.chars().map(|c| if c == '/' || c.is_control() { ' ' } else { c }).take(40).collect();
    safe.trim_start_matches(|c: char| c == '.' || c.is_whitespace()).trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(udev: &str, partition: bool) -> Option<Disk> {
        describe(&format!("USEC_INITIALIZED=1\n{udev}"), "sdb1".into(), "8:17".into(), 1 << 30, partition)
    }

    #[test]
    fn same_label_different_folders() {
        let a = disk("ID_FS_TYPE=exfat\nID_FS_LABEL_ENC=Elements\nID_FS_UUID=1A2B-3C4D", true).unwrap();
        let b = disk("ID_FS_TYPE=ntfs\nID_FS_LABEL_ENC=Elements\nID_FS_UUID=5E6F708192A3B4C5", true).unwrap();
        assert_eq!((a.name.as_str(), b.name.as_str()), ("Elements-1A2B3C4D", "Elements-5E6F7081"));
        assert_eq!((a.unreadable(), b.unreadable()), (None, None));
    }

    #[test]
    fn a_label_never_leaves_the_folder() {
        let named = |label: &str| disk(&format!("ID_FS_TYPE=vfat\nID_FS_LABEL_ENC={label}\nID_FS_UUID=AB-CD"), true).unwrap().name;
        assert_eq!(named("..\\x2f..\\x2fetc"), "etc-ABCD");
        assert_eq!(named(".\\x20.."), "Disk-ABCD");
        assert_eq!(named("Vid\\xc3\\xa9os\\x20\\x0a"), "Vidéos-ABCD");
    }

    #[test]
    fn says_what_cannot_be_read() {
        let why = |format: &str| disk(&format!("ID_FS_TYPE={format}"), true).unwrap().unreadable();
        assert_eq!((why("apfs"), why("hfsplus"), why("BitLocker")), (Some("format"), Some("format"), Some("encrypted")));
        // Never formatted: shown, so that its owner knows why nothing comes.
        assert_eq!(disk("ID_MODEL=My_Passport", false).unwrap().unreadable(), Some("format"));
    }

    #[test]
    fn hides_what_is_not_a_disk_of_films() {
        // Just plugged in: it would be said to be unreadable.
        assert_eq!(describe("DEVNAME=/dev/sdb", "sdb".into(), "8:16".into(), 1 << 30, false), None);
        assert_eq!(disk("ID_PART_TABLE_TYPE=gpt", false), None);
        assert_eq!(disk("ID_PART_ENTRY_TYPE=e3c9e316-0b5c-4db8-817d-f92df00215ae", true), None);
        assert_eq!(disk(&format!("ID_FS_TYPE=vfat\nID_PART_ENTRY_TYPE={EFI}"), true), None);
        assert_eq!(describe("", "sdc".into(), "8:32".into(), 0, false), None);
    }
}
