//! Whether the server can take a deployment, checked before anything is
//! built: the disk, the memory of the new instances (they run beside the
//! old ones while the traffic switches), the ports. Short, a refusal says
//! what is missing and what to do, instead of a deployment failing halfway.

use hostrix_contracts::node::DataPlane;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_process::Ports;

/// What the server has now.
pub trait Room: Send + Sync + std::fmt::Debug {
    /// The free space of the disk holding the data, in MiB; `None` when unknown.
    fn free_disk_mib(&self) -> Option<u64>;
    /// The memory available, in MiB; `None` when unknown.
    fn available_memory_mib(&self) -> Option<u64>;
}

/// The memory counted for an instance that says none (`run.memory_mib`).
pub const DEFAULT_INSTANCE_MIB: u64 = 128;

/// The memory left over, beyond what the new instances need.
pub const MEMORY_MARGIN_MIB: u64 = 64;

/// What a deployment needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Needs {
    /// The instances of the new release.
    pub instances: u16,
    /// The memory of each, in MiB (`None`: [`DEFAULT_INSTANCE_MIB`]).
    pub memory_mib: Option<u32>,
    /// The free disk needed to build, in MiB.
    pub disk_mib: u64,
}

/// Where the ports of the instances are counted: a node, or its port book.
pub trait PortBook {
    /// Whether `wanted` ports are free.
    fn free_at_least(&self, wanted: usize) -> bool;
    /// The first and the last port.
    fn bounds(&self) -> (u16, u16);
}

impl PortBook for Ports {
    fn free_at_least(&self, wanted: usize) -> bool {
        Ports::free_at_least(self, wanted)
    }

    fn bounds(&self) -> (u16, u16) {
        (*self.range().start(), *self.range().end())
    }
}

/// The ports of a node, as a [`PortBook`].
pub struct NodePorts<'a>(pub &'a dyn DataPlane);

impl PortBook for NodePorts<'_> {
    fn free_at_least(&self, wanted: usize) -> bool {
        self.0.ports_free(wanted)
    }

    fn bounds(&self) -> (u16, u16) {
        self.0.port_range()
    }
}

/// Checks that `room` and `ports` can take `needs`: what was checked, in
/// words; or why not, and what to do.
pub fn check(room: &dyn Room, ports: &dyn PortBook, needs: Needs) -> HostrixResult<String> {
    let mut checked = Vec::new();
    if let Some(free) = room.free_disk_mib() {
        if free < needs.disk_mib {
            return Err(HostrixError::LimitExceeded(format!(
                "the disk is nearly full: {free} MiB free, at least {} MiB are kept to build \
                 (make room, or lower deployments.min_free_disk_mib)",
                needs.disk_mib
            )));
        }
        checked.push(format!("{free} MiB of disk free"));
    }
    let each = needs.memory_mib.map_or(DEFAULT_INSTANCE_MIB, u64::from);
    let memory = each * u64::from(needs.instances);
    if let Some(available) = room.available_memory_mib() {
        if available < memory + MEMORY_MARGIN_MIB {
            return Err(HostrixError::LimitExceeded(format!(
                "not enough memory: {} instance(s) of {each} MiB need {memory} MiB (and {MEMORY_MARGIN_MIB} \
                 MiB to spare), {available} MiB are available (stop an application, or lower \
                 run.memory_mib or run.instances in hostrix.toml)",
                needs.instances
            )));
        }
        checked.push(format!(
            "{memory} MiB of memory for {available} MiB available"
        ));
    }
    let wanted = usize::from(needs.instances);
    if !ports.free_at_least(wanted) {
        return Err(HostrixError::LimitExceeded(format!(
            "no port free for {wanted} instance(s) from {} to {} (widen proxy.app_port_start and \
             app_port_end)",
            ports.bounds().0,
            ports.bounds().1
        )));
    }
    checked.push(format!("{wanted} port(s) free"));
    Ok(checked.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hostrix_core::id::{AppId, InstanceId};

    #[derive(Debug)]
    struct Fixed(Option<u64>, Option<u64>);

    impl Room for Fixed {
        fn free_disk_mib(&self) -> Option<u64> {
            self.0
        }
        fn available_memory_mib(&self) -> Option<u64> {
            self.1
        }
    }

    fn ports(range: std::ops::RangeInclusive<u16>) -> Ports {
        Ports::with_probe(range, |_| true).unwrap()
    }

    #[test]
    fn a_deployment_the_server_can_take_goes_on() {
        let needs = Needs {
            instances: 2,
            memory_mib: Some(256),
            disk_mib: 1024,
        };
        let said = check(&Fixed(Some(5000), Some(2000)), &ports(41000..=41009), needs).unwrap();
        assert_eq!(
            said,
            "5000 MiB of disk free, 512 MiB of memory for 2000 MiB available, 2 port(s) free"
        );
        // Unknown, not refused.
        assert!(check(&Fixed(None, None), &ports(41000..=41009), needs).is_ok());
    }

    #[test]
    fn what_is_missing_is_said_with_what_to_do() {
        let needs = Needs {
            instances: 3,
            memory_mib: None,
            disk_mib: 1024,
        };
        let disk = check(&Fixed(Some(300), Some(9000)), &ports(41000..=41009), needs).unwrap_err();
        assert_eq!(disk.kind(), hostrix_core::ErrorKind::LimitExceeded);
        assert!(
            disk.to_string().contains("300 MiB free, at least 1024 MiB"),
            "{disk}"
        );

        // Three instances of 128 MiB (none said) and the margin: 448 MiB.
        let memory =
            check(&Fixed(Some(9000), Some(400)), &ports(41000..=41009), needs).unwrap_err();
        let text = memory.to_string();
        assert!(
            text.contains("3 instance(s) of 128 MiB need 384 MiB"),
            "{text}"
        );
        assert!(text.contains("400 MiB are available"), "{text}");
        assert!(check(&Fixed(Some(9000), Some(448)), &ports(41000..=41009), needs).is_ok());

        // Two ports for three instances.
        let few = ports(41000..=41001);
        let error = check(&Fixed(Some(9000), Some(9000)), &few, needs).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("no port free for 3 instance(s) from 41000 to 41001"),
            "{error}"
        );
        // Ports leased count as taken.
        let some = ports(41000..=41003);
        some.lease(AppId::new(), InstanceId::new()).unwrap();
        some.lease(AppId::new(), InstanceId::new()).unwrap();
        assert!(check(&Fixed(None, None), &some, needs).is_err());
        assert!(
            check(
                &Fixed(None, None),
                &some,
                Needs {
                    instances: 2,
                    ..needs
                }
            )
            .is_ok()
        );
    }
}
