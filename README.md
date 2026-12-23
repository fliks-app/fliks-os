# fliks-os

The system of Fliks devices: a small Linux image that starts straight into a native
[Fliks](https://github.com/fliks-app/fliks) TV client. It runs the client only; it needs a Fliks
server on the network.

Work in progress. The first device is the Fliks Box, prototyped on a Raspberry Pi 4.

| Folder | Content |
|---|---|
| `crates/core` | client of the server: sign-in, library, playback sessions |
| `crates/tv` | the app: pages, player, remote control (Rust and [Slint](https://slint.dev)) |
| `crates/screen` | the device's display: UI and video on separate hardware planes, no compositor |
| `crates/system` | network, Bluetooth and device identity |
| `crates/setup` | setup from the Fliks phone app over Bluetooth LE |
| `os` | the image: Buildroot, signed A/B updates, see [`os/README.md`](os/README.md) |
| `scripts` | cross builds of the app and of our mpv fork |

## Run on a PC

Linux only. Needs Rust and the development packages of libmpv 2, libdrm and libgbm.

```sh
cargo run --release -p fliks-tv
```

Arrow keys, Enter and Escape stand for the remote. On a PC the network and Bluetooth settings are
simulated: your own connections are never touched.

## License

[AGPL-3.0](LICENSE). The Figtree font is under the [OFL](crates/tv/ui/fonts/OFL.txt).
