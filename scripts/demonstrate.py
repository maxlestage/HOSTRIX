#!/usr/bin/env python3
"""The five demonstrations of HOSTRIX, on servers as one rents them (the cloud
images of Debian in virtual machines, QEMU), measured from outside while a
visitor never stops asking for the site.

    python3 scripts/demonstrate.py [--report FOLDER]

1. Everything from a phone: once HOSTRIX is installed, its first account, the
   repository chosen and the first deployment, in the dashboard, touched on a
   screen of a phone (scripts/demonstrate-phone.cjs). At the end, there too, the
   site is put back to its version before.
2. From GitHub to HTTPS: a push, and nothing else, puts a version online.
3. A new version without an interruption: no request of the visitor fails.
4. A machine lost: the site has an instance on each of two nodes; one of them
   is cut without a word, the site goes on, and has its two instances again.
5. A new server from a backup: the server is lost for good; another one, empty,
   is given its backup and its passphrase; the site, its variables and its node
   are there again.

GitHub is simulated (its API, and the repository on the server): a real one
would have to reach machines that have no address. So are the certificates:
from an authority of the server, not from Let's Encrypt.

Needs dist/ (scripts/package.sh), qemu-system-x86_64, qemu-img, ssh, git, node
with Playwright and its Chromium, and 8 GB of memory. With /dev/kvm, a few minutes; without, much longer.
"""

import argparse
import concurrent.futures
import contextlib
import http.client
import json
import os
import pathlib
import shutil
import subprocess
import sys
import threading
import time

from vps import (
    BASE, CONFIG, EMAIL, HOLDS, HOME, HOST, IMAGES, MOVE, ROOT, SHOP, WEBHOOKS, Owner, Trial, authority, committed,
    eventually, free_port, published, push, run, say, shop,
)

MANIFEST = """[app]
stack = "static"
mode = "native"
[build]
output = "."
[run]
command = "exec python3 server.py"
instances = {instances}
[health]
path = "/"
[placement]
nodes = {nodes}
"""

SERVER = '''import http.server, json, os, socket

class Answer(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = json.dumps({
            "version": %(version)d,
            "greeting": os.environ.get("GREETING"),
            "machine": socket.gethostname(),
        }).encode()
        self.send_response(200)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

http.server.ThreadingHTTPServer(("127.0.0.1", int(os.environ["PORT"])), Answer).serve_forever()
'''
BACKUPS = "/var/lib/hostrix/backups-of-the-server"


class Visitor:
    """Someone who asks for the site again and again, each time anew."""

    def __init__(self, machine, ca, every=0.05):
        self.machine, self.ca, self.every = machine, ca, every
        self.seen, self.over = [], threading.Event()
        self.threads = [threading.Thread(target=self._visit, daemon=True) for _ in range(4)]

    def _visit(self):
        while not self.over.wait(self.every * len(self.threads)):
            began, said = time.monotonic(), None
            with contextlib.suppress(OSError, http.client.HTTPException, ValueError):
                status, _, body = self.machine.request(SHOP, ca=self.ca)
                said = json.loads(body) if status == 200 else None
            self.seen.append((began, time.monotonic(), said))

    def __enter__(self):
        for thread in self.threads:
            thread.start()
        return self

    def __exit__(self, *_):
        self.over.set()
        for thread in self.threads:
            thread.join(60)

    def since(self, when):
        return [one for one in list(self.seen) if one[0] >= when]

    def tally(self, since=0.0):
        """How many requests, how many failed, the longest time without an
        answer (seconds)."""
        seen = self.since(since)
        answered = sorted(end for _, end, said in seen if said)
        start = min((began for began, _, _ in seen), default=0)
        gap = max((b - a for a, b in zip([start, *answered], answered)), default=0)
        return len(seen), sum(said is None for _, _, said in seen), gap


