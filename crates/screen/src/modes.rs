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

/// A mode chosen by hand as [`Mode::key`], and the screen it was chosen on.
pub type Choice = (u64, (u32, u32, u32));

/// A mode of the screen's list.
#[derive(Clone, Copy)]
pub(crate) struct Offered {
    pub mode: Mode,
    pub preferred: bool,
}

/// What the user and the film ask of the screen.
#[derive(Clone, Copy, Default)]
pub(crate) struct Wanted {
    /// The user's own choice; automatic when absent, or made on another screen.
    pub chosen: Option<Choice>,
    /// Images per second of the film on screen, when its rate is to be followed.
    pub film: Option<f64>,
}

/// The mode to set on the screen `tv`, as its place in `offered`.
pub(crate) fn choose(offered: &[Offered], tv: Option<u64>, wanted: Wanted) -> Option<usize> {
    let chosen = wanted.chosen.filter(|c| Some(c.0) == tv).and_then(|c| offered.iter().position(|o| o.mode.is(c.1)));
    let base = chosen.or_else(|| automatic(offered))?;
    Some(wanted.film.and_then(|film| for_film(offered, offered[base].mode, film)).unwrap_or(base))
}

/// The mode every TV is expected to show.
pub(crate) fn safe(offered: &[Offered]) -> Option<(u32, u32, u32)> {
    offered.iter().map(|o| o.mode).find(|m| (m.width, m.height, m.refresh.round() as u32) == (1920, 1080, 60)).map(|m| m.key())
}

/// Whether asking `wanted` moves the screen away from `current`.
pub(crate) fn would_change(offered: &[Offered], tv: Option<u64>, current: Mode, wanted: Wanted) -> bool {
    choose(offered, tv, wanted).is_some_and(|i| offered[i].mode != current)
}

/// The most chosen without a trial: a poor cable shows nothing above it, and nothing says so.
const MOST: u32 = 1920 * 1080;

/// What the screen prefers, up to 1080p; never a slow size, on which the menus crawl.
fn automatic(offered: &[Offered]) -> Option<usize> {
    let smooth = |m: &Mode| m.refresh > 49.0;
    let preferred = offered.iter().position(|o| o.preferred);
    let largest = |keep: &dyn Fn(&Mode) -> bool| offered.iter().map(|o| o.mode).filter(|m| keep(m)).max_by_key(Mode::area);
    let preference = preferred.map(|i| offered[i].mode);
    let wished =
        preference.filter(|m| m.area() <= MOST).or_else(|| largest(&|m| m.area() <= MOST)).or(preference).or_else(|| largest(&|_| true))?;
    let same = |m: &Mode, size: &Mode| (m.width, m.height) == (size.width, size.height);
    let size = if offered.iter().any(|o| same(&o.mode, &wished) && smooth(&o.mode)) {
        wished
    } else {
        largest(&|m| smooth(m) && m.area() <= wished.area()).unwrap_or(wished)
    };
    // Lower is better: the preferred mode, then 60, then 50; a monitor's 120 Hz only doubles the work.
    let rank = |i: usize| match offered[i].mode.refresh {
        r if Some(i) == preferred && r > 49.0 && r < 60.5 => 0,
        r if (r - 60.0).abs() < 0.01 => 1,
        r if (r - 60.0).abs() < 0.1 => 2,
        r if (r - 50.0).abs() < 0.1 => 3,
        r if r > 49.0 => 4,
        _ => 5,
    };
    (0..offered.len()).filter(|&i| same(&offered[i].mode, &size)).min_by_key(|&i| (rank(i), Some(i) != preferred))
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
        offered[choose(offered, Some(7), wanted).unwrap()].mode.key()
    }

    #[test]
    fn the_safe_mode_is_1080p60_or_none() {
        assert_eq!(safe(&tv()), Some((1920, 1080, 6000)));
        assert_eq!(safe(&list(&[(3840, 2160, 60.0), (1920, 1080, 50.0), (1280, 720, 60.0)])), None);
    }

    #[test]
    fn automatic_takes_what_the_screen_prefers() {
        assert_eq!(chosen(&tv(), Wanted::default()), (1920, 1080, 6000));
        let uhd = list(&[(3840, 2160, 60.0), (1920, 1080, 60.0)]);
        assert_eq!(chosen(&uhd, Wanted::default()), (1920, 1080, 6000));
        let huge = list(&[(7680, 4320, 60.0), (3840, 2160, 60.0), (1920, 1080, 60.0)]);
        assert_eq!(chosen(&huge, Wanted::default()), (1920, 1080, 6000));
        // 4K at 30 Hz at most: the menus take 1080p60.
        let slow = list(&[(3840, 2160, 30.0), (3840, 2160, 24.0), (1280, 720, 60.0), (1920, 1080, 60.0)]);
        assert_eq!(chosen(&slow, Wanted::default()), (1920, 1080, 6000));
        let monitor = list(&[(3440, 1440, 59.97), (3440, 1440, 99.98), (2560, 1080, 60.0)]);
        assert_eq!(chosen(&monitor, Wanted::default()), (3440, 1440, 5997));
        let europe = list(&[(1920, 1080, 50.0), (1920, 1080, 60.0)]);
        assert_eq!(chosen(&europe, Wanted::default()), (1920, 1080, 5000));
        let small = list(&[(800, 600, 60.0), (720, 480, 60.0)]);
        assert_eq!(chosen(&small, Wanted::default()), (800, 600, 6000));
        assert_eq!(choose(&[], None, Wanted::default()), None);
    }

    #[test]
    fn a_choice_holds_only_on_its_screen_and_among_its_modes() {
        let choice = |tv, key| Wanted { chosen: Some((tv, key)), film: None };
        assert_eq!(chosen(&tv(), choice(7, (3840, 2160, 6000))), (3840, 2160, 6000));
        assert_eq!(chosen(&tv(), choice(8, (3840, 2160, 6000))), (1920, 1080, 6000));
        assert_eq!(chosen(&tv(), choice(7, (2560, 1440, 6000))), (1920, 1080, 6000));
    }

    #[test]
    fn a_film_gets_its_own_rate_at_the_same_size() {
        let film = |rate| chosen(&tv(), Wanted { chosen: None, film: Some(rate) });
        assert_eq!(film(23.976), (1920, 1080, 2398));
        assert_eq!(film(24.0), (1920, 1080, 2400));
        assert_eq!(film(25.0), (1920, 1080, 5000));
        assert_eq!(film(29.97), (1920, 1080, 5994));
        assert_eq!(film(50.0), (1920, 1080, 5000));
        assert_eq!(film(59.94), (1920, 1080, 5994));
        // Only 24 Hz for a 23.976 film, and nothing at all for one the screen cannot pace.
        let no_ntsc = list(&[(1920, 1080, 60.0), (1920, 1080, 24.0)]);
        assert_eq!(chosen(&no_ntsc, Wanted { chosen: None, film: Some(23.976) }), (1920, 1080, 2400));
        assert_eq!(chosen(&no_ntsc, Wanted { chosen: None, film: Some(25.0) }), (1920, 1080, 6000));
    }
}
