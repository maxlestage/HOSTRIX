//! The disks apart from the machines: made, given to one, taken back, given
//! to another, with what they hold.
//!
//! - **One machine at a time.** A disk goes to another machine once the
//!   first has let it go, never before.
//! - **It outlives its machine.** Removing a machine leaves its disks, which
//!   nobody has any more.
//! - **It stays on its host**: a machine of another host cannot have it.

use hostrix_contracts::cloud::{MAX_VOLUMES, VolumeSeen, VolumeSpec, VolumeStatus};

use super::*;

/// The least a disk has.
const MIN_MIB: u64 = 1024;
/// The longest name of a disk: what a machine reads of it.
const MAX_NAME: usize = 20;

/// A disk to make.
#[derive(Debug, Clone, Default)]
pub struct NewVolume {
    /// The organisation it belongs to.
    pub organization: Option<OrganizationId>,
    /// Its name.
    pub name: String,
    /// Its size.
    pub size_mib: u64,
}

/// What is asked of a disk there is.
#[derive(Debug, Clone, Copy)]
pub enum AskVolume<'a> {
    /// To go to a machine.
    Attach(&'a Resource),
    /// To leave the machine that has it.
    Detach,
    /// To be larger, even while a machine has it.
    Grow(u64),
    /// To be tried again, once it failed.
    Retry,
    /// To go away with what it holds.
    Remove,
}

fn disk(size_mib: u64) -> Capacity {
    Capacity {
        disk_mib: size_mib,
        ..Capacity::default()
    }
}

/// The host a disk is on, or is to be.
pub(super) fn host_of(volume: &Resource) -> Option<String> {
    volume.spec::<VolumeSpec>().ok().and_then(|s| s.seen.host)
}

/// What a disk takes of its host: until its new size is there, the larger.
pub(super) fn takes(volume: &Resource, there: &[VolumeStatus]) -> Capacity {
    let has = there.iter().find(|status| status.id == volume.id);
    disk(
        has.map_or(0, |status| status.size_mib)
            .max(volume.capacity.disk_mib),
    )
}

/// The disks `machine` is to have, when they are not those it has. One that
/// is not made yet, or that another machine still has, waits.
pub(super) fn to_plug(
    machine: ResourceId,
    volumes: &[Resource],
    there: &[VolumeStatus],
) -> Option<Vec<Plugged>> {
    let me = InstanceId::from_uuid(*machine.as_uuid());
    let wanted: Vec<Plugged> = volumes
        .iter()
        .filter(|volume| volume.state != ResourceState::Deleting)
        .filter(|volume| {
            let spec = volume.spec::<VolumeSpec>();
            spec.is_ok_and(|spec| spec.machine == Some(machine))
        })
        .filter(|volume| {
            let status = there.iter().find(|status| status.id == volume.id);
            status.is_some_and(|status| status.machine.is_none_or(|has| has == me))
        })
        .map(|volume| Plugged {
            id: volume.id,
            name: volume.name.clone(),
        })
        .collect();
    let has = there.iter().filter(|status| status.machine == Some(me));
    let has: HashSet<ResourceId> = has.map(|status| status.id).collect();
    let ids: HashSet<ResourceId> = wanted.iter().map(|volume| volume.id).collect();
    (has != ids).then_some(wanted)
}

impl Compute {
    /// The disks of an organisation; all of them without one.
    pub async fn volumes(&self, of: Option<OrganizationId>) -> HostrixResult<Vec<Resource>> {
        let filter = Filter {
            organization: of,
            ..Filter::kind(ResourceKind::Volume)
        };
        self.0.store.list(&filter).await
    }

    /// Makes a disk, empty: written now, there in a moment. For `machine`,
    /// it is on its host.
    pub async fn create_volume(
        &self,
        key: impl Into<String>,
        by: Option<UserId>,
        new: NewVolume,
        machine: Option<&Resource>,
    ) -> HostrixResult<Applied> {
        if new.name.len() > MAX_NAME {
            return Err(HostrixError::invalid(format!(
                "the name of a disk has {MAX_NAME} characters at most: its machine reads it"
            )));
        }
        let mut spec = VolumeSpec::default();
        let host = match machine {
            Some(machine) => {
                if machine.organization != new.organization {
                    return Err(HostrixError::not_found("machine", machine.id));
                }
                spec.machine = Some(machine.id);
                Some(self.may_have(machine, &spec).await?)
            }
            None => None,
        };
        self.holds(new.size_mib, host.as_deref()).await?;
        let mut resource = NewResource::new(ResourceKind::Volume, new.name)
            .pending()
            .taking(disk(new.size_mib))
            .spec(&spec)?;
        resource.organization = new.organization;
        let operation = Operation::create(key, resource).by(by);
        let made = self.0.store.apply(&operation).await?;
        self.0.asked.notify_one();
        Ok(made)
    }

