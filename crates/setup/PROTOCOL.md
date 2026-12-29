# Phone setup over Bluetooth LE, version 1

The box is the peripheral, the Fliks app (Android, iOS) the central. `tests/messages.json` holds one example of every
message. The app keeps an identical copy (`client/src/app/features/appliance-setup/messages.json`): change both together.

## Service

| | UUID | Flags |
|---|---|---|
| Service | `b244fda5-077d-4891-8053-845fdc50dd11` | |
| Command (app to box, write with response) | `b39a7a36-c6f0-4bed-9dac-ff650a0d7005` | `secure-write`, `encrypt-authenticated-write` |
| State (box to app, read) | `2db70bf7-23d1-4c96-9c49-f9f416c49bd3` | `secure-read`, `encrypt-authenticated-read` |

No notifications: the app reads the state every second. A read repeats safely after a drop, and nothing is sent to a
link that has not paired. Advertised name: `Fliks Box XXXX` (end of the adapter address). Values are UTF-8 JSON, 512
bytes at most.

## Commands

`{"v":1,"id":<u32>,"cmd":…}`. `id` is chosen by the app, new for each command. The box ignores an `id` it has already
taken, so a write whose answer was lost is simply sent again. While an attempt runs, a new command is not taken either:
the app resends until its `id` shows in the state. Once it has shown, the app never sends it again: another `id` after
that is another phone's command, and the app leaves the box to it.

- `setup`: `server` or `host`, `lang` (app language), `name` (of the box), `wifi` `{ssid, password?, hidden?}`. No `wifi` keeps the
  current link (cable, or a network already joined). `host: true`, only for a box whose state says `host`: the box is to
  be the server itself.
- `scan`: looks for Wi-Fi networks again.

## State

`{"v":1,"id":…,"step":…,"ethernet":bool,"wifi":"…","nets":[{ssid,signal,secure}],"code":"…","error":"…"}`

- `id`: the last command taken. Until it equals the app's, the rest is about an older command.
- `host`: this box can be the server. Left out when it cannot, as an older box does.
- `step`: `ready` (waiting for a command) → `joining` → (`downloading` → `starting`, with `host`) → `checking` (server) → `approve` (`code` = quick-connect code the
  app approves with `/api/auth/pairing/lookup` then `approve`) → `done`.
- `wifi` (joined network), `code` and `error` are left out when empty. `nets`: strongest first, as many as fit.
- `pct`: with `downloading`. `url` and `setup`, with `approve` after `host`: where the phone reaches the box's server, on
  the box's network, and the code its first account asks for. The app creates that account, then approves `code` there.
  No `setup`: the server has accounts, the app signs in.
- `error`, always with `ready`: `wrong_password`, `network_not_found`, `no_address`, `join_failed`, `server_unreachable`,
  `code_expired` (also: request denied), `no_space`, `download_failed`, `start_failed`, `version` (unknown command version).

A retry is a new `setup`. After `server_unreachable` or `code_expired` it needs no `wifi`.

## Security

- **LE Secure Connections with passkey entry**, the system's own pairing. The box is `DisplayOnly`: the TV shows 6 digits,
  typed in the phone's pairing dialog (the app has no code page). Both characteristics require that authenticated link, so
  a neighbour cannot read or write them; a "Just Works" pairing is refused. No cryptography of ours.
- **Not covered, accepted for a setup with one code**: an impostor box. A fake peripheral in range during the setup, and
  picked by the user, could skip pairing: apps cannot ask the OS how a link was secured. It would get the Wi-Fi password
  and the approval of a sign-in. Closing this takes a secret carried outside Bluetooth, such as a QR code on the TV.
- At most 5 pairing codes per session, then new phones are refused (`Pairable` off) and a bonded one carries on.
- The service is on air only while the box is not set up, or opened from its settings. It stops 30 s after `done`, or
  15 minutes after it started or after the last attempt ended, never while a phone is connected or an attempt runs. The
  adapter's `Pairable` is put back as found.
- `setup` is only read over the authenticated link, like `code`. Without the TV nobody creates the first account.
- The server and the tokens are stored together, on approval. Dropping `Setup` cancels the running attempt: a Wi-Fi join
  already started finishes, a server started for it and without an account is turned off, nothing else changes.
- The Wi-Fi password lives in the command only; NetworkManager alone keeps it. Never logged.
- **What stays**: a bond named after the box in the phone's Bluetooth settings, so reopening the setup asks no code. A
  box whose storage was wiped has forgotten it: the user must remove it on the phone before pairing again. A factory
  reset removes the box's own bonds with `fliks_system::bluetooth::Bluetooth::forget`, device by device.

## Timeouts and drops

The Pi 4 and 5 have one radio chip for Wi-Fi and Bluetooth, and the link may drop while Wi-Fi joins. The box carries on by
itself; the app reconnects for 60 s before saying the box is out of reach. Box: pairing code 30 s (the Bluetooth
stack's limit), join 60 s, quick-connect code 10 minutes (server's), start of the box's own server 20 minutes, "phone lost" on TV after 15 s without a read. App:
60 s for the first read (the user types the code), 10 s after.

## What the TV gets

`Status`: `step` (`Waiting`, `PairingCode(code, until)`, `Connected`, `Joining`, `Checking`, `Approval`, `Done`,
`Stopped`; `Done` wins over a pairing code), `progress` (Wi-Fi, server, account: waiting, running, done or failed with its reason), `name`,
`chosen` (name and language as last sent: apply at `Done`), `ethernet`, `wifi`, `error` (`TooManyCodes` while the box stays
on air), and `remote_allowed()`.
