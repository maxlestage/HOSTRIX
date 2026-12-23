//! `hostrix machines`: virtual machines, opened by SSH.

use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use hostrix_sdk::Client;
use hostrix_sdk::models::{
    MachineHost, MachineImage, MachineSize, MachineSnapshot, NewMachine, VirtualMachine,
};

use crate::{Done, Failure, Out, or_dash, table};

/// The machines of an organisation, and what is asked of them.
#[derive(Debug, Args)]
#[group(skip)]
pub struct Machines {
    /// The organisation; not needed when you are in one only.
    #[arg(long, value_name = "ORGANISATION", global = true)]
    org: Option<String>,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// What machines are made from.
    Images,
    /// What runs them, and what is left of it.
    Hosts,
    /// Makes a machine: written now, there in a moment.
    Create {
        /// Its name, and its host name.
        name: String,
        /// One of `hostrix machines images`.
        #[arg(long)]
        image: String,
        /// Its processors.
        #[arg(long, default_value_t = 1)]
        cpus: u32,
        /// Its memory, in MiB.
        #[arg(long, value_name = "MIB", default_value_t = 1024)]
        memory: u64,
        /// Its disk, in MiB.
        #[arg(long, value_name = "MIB", default_value_t = 10_240)]
        disk: u64,
        /// A file of public SSH keys that open it (`~/.ssh/id_ed25519.pub`);
        /// may be repeated.
        #[arg(long = "key", value_name = "FILE", required = true)]
        keys: Vec<PathBuf>,
        /// A script it runs at its first start, or a `#cloud-config`.
        #[arg(long, value_name = "FILE")]
        setup: Option<PathBuf>,
        /// The host it is to be on, one of `hostrix machines hosts`. A
        /// provider's is paid for: a machine goes there only when it is said.
        #[arg(long, value_name = "NAME")]
        host: Option<String>,
    },
    /// Starts a machine.
    Start {
        /// Its name.
        name: String,
    },
    /// Stops a machine; its disk is kept.
    Stop {
        /// Its name.
        name: String,
    },
    /// Stops a machine then starts it.
    Restart {
        /// Its name.
        name: String,
    },
    /// Tries again what failed.
    Retry {
        /// Its name.
        name: String,
    },
    /// Gives a machine another size: it starts again with it. What is not
    /// said stays.
    Resize {
        /// Its name.
        name: String,
        /// Its processors.
        #[arg(long)]
        cpus: Option<u32>,
        /// Its memory, in MiB.
        #[arg(long, value_name = "MIB")]
        memory: Option<u64>,
        /// Its disk, in MiB: it only grows.
        #[arg(long, value_name = "MIB")]
        disk: Option<u64>,
    },
    /// What a machine takes of its server now.
    Usage {
        /// Its name.
        name: String,
    },
    /// Shows what the console of a machine says, as it says it; each line
    /// typed goes there. For the one SSH does not open. Ctrl-C leaves it.
    Console {
        /// Its name.
        name: String,
    },
    /// The snapshots of a machine.
    Snapshots {
        /// Its name.
        name: String,
    },
    /// Keeps the disk of a machine as it is now, beside it: to go back,
    /// never a backup.
    Snapshot {
        /// Its name.
        name: String,
        /// The name of the snapshot.
        snapshot: String,
    },
    /// Puts the disk of a machine back as it was: what it holds since is
    /// lost.
    Restore {
        /// Its name.
        name: String,
        /// The name of the snapshot.
        snapshot: String,
        /// The name of the machine again: nothing is lost without it.
        #[arg(long, value_name = "NAME")]
        confirm: String,
    },
    /// Lets a snapshot of a machine go.
    Forget {
        /// Its name.
        name: String,
        /// The name of the snapshot.
        snapshot: String,
    },
    /// Removes a machine and its disk: only a copy elsewhere stays, for a while.
    Remove {
        /// Its name.
        name: String,
        /// Its name again: nothing is removed without it.
        #[arg(long, value_name = "NAME")]
        confirm: String,
    },
}

fn read(file: &Path) -> Result<String, Failure> {
    std::fs::read_to_string(file).map_err(|e| Failure::usage(format!("{}: {e}", file.display())))
}

/// The organisation said, or the only one there is.
pub async fn organization(hostrix: &Client, said: Option<String>) -> Result<String, Failure> {
    if let Some(org) = said {
        return Ok(org);
    }
    let mut all = hostrix.organizations().await?;
    match (all.pop(), all.is_empty()) {
        (Some(one), true) => Ok(one.name),
        (None, _) => Err(Failure::usage(
            "it belongs to an organisation, and there is none: make one first",
        )),
        _ => Err(Failure::usage("which organisation? say it with --org")),
    }
}

