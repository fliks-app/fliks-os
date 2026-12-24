//! The kernel's word that a screen was plugged in or pulled out.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use crate::{Result, error};

/// A socket that becomes readable on every kernel event.
pub fn open() -> Result<OwnedFd> {
    // SAFETY: a plain socket, checked then owned; the address is zeroed before use.
    unsafe {
        let kind = libc::SOCK_DGRAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK;
        let fd = libc::socket(libc::AF_NETLINK, kind, libc::NETLINK_KOBJECT_UEVENT);
        if fd < 0 {
            return Err(error("no netlink socket for hotplug events"));
        }
        let socket = OwnedFd::from_raw_fd(fd);
        let mut address: libc::sockaddr_nl = std::mem::zeroed();
        address.nl_family = libc::AF_NETLINK as _;
        // The kernel's own group, which needs no right.
        address.nl_groups = 1;
        if libc::bind(fd, (&raw const address).cast(), size_of_val(&address) as _) < 0 {
            return Err(error("cannot listen to hotplug events"));
        }
        Ok(socket)
    }
}

/// Reads what is waiting; true when a display connector was among it.
pub fn drain(socket: &OwnedFd) -> bool {
    let mut message = [0u8; 4096];
    let mut found = false;
    loop {
        // SAFETY: a buffer of the given length.
        let read = unsafe { libc::recv(socket.as_raw_fd(), message.as_mut_ptr().cast(), message.len(), 0) };
        if read < 0 {
            // Events lost in a burst may have held ours.
            let lost = std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOBUFS);
            if !lost {
                return found;
            }
            found = true;
            continue;
        }
        found |= is_hotplug(&message[..read as usize]);
    }
}

fn is_hotplug(message: &[u8]) -> bool {
    let has = |field: &[u8]| message.split(|&b| b == 0).any(|f| f == field);
    has(b"SUBSYSTEM=drm") && has(b"HOTPLUG=1")
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_screen_counts() {
        let tv = b"change@/devices/platform/gpu/drm/card1\0ACTION=change\0SUBSYSTEM=drm\0HOTPLUG=1\0";
        assert!(super::is_hotplug(tv));
        assert!(!super::is_hotplug(b"add@/devices/usb1\0ACTION=add\0SUBSYSTEM=usb\0HOTPLUG=1\0"));
        assert!(!super::is_hotplug(b"add@/devices/drm/card1\0ACTION=add\0SUBSYSTEM=drm\0"));
    }
}
