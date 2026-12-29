# Several servers

Three ways, for three needs, and machines on one server:

| | What it gives |
| --- | --- |
| **Servers side by side** | Each with its own HOSTRIX, its applications, its backups; one command line and one phone for all |
| **A cluster** | One HOSTRIX that runs applications on other machines too, watches them and updates them |
| **[The Control Plane on several servers](#the-control-plane-on-several-servers)** | The same HOSTRIX on three machines: when one is lost, another goes on |
| **[Virtual machines](#virtual-machines)** | Systems of your own on the server, opened by SSH, beside the applications |

> **What a cluster is not.** The proxy, the database and the builds stay on the
> machine of `hostrixd`: losing a node moves its instances, losing that machine
> stops the sites, unless [others are ready to take
> over](#the-control-plane-on-several-servers). In any case, have [backups sent
> elsewhere](operations.md#backups).

## Servers side by side

Install HOSTRIX on each ([Installation](install.md)), then:

```sh
hostrix login https://hostrix.example.com --name paris
hostrix login https://hostrix.example.net --name madrid
hostrix --server madrid status
```

To share an application, deploy it on both and let your DNS choose; each has its
own database and files, which HOSTRIX does not copy from one to the other.

## A cluster

From the dashboard, from a phone too. HOSTRIX has to have an `https://` address
([a name, or that of the server](install.md)):

1. Page **Nodes** → *Have nodes*. HOSTRIX starts again with them.
2. *Add a machine*: its name, and whether it holds [copies of the databases](storage.md) too
   (Docker is then installed there, and half of the machine is given to them).
3. Run the line it gives on the new machine, as root: in the console of its provider, or
   as its start-up script when it is made (`cloud-init`). The page says when it is there.

The line works once, within an hour, and is worth a key: keep it for yourself. The machine
is new, with the same kind of processor as the server. Nothing is opened, neither on it nor
on the server: it calls it on port 443, over mutual TLS, and connects again by itself. With
`certificates = "local"`, the machine first has to trust the authority of the server
(`<data_dir>/ssl/local-authority.pem`).

From a terminal:

```sh
hostrix api POST /v1/nodes/invitations --data '{"name":"node-1"}'   # the line
hostrix nodes
```

| To | Command |
| --- | --- |
| Hold it out, before a stop | `hostrix api POST /v1/nodes/node-1/drain` |
| Take it back, also after it was lost | `hostrix api POST /v1/nodes/node-1/reintegrate` |
| Say what it is | `hostrix api PUT /v1/nodes/node-1/labels --data '{"labels":{"disk":"nvme"}}'` |
| Remove it | `hostrix api DELETE /v1/nodes/node-1` |

Its name may then be that of another machine, unless it kept the volume of an application.

A node not heard from for 30 seconds is lost: an alert says so. The
[updates](operations.md#updates) take the nodes one by one, before the server.
Settings: [`[cluster]`](configuration.md#cluster).

### Without an `https://` address

The nodes then connect to a port of their own. On the server, in `hostrix.toml`, then
restart hostrixd and `systemctl reload hostrix-agent`:

```toml
[cluster]
listen = "0.0.0.0:7443"

[firewall]
open_tcp = [7443]
```

The firewall the server had before HOSTRIX has to let it in too: `ufw allow 7443/tcp`, or
`firewall-cmd --permanent --add-port 7443/tcp && firewall-cmd --reload`.

1. Register the machine. What is answered is given **once** and holds its keys:

   ```sh
   hostrix api POST /v1/nodes --data '{"name":"node-1"}' > node.json
   ```
2. On the machine, with `hostrix-node` and its service from the archive of HOSTRIX, as
   root:

   ```sh
   useradd --system --home-dir /var/lib/hostrix-node --create-home hostrix
   install -m 0755 hostrix-node /usr/local/bin/
   install -m 0644 hostrix-node.service /etc/systemd/system/
   install -d -m 0750 -g hostrix /etc/hostrix
   install -m 0640 -g hostrix node.json /etc/hostrix/node.json
   cat > /etc/hostrix/node.env <<END
   HOSTRIX_NODE_ENROLLMENT=/etc/hostrix/node.json
   HOSTRIX_NODE_CONTROL=<the server>:7443
   END
   systemctl daemon-reload && systemctl enable --now hostrix-node
   ```

### An application on the nodes

In its *Settings*, *Where it runs* → *On the nodes too*, then a deployment. Or its
`hostrix.toml` asks for it; without this, it stays on the server:

```toml
[run]
instances = 2

[placement]
nodes = true
labels = { disk = "nvme" }  # optional: only the nodes labelled so
```

The build is done on the server; what it made is sent to each node, checked
against its digest, once per version. Each instance goes to the node that runs
the fewest of the application, then has the most memory left. The site keeps its
address: the proxy reaches the instances through the connections the nodes open,
over mutual TLS. Their logs, health and use are read as those of the others.

| When | What happens |
| --- | --- |
| No node can take it (none online, no room, no such label) | It runs on the server; the log of hostrixd says why |
| An instance crashes | It is started again, on a node chosen anew |
| A node is lost | Its instances start on the others, at the same addresses; back, it is told to stop those it kept, and takes nothing until reintegrated |
| hostrixd restarts | The nodes have 15 seconds to connect, then the applications start |
| The node is held out | What it runs stays until the next deployment |

### Choosing the region and the country, and keeping instances apart

```toml
[placement]
nodes = true
regions = ["paris", "lyon"]  # there and nowhere else, the preferred first
countries = ["FR"]           # its data stays in these countries
spread = "zone"              # node (the default), zone or region
```

- **`regions`**: the instances go to the first one that can take them; when none
  can, the start fails and says why. They come back to the server only when its
  region, `local`, is in the list.
- **`countries`**: the requests, the logs, the secrets and the builds go through
  the server, and a backup of the server holds the data of every application. So
  the country of the region `local` and that of each destination of
  [`[backups]`](configuration.md#backups) must be said and be in the list;
  otherwise the deployment is refused before the build. When a setting changes
  afterwards, a critical alert says so, but nothing is stopped or erased.
- **`spread`**: the instances first go where the application has the fewest: the
  region, then the zone, then the node.

The **Regions** page of the dashboard (or `hostrix regions`) makes the regions and
the zones, says where each node is, what it is made of and what it has free. A
region **drained** takes no instance, for the time of a maintenance. A region none
of whose nodes answers is **unreachable**: an alert says so, and its instances
start in another region allowed.

### Edges

A node can answer the visitors near it, on the ports of the web of its machine.
On that machine, already a node, as root:

```sh
install -m 0644 hostrix-edge.socket /etc/systemd/system/
cat >> /etc/hostrix/node.env <<END
HOSTRIX_NODE_EDGE_HTTP=[::]:80
HOSTRIX_NODE_EDGE_HTTPS=[::]:443
HOSTRIX_NODE_EDGE_CACHE_MIB=512
END
systemctl daemon-reload && systemctl stop hostrix-node
systemctl enable --now hostrix-edge.socket && systemctl start hostrix-node
```

It answers for the applications with [`[edge] nodes = true`](apps.md#before-the-application),
in the regions and the countries they accept (those of `[placement]` when `[edge]`
says none). For each request, it takes what its cache has; else an instance it runs
itself; else it asks the server, through the mutual TLS it opens.

- **Its settings come to it**: the domains, their limits, their certificates and
  each renewal, within a few seconds. It keeps them on its disk, readable by its
  account only.
- **A purge**, and so each deployment, reaches every edge before the command
  answers. An edge that is away takes those it missed when it is back; until then,
  it goes on giving what it kept.
- **Without the server**, it goes on with what it knows: its cache, the
  instances it runs.
- `hostrix edges`, and the Regions page: whether each is up to date, what it
  answered in the last hour, how fast, how much of it from its cache. `hostrix edge
  <app>` says it by region, for one application.

An edge has the private keys of the certificates of the domains it answers for:
make one only of a machine you trust as the server itself.

**Which edge a visitor reaches is up to the DNS**, not to HOSTRIX: give the domain
the address of the server and of its edges, by country or by region with a provider
of DNS that does it, or in turn otherwise. The certificates are still asked
by the server: Let's Encrypt may ask an edge, which passes it on.

### A whole server for each region

A node decides nothing: far from its server, it keeps what runs, no more. A region
that must live on its own has a HOSTRIX of its own, with its database, its proxy and
its nodes. A **global** server follows it and gives it orders.

1. On the global server, `[cluster] listen` is set, as for the nodes, and the region
   exists. Register the other server there:

   ```bash
   hostrix clusters paris --register france --save region.json
   ```

   The file holds a private key and is given **once**.
2. Put it on the server of the region (`install -m 0640 -g hostrix region.json
   /etc/hostrix/region.json`), delete the other copies, then in its `hostrix.toml`:

   ```toml
   [region]
   enrollment = "/etc/hostrix/region.json"
   control = "cloud.example.com:7443"
   ```

   Restart hostrixd there. It connects by itself: no port to open on its side.
3. `hostrix clusters paris` says what it runs and what happened there; the **Regions**
   page shows it too.

```bash
hostrix clusters paris --deploy shop --commit 1a2b3c4   # or --restart shop
hostrix clusters paris --scale shop --instances 3
hostrix clusters --uplink                               # seen from the region
```

**Cut off from the global server**, the server of the region goes on: its
applications serve, and are deployed there as before. Once back, it says what it
runs, then what happened (10,000 events kept at most), then gets the orders that
waited for it.

**An order is done at most once.** It is refused (`conflict`) when another commit
serves since it was given, and is no longer done past 24 hours (`valid_minutes` in
the API). With `orders = false`, the region is seen and does not obey.

`hostrix clusters paris --remove` cuts and refuses that server; what it runs goes on.

**What stays on the server**: the applications in a container (and so their
volumes), whose image is only there.

**What an application must not count on**, on a node: `localhost`. A database or
another application of the server is not there; the internal addresses of the
applications (`HOSTRIX_SERVICE_…`) are those of the server. Give it an address the node
reaches. HOSTRIX installs Node.js, Python, Go, Rust, Java, Maven, Gradle, .NET, Bun, Deno, Rythme
and Facile on a node by itself; Ruby and PHP must be installed there, as on the server.
Its instances run as the user of the node, without a systemd service for each.

## The Control Plane on several servers

So that losing the machine of `hostrixd` stops neither the administration nor the
applications of the nodes: three servers (or five) hold the same state, **one leads**,
the others wait. When it is lost, another one leads in about ten seconds.

| Servers | May be lost at once |
| --- | --- |
| 1 or 2 | None: with two, the one left cannot tell a loss from a cut, and waits |
| 3 | 1 |
| 5 | 2 |

1. Give the three the **same `hostrix.toml`** and the same `hostrix.env`, and open the
   port 7444 between them. On the first one, which may already have its data, add then
   restart hostrixd:

   ```toml
   [quorum]
   listen = "0.0.0.0:7444"
   name = "cloud-1"
   address = "cloud-1.example.com:7444"
   ```

2. Ask it for the ticket of each of the others. It holds a private key and is given
   **once**:

   ```bash
   hostrix quorum --add cloud-2 --address cloud-2.example.com:7444 --save cloud-2.json
   ```

3. On that server, empty of any data, put the ticket (`install -m 0640 -g hostrix
   cloud-2.json /etc/hostrix/quorum.json`), delete the other copies, write its own
   `name` and `address`, then `ticket = "/etc/hostrix/quorum.json"`, and start hostrixd.
4. `hostrix quorum`, or the **Regions** page, says who leads, who follows and how many
   more servers may be lost.

**Where to send the traffic.** Only the one that leads answers on 80 and 443; the others
close every connection at once. Put a TCP load balancer in front that checks
`https://<address of HOSTRIX>/health/leader` (200 on the one that leads), or change the
DNS. The nodes and the regions find it by themselves: give them the three addresses,
separated by commas (`HOSTRIX_NODE_CONTROL`, `[region] control`).

**What is kept.** A change asked by the API, the dashboard or the command line is
answered once a majority has it: it survives. What HOSTRIX does by itself (the end of a
deployment, events, measures) is sent every second: the last one may be lost. The
database, the secrets and the keys, the certificates and the plugins are on every
server, and the builds are copied there a few seconds after they are made; the logs, the
container images and the volumes stay where they were made.

> **Run the applications on the nodes or in the regions**, not on these servers: those
> of a lost server are lost with it. Those of the nodes go on while nobody leads; the
> server that takes over starts them again, without building them, and sends them the
> visitors. One whose build it does not have is built again from its commit.

**One that is lost, then comes back**, follows the others: it does not take the lead
again by itself. Another leads within twenty seconds. A frozen server (a virtual machine
that was paused, a disk that hangs) no longer leads, and stops when it wakes up rather
than answer in place of the new one.

**Before stopping the one that leads** (an update, a restart): `hostrix quorum --lead
cloud-2`. Stopped by systemd, it hands over by itself. Update the ones that wait first.

**To remove a server**: `hostrix quorum --remove cloud-3`. To bring it back, empty its
`/var/lib/hostrix`, then add it again with a new ticket.

**The others are lost for good?** The one left waits, on purpose. Make sure that the
others are off and will not come back, then:

```bash
systemctl stop hostrixd
runuser -u hostrix -- hostrixd --quorum-alone
systemctl start hostrixd
```

It goes on from what it has, and its orders outrank those of the servers before. Empty
the others before you add them again. When all are lost, restore [a
backup](operations.md#backups); those of the database are in one folder for each time a
server led (`leader-…`, the last one is the right one).

## Virtual machines

For what is not an application: a Linux of your own, opened by SSH, with its own
processors, memory and disk. HOSTRIX uses QEMU and KVM; it writes no hypervisor.

**What it takes**: `/dev/kvm` on the server. A dedicated server has it; a VPS has it only
when its provider allows nested virtualization (`ls /dev/kvm` says it). Then QEMU and
passt, installed by the installer with `HOSTRIX_MACHINES=1`, or by hand:

```bash
apt install qemu-system-x86 qemu-utils passt      # Debian, Ubuntu (ARM64: qemu-system-arm qemu-efi-aarch64)
usermod -aG kvm hostrix
```

In `/etc/hostrix/hostrix.toml`, say what the machines may take of the server, all
together, and leave the rest to the applications:

```toml
[compute]
enabled = true
cpus = 4
memory_mib = 8192
disk_mib = 102400
listen = "0.0.0.0"   # their SSH from everywhere; 127.0.0.1: from the server only
```

then `systemctl restart hostrix-machines hostrixd`. With the firewall of HOSTRIX on, open
the ports too: `open_tcp = [42000]` for the first machine, 42001 for the second.

Then, from the **Machines** page or a terminal:

```bash
hostrix machines images
hostrix machines create web --image debian-13 --cpus 2 --memory 2048 --disk 20480 --key ~/.ssh/id_ed25519.pub
hostrix machines                       # how they are, and the ssh command of each
hostrix machines resize web --memory 4096
hostrix machines stop web
hostrix machines usage web             # what it takes of the server now
hostrix machines console web           # when SSH does not open it; Ctrl-C to leave
hostrix machines snapshot web before   # its disk, as it is now
hostrix machines restore web before --confirm web
hostrix machines remove web --confirm web
```

What is good to know:

- **The images** are those the distributions publish (Debian, Ubuntu, AlmaLinux, Rocky
  Linux, Arch Linux), checked against the checksum they give. Add your own with
  `[[compute.images]]`.
- **A machine takes whole processors**, and all its machines together never more than
  `[compute]` gives: without room, a machine waits, and says it. `PUT
  /v1/organizations/:org/capacity` limits an organisation.
- **An update of HOSTRIX stops no machine**: they belong to a service of their own,
  `hostrix-machines`. Stopping that service, or the server, shuts them down properly;
  they start again with it.
- **They go out to the Internet; from outside, only their SSH answers.** They do not reach
  what listens on the `127.0.0.1` of the server, but they do reach its private networks, as
  it does: give machines only to people you trust there. For a site in a machine, use an SSH
  tunnel, or an application of HOSTRIX.
- **Their disks are copied elsewhere** each day, if `[copies]` says where:
  [Copies elsewhere](storage.md#copies-elsewhere). They are not in the backup of the server. They follow
  the server to [another VPS](install.md#moving-to-another-vps), without their snapshots, when
  it has the same architecture; `hostrixd` says those it leaves. Without its disk, a machine is said to have failed; it is never
  made again, empty, in silence.
- **The console** shows what the machine says as it starts, and takes what you type there. To
  sign in on it you need a password, and the images have none: set one beforehand, by SSH
  (`sudo passwd debian`). The last 64 KiB are kept while `hostrixd` runs; what is typed is
  never written in the audit log.
- **A snapshot** keeps the disk beside the disk (five at most): to go back after a try, never
  a backup, it goes away with the machine. Taken while it runs, it is the disk of a server
  whose power is cut. It is refused when less room is left than the disk takes already. Going
  back cuts the machine, and what its disk holds since is lost.
- **As microVMs** (`microvm = true` in `[compute]`), they have neither PCI bus nor screen: less
  of QEMU to attack from inside. They need KVM and x86_64, and are tried with Debian 13 only.
- **Without KVM, or for more room**, a machine can be a server of a provider: see below.
- Tried for real with a Debian 13 machine, on a server with Ubuntu 24.04 and x86_64. The
  other systems, the other images and ARM64 are not tried yet.

### Disks apart

What is to outlive a machine goes on a disk apart: one machine has it, then another, without
being stopped, and removing a machine does not remove it. On the **Machines** page, or:

```bash
hostrix disks create data --size 20480 --machine web
hostrix disks                                  # which there are, and where their machine finds them
hostrix disks grow data --size 40960            # its machine running or not
hostrix disks detach data                    # unmount it in the machine first
hostrix disks attach data other
hostrix disks snapshot data before
hostrix disks remove data --confirm data
```

In the machine, it is at `/dev/disk/by-id/virtio-data`, empty the first time:

```bash
sudo mkfs.ext4 /dev/disk/by-id/virtio-data
echo '/dev/disk/by-id/virtio-data /data ext4 defaults,nofail 0 2' | sudo tee -a /etc/fstab
sudo mkdir -p /data && sudo mount /data
```

- **One machine at a time**: a disk goes to another once the first has let it go. A machine
  has four at most, beside its own.
- **It grows while it is used**; then grow its file system in the machine
  (`sudo resize2fs /dev/disk/by-id/virtio-data`).
- **Its snapshots** take only what changes since. To go back to one, stop its machine or detach
  it. Like it, they stay on this server: they are no backup;
  its [copies elsewhere](storage.md#copies-elsewhere) are one.
- **A microVM** takes and leaves its disks as it starts again.
- It is on the same server as its machine, takes its part of what `[compute]` gives, counts in
  what the organisation may have, and follows the server to
  [another VPS](install.md#moving-to-another-vps), whatever its architecture, without its
  snapshots. The machines of a provider have none.

### Private networks

Machines of the same network reach each other by address and by name, away from the
internet, whatever their system. On the **Machines** page, or:

```bash
hostrix networks create office 10.1.0.0/16
hostrix networks group office data                    # who may talk to whom
hostrix networks allow office data tcp:5432 --with group:default
hostrix networks join office web
hostrix networks join office db --group data          # running or not
hostrix networks check office web db tcp:22           # what refuses it, if anything does
hostrix networks show office
```

From `web`, the other one is `db.internal`: `psql -h db.internal`.

- **The addresses** are yours to choose (10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16,
  100.64.0.0/10). Each machine keeps its own, given by HOSTRIX or asked for
  (`--address`). `hostrix networks subnet` splits them.
- **Groups** say what comes in and what goes out; the answers always pass. In `default`,
  the whole network comes in, and nothing else. A rule taken away
  stops what is under way.
- **A route** leads to addresses beyond, through one of the machines
  (`hostrix networks route office 192.168.7.0/24 gate`): a VPN of yours, for instance.
- **An entrance** lets the outside in: a port of the server, and one machine or a group
  behind it (`hostrix networks open office web 0.0.0.0:20080 80 --to group:web`). Each has
  its turn, those that no longer answer are left out until they do; `--from` says who may
  come in, `--udp` is for UDP. The machines see the address of their router, not that of
  the visitor. Say first where entrances may be: `entrances` in
  [`[compute]`](configuration.md#compute), then open the ports in the firewall.
  An address your provider gives you besides the first one works the same:
  `203.0.113.5:80`.
  What it carries is not read: HTTPS is the affair of the machines.
- **More names**: `hostrix networks name office api group:web` gives `api.internal`, all the
  machines of the group in turn; `api.example.com` works too, and is then this one for the
  machines of the network only.
- **Two networks never meet**, of the same organisation or not, and may have the same
  addresses. A machine cannot take the address or the name of another. It is in one
  network at a time.
- **Internet stays on its other card**: the private network carries nothing there.
  It is in IPv4, without broadcast.
- HOSTRIX carries the packets itself, without any privilege nor any rule in the kernel: it
  takes some of the processor when much goes through. While `hostrixd` starts again,
  what was sent is sent again by the machines; nothing is cut.
- The machines of a provider are not in it.
- Tried for real between two machines of Debian 13, Ubuntu 24.04 and AlmaLinux 10, on
  x86_64, without KVM: its speed on a real server is not measured yet.

### From a phone, or from another region

A phone, a computer or another network comes in a private network by WireGuard, from
anywhere. Say first where this server is found, in [`[compute]`](configuration.md#compute),
and open that port in the firewall, **in UDP**:

```toml
[compute]
vpn = "cloud.example.com:51820"
```

```bash
hostrix networks device office phone              # a code the phone scans
hostrix networks device office laptop --file laptop.conf
hostrix networks unlink office phone              # lost: out at once
```

- On the **Machines** page, « Let a device in » shows the same code, and saves the file
  when the phone is the one in your hand. WireGuard itself is the application to install.
- **The key of the device is made here, shown once and kept nowhere.** One made on the
  device stays there: give what it is known by with `--key`.
- The device is a member like the others: an address, a name (`phone.internal`), groups.
  Its rules apply, both ways. Only the network goes through the VPN, the rest of its
  internet does not.
- **Two regions, two servers**: each says what it is, and is told what the other one is.
  Nothing in it is a secret.

  ```bash
  paris$ hostrix networks link office             # says what to type in Tokyo
  tokyo$ hostrix networks link office paris 'KEY@paris.example.com:51820/10.1.0.0/16'
  ```

  Then the same from Tokyo to Paris. The two networks have different addresses. Machines
  reach each other by address once the rules let the other network in:
  `hostrix networks allow office default tcp:5432 --with 10.1.0.0/16`. For a name, give one
  to the address: `hostrix networks name office db-paris 10.1.0.3`. Each region keeps its
  rules, and goes on alone when the other one is away.
- Machines learn a new route within two minutes.
- The keys follow the server when it moves; when its name does not change, the devices
  notice nothing.
- Tried with the WireGuard of its authors, and between two networks, on one machine; never
  yet with a phone in hand, nor between two servers far apart.

### Machines at a provider

HOSTRIX can also ask a provider for a server and look after it as after the others: same
page, same commands. Hetzner Cloud is the one it knows.

```toml
[compute.providers.cloud]
kind = "hetzner"
location = "fsn1"
cpus = 8
memory_mib = 16384
disk_mib = 163840
```

Its token (of a project of its own, allowed to write) goes in `/etc/hostrix/hostrix.env`:
`HOSTRIX_COMPUTE__PROVIDERS__CLOUD__TOKEN=…`. With `cpus = 0` in `[compute]`, no machine is
made on this server: it needs neither KVM nor QEMU. Then:

```bash
hostrix machines hosts
hostrix machines create web --host cloud --image debian-13 --cpus 2 --memory 4096 --disk 40960 --key ~/.ssh/id_ed25519.pub
```

- **You pay the provider for each one until it is removed, even stopped.** So a machine goes
  there only when it is asked for by name, by someone who may change the settings
  (`manage_settings`), and all of them stay within what the section allows.
- The provider has sizes of its own: HOSTRIX takes the cheapest that has what you asked, so
  the machine may have more.
- A resized machine whose disk grew cannot go back to a smaller one: that is the provider's
  rule.
- Its SSH answers on port 22 of its own address, from everywhere: HOSTRIX puts no firewall in
  front of it.
- Its images are the provider's. Yours (`[[compute.images]]`) and Arch Linux are not there.
- Written from the API the provider publishes and tested against a copy of it; not yet tried
  with a real account. Try it with one small machine first, and look at its console.
