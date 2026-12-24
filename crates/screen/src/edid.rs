//! What the screen's own description (EDID) says it takes of HDR.

/// The HDR signals the screen takes, in BT.2020.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Hdr {
    pub pq: bool,
    pub hlg: bool,
}

/// Reads the CTA-861 extensions: the HDR static metadata and the colorimetry data blocks.
pub(crate) fn hdr(edid: &[u8]) -> Hdr {
    let (mut eotf, mut colorimetry) = (0u8, 0u8);
    for block in edid.as_chunks::<128>().0.iter().skip(1).filter(|b| b[0] == 0x02) {
        // Data blocks end where the timings begin.
        let end = usize::from(block[2]).min(127);
        let mut at = 4;
        while at < end {
            let (tag, len) = (block[at] >> 5, usize::from(block[at] & 0x1f));
            let Some(data) = block.get(at + 1..at + 1 + len) else { break };
            match (tag, data) {
                (7, [0x06, value, ..]) => eotf |= value,
                (7, [0x05, value, ..]) => colorimetry |= value,
                _ => {}
            }
            at += 1 + len;
        }
    }
    // Bit 7: BT.2020 RGB, what we send.
    if colorimetry & 0x80 == 0 {
        return Hdr::default();
    }
    Hdr { pq: eotf & 0x04 != 0, hlg: eotf & 0x08 != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_screens_say_what_they_take() {
        let tv = include_bytes!("../testdata/hisense-55u8k.edid");
        assert_eq!(hdr(tv), Hdr { pq: true, hlg: true });
        // An HDR block that only lists SDR.
        assert_eq!(hdr(include_bytes!("../testdata/vizio-d40fj09.edid")), Hdr::default());
        // A monitor with no extension.
        assert_eq!(hdr(include_bytes!("../testdata/dell-2408wfp-dp.edid")), Hdr::default());
        assert_eq!(hdr(&tv[..200]), Hdr::default());
        assert_eq!(hdr(&[]), Hdr::default());
    }
}
