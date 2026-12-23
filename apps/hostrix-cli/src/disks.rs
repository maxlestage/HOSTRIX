//! `hostrix disks`: disks apart from the machines, given to one then to
//! another.

use clap::{Args, Subcommand};
use hostrix_sdk::Client;
use hostrix_sdk::models::{Disk, NewDisk};

use crate::machines::{organization, snapshots};
use crate::{Done, Failure, Out, or_dash, table};

/// The disks of an organisation, and what is asked of them.
#[derive(Debug, Args)]
#[group(skip)]
pub struct Disks {
    /// The organisation; not needed when you are in one only.
    #[arg(long, value_name = "ORGANISATION", global = true)]
    org: Option<String>,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// Makes a disk, empty: written now, there in a moment.
    Create {
        /// Its name, which its machine reads: 20 characters at most.
        name: String,
        /// Its size, in MiB.
        #[arg(long, value_name = "MIB", default_value_t = 10_240)]
        size: u64,
        /// The machine it is for; on its own without it.
        #[arg(long, value_name = "MACHINE")]
        machine: Option<String>,
    },
    /// Gives a disk to a machine, without stopping it.
    Attach {
        /// Its name.
        name: String,
        /// The name of the machine.
        machine: String,
    },
    /// Takes a disk back from its machine: unmount it there first.
    Detach {
        /// Its name.
        name: String,
    },
    /// Makes a disk larger, its machine running or not: it never shrinks.
    Grow {
        /// Its name.
        name: String,
        /// Its new size, in MiB.
        #[arg(long, value_name = "MIB")]
        size: u64,
    },
    /// Tries again what failed.
    Retry {
        /// Its name.
        name: String,
    },
    /// The snapshots of a disk.
    Snapshots {
        /// Its name.
        name: String,
    },
    /// Keeps a disk as it is now, beside it: to go back, never a backup.
    Snapshot {
        /// Its name.
        name: String,
        /// The name of the snapshot.
        snapshot: String,
    },
    /// Puts a disk back as it was, its machine stopped: what it holds since
    /// is lost.
    Restore {
        /// Its name.
        name: String,
        /// The name of the snapshot.
        snapshot: String,
        /// The name of the disk again: nothing is lost without it.
        #[arg(long, value_name = "NAME")]
        confirm: String,
    },
    /// Lets a snapshot of a disk go.
    Forget {
        /// Its name.
        name: String,
        /// The name of the snapshot.
        snapshot: String,
    },
    /// Removes a disk and what it holds: only a copy elsewhere stays, for a while.
    Remove {
        /// Its name.
        name: String,
        /// Its name again: nothing is removed without it.
        #[arg(long, value_name = "NAME")]
        confirm: String,
    },
}

fn confirmed(name: &str, confirm: &str, what: &str) -> Result<(), Failure> {
    match name == confirm {
        true => Ok(()),
        false => Err(Failure::usage(format!(
            "nothing is {what}: say --confirm {name}"
        ))),
    }
}

/// Does what is asked.
pub async fn run(hostrix: &Client, out: &Out, asked: Disks) -> Done {
    let org = organization(hostrix, asked.org).await?;
    let disk = match asked.action {
        None => return out.show(&hostrix.disks(&org).await?, |all| disks(all)),
        Some(Action::Create {
            name,
            size,
            machine,
        }) => {
            let new = NewDisk {
                name,
                size_mib: size,
                machine,
            };
            hostrix.create_disk(&org, &new).await?
        }
        Some(Action::Attach { name, machine }) => {
            hostrix.attach_disk(&org, &name, &machine).await?
        }
        Some(Action::Detach { name }) => hostrix.detach_disk(&org, &name).await?,
        Some(Action::Grow { name, size }) => {
            let now = hostrix.disk(&org, &name).await?;
            hostrix
                .grow_disk(&org, &name, size, Some(now.version))
                .await?
        }
        Some(Action::Retry { name }) => hostrix.retry_disk(&org, &name).await?,
        Some(Action::Snapshots { name }) => {
            let all = hostrix.disk_snapshots(&org, &name).await?;
            return out.show(&all, |all| snapshots(all, "disks"));
        }
        Some(Action::Snapshot { name, snapshot }) => {
            let all = hostrix.snapshot_disk(&org, &name, &snapshot).await?;
            return out.show(&all, |all| snapshots(all, "disks"));
        }
        Some(Action::Restore {
            name,
            snapshot,
            confirm,
        }) => {
            confirmed(&name, &confirm, "put back")?;
            hostrix.restore_disk(&org, &name, &snapshot).await?;
            hostrix.disk(&org, &name).await?
        }
        Some(Action::Forget { name, snapshot }) => {
            hostrix.remove_disk_snapshot(&org, &name, &snapshot).await?;
            let all = hostrix.disk_snapshots(&org, &name).await?;
            return out.show(&all, |all| snapshots(all, "disks"));
        }
        Some(Action::Remove { name, confirm }) => {
            confirmed(&name, &confirm, "removed")?;
            let gone = hostrix.remove_disk(&org, &name).await?;
            return out.show(&gone, |disk| {
                format!("{} goes away with what it holds.\n", disk.name)
            });
        }
    };
    out.show(&disk, |disk| {
        disks(std::slice::from_ref(disk)) + "Asked: `hostrix disks` says how far it is.\n"
    })
}

fn disks(all: &[Disk]) -> String {
    if all.is_empty() {
        return "No disk: `hostrix disks create` makes one.\n".into();
    }
    let rows: Vec<Vec<String>> = all
        .iter()
        .map(|disk| {
            let device = match (disk.attached, &disk.machine) {
                (true, _) => disk.device.clone(),
                (false, Some(_)) => "on its way".into(),
                (false, None) => "-".into(),
            };
            vec![
                disk.name.clone(),
                match disk.state.as_str() {
                    "active" => "there".into(),
                    "pending" => "on its way".into(),
                    "deleting" => "goes away".into(),
                    other => other.into(),
                },
                disk.size_mib.to_string(),
                or_dash(disk.machine.as_deref()),
                device,
                or_dash(disk.note.as_deref()),
            ]
        })
        .collect();
    table(
        &["NAME", "STATE", "MIB", "MACHINE", "THERE AS", "NOTE"],
        &rows,
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn each_disk_says_which_machine_has_it_and_where() {
        let disk = |name: &str, machine: Option<&str>, attached: bool| {
            let json = serde_json::json!({
                "id": "vol_1", "name": name, "state": "active", "version": 1, "size_mib": 2048,
                "machine": machine, "attached": attached, "host": "server", "note": null,
                "device": format!("/dev/disk/by-id/virtio-{name}"),
            });
            serde_json::from_value::<Disk>(json).unwrap()
        };
        let text = disks(&[
            disk("data", Some("web"), true),
            disk("soon", Some("web"), false),
            disk("alone", None, false),
        ]);
        let line = |name: &str| text.lines().find(|l| l.starts_with(name)).unwrap();
        assert!(line("data").contains("/dev/disk/by-id/virtio-data"));
        assert!(line("soon").contains("on its way"), "{text}");
        assert!(!line("alone").contains("web") && !line("alone").contains("/dev"));
        assert!(disks(&[]).contains("create"));
        assert!(confirmed("data", "date", "removed").is_err());
    }
}
