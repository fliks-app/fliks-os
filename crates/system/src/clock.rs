//! The box's time zone: `/etc/localtime` of the image points at a link the app keeps in `/run/fliks`.

use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::Path;

const ZONES: &str = "/usr/share/zoneinfo";

/// Names such as `Europe/Paris`, sorted.
pub fn zones() -> Vec<String> {
    names(&fs::read_to_string(Path::new(ZONES).join("zone.tab")).unwrap_or_default())
}

fn names(tab: &str) -> Vec<String> {
    let mut all: Vec<String> =
        tab.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split('\t').nth(2)).map(str::to_string).collect();
    all.sort();
    all
}

/// Set from the network since the box started: until then it is the last one kept on the card.
pub fn synced() -> bool {
    std::path::Path::new("/run/systemd/timesync/synchronized").exists()
}

/// Before anyone chose.
// ponytail: from the language alone; ask the server or the phone once one of them says.
pub fn guess(french: bool) -> &'static str {
    if french { "Europe/Paris" } else { "Europe/London" }
}

pub fn set(run: &Path, zone: &str) -> io::Result<()> {
    let next = run.join("localtime.new");
    let _ = fs::remove_file(&next);
    symlink(Path::new(ZONES).join(zone), &next)?;
    fs::rename(next, run.join("localtime"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn zones_come_from_the_table() {
        let tab = "#codes\tcoordinates\tTZ\nFR,MC\t+4852+00220\tEurope/Paris\nCI\t+0519-00402\tAfrica/Abidjan\tnote\n";
        assert_eq!(super::names(tab), ["Africa/Abidjan", "Europe/Paris"]);
    }
}