/// Does what is asked.
pub async fn run(hostrix: &Client, out: &Out, asked: Machines) -> Done {
    match &asked.action {
        Some(Action::Images) => return out.show(&hostrix.machine_images().await?, |i| images(i)),
        Some(Action::Hosts) => return out.show(&hostrix.machine_hosts().await?, |h| hosts(h)),
        _ => {}
    }
    let org = organization(hostrix, asked.org).await?;
    let machine = match asked.action {
        None | Some(Action::Images | Action::Hosts) => {
            return out.show(&hostrix.machines(&org).await?, |all| machines(all));
        }
        Some(Action::Create {
            name,
            image,
            cpus,
            memory,
            disk,
            keys,
            setup,
            host,
        }) => {
            let mut all = Vec::new();
            for file in &keys {
                let text = read(file)?;
                let lines = text.lines().map(str::trim);
                let lines = lines.filter(|l| !l.is_empty() && !l.starts_with('#'));
                all.extend(lines.map(str::to_owned));
            }
            let new = NewMachine {
                name,
                image,
                size: MachineSize {
                    cpus,
                    memory_mib: memory,
                    disk_mib: disk,
                },
                keys: all,
                setup: setup.as_deref().map(read).transpose()?.unwrap_or_default(),
                host,
            };
            hostrix.create_machine(&org, &new).await?
        }
        Some(Action::Start { name }) => hostrix.ask_machine(&org, &name, "start").await?,
        Some(Action::Stop { name }) => hostrix.ask_machine(&org, &name, "stop").await?,
        Some(Action::Restart { name }) => hostrix.ask_machine(&org, &name, "restart").await?,
        Some(Action::Retry { name }) => hostrix.ask_machine(&org, &name, "retry").await?,
        Some(Action::Resize {
            name,
            cpus,
            memory,
            disk,
        }) => {
            let now = hostrix.machine(&org, &name).await?;
            let size = MachineSize {
                cpus: cpus.unwrap_or_else(|| {
                    u32::try_from(now.capacity.cpu_millis / 1000).unwrap_or(u32::MAX)
                }),
                memory_mib: memory.unwrap_or(now.capacity.memory_mib),
                disk_mib: disk.unwrap_or(now.capacity.disk_mib),
            };
            hostrix
                .resize_machine(&org, &name, size, Some(now.version))
                .await?
        }
        Some(Action::Usage { name }) => {
            let used = hostrix.machine_usage(&org, &name).await?;
            return out.show(&used, |used| {
                let (cpu, secs) = (used.cpu_percent, used.cpu_secs);
                format!(
                    "Processor: {cpu:.0} % of one, {secs:.0} s since it started\n\
                     Memory: {} MiB\nDisk, with its snapshots: {} MiB\n",
                    used.memory_bytes >> 20,
                    used.disk_bytes >> 20
                )
            });
        }
        Some(Action::Console { name }) => return console(hostrix, &org, &name).await,
        Some(Action::Snapshots { name }) => {
            let all = hostrix.machine_snapshots(&org, &name).await?;
            return out.show(&all, |all| snapshots(all, "machines"));
        }
        Some(Action::Snapshot { name, snapshot }) => {
            let all = hostrix.snapshot_machine(&org, &name, &snapshot).await?;
            return out.show(&all, |all| snapshots(all, "machines"));
        }
        Some(Action::Restore {
            name,
            snapshot,
            confirm,
        }) => {
            if name != confirm {
                return Err(Failure::usage(format!(
                    "nothing is put back: say --confirm {name}"
                )));
            }
            hostrix.restore_machine(&org, &name, &snapshot).await?;
            hostrix.machine(&org, &name).await?
        }
        Some(Action::Forget { name, snapshot }) => {
            hostrix
                .remove_machine_snapshot(&org, &name, &snapshot)
                .await?;
            let all = hostrix.machine_snapshots(&org, &name).await?;
            return out.show(&all, |all| snapshots(all, "machines"));
        }
        Some(Action::Remove { name, confirm }) => {
            if name != confirm {
                return Err(Failure::usage(format!(
                    "nothing is removed: say --confirm {name}"
                )));
            }
            let gone = hostrix.remove_machine(&org, &name).await?;
            return out.show(&gone, |m| format!("{} goes away with its disk.\n", m.name));
        }
    };
    out.show(&machine, |machine| {
        machines(std::slice::from_ref(machine)) + "Asked: `hostrix machines` says how far it is.\n"
    })
}

/// Shows the console until it is left, and types there each line given.
async fn console(hostrix: &Client, org: &str, name: &str) -> Done {
    use std::io::Write as _;
    use tokio::io::AsyncBufReadExt as _;

    let typed = tokio::spawn({
        let (hostrix, org, name) = (hostrix.clone(), org.to_owned(), name.to_owned());
        async move {
            let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let line = line + "\n";
                if let Err(error) = hostrix.type_on_machine(&org, &name, &line).await {
                    eprintln!("not typed: {error}");
                }
            }
        }
    });
    let mut after = 0;
    let ended = loop {
        match hostrix.machine_console(org, name, after).await {
            Ok(said) => {
                after = said.next;
                let mut out = std::io::stdout();
                // Read by nobody any more (`| head`): it is left.
                if out.write_all(said.text.as_bytes()).is_err() || out.flush().is_err() {
                    break Ok(());
                }
            }
            Err(error) => break Err(error.into()),
        }
    };
    typed.abort();
    ended
}

