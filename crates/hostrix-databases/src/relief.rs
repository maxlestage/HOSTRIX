//! The copies of a database that follow it on other servers, and the one
//! that takes its place.
//!
//! - **Followed**: each copy has all of it, then what it writes as it
//!   writes it. One that cannot go on is made anew.
//! - **Asked** to go to another server: it writes nothing more, its copy
//!   has all of it, then takes its place. Nothing is lost.
//! - **Lost** with its server, for [`AWAY`]: the copy that was the least
//!   behind takes its place, and what was written in the last instants may
//!   be missing. A copy that was more than [`LATE`] behind does not without
//!   being asked.
//! - **One alone is written to**: the applications reach a database
//!   through this server, which brings them to the one written down before
//!   it takes its place. The one before follows it once it is back.

use super::*;
use hostrix_contracts::cloud::{DatabaseSource, DatabaseStandby, DatabaseSwitched};

/// How long a database does not answer before a copy takes its place.
pub const AWAY: Duration = Duration::from_secs(30);
/// The same for a server that did not answer yet since this one started: it
/// has to come back first.
const AWAY_AT_FIRST: Duration = Duration::from_secs(150);
/// How far behind a copy may be to take its place by itself, in seconds.
pub const LATE: u64 = 30;
/// How long a copy does not follow before it is made anew.
const CUT: Duration = Duration::from_secs(600);
/// How long a copy does not follow before it is written.
const SURE: Duration = Duration::from_secs(15);
/// How long a copy has to have all of one that writes no more.
const LAST: Duration = Duration::from_secs(60);
/// After this many failures in a row, a database does not come back by
/// itself.
const HOPELESS: u32 = 5;
/// Between two times how a copy is is written, when nothing changes.
const WRITTEN: chrono::Duration = chrono::Duration::seconds(60);

/// The other servers that run databases.
pub trait Others: Send + Sync {
    /// Those there are now, by name.
    fn hosts(&self) -> BTreeMap<String, Arc<dyn DatabaseHost>>;
}

/// What each host said it has.
pub(crate) type There = BTreeMap<String, HostrixResult<Vec<DatabaseStatus>>>;

fn status(there: &There, host: &str, id: ResourceId) -> Option<DatabaseStatus> {
    let all = there.get(host)?.as_ref().ok()?;
    all.iter().find(|status| status.id == id).cloned()
}

/// The copy that takes the place of the one before: that of `wanted`, or
/// the least behind; `late`: however far behind it is.
fn heir(spec: &DatabaseSpec, there: &There, wanted: Option<&str>, late: bool) -> Option<String> {
    let able = spec.seen.standbys.iter().filter(|(name, standby)| {
        let near = standby.follows.behind_secs.is_some_and(|secs| secs <= LATE);
        let there = there.get(*name).is_some_and(Result::is_ok);
        let chosen = wanted.is_none_or(|wanted| wanted == *name);
        there && chosen && standby.follows.whole && (near || late)
    });
    let behind = |it: &DatabaseStandby| it.follows.behind_secs.unwrap_or(u64::MAX);
    able.min_by_key(|(_, standby)| (behind(standby), standby.nth))
        .map(|(name, _)| name.clone())
}

/// Writes that a copy has the place of the one before, which follows it.
fn moved(seen: &mut DatabaseSeen, to: &str) {
    let copy = seen.standbys.remove(to).unwrap_or_default();
    if let Some(before) = seen.host.replace(to.to_owned()) {
        let follows = DatabaseStandby {
            nth: copy.nth,
            ..DatabaseStandby::default()
        };
        seen.standbys.insert(before, follows);
    }
    seen.epoch += 1;
    seen.ready = false;
}

impl Databases {
    /// Since when `what` of a database is so, now included.
    fn for_how_long(&self, id: ResourceId, what: &str) -> Duration {
        let mut since = lock(&self.0.since);
        since
            .entry((id, what.to_owned()))
            .or_insert_with(Instant::now)
            .elapsed()
    }

    fn no_longer(&self, id: ResourceId, what: &str) {
        lock(&self.0.since).remove(&(id, what.to_owned()));
    }

