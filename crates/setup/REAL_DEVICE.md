# To try on the Pi with a real phone

Nothing here has run on a radio. In this order, stopping at the first failure.

1. Build on the Pi: `cargo run -p fliks-setup --example phone_setup` (user in the `bluetooth` group). `btmgmt info` shows
   `secure-conn` and `le`; `bluetoothctl --version` is 5.66 or later.
2. The example prints the box name. A generic BLE scanner sees it with the service UUID.
3. **Unpaired access is refused**: from the scanner, without pairing, read the state and write `{"v":1,"id":1,"cmd":"scan"}`.
   Both must fail with an authentication error. If either works, stop: the flags are not enforced.
4. **Android**: in the app, Settings → Add a Fliks device. Note the permissions asked. The pairing dialog asks the 6 digits the
   example prints (not a "Pair?" button). "Set up" stays off until the check number is typed. `btmon` on the Pi: passkey entry, LE Secure
   Connections.
5. **iOS**: the same. Does the first read succeed by itself after the code, or does the app need "Retry"?
6. Type a wrong code, then cancel the dialog: the app says pairing failed, "Retry" asks again, the example returns to
   waiting. A sixth code is not shown, and a phone already bonded still connects.
7. Wi-Fi: wrong password, then the right one, watching whether the BLE link survives the join, on 2.4 GHz then 5 GHz.
8. The whole path to "done" on a server reached by a local address, then by a public one, then one the Pi cannot reach.
9. Ethernet plugged: no Wi-Fi step.
10. Walk out of range during the form and during the join; kill the app during the join and reopen it: it resumes.
11. Leave the code to expire (10 min); tap "Set up" again.
12. Run the setup a second time with the same phone (no code asked, the check number still typed). Then wipe the Pi's
    `/var/lib/bluetooth` and retry: the app must end on the "forget the box" message, and work once forgotten.
13. Android 11 or older, if one is at hand: the location permission and location switched off.
14. With a Bluetooth remote connected during the whole setup: it keeps working, and pairing another remote afterwards too.
15. **Two phones at once**: both on the setup. The second one's code stays on screen while the first reads on. Send
    from one, then the other: the box follows the last, the first one stops sending and asks before signing in.
16. **Setup reopened on a signed-in box**, with another server: before approval the box still works on the old one; after
    "done" on the new one. Cancel (remote path) during the Wi-Fi join: server and session are untouched.
