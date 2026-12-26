//! What each application took since it was last counted: added up measure by
//! measure, each for the time it stands for, and given once to what counts
//! ([`hostrix_contracts::usage`]).

use std::collections::HashMap;
use std::sync::PoisonError;

use chrono::{DateTime, Utc};
use hostrix_contracts::model::AppTraffic;
use hostrix_contracts::usage::{Measured, Measures, Quantities, day_of};
use hostrix_core::id::AppId;

use crate::{AppSample, Metrics};

/// The longest a measure stands for, in seconds: past it, nobody was looking.
const LONGEST: f64 = 900.0;

const MIB: f64 = 1024.0 * 1024.0;

#[derive(Debug, Default, Clone, Copy)]
struct Tally {
    secs: f64,
    cpu_milli_secs: f64,
    memory_mib_secs: f64,
    disk_mib_secs: f64,
    rx_bytes: f64,
    tx_bytes: f64,
    requests: f64,
}

/// What was measured and not counted yet, by application and day.
#[derive(Debug, Default)]
pub(crate) struct Metered(HashMap<(AppId, DateTime<Utc>), Tally>);

#[allow(clippy::cast_precision_loss)]
impl Metered {
    fn of(&mut self, app: AppId, at: DateTime<Utc>) -> &mut Tally {
        self.0.entry((app, day_of(at))).or_default()
    }

    /// Its instances took `sample` for `seconds`.
    pub(crate) fn measured(&mut self, app: AppId, sample: &AppSample, seconds: f64) {
        let seconds = seconds.min(LONGEST);
        let tally = self.of(app, sample.at);
        tally.secs += seconds;
        // A percent of one CPU is ten thousandths of a CPU.
        tally.cpu_milli_secs += sample.cpu_percent.max(0.0) * 10.0 * seconds;
        tally.memory_mib_secs += sample.memory_bytes as f64 / MIB * seconds;
        tally.disk_mib_secs += sample.disk_bytes as f64 / MIB * seconds;
    }

    /// It does not run, and its volumes took `bytes` for `seconds`.
    pub(crate) fn kept(&mut self, app: AppId, at: DateTime<Utc>, bytes: u64, seconds: f64) {
        self.of(app, at).disk_mib_secs += bytes as f64 / MIB * seconds.min(LONGEST);
    }

    /// The proxy `counted` this for it.
    pub(crate) fn asked(&mut self, app: AppId, at: DateTime<Utc>, counted: &AppTraffic) {
        if counted.requests > 0 || counted.received > 0 || counted.sent > 0 {
            let tally = self.of(app, at);
            tally.requests += counted.requests as f64;
            tally.rx_bytes += counted.received as f64;
            tally.tx_bytes += counted.sent as f64;
        }
    }

    /// It is deleted.
    pub(crate) fn forget(&mut self, app: AppId) {
        self.0.retain(|(of, _), _| *of != app);
    }
}

#[allow(clippy::cast_possible_truncation)]
fn whole(value: f64) -> i64 {
    value.round() as i64
}

impl Measures for Metrics {
    fn take(&self, app: Option<AppId>) -> Vec<Measured> {
        let mut metered = self.metered.lock().unwrap_or_else(PoisonError::into_inner);
        let taken = metered
            .0
            .extract_if(|(of, _), _| app.is_none_or(|app| app == *of));
        let mut taken: Vec<Measured> = taken
            .map(|((app, day), tally)| Measured {
                app,
                day,
                secs: whole(tally.secs),
                quantities: Quantities {
                    cpu_milli_secs: whole(tally.cpu_milli_secs),
                    memory_mib_secs: whole(tally.memory_mib_secs),
                    disk_mib_secs: whole(tally.disk_mib_secs),
                    rx_bytes: whole(tally.rx_bytes),
                    tx_bytes: whole(tally.tx_bytes),
                    requests: whole(tally.requests),
                },
            })
            .collect();
        taken.sort_by_key(|measured| measured.day);
        taken
    }

    #[allow(clippy::cast_precision_loss)]
    fn put_back(&self, measured: Measured) {
        let mut metered = self.metered.lock().unwrap_or_else(PoisonError::into_inner);
        let tally = metered.of(measured.app, measured.day);
        let q = measured.quantities;
        tally.secs += measured.secs as f64;
        tally.cpu_milli_secs += q.cpu_milli_secs as f64;
        tally.memory_mib_secs += q.memory_mib_secs as f64;
        tally.disk_mib_secs += q.disk_mib_secs as f64;
        tally.rx_bytes += q.rx_bytes as f64;
        tally.tx_bytes += q.tx_bytes as f64;
        tally.requests += q.requests as f64;
    }
}