    /// Whether a host can keep a disk of this size, empty: `on`, when it is
    /// chosen.
    async fn holds(&self, size_mib: u64, on: Option<&str>) -> HostrixResult<()> {
        if size_mib < MIN_MIB {
            return Err(HostrixError::invalid(format!(
                "a disk has {MIN_MIB} MiB at least"
            )));
        }
        let mut most = None;
        for (name, host) in &self.0.hosts {
            if !host.keeps_volumes() || on.is_some_and(|on| on != name) {
                continue;
            }
            // One that does not answer now may be large enough.
            let Ok(offers) = host.offers().await else {
                return Ok(());
            };
            if offers.disk_mib >= size_mib {
                return Ok(());
            }
            most = most.max(Some(offers.disk_mib));
        }
        Err(match most {
            Some(most) => HostrixError::LimitExceeded(format!(
                "no host gives that much: {most} MiB of disk at most"
            )),
            None => HostrixError::Unavailable("no host keeps disks apart from its machines".into()),
        })
    }

    /// Whether a machine may be given one more disk; the host it is on.
    async fn may_have(&self, machine: &Resource, volume: &VolumeSpec) -> HostrixResult<String> {
        let name = &machine.name;
        if [ResourceState::Failed, ResourceState::Deleting].contains(&machine.state) {
            return Err(HostrixError::Conflict(format!(
                "`{name}` is not there: it takes no disk"
            )));
        }
        let (host, _) = self.on(machine)?;
        let spec: MachineSpec = machine.spec()?;
        let on = spec.seen.host.unwrap_or_default();
        if !host.keeps_volumes() {
            return Err(HostrixError::invalid(format!(
                "{on} keeps no disk apart from its machines"
            )));
        }
        if volume.seen.host.as_ref().is_some_and(|there| *there != on) {
            return Err(HostrixError::Conflict(format!(
                "this disk is on another host than `{name}`"
            )));
        }
        let all = self.volumes(machine.organization).await?;
        let has = all.iter().filter(|volume| {
            let spec = volume.spec::<VolumeSpec>();
            spec.is_ok_and(|spec| spec.machine == Some(machine.id))
        });
        if has.count() >= MAX_VOLUMES {
            return Err(HostrixError::LimitExceeded(format!(
                "a machine has {MAX_VOLUMES} disks at most beside its own"
            )));
        }
        Ok(on)
    }