class Report:
    def __init__(self):
        self.lines = []

    def __call__(self, title, *facts):
        say(title)
        self.lines.append(f"### {title}\n")
        for fact in facts:
            print(f"         {fact}", flush=True)
            self.lines.append(f"- {fact}")
        self.lines.append("")


def phone(what, machine, pictures, *more):
    """What a person does on a phone, `what` of scripts/demonstrate-phone.cjs."""
    done = subprocess.run(
        ["node", str(ROOT / "scripts/demonstrate-phone.cjs"), what, str(machine.ports[443]), str(pictures), *more],
        # The names of the trial are on this machine: no proxy leads there.
        env={**os.environ, "PATIENCE": str(machine.patience(1)),
             **{name: os.environ.get(name, "") + ",.example.test" for name in ("NO_PROXY", "no_proxy")}},
        timeout=machine.patience(300), check=False)
    if done.returncode != 0:
        sys.exit(f"the phone: {what} failed, see {pictures}")


def files(version, instances=1, nodes=False):
    return {
        "hostrix.toml": MANIFEST.format(instances=instances, nodes=str(nodes).lower()),
        "server.py": SERVER % {"version": version},
    }


def release(trial, owner, version, machines=None, **given):
    """Commits a version and pushes it, as its author would; when that was.
    `machines`: the servers that read the repository, when there are several."""
    commit = committed(trial.work / "shop", f"Version {version}", files(version, **given))
    bare = trial.work / f"git-{version}"
    run("git", "clone", "-q", "--bare", str(trial.work / "shop"), str(bare / "acme/shop.git"))
    for machine in machines or [owner.machine]:
        machine.copy(bare, f"/root/git-{version}")
        machine.sh(f"rm -rf /srv/git && mv /root/git-{version} /srv/git")
    # What GitHub has from now on.
    shutil.rmtree(trial.work / "git", ignore_errors=True)
    bare.rename(trial.work / "git")
    began = time.monotonic()
    push(owner, commit)
    return began


def configured(machine):
    """What the owner writes once in the configuration."""
    machine.sh(CONFIG.format(base=BASE, webhooks=WEBHOOKS))
    machine.sh(f"""
file=/etc/hostrix/hostrix.toml
sed -i -e 's|^\\[cluster\\]$|&\\nlisten = "0.0.0.0:7443"|' -e 's|^\\[backups\\]$|&\\ndir = "{BACKUPS}"|' \\
  -e 's|^open_tcp = .*|open_tcp = [7443]|' "$file"
grep -q '^listen = "0.0.0.0:7443"' "$file" && grep -q '^dir = "{BACKUPS}"' "$file" && grep -q '^open_tcp = .7443' "$file"
echo 'HOSTRIX_BACKUPS__PASSPHRASE={MOVE}' >> /etc/hostrix/hostrix.env
# The firewall the server had already (docs/en/servers.md).
ufw allow 7443/tcp >/dev/null
""")


def node(trial, owner, name, control):
    """A machine made a node, as docs/en/servers.md says."""
    machine = trial.machine(name, "debian-13", github=False)
    ticket = trial.work / f"{name}.json"
    ticket.write_text(json.dumps(owner.call("POST", "/v1/nodes", {"name": name})))
    machine.copy(ticket, "/root/node.json")
    ticket.unlink()
    machine.sh(f"""
cd /root/dist && tar -xzf {trial.archive.name} && cd {trial.archive.name.removesuffix(".tar.gz")}
useradd --system --home-dir /var/lib/hostrix-node --create-home hostrix
install -m 0755 hostrix-node /usr/local/bin/
install -m 0644 hostrix-node.service /etc/systemd/system/
install -d -m 0750 -g hostrix /etc/hostrix
install -m 0640 -g hostrix /root/node.json /etc/hostrix/node.json && rm /root/node.json
cat > /etc/hostrix/node.env <<END
HOSTRIX_NODE_ENROLLMENT=/etc/hostrix/node.json
HOSTRIX_NODE_CONTROL={control}
END
systemctl daemon-reload && systemctl enable --now hostrix-node
""")
    return machine


