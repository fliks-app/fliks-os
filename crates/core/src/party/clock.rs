//! The server's clock, and the dates of the parties.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;

use crate::api::{Client, Result};

/// The best of the last exchanges is kept.
const SAMPLES: usize = 8;

pub fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

/// NTP exchanges: how far the server's clock is from this one, and the round trip.
#[derive(Clone, Debug, Default)]
pub struct Clock(Vec<(f64, f64)>);

impl Clock {
    /// `t0` and `t3` are this clock's send and receive, `t1` and `t2` the server's.
    pub fn add(&mut self, t0: f64, t1: f64, t2: f64, t3: f64) {
        if self.0.len() == SAMPLES {
            self.0.remove(0);
        }
        self.0.push(((t1 - t0 + (t2 - t3)) / 2.0, t3 - t0 - (t2 - t1)));
    }

    /// The least delayed sample is the least lopsided one.
    fn best(&self) -> (f64, f64) {
        self.0.iter().copied().min_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or_default()
    }

    pub fn server_ms(&self) -> f64 {
        now_ms() + self.best().0
    }

    pub fn rtt_ms(&self) -> u32 {
        self.best().1.max(0.0).round() as u32
    }
}

/// One exchange with the server.
pub fn ping(client: &Client) -> Result<(f64, f64, f64, f64)> {
    #[derive(Deserialize)]
    struct Times {
        t1: f64,
        t2: f64,
    }
    let t0 = now_ms();
    let times: Times = client.get("/api/time")?;
    Ok((t0, times.t1, times.t2, now_ms()))
}

/// Days from 1970-01-01, by Howard Hinnant's `days_from_civil`.
fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let (era, of_era) = (year.div_euclid(400), year.rem_euclid(400));
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719468
}

/// Epoch seconds of `2027-01-02T20:00:00.000Z`, the form the server writes.
pub fn epoch(iso: &str) -> Option<i64> {
    let part = |from: usize, to: usize| iso.get(from..to)?.parse::<i64>().ok();
    let (year, month, day) = (part(0, 4)?, part(5, 7)?, part(8, 10)?);
    Some(days(year, month, day) * 86400 + part(11, 13)? * 3600 + part(14, 16)? * 60 + part(17, 19)?)
}

pub fn iso(epoch: i64) -> String {
    let (day, second) = (epoch.div_euclid(86400), epoch.rem_euclid(86400));
    let z = day + 719468;
    let (era, of_era) = (z.div_euclid(146097), z.rem_euclid(146097));
    let of_cycle = (of_era - of_era / 1460 + of_era / 36524 - of_era / 146096) / 365;
    let of_year = of_era - (365 * of_cycle + of_cycle / 4 - of_cycle / 100);
    let shifted = (5 * of_year + 2) / 153;
    let (month, day) = (if shifted < 10 { shifted + 3 } else { shifted - 9 }, of_year - (153 * shifted + 2) / 5 + 1);
    let year = of_cycle + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", second / 3600, second / 60 % 60, second % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_least_delayed_exchange_gives_the_offset() {
        let mut clock = Clock::default();
        clock.add(1000.0, 6200.0, 6200.0, 1400.0);
        assert_eq!((clock.best(), clock.rtt_ms()), ((5000.0, 400.0), 400));
        clock.add(2000.0, 7110.0, 7120.0, 2030.0);
        assert_eq!(clock.best(), (5100.0, 20.0));
        (0..SAMPLES).for_each(|_| clock.add(0.0, 10.0, 10.0, 100.0));
        assert_eq!(clock.rtt_ms(), 100, "the old ones are forgotten");
    }

    #[test]
    fn dates_go_there_and_back() {
        for (text, seconds) in [("1970-01-01T00:00:00Z", 0), ("2027-01-02T20:15:30Z", 1798920930), ("2028-02-29T23:59:59Z", 1835481599)] {
            assert_eq!(epoch(text), Some(seconds), "{text}");
            assert_eq!(iso(seconds), text);
        }
        assert_eq!(epoch("2027-01-02T20:15:30.123Z"), Some(1798920930));
        assert_eq!(epoch("soon"), None);
    }
}
