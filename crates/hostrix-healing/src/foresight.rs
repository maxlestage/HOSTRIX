//! What the days gone by say: where a measure is going, whether a day costs
//! more than the others, what the incidents that come back have in common.
//!
//! Whole numbers all along, and medians, not means: one odd day changes
//! nothing, and the same days always say the same.

use chrono::{DateTime, Timelike as _, Utc};
use hostrix_database::models::IncidentRecord;
use serde::{Deserialize, Serialize};

/// The fewest days anything is said from.
pub const FEWEST: usize = 7;

const MILLION: i128 = 1_000_000;

fn small(value: i128) -> i64 {
    i64::try_from(value).unwrap_or(if value < 0 { i64::MIN } else { i64::MAX })
}

/// The middle one of `values`; the lower of the two when they are even.
fn median(mut values: Vec<i128>) -> Option<i128> {
    values.sort_unstable();
    let at = values.len().checked_sub(1)? / 2;
    values.get(at).copied()
}

/// Where a measure is going, day after day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trend {
    /// How many days it was worked out from.
    pub days: u32,
    /// Where it is, the last of these days.
    pub level: i64,
    /// What it takes more each day, in millionths.
    pub per_day_micros: i64,
    /// How far the days are from it, one with another.
    pub spread: i64,
    /// Of all the days compared two by two, how many went up, in percent.
    pub rising: u8,
    /// From the first to the last of these days.
    pub span: u32,
}

/// The trend of `days` (each when it starts, and its measure); `None` for
/// fewer than [`FEWEST`]. The slope is the median of those between all the
/// days, two by two (Theil and Sen).
pub fn trend(days: &[(DateTime<Utc>, i64)]) -> Option<Trend> {
    let last = days.iter().map(|(day, _)| *day).max()?;
    let first = days.iter().map(|(day, _)| *day).min()?;
    if days.len() < FEWEST {
        return None;
    }
    let points: Vec<(i128, i128)> = days
        .iter()
        .map(|(day, value)| (i128::from((*day - last).num_days()), i128::from(*value)))
        .collect();
    let mut slopes = Vec::new();
    let mut up = 0usize;
    for (at, (x, y)) in points.iter().enumerate() {
        for (other_x, other_y) in &points[at + 1..] {
            if other_x == x {
                continue;
            }
            let slope = (other_y - y) * MILLION / (other_x - x);
            up += usize::from(slope > 0);
            slopes.push(slope);
        }
    }
    let rising = u8::try_from(up * 100 / slopes.len().max(1)).unwrap_or(100);
    let slope = median(slopes)?;
    let line = |x: i128| slope * x / MILLION;
    let level = median(points.iter().map(|(x, y)| y - line(*x)).collect())?;
    let away = points.iter().map(|(x, y)| (y - level - line(*x)).abs());
    Some(Trend {
        days: u32::try_from(points.len()).unwrap_or(u32::MAX),
        level: small(level),
        per_day_micros: small(slope),
        spread: small(median(away.collect())?),
        rising,
        span: u32::try_from((last - first).num_days()).unwrap_or(0),
    })
}

impl Trend {
    /// Where it would be `days` after the last one, never under nothing.
    pub fn after(&self, days: u32) -> i64 {
        let more = i128::from(self.per_day_micros) * i128::from(days) / MILLION;
        small(i128::from(self.level) + more).max(0)
    }

    /// Whether it really goes up: more than the days differ, more than a
    /// twentieth of what it is, and most days higher than those before.
    pub fn grows(&self) -> bool {
        let gained = i128::from(self.per_day_micros) * i128::from(self.span) / MILLION;
        self.rising >= 70
            && gained > i128::from(self.spread) * 2
            && gained * 20 > i128::from(self.level)
    }

