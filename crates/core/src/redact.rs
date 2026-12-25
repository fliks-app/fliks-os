//! Takes addresses, network names and title names out of log lines before they leave the box.

use std::net::{Ipv4Addr, Ipv6Addr};

const GONE: &str = "…";
/// Folders whose file and folder names are the viewer's.
const THEIRS: [&str; 6] = ["/data/disks/", "/data/shares/", "/media/", "/mnt/", "media-usb-", "media-net-"];
const MEDIA: [&str; 30] = [
    "mkv", "mp4", "m4v", "avi", "mov", "ts", "m2ts", "mts", "webm", "vob", "wmv", "mpg", "mpeg", "flv", "ogm", "divx", "3gp", "iso", "srt",
    "ass", "sup", "vtt", "mp3", "flac", "m4a", "ogg", "opus", "aac", "wav", "m3u8",
];
const LOCAL: [&str; 4] = [".local", ".lan", ".home", ".box"];

/// `names`: the networks, machines, disks and devices the box knows, taken out wherever they appear.
pub fn line(line: &str, names: &[String]) -> String {
    // What the box's server and its database write may name any title: only who spoke stays.
    let speaker = line.split_whitespace().nth(4).unwrap_or_default();
    if ["server[", "db["].iter().any(|s| speaker.starts_with(s)) {
        return format!("{}{GONE}", &line[..message(line)]);
    }
    // Before the names: one called "media" must not hide the folder that marks what follows as the viewer's.
    let mut line = files(&secrets(&quoted(line)));
    // Each part of a folder's path is a name; the longest goes first, so that none leaves a piece behind.
    let mut names: Vec<&str> = names.iter().flat_map(|n| n.split('/').chain([n.as_str()])).filter(|n| n.chars().count() >= 3).collect();
    names.sort_by_key(|n| std::cmp::Reverse(n.len()));
    for name in names {
        line = without(&line, name);
    }
    addresses(&hosts(&line))
}

/// The kernel and programs write a name in their own case.
fn without(line: &str, name: &str) -> String {
    // Lowered byte for byte: the places found in it are those of the line.
    let (lower, name) = (line.to_ascii_lowercase(), name.to_ascii_lowercase());
    let (mut out, mut from) = (String::new(), 0);
    for (at, found) in lower.match_indices(&name) {
        // The box's own units keep their name: "fliks-data.service".
        if lower[..at].ends_with("fliks-") {
            continue;
        }
        out.push_str(&line[from..at]);
        out.push_str(GONE);
        from = at + found.len();
    }
    out + &line[from..]
}

/// Tokens and session ids, and the machine of a Windows path as the kernel writes it.
fn secrets(line: &str) -> String {
    let mut line = line.to_string();
    for (mark, ends) in [("token=", "& \"'"), ("sid=", "& \"'"), ("\\\\", "\\ ")] {
        let mut from = 0;
        while let Some(at) = line[from..].find(mark).map(|at| from + at + mark.len()) {
            let end = line[at..].find(|c| ends.contains(c)).map_or(line.len(), |i| at + i);
            line.replace_range(at..end, GONE);
            from = at + GONE.len();
        }
    }
    line
}

/// What stands between quotes; an apostrophe inside a word opens and closes nothing.
fn quoted(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let word = |i: usize| chars.get(i).is_some_and(|c| c.is_alphanumeric());
    let (mut out, mut i) = (String::new(), 0);
    while let Some(&c) = chars.get(i) {
        out.push(c);
        let close = match c {
            '"' => '"',
            '\'' if i == 0 || !word(i - 1) => '\'',
            '«' => '»',
            '“' => '”',
            '‘' => '’',
            _ => {
                i += 1;
                continue;
            }
        };
        let end = (i + 1..chars.len()).find(|&j| chars[j] == close && (close != '\'' || !word(j + 1)));
        out.push_str(GONE);
        // Never closed: the rest may all be the name.
        let Some(end) = end else { break };
        out.push(close);
        i = end + 1;
    }
    out
}

/// Where the message starts, after what the journal puts ahead of it.
fn message(line: &str) -> usize {
    line.find(": ").map_or(0, |i| i + 2)
}

/// A file name may hold spaces: everything from where it starts goes.
fn files(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    // A folder of the box, not a part of a longer path as in a web route.
    let root = |f: &&str| lower.match_indices(*f).map(|(i, _)| i).find(|&i| !lower[..i].ends_with(|c: char| c.is_alphanumeric()));
    if let Some(at) = THEIRS.iter().filter_map(root).min() {
        return format!("{}{GONE}", &line[..at]);
    }
    let media = |ext: &&str| {
        let dotted = format!(".{ext}");
        lower.match_indices(&dotted).any(|(i, _)| !lower[i + dotted.len()..].starts_with(|c: char| c.is_alphanumeric()))
    };
    if !MEDIA.iter().any(media) {
        return line.into();
    }
    let start = message(line);
    let at = line[start..].find('/').map_or(start, |i| start + i);
    format!("{}{GONE}", &line[..at])
}

/// Web addresses, mail addresses and names of the home network.
fn hosts(line: &str) -> String {
    fn word(w: &str) -> &str {
        let bare = w.trim_end_matches(|c: char| !c.is_alphanumeric()).to_ascii_lowercase();
        let host = bare.split([':', '/']).next().unwrap_or_default();
        if w.contains("://") || w.contains('@') && w.contains('.') || LOCAL.iter().any(|l| host.ends_with(l)) { GONE } else { w }
    }
    line.split(' ').map(word).collect::<Vec<_>>().join(" ")
}

