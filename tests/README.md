# Tests

Workspace-level and cross-crate integration tests. Unit tests live inside each
crate's `tests/` module; this directory holds end-to-end scenarios that
exercise several crates together (e.g. build → deploy → health).

## The whole journey

`apps/hostrixd/tests/journey.rs`: the real hostrixd, driven from outside as its
owner and GitHub would: a Git repository served as a mirror and a stand-in for
the API of GitHub; a signed push; the build (in its sandbox), the deployment;
the site in HTTP and HTTPS (the server's own authority); a backup proved to
restore; the backup restored on a new server, where the site is built again
from its commit and answers again in HTTPS.

## Load and failures

- `crates/hostrix-proxy/src/tests.rs` (`under_load_every_request_is_answered`):
  64 clients at once through the proxy, more than it takes at once; every
  request answered by both instances in turn, p99 under 2 s.
- `apps/hostrixd/tests/restart.rs`: hostrixd restarted under continuous
  traffic, its port held by systemd (here, the test): no client refused.
- `apps/hostrixd/tests/failures.rs`:
  - the power cut: hostrixd killed (`SIGKILL`) four times while clients
    write; each time it starts again, its audit log intact, nothing it
    acknowledged lost;
  - the full disk: its data on a 32 MiB disk filled up (in a mount namespace
    of its own), writes refused with `507 storage_full`, hostrixd still up;
    room made, it writes again; restarted, everything acknowledged is there.
    Skipped where no mount namespace can be made, unless `FAILURES_REQUIRED`
    is set (the CI).
- `crates/hostrix-firewall/src/tests.rs` (`the_kernel_takes_the_rules`): the
  firewall applied by the real kernel, in a network namespace of its own
  (`NFT_REQUIRED` in the CI).
- `scripts/test-install.sh`: the installer, the agent, the firewall and the move
  to another server, in containers of twelve Linux systems.
- `scripts/test-vps.py`: HOSTRIX on servers as one rents them, the cloud images
  of Debian, Ubuntu and AlmaLinux in virtual machines, their firewall on: the
  dashboard in HTTPS at its name, a push deployed with its variables, hostrixd
  killed, the machine restarted, everything moved to another Linux.

## Fuzzing

What comes from outside, given anything (`crates/hostrix-fuzz`): manifests
(read, checked, planned), GitHub deliveries (a wrong signature never
accepted; signed, any payload read), API requests (any route, method, query,
token, body: never an internal error, `500`). Two ways:

- `cargo test -p hostrix-fuzz` (stable): the seeds of
  `crates/hostrix-fuzz/seeds/`, then thousands of inputs derived from them,
  the same each time;
- `cargo +nightly fuzz run manifest` (or `webhook`, `api`) in `fuzz/`:
  libFuzzer, guided by what the code covers; a minute each in the CI.