    /// In how many days it reaches `limit`; `None` when it does not go up,
    /// or not within ten years. 0: it is there.
    pub fn reaches(&self, limit: i64) -> Option<u32> {
        if self.level >= limit {
            return Some(0);
        }
        if !self.grows() {
            return None;
        }
        let missing = i128::from(limit - self.level) * MILLION;
        let slope = i128::from(self.per_day_micros).max(1);
        let days = u32::try_from((missing + slope - 1) / slope).ok()?;
        (days <= 3650).then_some(days)
    }

    /// How sure it is, in percent.
    pub fn confidence(&self) -> u8 {
        if !self.grows() {
            return 0;
        }
        let days = u8::try_from(self.days.min(30)).unwrap_or(30);
        50 + days + self.rising.saturating_sub(70) / 2
    }
}

/// A day that took much more than those before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Jump {
    /// What a day takes: the median.
    pub usual: i64,
    /// What this one took.
    pub last: i64,
}

impl Jump {
    /// How many times as much, by steps: 1 from one and a half, 2 from
    /// twice, 4 from four times, and so on. A jump said once is not said
    /// again before the next step.
    pub fn step(&self) -> i64 {
        let (usual, mut step) = (self.usual.max(1), 1);
        while step < 1 << 20 && self.last / usual >= step * 2 {
            step *= 2;
        }
        step
    }
}

/// Whether `last` is far over the days `before` it: half as much again at
/// least, and well past what these days differ by. Nothing is said from
/// fewer than [`FEWEST`] days.
pub fn jump(before: &[i64], last: i64) -> Option<Jump> {
    if before.len() < FEWEST {
        return None;
    }
    let values: Vec<i128> = before.iter().map(|value| i128::from(*value)).collect();
    let usual = median(values.clone())?;
    let differ = median(values.iter().map(|value| (value - usual).abs()).collect())?;
    let over = i128::from(last) - usual;
    (over * 2 >= usual.max(1) && over > differ * 5).then_some(Jump {
        usual: small(usual),
        last,
    })
}

/// What incidents that come back have in common.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pattern {
    /// How many times it went wrong.
    pub times: i64,
    /// The time between two, in minutes: the median.
    pub every_minutes: i64,
    /// The minute of the day (UTC) they all begin around, on several days.
    pub around: Option<u32>,
    /// How many began within half an hour of a release.
    pub after_releases: usize,
    /// How many were over once HOSTRIX repaired, and came back.
    pub repaired: usize,
    /// How many there are, the times each came back not counted.
    pub incidents: usize,
}

/// How long after a release an incident is taken to come from it.
const AFTER: chrono::Duration = chrono::Duration::minutes(30);

/// How far apart, in minutes, the same time of the day may be.
const AROUND: u32 = 60;

/// What `incidents` (of the same kind, about the same thing) have in
/// common; `None` when it went wrong fewer than three times.
pub fn pattern(incidents: &[&IncidentRecord], releases: &[DateTime<Utc>]) -> Option<Pattern> {
    let times = incidents.iter().map(|one| one.times.max(1)).sum();
    if times < 3 {
        return None;
    }
    let mut starts: Vec<DateTime<Utc>> = incidents.iter().map(|one| one.started_at).collect();
    starts.sort_unstable();
    let gaps = starts.windows(2).map(|two| two[1] - two[0]);
    let every = median(gaps.map(|gap| i128::from(gap.num_minutes())).collect());
    let days: std::collections::BTreeSet<_> = starts.iter().map(DateTime::date_naive).collect();
    let around = (days.len() >= 3).then(|| together(&starts)).flatten();
    let followed = |at: &&DateTime<Utc>| {
        let mut before = releases.iter();
        before.any(|release| *release <= **at && **at - *release <= AFTER)
    };
    Some(Pattern {
        times,
        every_minutes: every.map_or(0, small),
        around,
        after_releases: starts.iter().filter(followed).count(),
        repaired: incidents
            .iter()
            .filter(|one| one.how.as_deref() == Some("repair"))
            .count(),
        incidents: incidents.len(),
    })
}