    /// Has a copy take the place of one that is lost on `name`. False: it
    /// is not lost, or no copy can.
    pub(crate) async fn relieved(
        &self,
        resource: &Resource,
        spec: &DatabaseSpec,
        name: &str,
        there: &There,
    ) -> bool {
        const LOST: &str = "";
        let id = resource.id;
        let new = matches!(
            resource.state,
            ResourceState::Pending | ResourceState::Deleting | ResourceState::Failed
        );
        let answers = there.get(name).is_some_and(Result::is_ok);
        let its = status(there, name, id);
        let tries = lock(&self.0.troubles).get(&id).map_or(0, |t| t.times);
        let hopeless = tries >= HOPELESS && !spec.seen.ready;
        if new
            || spec.seen.standbys.is_empty()
            || spec.power == Power::Off
            || (its.is_some() && !hopeless)
        {
            self.no_longer(id, LOST);
            return false;
        }
        // Its data is gone, or it ends each time: nothing to wait for.
        let away = self.for_how_long(id, LOST);
        let asked = spec.switches > spec.seen.switches;
        let met = lock(&self.0.met).contains(name);
        let within = if met { AWAY } else { AWAY_AT_FIRST };
        if !answers && away < within && !asked {
            return false;
        }
        let wanted = spec.switch_to.as_deref().filter(|_| asked);
        let Some(to) = heir(spec, there, wanted, asked) else {
            self.alert(id, "alone", Severity::Critical, || {
                format!(
                    "the database {} is lost on {name}, and no copy was near enough to take its \
                     place by itself: choose one, or bring {name} back",
                    resource.name
                )
            });
            if answers && its.is_none() {
                // Not failed: a copy has it.
                let why = format!("it is lost on {name}: choose the copy that takes its place");
                let note = |seen: &mut DatabaseSeen| {
                    seen.ready = false;
                    seen.note = Some(why.clone());
                };
                self.say(id, note, Some(ResourceState::Unreachable)).await;
                return true;
            }
            return false;
        };
        let at = self.0.parts.clock.now();
        let write = |seen: &mut DatabaseSeen| {
            moved(seen, &to);
            seen.switched = Some(DatabaseSwitched {
                from: name.to_owned(),
                to: Some(to.clone()),
                at,
                asked,
                error: None,
            });
            seen.switches = spec.switches;
        };
        if !self.say(id, write, Some(ResourceState::Degraded)).await {
            return false;
        }
        self.no_longer(id, LOST);
        lock(&self.0.troubles).remove(&id);
        self.publish(
            Severity::Critical,
            format!(
                "the database {} is lost on {name}: its copy of {to} takes its place; what was \
                 written in the last instants may be missing",
                resource.name
            ),
        );
        self.0.asked.notify_one();
        true
    }

