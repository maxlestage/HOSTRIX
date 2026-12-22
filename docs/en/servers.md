# Several servers

Two ways, and they do not do the same thing today:

| | What it gives |
| --- | --- |
| **Servers side by side** | Each with its own HOSTRIX, its applications, its backups; one command line and one phone for all |
| **A cluster** | One HOSTRIX that knows other machines, watches them and updates them. **It does not deploy on them yet** |

> **Where the cluster stands.** The instances of the applications all run on the
> machine of `hostrixd`. A node joins, is followed, says what it could take, is
> updated; no deployment is sent to it, and the proxy sends it no request.
> Losing the machine of `hostrixd` stops the applications: to be ready for that,
> [backups sent elsewhere](operations.md#backups) and a server to restore them on.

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
