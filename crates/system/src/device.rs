//! What the image says of the machine it runs on.

const FILE: &str = "/etc/fliks-device";
/// The board's own number: a network address can be drawn at random, and its port has another name on each board.
const SERIAL: &str = "/sys/firmware/devicetree/base/serial-number";

/// The product's name, such as "Fliks Box". `None` anywhere but on a device: there, nothing may touch the radios.
pub fn product() -> Option<String> {
    name(&std::fs::read_to_string(FILE).ok()?)
}

/// The product's name and the end of the board's number, to tell two boxes apart before they are named.
pub fn default_name() -> Option<String> {
    Some(suffixed(&product()?, &std::fs::read_to_string(SERIAL).unwrap_or_default()))
}

/// The board's model, such as "rpi".
pub fn model() -> Option<String> {
    let file = std::fs::read_to_string(FILE).ok()?;
    file.lines().find_map(|l| l.strip_prefix("model=")).map(|m| m.trim().to_string())
}

fn suffixed(product: &str, serial: &str) -> String {
    let hex: String = serial.chars().filter(char::is_ascii_hexdigit).collect::<String>().to_uppercase();
    match hex.len().checked_sub(4) {
        Some(at) => format!("{product} {}", &hex[at..]),
        None => product.into(),
    }
}

fn name(file: &str) -> Option<String> {
    let name = file.lines().find_map(|l| l.strip_prefix("name="))?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_boxes_do_not_share_a_name() {
        assert_eq!(suffixed("Fliks Box", "100000000d93abcd\0"), "Fliks Box ABCD");
        assert_eq!(suffixed("Fliks Box", ""), "Fliks Box");
    }

    #[test]
    fn only_a_named_device_counts() {
        assert_eq!(name("model=pi4\nname=Fliks Box\n").as_deref(), Some("Fliks Box"));
        assert_eq!(name("model=pi4\n"), None);
        assert_eq!(name("name=\n"), None);
    }
}
