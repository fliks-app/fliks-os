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

    /// Not too slow for the menus, which crawl below it.
    pub(crate) fn smooth(&self) -> bool {
        self.refresh > 49.0
    }

    /// Within what is chosen without a trial: a poor cable shows nothing above it, and nothing says so.
    pub(crate) fn modest(&self) -> bool {
        self.width <= 1920 && self.height <= 1200
    }

    /// Close enough not to look stretched: 2560x1080 for 3440x1440, 4096x2160 for 1920x1080.
    fn shaped_like(&self, other: &Mode) -> bool {
        let ratio = f64::from(self.width * other.height) / f64::from(self.height * other.width);
        (1.0 / 1.07..1.07).contains(&ratio)
    }
}

/// A mode chosen by hand as [`Mode::key`], and the screen it was chosen on.
pub type Choice = (u64, (u32, u32, u32));

/// The HDR signal of a film.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transfer {
    Pq,
    Hlg,
}

/// What a film asks of the connector: its transfer and what its maker said of its brightness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signal {
    pub transfer: Transfer,
    /// Mastering maximum (nits) and minimum (0.0001 nits), MaxCLL and MaxFALL (nits); 0 is "not known".
    pub light: [u16; 4],
}

/// What the video is laid out for: the CRTC and the size of its picture.
pub type Geometry = (u32, u32, u32);

/// What the screen offers, what it shows and which one it is.
pub(crate) type Modes = (Vec<Offered>, Mode, Option<u64>);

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
    /// The screen HDR was turned on for.
    pub hdr: Option<u64>,
}

impl Wanted {
    pub fn hdr_on(&self, tv: Option<u64>) -> bool {
        self.hdr.is_some() && self.hdr == tv
    }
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

/// The screen's preferred shape, within [`Mode::modest`] when it has such a size; never a slow one.
fn automatic(offered: &[Offered]) -> Option<usize> {
    let preferred = offered.iter().position(|o| o.preferred);
    let preference = preferred.map(|i| offered[i].mode);
    let shaped = |m: &Mode| preference.is_none_or(|p| m.shaped_like(&p));
    let smooth: Vec<Mode> = offered.iter().map(|o| o.mode).filter(Mode::smooth).collect();
    let largest = |keep: &dyn Fn(&Mode) -> bool| smooth.iter().copied().filter(|m| keep(m)).max_by_key(Mode::area);
    let same = |m: &Mode, size: &Mode| (m.width, m.height) == (size.width, size.height);
    let size = preference
        .filter(|p| p.modest() && smooth.iter().any(|m| same(m, p)))
        .or_else(|| largest(&|m| shaped(m) && m.modest()))
        // A stretched picture is worse than a large one.
        .or_else(|| smooth.iter().copied().filter(shaped).min_by_key(Mode::area))
        .or_else(|| largest(&Mode::modest))
        .or(preference)
        .or_else(|| offered.iter().map(|o| o.mode).max_by_key(Mode::area))?;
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
        assert_eq!(chosen(&monitor, Wanted::default()), (2560, 1080, 6000));
        let europe = list(&[(1920, 1080, 50.0), (1920, 1080, 60.0)]);
        assert_eq!(chosen(&europe, Wanted::default()), (1920, 1080, 5000));
        let small = list(&[(800, 600, 60.0), (720, 480, 60.0)]);
        assert_eq!(chosen(&small, Wanted::default()), (800, 600, 6000));
        assert_eq!(choose(&[], None, Wanted::default()), None);
    }

    #[test]
    fn automatic_keeps_the_screens_shape() {
        let sizes = |modes: &[(u32, u32)]| list(&modes.iter().map(|&(w, h)| (w, h, 60.0)).collect::<Vec<_>>());
        let automatic = |modes: &[(u32, u32)]| {
            let (width, height, _) = chosen(&sizes(modes), Wanted::default());
            (width, height)
        };
        // A 3440x1440 monitor's own list: its 21:9 size under its native one, never a 16:9 one.
        let wide = [(3440, 1440), (2560, 1080), (1720, 1440), (1920, 1080), (1680, 1050), (1280, 1024), (1280, 720)];
        assert_eq!(automatic(&wide), (2560, 1080));
        assert_eq!(automatic(&[(3440, 1440), (1920, 1080), (1280, 720)]), (3440, 1440));
        assert_eq!(automatic(&[(1920, 1200), (1920, 1080), (1680, 1050)]), (1920, 1200));
        assert_eq!(automatic(&[(2560, 1600), (1920, 1080), (1920, 1200)]), (1920, 1200));
        assert_eq!(automatic(&[(1366, 768), (1920, 1080), (1280, 720)]), (1366, 768));
        assert_eq!(automatic(&[(4096, 2160), (2048, 1080), (1920, 1080)]), (1920, 1080));
        assert_eq!(automatic(&[(1280, 1024), (1280, 720), (1024, 768)]), (1280, 1024));
        // No 24 Hz at that size: the film stays at the menus' rate.
        let film = Wanted { film: Some(24.0), ..Wanted::default() };
        assert_eq!(chosen(&list(&[(3440, 1440, 60.0), (2560, 1080, 60.0), (1920, 1080, 24.0)]), film), (2560, 1080, 6000));
    }

    #[test]
    fn a_choice_holds_only_on_its_screen_and_among_its_modes() {
        let choice = |tv, key| Wanted { chosen: Some((tv, key)), film: None, ..Wanted::default() };
        assert_eq!(chosen(&tv(), choice(7, (3840, 2160, 6000))), (3840, 2160, 6000));
        assert_eq!(chosen(&tv(), choice(8, (3840, 2160, 6000))), (1920, 1080, 6000));
        assert_eq!(chosen(&tv(), choice(7, (2560, 1440, 6000))), (1920, 1080, 6000));
    }

    #[test]
    fn a_film_gets_its_own_rate_at_the_same_size() {
        let film = |rate| chosen(&tv(), Wanted { chosen: None, film: Some(rate), ..Wanted::default() });
        assert_eq!(film(23.976), (1920, 1080, 2398));
        assert_eq!(film(24.0), (1920, 1080, 2400));
        assert_eq!(film(25.0), (1920, 1080, 5000));
        assert_eq!(film(29.97), (1920, 1080, 5994));
        assert_eq!(film(50.0), (1920, 1080, 5000));
        assert_eq!(film(59.94), (1920, 1080, 5994));
        // Only 24 Hz for a 23.976 film, and nothing at all for one the screen cannot pace.
        let no_ntsc = list(&[(1920, 1080, 60.0), (1920, 1080, 24.0)]);
        assert_eq!(chosen(&no_ntsc, Wanted { chosen: None, film: Some(23.976), ..Wanted::default() }), (1920, 1080, 2400));
        assert_eq!(chosen(&no_ntsc, Wanted { chosen: None, film: Some(25.0), ..Wanted::default() }), (1920, 1080, 6000));
    }
}