/// The minute of the day all of `starts` are around, midnight or not.
fn together(starts: &[DateTime<Utc>]) -> Option<u32> {
    const DAY: u32 = 24 * 60;
    let minute = |at: &DateTime<Utc>| at.hour() * 60 + at.minute();
    let minutes: Vec<u32> = starts.iter().map(minute).collect();
    // From one of them, all the others come within the hour after it.
    let from = minutes.iter().copied().find(|from| {
        let after = |at: &u32| (at + DAY - from) % DAY <= AROUND;
        minutes.iter().all(after)
    })?;
    let mut after: Vec<u32> = minutes.iter().map(|at| (at + DAY - from) % DAY).collect();
    after.sort_unstable();
    Some((from + after[(after.len() - 1) / 2]) % DAY)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(number: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 / 86_400 * 86_400 + number * 86_400, 0).unwrap()
    }

    fn series(values: &[i64]) -> Vec<(DateTime<Utc>, i64)> {
        let days = values.iter().enumerate();
        days.map(|(at, value)| (day(i64::try_from(at).unwrap()), *value))
            .collect()
    }

    #[test]
    fn a_trend_is_not_moved_by_an_odd_day() {
        let mut days: Vec<i64> = (0..14).map(|n| 200 + n * 10).collect();
        let clean = trend(&series(&days)).unwrap();
        assert_eq!((clean.level, clean.per_day_micros), (330, 10_000_000));
        assert!(clean.grows());
        assert_eq!(clean.after(7), 400);
        assert_eq!(clean.reaches(512), Some(19), "18 days are not enough");
        assert_eq!(clean.reaches(300), Some(0), "already there");
        assert_eq!(clean.confidence(), 79);

        days[5] = 5000;
        days[9] = 0;
        let odd = trend(&series(&days)).unwrap();
        assert!((odd.level - 330).abs() <= 3, "{odd:?}");
        assert!((odd.per_day_micros - 10_000_000).abs() < 1_000_000);
        assert!(odd.grows());
    }

    #[test]
    fn what_goes_up_and_down_goes_nowhere() {
        // Busy on weekdays, quiet at the end of the week.
        let week = [300, 310, 305, 300, 308, 120, 110];
        let month: Vec<i64> = week.iter().copied().cycle().take(28).collect();
        let flat = trend(&series(&month)).unwrap();
        assert!(!flat.grows() && flat.confidence() == 0, "{flat:?}");
        assert_eq!(flat.reaches(512), None);
        // Neither does what goes down, nor what barely moves.
        let down: Vec<i64> = (0..14).map(|n| 500 - n * 10).collect();
        assert!(!trend(&series(&down)).unwrap().grows());
        assert_eq!(trend(&series(&down)).unwrap().after(1000), 0);
        let barely: Vec<i64> = (0..14).map(|n| 10_000 + n).collect();
        assert!(!trend(&series(&barely)).unwrap().grows());
        // Too few days say nothing; the same one twice does not break it.
        assert_eq!(trend(&series(&[1, 2, 3, 4, 5, 6])), None);
        assert_eq!(trend(&[]), None);
        assert!(!trend(&[(day(1), 5); 8]).is_some_and(|t| t.grows()));
    }

    #[test]
    fn a_day_is_odd_past_what_the_others_differ_by() {
        let calm = [100, 104, 98, 101, 99, 103, 100];
        assert_eq!(jump(&calm, 140), None, "not half as much again");
        let twice = jump(&calm, 210).unwrap();
        assert_eq!((twice.usual, twice.step()), (100, 2));
        assert_eq!(jump(&calm, 160).unwrap().step(), 1);
        assert_eq!(jump(&calm, 399).unwrap().step(), 2);
        assert_eq!(jump(&calm, 900).unwrap().step(), 8);
        // Days that differ much make a high one ordinary.
        assert_eq!(jump(&[20, 180, 60, 150, 30, 200, 100], 260), None);
        assert_eq!(jump(&calm[..6], 1000), None, "too few days");
        // From nothing to something.
        assert_eq!(jump(&[0; 7], 50).unwrap().usual, 0);
        assert_eq!(jump(&[0; 7], 0), None);
    }
}
