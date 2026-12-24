//! An exact jump is looked at from its keyframe first: the decoder may need too long from there.

use std::time::Instant;

/// The longest a jump may keep the picture still, in seconds.
const BUDGET: f64 = 1.5;
/// Below this, decoding says nothing about the decoder's speed.
const TELLING: f64 = 0.3;
/// Film read past the place landed on: the decoder was not waiting for the network.
const AHEAD: f64 = 5.0;

struct Pending {
    from: f64,
    to: f64,
    /// Pixels in a second of this film.
    load: f64,
    sent: Instant,
    /// The exact seek runs: what the keyframe took, and the pixels it has to decode.
    exact: Option<(f64, f64)>,
}

#[derive(Default)]
pub struct Jumps {
    pending: Option<Pending>,
    /// Pixels a second of this film, the best seen: too high only keeps a jump exact.
    pace: Option<f64>,
}

impl Jumps {
    /// A seek to the keyframe before `to` has been sent.
    pub fn begin(&mut self, from: f64, to: f64, load: f64, now: Instant) {
        self.pending = Some(Pending { from, to, load, sent: now, exact: None });
    }

    pub fn cancel(&mut self) {
        self.pending = None;
    }

    /// Where the jump goes, until it is there.
    pub fn target(&self) -> Option<f64> {
        self.pending.as_ref().map(|p| p.to)
    }

    /// A picture shows at `at`: the position to ask exactly for, `None` once the jump is over.
    pub fn shown(&mut self, at: f64, data_to: Option<f64>, now: Instant) -> Option<f64> {
        let mut jump = self.pending.take()?;
        let took = now.duration_since(jump.sent).as_secs_f64();
        if let Some((keyframe, pixels)) = jump.exact {
            let decoding = took - keyframe;
            if decoding >= TELLING && data_to.is_some_and(|end| end - jump.to >= AHEAD) {
                self.pace = Some(self.pace.unwrap_or(0.0).max(pixels / decoding));
            }
            return None;
        }
        let off = (jump.to - at).abs();
        if off <= 0.1 {
            return None;
        }
        let pixels = (jump.to - at) * jump.load;
        // Never further from the place asked than the jump is long; forward, at least half way.
        let length = (jump.to - jump.from).abs();
        let far = off > if jump.to > jump.from { length / 2.0 } else { length };
        // The keyframe's time is spent, and the exact seek starts with as much again.
        let quick = self.pace.is_none_or(|pace| 2.0 * took + pixels / pace <= BUDGET);
        if !far && !quick {
            return None;
        }
        let to = jump.to;
        (jump.exact, jump.sent) = (Some((took, pixels)), now);
        self.pending = Some(jump);
        Some(to)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// 1080p24.
    const LOAD: f64 = 1920.0 * 1080.0 * 24.0;

    /// Jumps from `from` to `to`, the keyframe at `at`; an exact seek then takes `exact` seconds.
    fn jump(jumps: &mut Jumps, (from, to): (f64, f64), at: f64, exact: f64) -> bool {
        jump_reading(jumps, (from, to), at, exact, 60.0)
    }

    /// The same, with `ahead` seconds of film read past the target when it shows.
    fn jump_reading(jumps: &mut Jumps, (from, to): (f64, f64), at: f64, exact: f64, ahead: f64) -> bool {
        let start = Instant::now();
        let keyframe = start + Duration::from_millis(100);
        jumps.begin(from, to, LOAD, start);
        let data = Some(to + ahead);
        let goes_on = jumps.shown(at, data, keyframe) == Some(to);
        if goes_on {
            assert_eq!(jumps.target(), Some(to));
            assert_eq!(jumps.shown(to, data, keyframe + Duration::from_secs_f64(exact)), None);
        }
        assert_eq!(jumps.target(), None);
        goes_on
    }

    #[test]
    fn the_first_jump_is_exact_and_tells_the_decoder_s_pace() {
        let mut jumps = Jumps::default();
        // 9 s of film decoded in 3 s: 3 s of film a second.
        assert!(jump(&mut jumps, (0.0, 100.0), 91.0, 3.1));
        assert!(!jump(&mut jumps, (0.0, 100.0), 91.0, 0.0), "3.2 s: stays on the keyframe");
        assert!(jump(&mut jumps, (0.0, 100.0), 97.0, 1.0), "1.2 s: goes on");
    }

    #[test]
    fn a_faster_film_raises_the_pace_and_a_tiny_jump_says_nothing() {
        let mut jumps = Jumps::default();
        assert!(jump(&mut jumps, (0.0, 100.0), 91.0, 3.1));
        assert!(jump(&mut jumps, (0.0, 100.0), 99.0, 0.2), "too quick to tell");
        assert!(!jump(&mut jumps, (0.0, 100.0), 91.0, 0.0));
        assert!(jump(&mut jumps, (0.0, 100.0), 97.0, 0.5), "10 s of film a second");
        assert!(jump(&mut jumps, (0.0, 100.0), 91.0, 1.0), "quick enough now");
    }

    #[test]
    fn a_jump_that_waited_for_the_network_teaches_nothing() {
        let mut jumps = Jumps::default();
        // The data arrived as it was decoded: 10 s say nothing of the decoder.
        assert!(jump_reading(&mut jumps, (0.0, 100.0), 91.0, 10.0, 0.7));
        assert!(jump(&mut jumps, (0.0, 100.0), 91.0, 1.0), "still exact");
    }

    #[test]
    fn a_short_jump_back_never_lands_further_than_it_is_long() {
        let mut jumps = Jumps::default();
        assert!(jump(&mut jumps, (0.0, 100.0), 91.0, 3.1));
        assert!(jump(&mut jumps, (206.0, 199.0), 190.0, 3.0), "9 s from a place 7 s back");
        assert!(!jump(&mut jumps, (206.0, 190.0), 181.0, 0.0), "9 s for a jump of 16");
    }

    #[test]
    fn a_jump_forward_never_lands_behind() {
        let mut jumps = Jumps::default();
        assert!(jump(&mut jumps, (0.0, 100.0), 91.0, 3.1));
        assert!(jump(&mut jumps, (95.0, 105.0), 91.0, 3.0), "the keyframe is behind the start");
        assert!(jump(&mut jumps, (90.0, 100.0), 91.0, 3.0), "one second of ten is no jump");
        assert!(!jump(&mut jumps, (80.0, 100.0), 91.0, 0.0), "more than half way");
        assert!(!jump(&mut jumps, (200.0, 100.0), 91.0, 0.0), "a long way back");
    }

    #[test]
    fn a_keyframe_on_the_spot_is_the_jump() {
        assert!(!jump(&mut Jumps::default(), (0.0, 100.0), 100.0, 0.0));
    }
}