fn mac(run: &str) -> bool {
    let parts: Vec<&str> = run.split([':', '-', '_']).collect();
    parts.len() >= 6 && parts[parts.len() - 6..].iter().all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn address(run: &str) -> bool {
    let run = run.trim_matches(['.', '-', '_']).trim_end_matches(':');
    let v4 = |s: &str| s.parse::<Ipv4Addr>().is_ok();
    // A port or a label may be stuck to it with a colon.
    mac(run) || run.split(['-', '_', ':']).any(v4) || (run.bytes().any(|b| b.is_ascii_hexdigit()) && run.parse::<Ipv6Addr>().is_ok())
}

/// IPv4, IPv6 and hardware addresses, wherever they are written.
fn addresses(line: &str) -> String {
    let part = |c: char| c.is_ascii_hexdigit() || matches!(c, '.' | ':' | '-' | '_');
    let (mut out, mut run) = (String::new(), String::new());
    for c in line.chars().map(Some).chain([None]) {
        match c {
            Some(c) if part(c) => run.push(c),
            _ => {
                // The colon of a label stays, before or after it.
                let end = if run.ends_with("::") { run.len() } else { run.trim_end_matches([':', '.']).len() };
                let start = usize::from(run.starts_with(':') && !run.starts_with("::")).min(end);
                let body = &run[start..end];
                out.push_str(&run[..start]);
                out.push_str(if address(body) { GONE } else { body });
                out.push_str(&run[end..]);
                run.clear();
                out.extend(c);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_network_names_and_titles_leave_no_trace() {
        let names = ["Maison", "Maison Martin", "Films Nas", "Paul/Films", "volume1/media/data", "tv"].map(String::from);
        let cases = [
            (
                "Dec 25 10:00:01 fliks-box NetworkManager[412]: <info> (wlan0): Activation: starting connection 'Chez Zoé' (1a2b)",
                "Dec 25 10:00:01 fliks-box NetworkManager[412]: <info> (wlan0): Activation: starting connection '…' (1a2b)",
            ),
            (
                "wpa_supplicant[500]: wlan0: Trying to associate with SSID 'Le Wifi d'à côté'",
                "wpa_supplicant[500]: wlan0: Trying to associate with SSID '…'",
            ),
            ("wpa_supplicant[500]: wlan0: Associated with a4:5e:60:c1:02:9f", "wpa_supplicant[500]: wlan0: Associated with …"),
            ("dhcp4 (end0): address=192.168.1.42, gateway 192.168.1.1:53.", "dhcp4 (end0): address=…, gateway …."),
            ("ipv6: fe80::1ff:fe23:4567%end0 and 2001:db8::7/64", "ipv6: …%end0 and …/64"),
            ("bluetoothd: /org/bluez/hci0/dev_C4_19_D1_0A_11_22/fd0", "bluetoothd: /org/bluez/hci0/dev…/fd0"),
            ("fliks-app[77]: ffmpeg: /data/disks/Vacances/Le Voyage de Zélie.mkv: Invalid data", "fliks-app[77]: ffmpeg: …"),
            ("fliks-app[77]: cannot open Les Oubliés du Nord.mp4: gone", "fliks-app[77]: …"),
            ("GET http://nas.local:4848/api/media/12?t=abc failed", "GET … failed"),
            ("mount of nas-de-paul.local: refused for paul@example.org", "mount of … refused for …"),
            ("Dec 25 10:00:00 fliks-box server[88]: no match for Dune Part Two", "Dec 25 10:00:00 fliks-box server[88]: …"),
            ("lost the network Maison Martin again", "lost the network … again"),
            (
                "kernel: CIFS: VFS: \\\\NAS-de-Paul has not responded in 180 seconds. Reconnecting...",
                "kernel: CIFS: VFS: \\\\… has not responded in 180 seconds. Reconnecting...",
            ),
            ("systemd: media-usb-Vacances\\x2d1A.mount: Deactivated", "systemd: …"),
            ("peer address:192.168.1.42 port:53", "peer address:… port:53"),
            ("GET /api/stream/12/master.m3u8?token=eyJh.b&sid=ab12 401", "GET …"),
            ("retry with token=eyJhbGci and sid=9f3c", "retry with token=… and sid=…"),
            ("fliks-app[77]: cannot open Zélie.webm: gone", "fliks-app[77]: …"),
            ("lost FILMS NAS", "lost …"),
            ("fliks-app[77]: cannot open /media/usb/Vacances/Zelie et moi/bonus", "fliks-app[77]: cannot open …"),
            ("fliks-app[77]: cannot open /data/disks/Vacances/Zelie et moi/bonus", "fliks-app[77]: cannot open …"),
            ("systemd: Started fliks-data.service", "systemd: Started fliks-data.service"),
            ("kernel: CIFS: VFS: \\\\NAS\\Paul gone", "kernel: CIFS: VFS: \\\\…\\… gone"),
            (
                "the TV can't start: 10:00:00 is not an address, nor is kernel 6.12.25",
                "the TV can't start: 10:00:00 is not an address, nor is kernel 6.12.25",
            ),
        ];
        for (before, after) in cases {
            assert_eq!(line(before, &names), after);
        }
    }
}