/// The snapshots of what `hostrix {of}` speaks of.
pub fn snapshots(all: &[MachineSnapshot], of: &str) -> String {
    if all.is_empty() {
        return format!("No snapshot: `hostrix {of} snapshot` takes one.\n");
    }
    let rows: Vec<Vec<String>> = all
        .iter()
        .map(|s| {
            let at = s.taken_at.format("%Y-%m-%d %H:%M UTC").to_string();
            vec![s.name.clone(), at]
        })
        .collect();
    table(&["NAME", "TAKEN"], &rows)
}

fn state(machine: &VirtualMachine) -> &str {
    match (machine.state.as_str(), machine.running) {
        ("active", true) => "runs",
        ("active", false) if machine.power == "off" => "stopped",
        ("active" | "pending", _) => "on its way",
        ("deleting", _) => "goes away",
        (other, _) => other,
    }
}

fn machines(all: &[VirtualMachine]) -> String {
    if all.is_empty() {
        return "No machine: `hostrix machines create` makes one.\n".into();
    }
    let rows: Vec<Vec<String>> = all
        .iter()
        .map(|m| {
            let user = m.user.as_deref().unwrap_or("root");
            let ssh = m.ssh.as_deref().and_then(|ssh| ssh.rsplit_once(':'));
            vec![
                m.name.clone(),
                state(m).to_owned(),
                m.image.clone(),
                (m.capacity.cpu_millis / 1000).to_string(),
                m.capacity.memory_mib.to_string(),
                m.capacity.disk_mib.to_string(),
                ssh.map_or_else(
                    || "-".into(),
                    |(host, port)| {
                        // ssh takes an address of IPv6 without brackets.
                        let host = host.trim_matches(['[', ']']);
                        format!("ssh -p {port} {user}@{host}")
                    },
                ),
                or_dash(m.note.as_deref()),
            ]
        })
        .collect();
    table(
        &[
            "NAME", "STATE", "IMAGE", "CPUS", "MIB", "DISK", "SSH", "NOTE",
        ],
        &rows,
    )
}

fn images(all: &[MachineImage]) -> String {
    let rows: Vec<Vec<String>> = all
        .iter()
        .map(|i| {
            vec![
                i.name.clone(),
                i.title.clone(),
                i.user.clone(),
                i.min_memory_mib.to_string(),
                i.min_disk_mib.to_string(),
            ]
        })
        .collect();
    table(
        &["NAME", "SYSTEM", "USER", "MIB, LEAST", "DISK, LEAST"],
        &rows,
    )
}

fn hosts(all: &[MachineHost]) -> String {
    let rows: Vec<Vec<String>> = all
        .iter()
        .map(|h| {
            let of = |used: u64, offers: Option<u64>| match offers {
                Some(offers) => format!("{used}/{offers}"),
                None => used.to_string(),
            };
            let offers = h.offers.as_ref();
            vec![
                h.name.clone(),
                match h.paid {
                    true => format!("{}, paid for", h.about),
                    false => h.about.clone(),
                },
                h.machines.to_string(),
                of(
                    h.used.cpu_millis / 1000,
                    offers.map(|o| o.cpu_millis / 1000),
                ),
                of(h.used.memory_mib, offers.map(|o| o.memory_mib)),
                of(h.used.disk_mib, offers.map(|o| o.disk_mib)),
                or_dash(h.trouble.as_deref()),
            ]
        })
        .collect();
    table(
        &["NAME", "WHAT", "MACHINES", "CPUS", "MIB", "DISK", "TROUBLE"],
        &rows,
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn each_machine_says_how_it_is_and_how_to_open_it() {
        let machine = |name: &str, state: &str, power: &str, running: bool| {
            let json = serde_json::json!({
                "id": "ins_1", "name": name, "image": "debian-13", "user": "debian",
                "state": state, "version": 1, "power": power, "running": running,
                "capacity": { "cpu_millis": 2000, "memory_mib": 2048, "disk_mib": 10240, "gpus": 0 },
                "ssh": running.then_some("[2001:db8::1]:42000"), "host": "server",
                "note": (state == "failed").then_some("its disk is lost"),
            });
            serde_json::from_value::<VirtualMachine>(json).unwrap()
        };
        let text = machines(&[
            machine("web", "active", "on", true),
            machine("old", "active", "off", false),
            machine("new", "pending", "on", false),
            machine("bad", "failed", "on", false),
        ]);
        let line = |name: &str| text.lines().find(|l| l.starts_with(name)).unwrap();
        assert!(line("web").contains("runs"), "{text}");
        assert!(
            line("web").contains("ssh -p 42000 debian@2001:db8::1"),
            "{text}"
        );
        assert!(line("old").contains("stopped"), "{text}");
        assert!(line("new").contains("on its way"), "{text}");
        assert!(
            line("bad").contains("failed") && line("bad").contains("lost"),
            "{text}"
        );
        assert!(machines(&[]).contains("create"));
    }
}