    /// Asks something of a disk; `expect`: the version it was decided on.
    pub async fn ask_volume(
        &self,
        key: impl Into<String>,
        by: Option<UserId>,
        volume: &Resource,
        expect: Option<u64>,
        ask: AskVolume<'_>,
    ) -> HostrixResult<Applied> {
        let id = volume.id;
        let expect = Some(expect.unwrap_or(volume.version));
        let mut spec: VolumeSpec = volume.spec()?;
        let mut capacity = None;
        let moved = |to| Change::Move { id, expect, to };
        let change = match ask {
            AskVolume::Remove if spec.machine.is_some() => {
                return Err(HostrixError::Conflict(format!(
                    "a machine has `{}`: detach it first",
                    volume.name
                )));
            }
            AskVolume::Remove => Some(moved(ResourceState::Deleting)),
            AskVolume::Retry => Some(moved(ResourceState::Pending)),
            AskVolume::Detach => {
                spec.machine = None;
                None
            }
            _ if volume.state == ResourceState::Failed => {
                return Err(HostrixError::Conflict(format!(
                    "`{}` failed: try it again, or remove it",
                    volume.name
                )));
            }
            AskVolume::Attach(machine) => {
                if machine.organization != volume.organization {
                    return Err(HostrixError::not_found("machine", machine.id));
                }
                match spec.machine {
                    Some(has) if has == machine.id => {}
                    Some(_) => {
                        return Err(HostrixError::Conflict(format!(
                            "another machine has `{}`: detach it first",
                            volume.name
                        )));
                    }
                    None => {
                        self.may_have(machine, &spec).await?;
                        spec.machine = Some(machine.id);
                    }
                }
                None
            }
            AskVolume::Grow(size_mib) => {
                self.holds(size_mib, spec.seen.host.as_deref()).await?;
                if size_mib < volume.capacity.disk_mib {
                    return Err(HostrixError::invalid(format!(
                        "a disk only grows: it has {} MiB",
                        volume.capacity.disk_mib
                    )));
                }
                capacity = Some(disk(size_mib));
                None
            }
        };
        let change = match change {
            Some(change) => change,
            None => Change::Update {
                id,
                expect,
                spec: Some(written(&spec)?),
                capacity,
            },
        };
        let operation = Operation::new(key, change).by(by);
        let done = self.0.store.apply(&operation).await?;
        let mut troubles = lock(&self.0.troubles);
        troubles.remove(&instance(volume));
        // Those that take it or let it go, whatever failed before.
        let before: VolumeSpec = volume.spec()?;
        let machines = [before.machine, before.seen.machine, spec.machine];
        for machine in machines.iter().flatten() {
            troubles.remove(&InstanceId::from_uuid(*machine.as_uuid()));
        }
        drop(troubles);
        self.0.asked.notify_one();
        Ok(done)
    }

    /// Begins, in `doing`, what is to be done to the disks themselves; it is
    /// with their machine that they are given and taken back.
    pub(super) async fn round_volumes(
        &self,
        volumes: &[Resource],
        machines: &[Resource],
        room: &mut Room,
        doing: &mut JoinSet<()>,
    ) {
        for volume in volumes {
            let key = instance(volume);
            let quiet = lock(&self.0.troubles)
                .get(&key)
                .is_some_and(|t| t.until > Instant::now());
            if quiet {
                continue;
            }
            let Some(busy) = self.take(key) else { continue };
            let spec: VolumeSpec = match volume.spec() {
                Ok(spec) => spec,
                Err(error) => {
                    tracing::error!(id = %volume.id, %error, "a disk does not read");
                    continue;
                }
            };
            let name = match spec.seen.host.clone() {
                Some(name) => name,
                None if volume.state == ResourceState::Deleting => {
                    self.forget(volume.id).await;
                    continue;
                }
                None if volume.state == ResourceState::Failed => continue,
                None => match self.place_volume(volume, &spec, machines, room).await {
                    Some(name) => name,
                    None => continue,
                },
            };
            let there = match (room.volumes.get(&name), self.0.hosts.get(&name)) {
                (Some(Ok(there)), Some(host)) => Ok((there, Arc::clone(host))),
                (Some(Err(error)), _) => Err(format!("{name}: {error}")),
                _ => Err(format!("it is on {name}, which is not one of the hosts")),
            };
            let (there, host) = match there {
                Ok(there) => there,
                Err(why) => {
                    let note = |seen: &mut VolumeSeen| seen.note = Some(why.clone());
                    self.say_volume(volume.id, note, Some(ResourceState::Unreachable))
                        .await;
                    continue;
                }
            };
            let status = there.iter().find(|s| s.id == volume.id).cloned();
            let full = room.full.contains(&name);
            // Its machine is gone: it is on its own again.
            let gone = spec.machine.is_some_and(|wanted| {
                let machine = machines.iter().find(|m| m.id == wanted);
                machine.is_none_or(|m| m.state == ResourceState::Deleting)
            });
            let (this, volume) = (self.clone(), volume.clone());
            doing.spawn(async move {
                let _busy = busy;
                if gone {
                    let free = |spec: &mut VolumeSpec| spec.machine = None;
                    this.write(volume.id, free, None).await;
                }
                this.care_volume(host, &volume, &spec, status, full).await;
            });
        }
    }

