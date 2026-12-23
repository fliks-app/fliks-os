//! What the image says of the machine it runs on.

const FILE: &str = "/etc/fliks-device";

/// The product's name, such as "Fliks Box". `None` anywhere but on a device: there, nothing may touch the radios.
pub fn product() -> Option<String> {
    name(&std::fs::read_to_string(FILE).ok()?)
}

fn name(file: &str) -> Option<String> {
    let name = file.lines().find_map(|l| l.strip_prefix("name="))?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_named_device_counts() {
        assert_eq!(name("model=pi4\nname=Fliks Box\n").as_deref(), Some("Fliks Box"));
        assert_eq!(name("model=pi4\n"), None);
        assert_eq!(name("name=\n"), None);
    }
}
