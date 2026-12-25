# fliks-os

The system of Fliks devices: a small Linux image that starts straight into a native
[Fliks](https://github.com/fliks-app/fliks) TV client. It plays from a Fliks server on the network,
or hosts one itself on a USB disk or a network folder.

Work in progress. The first device is the Fliks Box, prototyped on a Raspberry Pi 4.

| Folder | Content |
|---|---|
| `crates/core` | client of the server: sign-in, library, playback sessions |
| `crates/tv` | the app: pages, player, remote control (Rust and [Slint](https://slint.dev)) |
| `crates/screen` | the device's display: UI and video on separate hardware planes, no compositor |
| `crates/system` | network, Bluetooth and device identity |
| `crates/storage` | USB disks and network folders, for a box that hosts its own server |
| `crates/setup` | setup from the Fliks phone app over Bluetooth LE |
| `crates/files` | small reads the box's services share |
| `crates/find` | finds the home network's shared folders |
| `crates/update` | `fliks-fetch`, which brings the next system and server to the box |
| `vendor` | Slint's renderer, with our changes as patches beside it |
| `os` | the image: Buildroot, signed A/B updates, see [`os/README.md`](os/README.md) |
| `scripts` | cross builds of the app and of our mpv fork |

## Run on a PC

Linux only. Needs Rust and the development packages of libmpv 2, libdrm, libgbm, libegl and
fontconfig.

```sh
cargo run --release -p fliks-tv
```

Arrow keys, Enter and Escape stand for the remote. On a PC the network and Bluetooth settings are
simulated: your own connections are never touched.

## Try it on a box

A box flashed with the `dev` image and reachable by SSH. Name it in `FLIKS_BOX`, in
`~/.config/fliks-os/box` or as the SSH alias `fliks-box`.

```sh
scripts/box run        # build, run on the box; `scripts/box restore` undoes it
scripts/box help       # logs, state, screenshots, frame timings, reservation
```

The dev script (`FLIKS_TV_SCRIPT`), the control pipe and mpv's socket exist only with
`--features dev`; `scripts/check-release-app.sh <binary>` proves a binary has none.

## License

[AGPL-3.0](LICENSE). The Figtree font is under the [OFL](crates/tv/ui/fonts/OFL.txt).