    /// Chooses the host of a disk, that of its machine or the one with the
    /// most room, and writes it before anything is made there.
    async fn place_volume(
        &self,
        volume: &Resource,
        spec: &VolumeSpec,
        machines: &[Resource],
        room: &mut Room,
    ) -> Option<String> {
        let of = spec.machine.and_then(|wanted| {
            let machine = machines.iter().find(|machine| machine.id == wanted)?;
            machine.spec::<MachineSpec>().ok()?.seen.host
        });
        let fits = room.free.iter().filter_map(|(name, free)| {
            let host = self.0.hosts.get(name)?;
            let may = host.keeps_volumes() && of.as_ref().is_none_or(|of| of == name);
            let left = free.less(&volume.capacity).filter(|_| may)?;
            Some((left.disk_mib, name.clone(), left))
        });
        let Some((_, name, left)) = fits.max_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1))) else {
            let why = "no host has room for it: it waits".to_owned();
            let note = |seen: &mut VolumeSeen| seen.note = Some(why.clone());
            self.say_volume(volume.id, note, None).await;
            return None;
        };
        let chosen = |seen: &mut VolumeSeen| {
            seen.host = Some(name.clone());
            seen.note = None;
        };
        if !self.say_volume(volume.id, chosen, None).await {
            return None;
        }
        room.free.insert(name.clone(), left);
        Some(name)
    }

    async fn care_volume(
        &self,
        host: Arc<dyn Hypervisor>,
        volume: &Resource,
        spec: &VolumeSpec,
        status: Option<VolumeStatus>,
        full: bool,
    ) {
        let (id, key) = (volume.id, instance(volume));
        let size = volume.capacity.disk_mib;
        let new = volume.state == ResourceState::Pending;
        let given = status.as_ref().map(|status| status.size_mib);
        let given = given.filter(|given| *given < size);
        let has = status.as_ref().and_then(|status| status.machine);
        if volume.state == ResourceState::Deleting {
            // Its machine lets it go first.
            if has.is_some() {
                return;
            }
            match host.remove_volume(id).await {
                Ok(()) => self.forget(id).await,
                Err(error) => {
                    self.trouble(key);
                    tracing::warn!(volume = %volume.name, %error, "not removed: tried again");
                }
            }
            return;
        }
        if volume.state == ResourceState::Failed {
            return;
        }
        let done = match &status {
            None if new => host.make_volume(id, size).await.map(|()| None),
            // Never made again, empty, without being asked to. Looked at
            // twice: what is said now is said for good.
            None => match host.volumes().await {
                Err(error) => Err(error),
                Ok(all) if all.iter().any(|v| v.id == id) => Err(HostrixError::Unavailable(
                    "its host no longer had it, then had it again".into(),
                )),
                Ok(_) => Err(HostrixError::not_found(
                    "disk",
                    format!("{} is no longer on its host", volume.name),
                )),
            },
            Some(there) if there.size_mib < size && full => {
                Ok(Some("its host has no room for its new size: it waits"))
            }
            Some(there) if there.size_mib < size => host.grow_volume(id, size).await.map(|()| None),
            Some(_) => Ok(None),
        };
        match done {
            Ok(note) => {
                self.recovered(key);
                let machine = has.map(ResourceId::from);
                let state = match note {
                    Some(_) => ResourceState::Degraded,
                    None => ResourceState::Active,
                };
                let seen = |seen: &mut VolumeSeen| {
                    seen.machine = machine;
                    seen.given_mib = given.filter(|_| note.is_some());
                    seen.note = note.map(str::to_owned);
                };
                self.say_volume(id, seen, Some(state)).await;
                // A machine may be waiting for it.
                if new && spec.machine.is_some() {
                    self.0.asked.notify_one();
                }
            }
            Err(error) => {
                let state = if is_final(&error) && (new || status.is_none()) {
                    Some(ResourceState::Failed)
                } else {
                    self.trouble(key);
                    (!new).then_some(ResourceState::Degraded)
                };
                tracing::warn!(volume = %volume.name, %error, "a disk is not as asked");
                let why = error.to_string();
                let note = |seen: &mut VolumeSeen| {
                    seen.note = Some(why.clone());
                    seen.given_mib = given;
                };
                self.say_volume(id, note, state).await;
            }
        }
    }

    async fn say_volume(
        &self,
        id: ResourceId,
        note: impl Fn(&mut VolumeSeen),
        to: Option<ResourceState>,
    ) -> bool {
        let seen = |spec: &mut VolumeSpec| note(&mut spec.seen);
        self.write(id, seen, to).await
    }
}