    /// Has a copy take the place of one that runs on `host`, all of it
    /// there; false: it stays, and is to be started again.
    pub(crate) async fn hand_over(
        &self,
        host: &dyn DatabaseHost,
        resource: &Resource,
        spec: &DatabaseSpec,
        seen: &mut DatabaseSeen,
    ) -> bool {
        let id = resource.id;
        let done = async {
            let mut now = spec.clone();
            // One may have just started again.
            let until = Instant::now() + LAST;
            let to = loop {
                let mut there = There::new();
                for (name, host) in self.hosts() {
                    if spec.seen.standbys.contains_key(&name) {
                        there.insert(name, host.databases().await);
                    }
                }
                for (name, standby) in &mut now.seen.standbys {
                    let status = status(&there, name, id);
                    standby.follows = status.and_then(|it| it.follows).unwrap_or_default();
                }
                if let Some(to) = heir(&now, &there, spec.switch_to.as_deref(), false) {
                    break to;
                }
                if Instant::now() > until {
                    return Err(HostrixError::Conflict(
                        "no copy follows it closely enough for now".into(),
                    ));
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            };
            let heir = self.host(&to)?;
            let end = host.hold(id).await?;
            let until = Instant::now() + LAST;
            while let Some(end) = end {
                let all = heir.databases().await?;
                let its = all.into_iter().find(|status| status.id == id);
                let at = its.and_then(|it| it.follows).and_then(|it| it.position);
                if at.is_some_and(|at| at >= end) {
                    break;
                }
                if Instant::now() > until {
                    return Err(HostrixError::Timeout(format!(
                        "the copy of {to} did not have all of it in time"
                    )));
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            HostrixResult::Ok(to)
        }
        .await;
        // Written to no more there, or as before once started again.
        let stopped = host.stop(id, GRACE_SECS).await;
        let from = seen.host.clone().unwrap_or_default();
        let (to, error) = match done.and_then(|to| stopped.map(|()| to)) {
            Ok(to) => (Some(to), None),
            Err(error) => (None, Some(error.to_string())),
        };
        let name = &resource.name;
        match (&to, &error) {
            (Some(to), _) => self.publish(
                Severity::Info,
                format!("the database {name} goes from {from} to {to}, with all it holds"),
            ),
            (None, error) => self.publish(
                Severity::Warning,
                format!(
                    "the database {name} stays on {from}: {}",
                    error.as_deref().unwrap_or_default()
                ),
            ),
        }
        if let Some(to) = &to {
            moved(seen, to);
        }
        seen.switched = Some(DatabaseSwitched {
            from,
            asked: true,
            at: self.0.parts.clock.now(),
            error,
            to: to.clone(),
        });
        to.is_some()
    }

    /// Takes away the copies of what there is no more, or that are asked no
    /// more.
    pub(crate) fn tidy(&self, all: &[Resource], there: &There, doing: &mut JoinSet<()>) {
        for (name, has) in there {
            for one in has.iter().flatten().filter(|one| one.follows.is_some()) {
                let of = all.iter().find(|of| of.id == one.id);
                let seen = of.and_then(|of| of.spec::<DatabaseSpec>().ok());
                let kept = seen.is_some_and(|spec| {
                    spec.seen.host.as_ref() == Some(name) || spec.seen.standbys.contains_key(name)
                });
                let Ok(host) = self.host(name) else { continue };
                if kept {
                    continue;
                }
                let (id, name) = (one.id, name.clone());
                doing.spawn(async move {
                    match host.remove(id).await {
                        Ok(()) => tracing::info!(%id, host = %name, "a copy asked no more is gone"),
                        Err(error) => tracing::warn!(%id, host = %name, %error, "not removed"),
                    }
                });
            }
        }
    }

    /// Looks after the copies that follow one, in `doing`.
    pub(crate) fn stand(
        &self,
        resource: &Resource,
        spec: &DatabaseSpec,
        there: &There,
        free: &mut BTreeMap<String, Capacity>,
        doing: &mut JoinSet<()>,
    ) {
        let id = resource.id;
        let live = matches!(
            resource.state,
            ResourceState::Active | ResourceState::Degraded
        );
        if !live || (spec.standbys == 0 && spec.seen.standbys.is_empty()) {
            return;
        }
        let leads = spec.seen.host.as_deref().and_then(|name| {
            let status = status(there, name, id)?;
            let leads = status.state == DatabaseState::Ready && status.follows.is_none();
            leads.then_some((name.to_owned(), status))
        });
        let mut wanted = spec.seen.standbys.clone();
        while wanted.len() > spec.standbys as usize {
            // Those that serve the least first.
            let least = wanted
                .iter()
                .max_by_key(|(_, it)| (!it.follows.whole, it.follows.behind_secs, it.nth));
            let Some(name) = least.map(|(name, _)| name.clone()) else {
                break;
            };
            wanted.remove(&name);
        }
        let mut room = true;
        while wanted.len() < spec.standbys as usize {
            let fits = free.iter().filter_map(|(name, free)| {
                let other = spec.seen.host.as_ref() != Some(name) && !wanted.contains_key(name);
                let left = free.less(&resource.capacity).filter(|_| other)?;
                Some((left.memory_mib, name.clone(), left))
            });
            let Some((_, name, left)) = fits.max_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)))
            else {
                room = false;
                break;
            };
            free.insert(name.clone(), left);
            let taken: Vec<u32> = wanted.values().map(|it| it.nth).collect();
            let nth = (1..).find(|nth| !taken.contains(nth)).unwrap_or(1);
            let standby = DatabaseStandby {
                nth,
                ..DatabaseStandby::default()
            };
            wanted.insert(name, standby);
        }
        if room {
            self.calm(id, "standby", || {
                format!("the database {} has a server for each copy", resource.name)
            });
        } else {
            self.alert(id, "standby", Severity::Warning, || {
                format!(
                    "no other server has room for a copy that follows the database {}: it waits",
                    resource.name
                )
            });
        }
        if !lock(&self.0.standing).insert(id) {
            return;
        }
        let its: BTreeMap<String, Option<DatabaseStatus>> = wanted
            .keys()
            .filter(|name| there.get(*name).is_some_and(Result::is_ok))
            .map(|name| (name.clone(), status(there, name, id)))
            .collect();
        let (this, resource, spec) = (self.clone(), resource.clone(), spec.clone());
        doing.spawn(async move {
            this.follow(&resource, &spec, wanted, its, leads).await;
            lock(&this.0.standing).remove(&id);
        });
    }

