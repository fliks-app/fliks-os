# fliks-os

The system of Fliks devices, built with Buildroot: power on, logo, app. No console, no login, no
desktop. One device today: `pi4`, the Fliks Box on a Raspberry Pi 4.

## Build

Needs Docker, about 30 GB of disk and one to three hours for the first build. Everything goes to
`~/.cache/fliks-os/buildroot` (`BR_CACHE` changes it).

```sh
os/scripts/keygen.sh                       # once; keeps the key in ~/.config/fliks-os
FLIKS_APP_BINARY=path/to/fliks-tv \
FLIKS_UPDATE_PUBKEY=~/.config/fliks-os/update.pub \
FLIKS_VERSION=0.1.0 \
os/build.sh pi4 release
```

- Without `FLIKS_APP_BINARY` the image holds a placeholder that keeps the logo on screen.
- Without `FLIKS_UPDATE_PUBKEY` the image refuses every update.
- The image is `~/.cache/fliks-os/buildroot/output-pi4-release/images/sdcard.img`.
- Extra arguments are make targets (`linux-menuconfig`, `mpv-dirclean all`, ...).
- mpv is our fork, pinned in `scripts/mpv-source.sh`; a new pin needs its tarball hash in
  `os/board/common/pins.sh`.

## Layout of the tree

- `os/board/common/`: root filesystem, services, updater, package patches, `logo.png` (the app's loading page shows
  the same file); `os/configs/common.fragment`.
- `os/board/pi4/`: firmware and kernel settings, kernel patches, partitions, `/etc/fliks-device`;
  `os/configs/pi4_defconfig`.

A new device provides `configs/<name>_defconfig` and `board/<name>/` with its `pins.sh`, image
script, `/etc/fliks-device` (`model=`, `name=`) and patches. The updater assumes the Raspberry Pi
boot mechanism (`autoboot.txt`, `tryboot`): another boot chain needs its own there.

## Flash

Check the device name twice, then:

```sh
sudo dd if=sdcard.img of=/dev/sdX bs=4M oflag=direct conv=fsync status=progress
```

## Dev variant

SSH with a key, root only, no password. Kernel log on the serial pins (115200).

```sh
FLIKS_SSH_KEY=~/.ssh/id_ed25519.pub FLIKS_APP_BINARY=... os/build.sh pi4 dev
```

`/data/boot.log` and `boot.1.log` keep the log of the last two boots, to read from the card when
the network does not come up.

Never give a dev image to anyone.

## Partitions (GPT)

| # | Name | Content |
|---|---|---|
| 1 | select | `autoboot.txt`: which boot partition to use |
| 2, 3 | bootA, bootB | firmware, kernel, `config.txt`, `cmdline.txt` |
| 4, 5 | rootA, rootB | read-only squashfs, 256 MB each |
| 6 | data | ext4, grown to the card at first boot |

`/data` holds the session (`fliks/`), networks (`nm/`), Bluetooth pairings, the last known time
and downloaded updates. It is repaired at boot, and formatted if it cannot be repaired.

## What the app gets

- `/usr/bin/fliks-tv`, run as `fliks` (groups video, render, input, audio, bluetooth),
  `HOME=/data/fliks`.
- `/etc/fliks-device`: model and name. Its presence means a real device.
- DRM master by being the only program that opens the card. No seat manager.
- **It must create `$RUNTIME_DIRECTORY/healthy` once its first screen is up**, else every update
  is rolled back.
- To update: write the bundle under another name in `/data/fliks/update/`, then rename it to
  `bundle.tar`.
- Logo of the loading page, in 1920x1080 coordinates: `x 860, y 430, width 200, height 219`,
  on `#14191f`.
- Five crashes in five minutes: the app stays stopped and the screen says to unplug the box.

## Updates

```sh
os/scripts/make-update.sh <images dir> 0.2.0 ~/.config/fliks-os/update.key update.tar
```

The box checks signature, model, version and checksums, writes the other slot and reboots it once
(`tryboot`). The app's `healthy` file makes it the default. A crash, a hang or 3 minutes without
it bring the previous system back.

## Tests

- `os/tests/update.sh`: updater rules, with files standing in for partitions.
- `os/tests/qemu.sh`: user space in QEMU with a generic kernel (after a release build).

## To check on the real board

Seen on a Pi 4 with the dev image, Ethernet and a 3440x1440 monitor: boot to the app, `/data`
grown, updates written to each slot in turn and kept, Fire TV remote paired and back after a
restart, H.264 1080p. The rest was not tried:

1. On a TV: no text, no rainbow square, both HDMI ports. Time it from power-on.
2. The logo stays put when the app takes over, on a 1080p and on a 4K screen.
3. HEVC 4K HDR10 with `drmprime-overlay`, sound over HDMI, on both ports.
4. At 4K60, the display composes the backdrop's two planes and the UI's without underrun.
5. TV remote through CEC, power key ignored.
6. Wi-Fi (2.4 and 5 GHz), Bluetooth headset.
7. 20 power cuts.
8. Update: one whose app never starts comes back, power cut in the middle.
9. Hang (`echo c > /proc/sysrq-trigger` in a dev image): the box restarts.
10. Under-voltage and temperature: `dmesg`, `/sys/class/thermal`.

Optional, once per board, to hide the bootloader's own screen: `rpi-eeprom-config --edit`,
`DISABLE_HDMI=1`.
