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
| Say what it is | `hostrix api PUT /v1/nodes/node-1/labels --data '{"labels":{"region":"eu"}}'` |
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
labels = { region = "eu" }   # optional: only the nodes labelled so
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

**What stays on the server**: the applications in a container (and so their
volumes), whose image is only there.

**What an application must not count on**, on a node: `localhost`. A database or
another application of the server is not there; the internal addresses of the
applications (`HOSTRIX_SERVICE_…`) are those of the server. Give it an address the node
reaches. HOSTRIX installs Node.js, Go, Rythme and Facile on a node by itself;
Python, Ruby, PHP, Java and .NET must be installed there, as on the server. Its
instances run as the user of the node, without a systemd service for each.
