//! What the box is made of, as its "About" page says it.

use std::fs;
use std::path::Path;

fn read(path: &str) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let text = text.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    (!text.is_empty()).then(|| text.to_string())
}

/// The board, or the make and model of a PC.
pub fn model() -> Option<String> {
    let pc = |file| read(&format!("/sys/class/dmi/id/{file}")).filter(|name| named(name));
    read("/sys/firmware/devicetree/base/model").or_else(|| made(pc("sys_vendor"), pc("product_name")?))
}

/// Makers of PC boards leave these where the name goes.
fn named(name: &str) -> bool {
    let name = name.to_lowercase();
    !["o.e.m", "default string", "system product name", "system manufacturer", "not applicable"].iter().any(|empty| name.contains(empty))
}

fn made(vendor: Option<String>, product: String) -> Option<String> {
    Some(match vendor {
        Some(vendor) if !product.starts_with(&vendor) => format!("{vendor} {product}"),
        _ => product,
    })
}

/// Its name and how many cores it has.
pub fn processor() -> Option<String> {
    let chip = fs::read_to_string("/sys/firmware/devicetree/base/compatible").unwrap_or_default();
    processor_of(&fs::read_to_string("/proc/cpuinfo").ok()?, &chip)
}

/// ARM gives no name there: the last word of the device tree is the chip.
fn processor_of(cpuinfo: &str, compatible: &str) -> Option<String> {
    let values = |key| cpuinfo.lines().filter_map(move |l| l.split_once(':').filter(|(k, _)| k.trim() == key).map(|(_, v)| v.trim()));
    let chip = || compatible.trim_end_matches('\0').rsplit(['\0', ',']).next().map(str::to_uppercase);
    let name = values("model name").next().map(short).or_else(chip).filter(|name| !name.is_empty())?;
    Some(format!("{name} × {}", values("processor").count().max(1)))
}

/// "Intel(R) Core(TM) i5-8250U CPU @ 1.60GHz" as "Intel Core i5-8250U".
fn short(name: &str) -> String {
    let name = name.split(" @ ").next().unwrap_or_default().replace("(R)", "").replace("(TM)", "");
    name.split_whitespace().filter(|word| *word != "CPU").collect::<Vec<_>>().join(" ")
}

/// In gigabytes, as sold: the kernel keeps a part of it for itself.
pub fn memory() -> Option<u64> {
    memory_of(&fs::read_to_string("/proc/meminfo").ok()?)
}

fn memory_of(meminfo: &str) -> Option<u64> {
    let kilobytes: u64 = meminfo.lines().find_map(|l| l.strip_prefix("MemTotal:"))?.split_whitespace().next()?.parse().ok()?;
    Some(kilobytes.div_ceil(1 << 20))
}

#[cfg(not(target_os = "linux"))]
pub fn storage() -> Option<(u64, u64)> {
    None
}

/// What is free and the whole, in gigabytes, where the box keeps its data.
#[cfg(target_os = "linux")]
pub fn storage() -> Option<(u64, u64)> {
    let data = Path::new("/data");
    let disk = rustix::fs::statvfs(if data.exists() { data } else { Path::new("/") }).ok()?;
    let gigabytes = |blocks: u64| blocks.saturating_mul(disk.f_frsize) / 1_000_000_000;
    Some((gigabytes(disk.f_bavail), gigabytes(disk.f_blocks)))
}

pub fn kernel() -> Option<String> {
    read("/proc/sys/kernel/osrelease")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_processor_is_named_on_a_pc_and_on_a_board() {
        let pc = "processor\t: 0\nmodel name\t: Intel(R) Core(TM) i5-8250U CPU @ 1.60GHz\nprocessor\t: 1\nmodel name\t: Intel(R) Core(TM) i5-8250U CPU @ 1.60GHz\n";
        assert_eq!(processor_of(pc, "").as_deref(), Some("Intel Core i5-8250U × 2"));
        let board = "processor\t: 0\nBogoMIPS\t: 108.00\n\nprocessor\t: 1\n\nModel\t\t: Raspberry Pi 4 Model B Rev 1.4\n";
        assert_eq!(processor_of(board, "raspberrypi,4-model-b\0brcm,bcm2711\0").as_deref(), Some("BCM2711 × 2"));
        assert_eq!(processor_of(board, ""), None);
    }

    #[test]
    fn memory_is_told_as_sold() {
        assert_eq!(memory_of("MemTotal:        3884344 kB\nMemFree: 1 kB\n"), Some(4));
        assert_eq!(memory_of("MemFree: 1 kB\n"), None);
    }

    #[test]
    fn a_pc_without_a_name_has_none() {
        assert!(!named("To Be Filled By O.E.M.") && !named("System Product Name") && named("NUC11ATKC4"));
        assert_eq!(made(Some("Intel".into()), "NUC11".into()).as_deref(), Some("Intel NUC11"));
        assert_eq!(made(Some("HP".into()), "HP EliteDesk".into()).as_deref(), Some("HP EliteDesk"));
    }
}
