# fliks-os

The system of Fliks devices, built with Buildroot: power on, logo, app. No console, no login, no
desktop. Two images:

- `rpi`: the Fliks Box on a Raspberry Pi 4 (4B, 400, CM4), and the Raspberry Pi 5 (5B, 500, CM5 on its own board) and
  3 (3B, 3B+). The Pi 5 and the Pi 3 are not supported yet: the image has never run on a real one.
- `x86`: 64-bit PCs that start with UEFI, Intel or AMD. Not released: it has only run in a virtual machine.

## Build

Needs Docker, about 30 GB of disk and an hour for the first build; the next ones take minutes (see "Try a change"). Everything goes to
`~/.cache/fliks-os/buildroot` (`BR_CACHE` changes it).

```sh
os/scripts/keygen.sh                       # main key, in ~/.config/fliks-os
os/scripts/keygen.sh /media/usb/spare      # spare key, kept offline
FLIKS_APP_BINARY=path/to/fliks-tv \
FLIKS_FETCH_BINARY=path/to/fliks-fetch \
FLIKS_STORAGE_BINARY=path/to/fliks-storage \
FLIKS_FIND_BINARY=path/to/fliks-find \
FLIKS_UPDATE_PUBKEY=~/.config/fliks-os/update.pub \
FLIKS_UPDATE_SPARE_PUBKEY=/media/usb/spare/update.pub \
FLIKS_VERSION=0.1.0 \
os/build.sh rpi release
```

- A release build fails without the app, the fetcher, the storage helper, both public keys or an `x.y.z` version.
- `keygen.sh` asks for a passphrase (`FLIKS_KEY_PASS` gives it; empty means none). Copy each key
  to two places. Either public key in the image accepts a bundle, so a lost key can be replaced.
- The image is `~/.cache/fliks-os/buildroot/output-rpi-release/images/sdcard.img`.
- The Licences page is the file `FLIKS_LICENSES` names, made by `.github/scripts/licenses.py`
  from `os/build.sh rpi release legal-info`. Without it `os/tests/release.sh` refuses the image.
- Extra arguments are make targets (`linux-menuconfig`, `mpv-dirclean all`, ...).
- The target `base` builds all but our own packages and collects the licences. CI keeps it (`os/scripts/slim-base.sh`).
- mpv is our fork, pinned in `scripts/mpv-source.sh`; a new pin needs its tarball hash in
  `os/board/common/pins.sh`.

## Try a change

Run the same `os/build.sh` again, from any worktree: they share the output folder. `os/scripts/pieces.py` compares each
package with the last build (recipe, options, patches, files, dependencies) and says what it builds again. The rest is kept.

| Change | Built again |
|---|---|
| `board/*/rootfs`, a service, a script of `package/fliks-*`, the app | the image only |
| an option or a patch of a package | that package and those that use it |
| a kernel fragment | the kernel |
| the Buildroot version, the toolchain, `os/Dockerfile`, `os/external.mk` | everything |

- The first `dev` image starts from the packages of the `release` one, and the other way round.
- The app alone needs no image: `scripts/box run` puts it on the dev box.
- In the virtual machine: `os/tests/qemu.sh rpi guest` after a release build.
- Two builds of the same image at once: give one its own `BR_CACHE`.
- A package kept from another output folder has no sources left: `linux-dirclean linux-menuconfig`, not `linux-menuconfig`.
- In doubt, remove the output folder: the next build starts from nothing.

## Layout of the tree

An image serves every board that shares a processor type and a way to start. It finds out at
start which board it runs on, and nothing is chosen when the card is written.

