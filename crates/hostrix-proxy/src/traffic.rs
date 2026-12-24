//! What the proxy saw of the requests for each application.
//!
//! A request counts once it is the application's to answer: for the
//! application of the domain asked, or of the path when the route sends it
//! elsewhere. It is counted by the class of its answer (the one the client
//! got, so one the proxy made when no instance answered is a 5xx, and said
//! `unanswered`), with the time until the headers of that answer. It is
//! under way until its answer is sent whole; an upgraded connection (a
//! WebSocket) is open until one side closes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hostrix_contracts::activity::{Activity, InUse};
use hostrix_contracts::model::AppTraffic;
use hostrix_core::id::AppId;

/// The counters, by application.
#[derive(Debug, Default, Clone)]
pub(crate) struct Traffic {
    apps: Arc<Mutex<HashMap<AppId, AppTraffic>>>,
    /// Shared with who has those nobody uses sleep.
    pub(crate) activity: Activity,
}

/// What a request or an upgraded connection holds until it ends.
#[derive(Debug)]
pub(crate) struct Open {
    traffic: Traffic,
    app: AppId,
    upgraded: bool,
    _using: InUse,
}

impl Drop for Open {
    fn drop(&mut self) {
        let upgraded = self.upgraded;
        self.traffic.with(self.app, |counted| {
            let gauge = if upgraded {
                &mut counted.upgraded
            } else {
                &mut counted.under_way
            };
            *gauge = gauge.saturating_sub(1);
        });
    }
}

impl Traffic {
    fn with(&self, app: AppId, change: impl FnOnce(&mut AppTraffic)) {
        let mut apps = self.apps.lock().unwrap_or_else(PoisonError::into_inner);
        change(apps.entry(app).or_default());
    }

    /// A request for `app` starts: under way until the guard goes.
    pub(crate) fn begin(&self, app: AppId) -> Open {
        self.with(app, |counted| counted.under_way += 1);
        Open {
            traffic: self.clone(),
            app,
            upgraded: false,
            _using: self.activity.using(app),
        }
    }

    /// A connection of `app` was upgraded: open until the guard goes.
    pub(crate) fn upgraded(&self, app: AppId) -> Open {
        self.with(app, |counted| counted.upgraded += 1);
        Open {
            traffic: self.clone(),
            app,
            upgraded: true,
            _using: self.activity.using(app),
        }
    }

    /// A request for `app` was answered `status` after `took`.
    pub(crate) fn count(&self, app: AppId, status: u16, took: Duration, unanswered: bool) {
        self.with(app, |counted| counted.count(status, took, unanswered));
    }

    /// Every application counted.
    pub(crate) fn all(&self) -> HashMap<AppId, AppTraffic> {
        self.apps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Keeps only the applications `kept` says to: one that has no route
    /// any more and nothing under way is forgotten.
    pub(crate) fn retain(&self, kept: impl Fn(AppId) -> bool) {
        self.apps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|app, counted| kept(*app) || counted.under_way > 0 || counted.upgraded > 0);
    }
}