def nodes(owner):
    return {one["name"]: one for one in owner.call("GET", "/v1/nodes")}


def where(visitor, since):
    """The machines that answered since then."""
    return {said["machine"] for _, _, said in visitor.since(since) if said}


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--images", type=pathlib.Path, default=pathlib.Path.home() / ".cache/hostrix-images")
    parser.add_argument("--report", type=pathlib.Path, default=ROOT / "dist/demonstrations",
                        help="the folder of what was measured, in Markdown, and of the pictures of the phone")
    parser.add_argument("--keep", action="store_true", help="leave the machines and their folder at a failure")
    given = parser.parse_args()
    report = Report()
    given.report.mkdir(parents=True, exist_ok=True)
    assert "debian-13" in IMAGES
    with Trial(given.images, keep=given.keep) as trial:
        say("the server" + (" (no /dev/kvm: slowly)" if trial.slow else ""))
        committed(trial.work / "shop", "Version 1", files(1))
        run("git", "clone", "-q", "--bare", str(trial.work / "shop"), str(trial.work / "git/acme/shop.git"))
        # The nodes call an address that will lead to the next server.
        control = free_port()
        server = trial.machine("server", "debian-13", {7443: control})
        began = time.monotonic()
        said = trial.install(server, f"HOSTRIX_START=0 HOSTRIX_DOMAIN={HOME} HOSTRIX_EMAIL={EMAIL}")
        assert f"https://{HOME}/#setup=" in said, said
        configured(server)
        trial.install(server)
        ca = authority(server)
        published(server, ca)
        installed = time.monotonic() - began

        link = server.sh("runuser -u hostrix -- /usr/local/bin/hostrixd --config /etc/hostrix/hostrix.toml "
                         "--setup-link 2>/dev/null | grep -o 'https://[^ ]*#setup=[^ ]*'").strip()
        began = time.monotonic()
        phone("first", server, given.report, link)
        shop(server, ca, {"version": 1})
        report("1. Everything from a phone",
               f"HOSTRIX installed on a bare Debian by one command, its dashboard in HTTPS: {installed:.0f} s",
               f"from the link of the installer to the site online, on the phone: {time.monotonic() - began:.0f} s "
               "(the account made, the repository chosen, the first deployment)")

        owner = Owner(server, ca)
        app = owner.call("GET", "/v1/apps")[0]["id"]
        owner.call("PATCH", f"/v1/apps/{app}/environments/production/variables", {"dotenv": "GREETING=hello\n"})
        began = release(trial, owner, 2)
        shop(server, ca, {"version": 2, "greeting": "hello"})
        report("2. From GitHub to HTTPS",
               f"from the push to the new version in HTTPS: {time.monotonic() - began:.0f} s, nothing done by hand")

        with Visitor(server, ca) as visitor:
            time.sleep(2)
            release(trial, owner, 3)
            shop(server, ca, {"version": 3})
            # The one before drains.
            time.sleep(server.patience(10))
        asked, failed, gap = visitor.tally()
        after = [said["version"] for _, _, said in sorted(visitor.seen)[-20:] if said]
        assert failed == 0, f"{failed} requests of {asked} failed"
        assert set(after) == {3}, after
        report("3. A new version without an interruption",
               f"{asked} requests while it was deployed, none failed",
               f"the longest time between two answers: {gap:.2f} s")

        with concurrent.futures.ThreadPoolExecutor() as pool:
            one, two = pool.map(lambda name: node(trial, owner, name, f"{HOST}:{control}"), ("node-1", "node-2"))
        eventually("the nodes", server.patience(60), lambda: all(
            found["state"] == "online" for found in nodes(owner).values()) or None)
        release(trial, owner, 4, instances=2, nodes=True)
        shop(server, ca, {"version": 4})
        eventually("an instance on each node", server.patience(60), lambda: all(
            found["instances"] == 1 for found in nodes(owner).values()) or None)
        with Visitor(server, ca) as visitor:
            time.sleep(server.patience(5))
            both = {machine.name.replace(".", "-") for machine in (one, two)}
            assert where(visitor, 0) >= both, (where(visitor, 0), both)
            lost = time.monotonic()
            one.lose()
            eventually("the node is said lost", server.patience(120), lambda: (
                nodes(owner)["node-1"]["state"] == "lost" or None))
            said_lost = time.monotonic() - lost
            eventually("two instances again", server.patience(120), lambda: (
                nodes(owner)["node-2"]["instances"] == 2 or None))
            again = time.monotonic() - lost
            time.sleep(server.patience(5))
        asked, failed, gap = visitor.tally(lost)
        late = visitor.since(lost + again)
        assert late and all(said for _, _, said in late), "requests fail once the two instances are back"
        assert gap < server.patience(15), f"no answer for {gap:.1f} s"
        report("4. A machine lost",
               f"one of the two nodes cut without a word; {asked} requests since, {failed} failed",
               f"the longest time without an answer: {gap:.1f} s",
               f"said lost after {said_lost:.0f} s, two instances again after {again:.0f} s")

        server.sh("systemctl stop hostrixd && runuser -u hostrix -- /usr/local/bin/hostrixd "
                  "--config /etc/hostrix/hostrix.toml --backup-now 2>&1; systemctl start hostrixd")
        shop(server, ca, {"version": 4})
        kept = trial.work / "backups"
        server.fetch(BACKUPS, kept)
        server.stop()
        one.stop()
        # The next one has the address of the one before.
        ports = {port: here for port, here in server.ports.items() if port != 22}
        new = trial.machine("new-server", "debian-13", ports)
        began = time.monotonic()
        trial.install(new, f"HOSTRIX_START=0 HOSTRIX_DOMAIN={HOME} HOSTRIX_EMAIL={EMAIL}")
        new.copy(kept, "/root/backups")
        new.sh(f"""
install -d -o hostrix -g hostrix -m 0700 {BACKUPS}
cp -r /root/backups/. {BACKUPS}/ && chown -R hostrix:hostrix {BACKUPS}
""")
        configured(new)
        name = new.sh("runuser -u hostrix -- /usr/local/bin/hostrixd "
                      "--config /etc/hostrix/hostrix.toml --list-backups 2>/dev/null | grep -o 'hostrix-[^ ]*hxb' | "
                      "head -n 1").strip()
        assert name, "no backup is listed on the new server"
        new.sh("runuser -u hostrix -- /usr/local/bin/hostrixd "
               f"--config /etc/hostrix/hostrix.toml --restore-backup {name} 2>&1")
        trial.install(new)
        ca = authority(new)
        published(new, ca)
        found = shop(new, ca, {"version": 4, "greeting": "hello"})
        restored = time.monotonic() - began
        print(new.sh(HOLDS))
        owner = Owner(new, ca)
        eventually("the node that is left", new.patience(90), lambda: (
            nodes(owner)["node-2"]["state"] == "online" or None))
        release(trial, owner, 5, instances=2, nodes=True)
        shop(new, ca, {"version": 5, "greeting": "hello"})
        report("5. A new server from a backup",
               f"from a bare Debian to the site in HTTPS, with its variables: {restored:.0f} s",
               f"it answered first from `{found['machine']}`; the node that was left came back by itself",
               "the next push is deployed there")
        began = time.monotonic()
        phone("back", new, given.report)
        shop(new, ca, {"version": 4})
        report("1. Everything from a phone, again",
               f"signed in, the site put back to its version before: {time.monotonic() - began:.0f} s")
    (given.report / "README.md").write_text("\n".join(report.lines))


if __name__ == "__main__":
    main()
