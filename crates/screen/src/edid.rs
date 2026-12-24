//! What the screen's own description (EDID) says it takes of HDR.

/// Whether the screen takes HDR10 and HLG in BT.2020, from the CTA-861 static metadata and colorimetry blocks.
///
/// Both or neither: the server has one answer for "HDR", and then sends either kind untouched.
pub(crate) fn hdr(edid: &[u8]) -> bool {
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
    // Colorimetry bit 7 is BT.2020 RGB, what we send; EOTF bits 2 and 3 are PQ and HLG.
    colorimetry & 0x80 != 0 && eotf & 0x0c == 0x0c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_screens_say_what_they_take() {
        let tv = include_bytes!("../testdata/hisense-55u8k.edid");
        assert!(hdr(tv));
        // An HDR block that only lists SDR.
        assert!(!hdr(include_bytes!("../testdata/vizio-d40fj09.edid")));
        // A monitor with no extension.
        assert!(!hdr(include_bytes!("../testdata/dell-2408wfp-dp.edid")));
        assert!(!hdr(&tv[..200]));
        assert!(!hdr(&[]));
        // HDR10 without HLG.
        let mut pq_only = tv.to_vec();
        let at = pq_only.windows(2).position(|w| w == [0x06, 0x0d]).expect("the HDR block");
        pq_only[at + 1] = 0x05;
        assert!(!hdr(&pq_only));
    }
}
