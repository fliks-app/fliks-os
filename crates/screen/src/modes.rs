//! Which of the screen's modes to drive it with.

/// A picture the screen takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    /// Images per second.
    pub refresh: f64,
}

impl Mode {
    /// What the UI is laid out for while no screen ever said its own.
    pub(crate) const NONE: Mode = Mode { width: 1920, height: 1080, refresh: 60.0 };

    /// The same picture, the rate to the hundredth: what a stored choice keeps.
    pub fn is(&self, (width, height, rate): (u32, u32, u32)) -> bool {
        (self.width, self.height) == (width, height) && (self.refresh * 100.0 - f64::from(rate)).abs() < 1.0
    }

    pub fn key(&self) -> (u32, u32, u32) {
        (self.width, self.height, (self.refresh * 100.0).round() as u32)
    }

    fn area(&self) -> u32 {
        self.width * self.height
    }
}

/// A mode of the screen's list.
#[derive(Clone, Copy)]
pub(crate) struct Offered {
    pub mode: Mode,
    pub preferred: bool,
}

/// What the user and the film ask of the screen.
#[derive(Clone, Copy, Default)]
pub(crate) struct Wanted {
    /// The user's own choice, as [`Mode::key`]; automatic when absent or not on this screen.
    pub chosen: Option<(u32, u32, u32)>,
    /// Images per second of the film on screen, when its rate is to be followed.
    pub film: Option<f64>,
}

/// The mode to set, as its place in `offered`.
pub(crate) fn choose(offered: &[Offered], wanted: Wanted) -> Option<usize> {
    let chosen = wanted.chosen.and_then(|key| offered.iter().position(|o| o.mode.is(key)));
    let base = chosen.or_else(|| automatic(offered))?;
    Some(wanted.film.and_then(|film| for_film(offered, offered[base].mode, film)).unwrap_or(base))
}

/// Whether asking `wanted` moves the screen away from `current`.
pub(crate) fn would_change(modes: &[Mode], current: Mode, wanted: Wanted) -> bool {
    let offered: Vec<_> = modes.iter().map(|&mode| Offered { mode, preferred: false }).collect();
    wanted.film.and_then(|film| for_film(&offered, current, film)).is_some_and(|i| offered[i].mode != current)
}

/// 4K when the screen takes it smoothly, else what it prefers; 60 Hz, else 50.
fn automatic(offered: &[Offered]) -> Option<usize> {
    let smooth = |m: &Mode| m.refresh > 49.0;
    let uhd = offered.iter().any(|o| (o.mode.width, o.mode.height) == (3840, 2160) && smooth(&o.mode));
    let best = offered.iter().find(|o| o.preferred).or_else(|| offered.iter().max_by_key(|o| o.mode.area()))?;
    let size = if uhd { (3840, 2160) } else { (best.mode.width, best.mode.height) };
    // Lower is better: how far from 60, then from 50; a monitor's 120 Hz only doubles the work.
    let rank = |m: &Mode| match m.refresh {
        r if (r - 60.0).abs() < 0.01 => 0,
        r if (r - 60.0).abs() < 0.1 => 1,
        r if (r - 50.0).abs() < 0.1 => 2,
        _ => 3,
    };
    (0..offered.len())
        .filter(|&i| (offered[i].mode.width, offered[i].mode.height) == size)
        .min_by_key(|&i| (rank(&offered[i].mode), !offered[i].preferred))
}

/// The mode of the same size that shows every image of the film as long as the others.
fn for_film(offered: &[Offered], base: Mode, film: f64) -> Option<usize> {
    // How far the refresh is from a whole number of the film's images, in parts.
    let off = |refresh: f64| {
        let times = (refresh / film).round().max(1.0);
        (refresh / (times * film) - 1.0).abs()
    };
    // Exact first; 24 Hz for 23.976 next, which repeats an image every 40 seconds.
    [0.0002, 0.0015].iter().find_map(|&limit| {
        (0..offered.len())
            .filter(|&i| {
                let m = offered[i].mode;
                (m.width, m.height) == (base.width, base.height) && m.refresh < 60.5 && off(m.refresh) < limit
            })
            .max_by(|&a, &b| offered[a].mode.refresh.total_cmp(&offered[b].mode.refresh))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(modes: &[(u32, u32, f64)]) -> Vec<Offered> {
        modes
            .iter()
            .enumerate()
            .map(|(i, &(width, height, refresh))| Offered { mode: Mode { width, height, refresh }, preferred: i == 0 })
            .collect()
    }

    /// The list of a 4K TV that says 1080p is its preferred picture.
    fn tv() -> Vec<Offered> {
        let rates = [60.0, 59.94, 50.0, 30.0, 29.97, 25.0, 24.0, 23.976];
        let sizes = [(1920, 1080), (3840, 2160), (1280, 720)];
        list(&sizes.iter().flat_map(|&(w, h)| rates.map(|r| (w, h, r))).collect::<Vec<_>>())
    }

    fn chosen(offered: &[Offered], wanted: Wanted) -> (u32, u32, u32) {
        offered[choose(offered, wanted).unwrap()].mode.key()
    }

    #[test]
    fn automatic_takes_4k_at_60() {
        assert_eq!(chosen(&tv(), Wanted::default()), (3840, 2160, 6000));
        // 4K at 30 Hz at most: the menus would crawl.
        let slow = list(&[(1920, 1080, 60.0), (3840, 2160, 30.0)]);
        assert_eq!(chosen(&slow, Wanted::default()), (1920, 1080, 6000));
        let monitor = list(&[(3440, 1440, 59.97), (3440, 1440, 99.98), (2560, 1080, 60.0)]);
        assert_eq!(chosen(&monitor, Wanted::default()), (3440, 1440, 5997));
        let europe = list(&[(1920, 1080, 50.0), (1920, 1080, 25.0)]);
        assert_eq!(chosen(&europe, Wanted::default()), (1920, 1080, 5000));
        assert_eq!(choose(&[], Wanted::default()), None);
    }

    #[test]
    fn a_choice_that_the_screen_lacks_falls_back_to_automatic() {
        let choice = |key| Wanted { chosen: Some(key), film: None };
        assert_eq!(chosen(&tv(), choice((1280, 720, 5000))), (1280, 720, 5000));
        assert_eq!(chosen(&tv(), choice((2560, 1440, 6000))), (3840, 2160, 6000));
    }

    #[test]
    fn a_film_gets_its_own_rate_at_the_same_size() {
        let film = |rate| chosen(&tv(), Wanted { chosen: None, film: Some(rate) });
        assert_eq!(film(23.976), (3840, 2160, 2398));
        assert_eq!(film(24.0), (3840, 2160, 2400));
        assert_eq!(film(25.0), (3840, 2160, 5000));
        assert_eq!(film(29.97), (3840, 2160, 5994));
        assert_eq!(film(50.0), (3840, 2160, 5000));
        assert_eq!(film(59.94), (3840, 2160, 5994));
        // Only 24 Hz for a 23.976 film, and nothing at all for one the screen cannot pace.
        let no_ntsc = list(&[(1920, 1080, 60.0), (1920, 1080, 24.0)]);
        assert_eq!(chosen(&no_ntsc, Wanted { chosen: None, film: Some(23.976) }), (1920, 1080, 2400));
        assert_eq!(chosen(&no_ntsc, Wanted { chosen: None, film: Some(25.0) }), (1920, 1080, 6000));
    }
}
