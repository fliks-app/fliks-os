//! The box's own Fliks server, asked of `fliks-storage` (`Server` and `SetServer`).

use zbus::blocking::{Connection, Proxy};

use crate::bus::{Props, prop};

/// Where the app finds it, like any other server.
pub const URL: &str = "http://127.0.0.1:4848";
pub const PORT: u16 = 4848;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Own {
    /// Its file is on the box.
    pub installed: bool,
    pub on: bool,
    /// Asked of whoever creates the first account, so that only someone who sees the TV can.
    pub code: String,
}

/// Waits on the bus.
pub fn state() -> zbus::Result<Own> {
    let state: Props = proxy(&Connection::system()?)?.call("Server", &())?;
    Ok(Own {
        installed: prop(&state, "installed").unwrap_or(false),
        on: prop(&state, "on").unwrap_or(false),
        code: prop(&state, "code").unwrap_or_default(),
    })
}

/// Off keeps the library.
pub fn turn(on: bool) -> zbus::Result<()> {
    proxy(&Connection::system()?)?.call("SetServer", &on)
}

fn proxy(bus: &Connection) -> zbus::Result<Proxy<'_>> {
    Proxy::new(bus, "media.fliks.Storage", "/media/fliks/Storage", "media.fliks.Storage")
}
