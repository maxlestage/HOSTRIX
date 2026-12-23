# Several servers

Two ways, for two needs:

| | What it gives |
| --- | --- |
| **Servers side by side** | Each with its own HOSTRIX, its applications, its backups; one command line and one phone for all |
| **A cluster** | One HOSTRIX that runs applications on other machines too, watches them and updates them |

> **What a cluster is not.** The proxy, the database and the builds stay on the
> machine of `hostrixd`: losing a node moves its instances, losing that machine
> stops the sites. To be ready for that, [backups sent
> elsewhere](operations.md#backups) and a server to restore them on.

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

On the server, in `hostrix.toml`, then restart hostrixd and
`systemctl reload hostrix-agent`:

```toml
[cluster]
listen = "0.0.0.0:7443"

[firewall]
open_tcp = [7443]
```

1. Register the machine. What is answered is given **once** and holds its keys:

   ```sh
   hostrix api POST /v1/nodes --data '{"name":"node-1"}' > node.json
   ```
2. On the machine, of the same architecture, with `hostrix-node` and its service
   from the archive of HOSTRIX, as root:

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
3. `hostrix nodes` says `online`.

It opens no port: it dials out, over mutual TLS, and connects again by itself.

| To | Command |
| --- | --- |
| Hold it out, before a stop | `hostrix api POST /v1/nodes/node-1/drain` |
| Take it back, also after it was lost | `hostrix api POST /v1/nodes/node-1/reintegrate` |
| Say what it is | `hostrix api PUT /v1/nodes/node-1/labels --data '{"labels":{"disk":"nvme"}}'` |
| Revoke it, for good | `hostrix api DELETE /v1/nodes/node-1` |

A node not heard from for 30 seconds is lost: an alert says so. The
[updates](operations.md#updates) take the nodes one by one, before the server.
Settings: [`[cluster]`](configuration.md#cluster).

### An application on the nodes

Its `hostrix.toml` asks for it; without this, it stays on the server:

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
reaches. HOSTRIX installs Node.js, Go, Rythme and Facile on a node by itself;
Python, Ruby, PHP, Java and .NET must be installed there, as on the server. Its
instances run as the user of the node, without a systemd service for each.