    async fn follow(
        &self,
        resource: &Resource,
        spec: &DatabaseSpec,
        mut wanted: BTreeMap<String, DatabaseStandby>,
        its: BTreeMap<String, Option<DatabaseStatus>>,
        leads: Option<(String, DatabaseStatus)>,
    ) {
        let id = resource.id;
        // Written before anything is made there.
        if !wanted.keys().eq(spec.seen.standbys.keys())
            && !self.stands(id, spec, &wanted, None).await
        {
            return;
        }
        let now = self.0.parts.clock.now();
        for (name, standby) in &mut wanted {
            let before = standby.clone();
            let Some(status) = its.get(name) else {
                standby.follows.behind_secs = None;
                standby.note = Some(format!("{name} does not answer"));
                continue;
            };
            standby.follows = status
                .as_ref()
                .and_then(|it| it.follows)
                .unwrap_or_default();
            standby.follows.position = None;
            standby.note = None;
            let Ok(host) = self.host(name) else { continue };
            if spec.power == Power::Off {
                if status
                    .as_ref()
                    .is_some_and(|it| it.state != DatabaseState::Stopped)
                    && let Err(error) = host.stop(id, GRACE_SECS).await
                {
                    standby.note = Some(error.to_string());
                }
                continue;
            }
            // Nothing to follow for now: what was known of it before says
            // whether it can take its place.
            let Some((leader, leads)) = &leads else {
                *standby = before;
                continue;
            };
            let cut = standby.follows.behind_secs.is_none();
            if cut && standby.follows.whole {
                if self.for_how_long(id, name) > CUT {
                    self.no_longer(id, name);
                    standby.again += 1;
                } else if self.for_how_long(id, name) < SURE {
                    // The other may have just been lost.
                    standby.follows = before.follows;
                }
            } else {
                self.no_longer(id, name);
            }
            let done = async {
                let mut plan = self.plan(resource, spec).await?;
                plan.password = self.password(id, spec.seen.password).await?;
                plan.version.clone_from(&leads.version);
                if cut {
                    self.host(leader)?.lead(&plan).await?;
                }
                let source = DatabaseSource {
                    at: SocketAddr::from(([127, 0, 0, 1], leads.port)),
                    nth: standby.nth,
                    mark: format!("{}.{}", spec.seen.epoch, standby.again),
                };
                host.follow(&plan, &source).await
            };
            if let Err(error) = done.await {
                standby.note = Some(error.to_string());
                tracing::warn!(database = %resource.name, host = %name, %error, "a copy does not follow");
            }
            if standby.note.is_none() {
                standby.note = match status.as_ref().map(|it| &it.state) {
                    Some(DatabaseState::Crashed(why)) => Some(why.clone()),
                    _ => None,
                };
            }
            // How it is changes all the time: written when it says more.
            let near = |it: &DatabaseStandby| it.follows.behind_secs.map(|secs| secs <= LATE);
            let same = near(&before) == near(standby)
                && before.follows.whole == standby.follows.whole
                && before.note == standby.note
                && before.again == standby.again;
            if same && before.at.is_some_and(|at| now - at < WRITTEN) {
                *standby = before;
            } else {
                standby.at = Some(now);
            }
        }
        self.stands(id, spec, &wanted, Some(&resource.name)).await;
    }

    /// Writes how the copies of one are, unless one of them took its place
    /// meanwhile; and says when none follows it.
    async fn stands(
        &self,
        id: ResourceId,
        spec: &DatabaseSpec,
        all: &BTreeMap<String, DatabaseStandby>,
        name: Option<&str>,
    ) -> bool {
        let write = |seen: &mut DatabaseSeen| {
            if seen.host == spec.seen.host {
                seen.standbys.clone_from(all);
            }
        };
        if let Some(name) = name.filter(|_| spec.power == Power::On && !all.is_empty()) {
            let near = |it: &DatabaseStandby| it.follows.behind_secs.is_some_and(|it| it <= LATE);
            let was = spec.seen.standbys.values().any(|it| it.follows.whole);
            if all.values().any(near) {
                self.calm(id, "follows", || {
                    format!("a copy follows the database {name} again")
                });
            } else if was {
                self.alert(id, "follows", Severity::Warning, || {
                    format!("no copy follows the database {name} closely: alone, it can be lost")
                });
            }
        }
        self.say(id, write, None).await
    }
}
