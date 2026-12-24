//! "What did they say?": how long the subtitles shown for a jump back stay.

/// Three presses of the remote, and what played while the cursor came to rest.
const SHORT: f64 = 35.0;

/// The place they go off after a jump from `from` to `to`; `None` when there is no replay.
pub fn replay_after(until: Option<f64>, from: f64, to: f64, may_show: bool) -> Option<f64> {
    if !(0.0..=SHORT).contains(&(from - to)) {
        return None;
    }
    match until {
        Some(end) => Some(end.max(from)),
        None => (may_show && to < from).then_some(from),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_jump_back_lasts_until_the_place_left() {
        assert_eq!(replay_after(None, 100.0, 90.0, true), Some(100.0));
        assert_eq!(replay_after(None, 101.0, 70.0, true), Some(101.0), "three presses");
        assert_eq!(replay_after(None, 100.0, 90.0, false), None, "subtitles on, or the switch off");
        assert_eq!(replay_after(None, 100.0, 60.0, true), None, "browsing");
        assert_eq!(replay_after(None, 0.0, 0.0, true), None);
        assert_eq!(replay_after(Some(100.0), 92.0, 82.0, false), Some(100.0), "the farthest is kept");
        assert_eq!(replay_after(Some(100.0), 99.0, 109.0, false), None, "forward");
        assert_eq!(replay_after(Some(100.0), 99.0, 0.0, false), None);
    }
}