- `os/board/common/`, `os/configs/common.fragment`: what every image has: root filesystem, services, updater,
  package patches, kernel settings, `logo.png` (the app's loading page shows the same file).
- `os/board/<image>/`, `os/configs/<image>_defconfig`: processor, kernel, partitions, image script, boot slots
  (`/usr/libexec/fliks-boot`), `/etc/fliks-device` (`model=`, `name=`), and its own `pins.sh` and patches if any.
- `os/board/<image>/linux/`: `family.fragment` for all its boards, then one file per board.

To add a board to `rpi`: its kernel settings in `linux/<board>.fragment`, that file and its device tree in
`rpi_defconfig`, its part of `config.txt` (`[pi3]`, `[pi4]`, `[pi5]`). What the app does differently comes from the
hardware it finds (`crates/tv/src/system/abilities.rs`), never from a list of models.

To add a maker's machines to `x86`: a kernel file in `linux/`, its drivers and firmware in `x86_defconfig`.

A board with another processor type or another way to start needs an image of its own: a `_defconfig` and a
folder with the files above. The updater, the services and the app stay the same: `fliks-boot` is all they
know of the way it starts. Without three planes of its own for the film, the backdrop and the UI, the app has
the GPU draw them on one (`Screen::layered`).

`BOX_ARCH=x86_64 scripts/build-app.sh` builds the app for `x86`; without it, for `rpi`.

The build stops when something a kernel fragment turns off (`=n`) ends up on: a recipe of Buildroot may turn it
back on, as systemd's did with user namespaces.

## Flash

Check the device name twice, then:

```sh
sudo dd if=sdcard.img of=/dev/sdX bs=4M oflag=direct conv=fsync status=progress
```

On a PC: write it to a USB disk or stick and start from it, or to the internal disk from another system, which
erases that disk. Secure Boot must be off: GRUB is not signed.

## Dev variant

SSH with a key, root only, no password. Kernel log on the serial pins (115200).

```sh
FLIKS_SSH_KEY=~/.ssh/id_ed25519.pub FLIKS_APP_BINARY=... os/build.sh rpi dev
```

It trusts a development key only (`FLIKS_UPDATE_PUBKEY`, optional). Without `FLIKS_APP_BINARY`
it holds a placeholder that keeps the logo on screen.

`/data/boot.log` and `boot.1.log` keep the log of the last two boots, to read from the card when
the network does not come up.

Never give a dev image to anyone.

## Partitions (GPT)

| # | Name | Content |
|---|---|---|
| 1 | select | `autoboot.txt`: which boot partition to use; `bootcode.bin` on a Pi 3 |
| 2, 3 | bootA, bootB | firmware, kernel, `config.txt`, `cmdline.txt`; 128 MB each |
| 4, 5 | rootA, rootB | read-only squashfs, 512 MB each |
| 6 | spare | empty, 64 MB |
| 7 | data | ext4, grown to the card at first boot |

On `x86`: `select` (32 MB) is the EFI partition, with GRUB and its `grubenv`, which names the slot; bootA and
bootB hold the kernel and its options, `args.cfg`; rootA and rootB have 1 GB each.

These sizes never change once a box has left.

The box only touches the disk it started from: the kernel names the root by its number on the card
(`/dev/mmcblk0p4` or `p5`), and `/usr/libexec/fliks-part NAME` finds the others on the disk that
holds `/`. A USB disk with the same names is left alone, and if `/` is on a USB or NVMe disk, or the
kernel did not come from the card, the box neither updates nor confirms.

A PC may start from any disk, USB included (`disk=any` in `/etc/fliks-device`). GRUB names the root by the
identifier of its partition, which is the same on every disk written with one image: with two of them in a PC,
it neither updates nor confirms.

`/data` holds the session (`fliks/`), networks (`nm/`), Bluetooth pairings, the last known time
and downloaded updates. It is repaired at boot. If it cannot be, it is left as it is: the box runs
from memory, `/run/fliks-data.state` says `state=damaged`, no update is installed or confirmed,
and it is formatted only when `/data/fliks/erase` is created. A partition that mounts but cannot be
written counts as damaged; `state=replace` means formatting failed too, or the partition could not be
found. A file system error turns `/data` read-only until the next start repairs it. A system on trial
never judges the card: it restarts on the old one, which asks if the card really is damaged.
While it runs, the app asks to restart a box whose card turned read-only. Each start that finds an error the
kernel met adds a line to `/data/card-faults`: from the second one the
app says the card is worn (`fliks_system::health::card()`).

The time is asked from two public servers of two operators, PTB and Netnod (`timesyncd.conf.d`).

## What the app gets

- `/usr/bin/fliks-tv`, run as `fliks` (groups video, render, input, audio, bluetooth),
  `HOME=/data/fliks`.
- `/etc/fliks-device`: model and name. Its presence means a real device.
- DRM master by being the only program that opens the card. No seat manager.
- **It must create `$RUNTIME_DIRECTORY/healthy` once its first screen is up**, else every update
  is rolled back. It must also create `$RUNTIME_DIRECTORY/idle` while nothing plays and remove it
  while something does: updates wait for it, and one never seen is rolled back.
- `/data/update/state`: the last update, `result=ok|failed|returned`, `version=`, `tries=`, and on a return
  `why=app|data|net|source|server`, what was missing (absent after a hang or a power cut). No `result` while it is on trial.
  The last 200 lines of the log of that trial stay in `/data/update/journal.log` until an update is kept.
- The warnings of the last three starts stay in `/data/fliks/config/fliks-tv/starts.log`, for the problem report.
- To update: write the bundle under another name in `/data/fliks/update/`, then rename it to
  `bundle.tar`.
- A version still waiting three days after `/data/fliks/update/seen` first named it is offered on
  screen once a day (`asked`): after a film, or at power-on once the network has set the clock.
- Logo of the loading page, in 1920x1080 coordinates: `x 860, y 430, width 200, height 219`,
  on `#14191f`.
- It must send `WATCHDOG=1` to `$NOTIFY_SOCKET` from its event loop at least every minute, else
  it is restarted. Five crashes or hangs in 15 minutes: the screen says to leave the box plugged
  in, and the app is started again after 10 minutes. The third time, its settings are renamed to `*.json.aside`
  (sign-ins and Wi-Fi stay); after a day of that, the screen says the card has to be written again.

## Fan

A Raspberry Pi can drive a fan with a command wire (3 wires, or a transistor) on any of GPIO 4 to 27: Settings > System > Fan.
The app writes the number in `/data/fliks/fan`; `fliks-fan` hands the kernel the matching overlay of
`/usr/lib/fliks-fan`, at once and at each start. Nothing is written to the boot partitions.

The fan starts at 55 °C and goes faster at 60, 67.5 and 75 °C (`os/package/fliks-fan/fan.dts`). A factory reset
forgets the pin. "Test the fan" writes `/data/fliks/fan-test`: `fliks-fan` takes the fan through its four speeds, 2 s each,
then hands it back to the kernel. A dev image has its console on GPIO 14, the pin many cases use: move the wire to another one there.

A fan on the Pi 5's own fan connector needs no setting: the firmware finds it and the kernel drives it.

## Disks and network folders

For a box that hosts its own server: nothing is mounted until `/data/server` exists.
`fliks-storage` (root, `crates/storage`) then mounts USB disks under `/media/usb/<label>-<id>` and
SMB or NFS folders under `/media/net/<name>`. The same disk always gets the same folder.

- Formats: exFAT, NTFS, FAT32, ext4. Others are listed and left alone.
- Read-only until `SetWritable`, remembered per disk. `nosuid,nodev,noexec` always.
- Read by the group `fliks-media`. An ext4 disk keeps its own rights.
- `/data/server/shares/`: one file per network folder with its password, for root only.
- A disk pulled out loses its folder at once. A silent NAS gives read errors, and is tried again.

A USB controller the kernel gives up, often after a drop of the voltage, is started again by `fliks-usb@.service`:
three times in an hour at most. `/run/fliks-usb.state` says so to the app: `result=ok|dead`, `power=1` when the voltage
had dropped in the minute before, `count`, and `at`, the uptime.

`fliks-find` (`crates/find`) finds the machines that share folders, by mDNS and WS-Discovery, and lists those folders. One question on
`/run/fliks-find.sock`, open to `fliks` alone, one answer, then it ends. It reads what any machine sends, so it runs as nobody, with
nothing but the network. A folder is kept by the address of its machine: give a NAS a fixed one in the router. `smb2` is pinned: its source is read again before each new version.

Only root and `fliks` may call `fliks-storage`, on the system bus: `media.fliks.Storage`, object
`/media/fliks/Storage`.

| Method | |
|---|---|
| `Disks()`, `Shares()` | what is there: `mounted`, `writable`, `problem`. The signal `Changed` says to ask again |
| `Eject(name)` | the whole disk; `Error.Busy` while a film plays from it, or while it is used and may be written to |
| `SetWritable(name, bool)` | |
| `AddShare(name, kind, host, path, user, password, writable)` | `kind` is `smb` or `nfs`; kept only if it works, else `Error.Denied`, `NotFound`, `Unreachable`, `Unsupported` |
| `RemoveShare(name)` | |
| `Server()` | `installed`, `on`, `running`, `code` for the first account, `step` of the first start (`creating`, `writing`, then empty); whether it is ready is for `/api/auth/setup` to say |
| `SetServer(bool)` | the box's own server, on or off; off keeps its data. `Error.NotFound` without its file |
| `DeleteServer()` | the box's own server and its library; the disks are let go. `Error.Busy` during an update |

```sh
busctl call media.fliks.Storage /media/fliks/Storage media.fliks.Storage Disks
```

## The box's own server

`/data/server/current.squashfs` (a link to a file of `images/`) is a small Linux of its own: server,
engine, web page, PostgreSQL, ffmpeg. The recipe is `box/` in the `fliks` repository. Nothing of it
is in the image, and nothing runs while `/data/server/on` is absent.

| Unit | |
|---|---|
| `run-hosting.mount` | the file, read-only, on `/run/hosting`; stopping it stops the two others |
| `fliks-db.service` | runs `/box/db` as `fliks-db`; its `/data` is `/data/server/db` |
| `fliks-db-cut.service` | when the box turns off, cuts a database that needs more than 20 s to close once the server has stopped: nothing is lost |
| `fliks-server.service` | runs `/box/server` as `fliks-server`; its `/data` is `/data/server/app`, and it sees `/media` |
| `fliks-server-watch.service` | starts it again after three minutes without an answer: out of memory, it only waits |
| `hosting.slice` | half of the memory at most, and the processor after the app |

What the file and the box agree on: those two commands, the folders above, the pid in
`data/postmaster.pid` and the password the box makes, `.db-password` in the database's folder and the
credential `db-password` of the server; for updates, the engine's sessions on `127.0.0.1:4850` with the
token of `conf/.engine-token`, the first account's code in `conf/.setup-code`, and the saves in
`data/backups/pre-migration`. The rest is the file's own business. Root reads those two files through
`crates/files`: whoever broke into the server could leave a link in their place.

Neither sees the box's files, its bus or the app's folder. Port 4848 is the only one open to the
home. They are killed before the app when memory runs out, and start again by themselves.

It has its own updates, signed with the same keys: `make-update.sh` on a folder with `server.squashfs`,
`fliks-device` (`model=server-arm64`, or `server-x86_64` for a PC) and `release` gives a bundle with `kind=server`, and `min_os`
(`FLIKS_MIN_OS`) names the oldest system it runs on. `fliks-fetch server` brings it like a system, from
`v1/<model>/<channel>/`, once there is a server or when the app asks for the first one.

- `/data/fliks/server/`: `check`, `now`, `retry` as in `/data/fliks/update/`, and `bundle.tar` last.
  The channel and `off` are those of the system.
- `/run/fliks-fetch/server/status` and `/data/server/update/state` say how it goes, like the system's;
  `reason=system_old` waits for a system update.
- `/run/fliks-server.installing` exists while one is put in place.

Nothing is installed over a server that is turned off: it could not be tried. It waits until nobody watches,
on the TV or elsewhere, and nothing records, a day at most if only the server says so, stops the old server, and keeps the new one when
`/api/auth/setup` has answered for a minute: up to an hour, since it saves its database before it changes it. A server that
stays silent for three minutes is replaced by the old one, which finds that save in `/data/restore.dump`,
kept as `restore.failed.dump` if it cannot be put back.

The server counts films, live TV and recordings. Subsonic and Audiobookshelf apps are not seen: they read their files without a session.

The `Server` workflow makes one from a Fliks release: `server-vX.Y.Z`, on `beta`. `Stable` moves it on.
The release holds one file per processor; the one for PCs is only made from a system release that has the PC image.
It signs, so it starts from a system release that holds this workflow, never from `main`:

```sh
docker buildx imagetools inspect ghcr.io/fliks-app/fliks:7.9.0 --format '{{.Manifest.Digest}}'
gh workflow run server.yml --ref vX.Y.Z -f version=7.9.0 -f digest=sha256:...
```

The digest is in the title of the run: compare it before letting the signature go.

The last gigabyte of `/data` is kept for root and the app, so an update still fits when the server has filled the card.

## Updates

```sh
os/scripts/make-update.sh <images dir> 0.2.0 ~/.config/fliks-os/update.key update.tar <its URL>
```

A box whose image is older than signed bundles cannot read this one: write its card again, or
make it one bundle the way its own tree did.

It refuses a development image (`FLIKS_DEV_BUNDLE=1` signs one, with a development key) and takes
`FLIKS_MIN_SERVER=x.y.z`: a release takes it from `os/min-server`, the oldest Fliks server this
version works with, empty for any. The bundle is a tar:

| Member | Content |
|---|---|
| `manifest` | `format=1`, `kind=os`, `variant`, `model`, `version`, `min_server`, `url`, `size`, then `sha256sum` lines |
| `manifest.sig` | ECDSA P-256 signature of the manifest |
| `boot-a.vfat.gz`, `boot-b.vfat.gz` | or one `boot.vfat.gz` for both, once the firmware filter is proven |
| `root.squashfs` | the system |

This format is for good: the first updater shipped must install the last bundle. Unknown manifest
lines are ignored.

The box checks signature, format, kind, model, variant, version (`x.y.z`, newer), checksums and
sizes, writes the other slot and reboots it once (`tryboot`). It becomes the default when the app
has been up for a minute and, if they worked before the update, the network, the update source
(`/usr/libexec/fliks-probe`) work again, and the box's own server's files are still mounted and it is
still started. Otherwise, after a crash, a hang or 5 minutes, the previous system comes back. Whether
that server then answers is its own affair: it never sends a system back.

A board's boot chain is one script, `/usr/libexec/fliks-boot`: `booted`, `default`, `on-trial`,
`set-default`, `try-once`. `on-trial` exits 2 when it cannot tell: the trial is then not confirmed.

The update site's certificate is checked once the clock was set from the network, and ignored again after seven
days of failures: a box must still get out, and the signature protects what it installs.

A release goes to the `beta` channel, and the `Stable` workflow moves `stable` to it. A box never
installs an older version: a bad release is fixed by a newer one. The manifest comes from the update
site and the bundle from GitHub: a box without internet gets no update.

Two choices leave a risk:

- A box that could not reach the update source when the new system was written keeps it without that
  proof. A release that breaks the network or the fetcher stays on those boxes, which then never get
  the fix: write their card again.
- An update waits for two idle hours of a running box. A box switched off with the TV never gets
  there: it updates only with "Update now".

## Changing a key

A box accepts what the keys of its own image accept, so a new key reaches the boxes before it signs.
`pointer.sh` refuses to move a channel to a release the one now on it would not accept. If that one is
gone for good, `FLIKS_REMOVED=vX.Y.Z` names it and the channel moves anyway.

- Planned: release A keeps `update.pub` and puts the new key in `update-spare.pub`, signed as usual.
  Once `stable` has been on A for a few months, release B moves the new key to `update.pub`, adds a
  new spare, and the secrets change with it. A box that skipped A cannot update: write its card again.
- Main key lost or stolen: move the spare to `update.pub`, add a new spare, and give GitHub the spare
  private key. The boxes accept it already.

A box that skipped release A above is not lost if `v1/<model>/bridge/manifest` and `manifest.sig` on the update
site give the last release signed with the old key: a box asks there only when the channel's signature is one it
does not know. Nothing is published there today.

Once, before the first release, prove the spare key where it is kept. It must print `Verified OK`:

```sh
echo test > t && openssl dgst -sha256 -sign /media/usb/spare/update.key -out t.sig t && openssl dgst -sha256 -verify os/keys/update-spare.pub -signature t.sig t
```

## Before the first release

The owner creates these in the repository's settings before the signing key goes in:

1. Environment `release`: a required reviewer, deployment limited to the tag rule `v*`.
2. Branch ruleset on `main`: pull request and the status check `ci-ok` required.
3. Tag ruleset on `v*` and `server-v*`: updates and deletions restricted. Creation stays open,
   release-please and the `Server` workflow make the tags, so whoever can push a `v*` one can ask for
   a signature: the reviewer is what stops it. A `server-v*` tag never gets one: the environment's rule
   stays `v*` alone.
4. Immutable releases.

Then the secrets `UPDATE_SIGNING_KEY` and `UPDATE_SIGNING_KEY_PASS` in `release`, the public keys
as `os/keys/update.pub` and `os/keys/update-spare.pub`, and GitHub Pages on the `gh-pages` branch
for `fliksos-ota-manifest.fliks.media`. The spare key never goes to GitHub.

## Tests

Both take an image, `rpi` by default.

- `os/tests/update.sh`: updater rules, with files standing in for partitions.
- `os/tests/qemu.sh`: after a release build, its user space with a generic kernel.
- `os/tests/qemu.sh rpi raspi3b`: the same with the image's own kernel on QEMU's Pi 3. It does not finish yet: it
  stops in the update check.
- `FLIKS_SERVER_FILE=server.squashfs os/tests/qemu.sh rpi hosting`: the box's own server, a real one: first
  start, open ports, what it can read, killed, off and on, updated, and back from a version that changed its
  database before it failed. Half an hour. Needs squashfs-tools. `x86 hosting` does it on the PC image's own kernel.
- `os/tests/server-update.sh`: the same installer with a scripted server.
- `os/tests/qemu.sh rpi own-disk`, `own-disk-first`: an SD card and its twin on USB; update, erase and
  a damaged `/data` stay on the card.
- `os/tests/qemu.sh rpi storage`: disks unplugged while they are read, wrong password, a NAS that goes silent.
- `os/tests/qemu.sh rpi trial-data`: a system on trial whose `/data` does not mount restarts and writes nothing.
- `os/tests/pc.sh`: the `x86` image started by its own GRUB and kernel, the app's first page on screen, then a
  system on trial: reset, broken, kept. A minute or two with KVM.
- `os/tests/grub-slots.sh`: the boot slots of a PC, with a file standing in for the partition.
- `os/tests/hybrid.sh`: the MBR lists the three partitions a Pi starts from, and growing `/data` keeps it (after a
  release build).
- `os/tests/media/make-clips.sh`: short clips in many formats (ffmpeg), in `~/.cache/fliks-os/media/bench`.
- `os/tests/media/bench-server.sh up [name=folder ...]` then `down`: a throwaway Fliks with those clips
  and other folders, read only. User `bench`, password in `admin-password` beside the clips.
- `os/tests/media/play-all.sh`: plays each title on the dev box (`scripts/box`, SSH tunnel), with its own
  sign-in in RAM, and writes `results.tsv`. A title above 70 % of the measured link is marked `network`.
  It waits while the owner plays something and only starts and plays what the server converts.
  `--mpv-log DIR` keeps mpv's log of each title, `--minutes N` takes no new hold after that.

## Not proven on a real Pi 3

The whole start chain. Raspberry Pi documents GPT for USB drives only, and users report that a
Pi 3 needs an MBR entry for the first partition: the image has one (a hybrid table), which
growing `/data` keeps (`os/tests/hybrid.sh`). Try first:

1. Does it start?
2. After an update whose app never starts, does it come back to the old system?

Then Ethernet, sound, video decoding, display, Wi-Fi, Bluetooth and CEC.

## Not proven on a real Pi 5

Everything: no emulator has this board. It starts from its own chip, which reads `config.txt`, the kernel and the device
tree of the slot, and leaves `start4.elf` alone. The kernel is that of the Pi 4, with 4K pages. Try first:

1. Does it start, on a board of each revision (`Rev 1.0`, then `Rev 1.1` or a 2 GB one, whose chip is another)?
2. An update kept, then one whose app never starts: does it come back to the old system?
3. HEVC 4K HDR10 without lost pictures, on both HDMI ports: it is the only format the board decodes by itself.
4. H.264 1080p at 60 images per second, by the processor. Above 1080p the server is asked to convert it.
5. The button of the board: standby and back. Held, it cuts the power; pressed again, it starts the board.
6. Both kinds of fan, on the board's connector and on a pin.
7. Sound over HDMI (there is no other output), CEC, Ethernet, Wi-Fi, Bluetooth.
8. A USB disk: with a supply of less than 5 A the board gives 600 mA to all its USB ports, too little for most.

It starts from the card only, or from the eMMC of a CM5: not from NVMe.

## Not proven on a real PC

Everything but the start, the updates' slots and the app's pages, which a virtual machine showed. Try first:
films in H.264 and HEVC up to 4K (VA-API), HDMI sound and its compressed formats, Wi-Fi, Bluetooth. No CEC: a
PC's HDMI does not carry it. HDR films are shown in SDR.

## To check on the real board

Seen on a Pi 4 with the dev image, Ethernet and a 3440x1440 monitor: boot to the app, `/data`
grown, updates written to each slot in turn and kept, Fire TV remote paired and back after a
restart, H.264 1080p. The rest was not tried:

0. The Pi 4 starts from the hybrid table: it was only seen with a plain GPT.
1. On a TV: no text, no rainbow square, both HDMI ports. Time it from power-on.
2. The logo stays put when the app takes over, on a 1080p and on a 4K screen.
3. HEVC 4K HDR10 with `drmprime-overlay`, sound over HDMI, on both ports.
4. At 4K60, the display composes the backdrop's two planes and the UI's without underrun.
5. TV remote through CEC, power key ignored.
6. Wi-Fi (2.4 and 5 GHz), Bluetooth headset.
7. 20 power cuts.
8. Update: one whose app never starts comes back, one without network comes back, power cut in
   the middle. Whether `config.txt` can filter on `[boot_partition=N]` (one boot image).
9. Hang (`echo c > /proc/sysrq-trigger` in a dev image): the box restarts.
10. Under-voltage and temperature: `dmesg`, `/sys/class/thermal`.

Optional, once per board, to hide the bootloader's own screen: `rpi-eeprom-config --edit`,
`DISABLE_HDMI=1`.
