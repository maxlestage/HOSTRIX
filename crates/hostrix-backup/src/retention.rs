//! What is kept of the backups.
//!
//! The short retention keeps the newest, whatever their age: what was
//! broken an hour ago. The long one keeps the last of each day, week and
//! month: what was broken long before anyone saw it.

use std::collections::BTreeSet;

use chrono::{DateTime, Datelike as _, Utc};

use crate::target::Stored;
use crate::{SUFFIX, parts};

/// What a destination keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
    /// The newest kept, whatever their age: 1 at least.
    pub last: usize,
    /// The last one of each of this many days.
    pub daily: usize,
    /// The last one of each of this many weeks (from Monday).
    pub weekly: usize,
    /// The last one of each of this many months.
    pub monthly: usize,
}

impl Retention {
    /// The `last` newest alone.
    pub fn newest(last: usize) -> Self {
        Retention {
            last: last.max(1),
            daily: 0,
            weekly: 0,
            monthly: 0,
        }
    }

    /// Which of the backups taken at `times` (the newest first) are kept.
    /// The days, weeks and months are those of UTC that have a backup: a
    /// server stopped for a month loses none of the older ones.
    pub fn keeps(&self, times: &[DateTime<Utc>]) -> Vec<bool> {
        let mut kept: Vec<bool> = (0..times.len()).map(|at| at < self.last.max(1)).collect();
        let day = |t: &DateTime<Utc>| i64::from(t.num_days_from_ce());
        let week = |t: &DateTime<Utc>| {
            i64::from(t.iso_week().year()) * 100 + i64::from(t.iso_week().week())
        };
        let month = |t: &DateTime<Utc>| i64::from(t.year()) * 100 + i64::from(t.month());
        let mut one_of_each = |count: usize, period: &dyn Fn(&DateTime<Utc>) -> i64| {
            let mut seen = BTreeSet::new();
            for (at, time) in times.iter().enumerate() {
                let period = period(time);
                if seen.contains(&period) {
                    continue;
                }
                if seen.len() == count {
                    break;
                }
                seen.insert(period);
                kept[at] = true;
            }
        };
        one_of_each(self.daily, &day);
        one_of_each(self.weekly, &week);
        one_of_each(self.monthly, &month);
        kept
    }

    /// Among what a destination holds, the backups of `what` kept, then
    /// those to delete, the newest first. Anything else is left alone.
    pub(crate) fn sort_out(&self, held: Vec<Stored>, what: &str) -> (Vec<Stored>, Vec<Stored>) {
        let mut backups: Vec<(DateTime<Utc>, Stored)> = held
            .into_iter()
            .filter(|stored| stored.name.ends_with(SUFFIX))
            .filter_map(|stored| {
                let (of, at, _) = parts(&stored.name)?;
                (of == what).then_some((at, stored))
            })
            .collect();
        backups.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.name.cmp(&a.1.name)));
        let times: Vec<_> = backups.iter().map(|(at, _)| *at).collect();
        let (mut kept, mut old) = (Vec::new(), Vec::new());
        for (keep, (_, stored)) in self.keeps(&times).into_iter().zip(backups) {
            if keep { &mut kept } else { &mut old }.push(stored);
        }
        (kept, old)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    #[test]
    fn the_short_and_the_long_retention_add_up() {
        // One every six hours for a year, the newest first.
        let newest = at("2026-12-22T18:00:00Z");
        let times: Vec<_> = (0..4 * 365)
            .map(|n| newest - chrono::Duration::hours(6 * n))
            .collect();
        let keep = Retention {
            last: 6,
            daily: 7,
            weekly: 4,
            monthly: 3,
        };
        let kept: Vec<String> = keep
            .keeps(&times)
            .into_iter()
            .zip(&times)
            .filter(|(kept, _)| *kept)
            .map(|(_, at)| at.format("%m-%dT%H").to_string())
            .collect();
        assert_eq!(
            kept,
            [
                // The six newest.
                "12-22T18", "12-22T12", "12-22T06", "12-22T00", "12-21T18", "12-21T12",
                // The last of each day, down to seven days.
                "12-20T18", "12-19T18", "12-18T18", "12-17T18", "12-16T18",
                // The last Sundays (the 20th is one already)…
                "12-13T18", "12-06T18", // …and the last of the months.
                "11-30T18", "10-31T18",
            ]
        );
    }

    #[test]
    fn a_backup_stays_as_long_as_it_was_said() {
        // Pruned after each daily backup, as a destination is: what is
        // kept must not depend on having seen the deleted ones.
        let keep = Retention {
            last: 2,
            daily: 3,
            weekly: 2,
            monthly: 2,
        };
        let mut held: Vec<DateTime<Utc>> = Vec::new();
        let start = at("2026-01-01T03:00:00Z");
        for day in 0..120 {
            held.insert(0, start + chrono::Duration::days(day));
            let kept = keep.keeps(&held);
            let mut kept = kept.iter();
            held.retain(|_| *kept.next().unwrap());
        }
        let text: Vec<String> = held.iter().map(|t| t.format("%m-%d").to_string()).collect();
        // The 120th day is April 30th, a Thursday.
        assert_eq!(text, ["04-30", "04-29", "04-28", "04-26", "03-31"]);
    }

    #[test]
    fn nothing_is_lost_after_a_long_stop() {
        let times = [
            at("2026-12-22T03:00:00Z"),
            at("2026-06-02T03:00:00Z"),
            at("2026-06-01T03:00:00Z"),
        ];
        let keep = Retention {
            daily: 3,
            ..Retention::newest(0)
        };
        assert_eq!(keep.keeps(&times), [true, true, true]);
        assert_eq!(Retention::newest(0).keeps(&times), [true, false, false]);
        assert!(Retention::newest(3).keeps(&[]).is_empty());
    }

    #[test]
    fn only_the_backups_asked_for_are_judged() {
        let held = |name: &str| Stored {
            name: name.into(),
            bytes: 1,
        };
        let id = hostrix_core::id::SnapshotId::new();
        let one = format!("hostrix-20261220T030000Z-{id}.hxb");
        let two = format!("hostrix-20261221T030000Z-{id}.hxb");
        let app = format!("app_1-20261221T030000Z-{id}.hxb");
        let all = vec![
            held(&one),
            held(&two),
            held(&app),
            held("notes.txt"),
            held("hostrix-of-someone.hxb"),
            held("audit-1.hxa"),
        ];
        let (kept, old) = Retention::newest(1).sort_out(all, "hostrix");
        assert_eq!(kept, [held(&two)]);
        assert_eq!(old, [held(&one)]);
    }
}
