#!/usr/bin/env python3
"""The Control Plane on several servers, on servers as one rents them (the cloud
images of Debian in virtual machines, QEMU), measured from outside while a
visitor never stops asking for the site.

    python3 scripts/demonstrate-servers.py [--report FOLDER]

Three servers of HOSTRIX, two nodes that run the site, and in front a TCP load
balancer that only checks /health/leader, all set up as docs/en/servers.md says.

1. The server that leads is lost: cut without a word just after a change.
   Another one leads, with the change; the next push is deployed there.
2. It comes back: it no longer leads, follows the others, and the loss of one
   more is stood again.
3. The lead is handed over, as before an update.

What is simulated: see scripts/demonstrate.py. Needs dist/ (scripts/package.sh),
qemu-system-x86_64, qemu-img, ssh, git and 10 GB of memory.
"""

import argparse
import asyncio
import concurrent.futures
import contextlib
import http.client
import json
import pathlib
import threading
import time

from demonstrate import Report, Visitor, configured, files, node, nodes, release, where
from vps import EMAIL, HOME, HOST, PASSWORD, ROOT, Machine, Owner, Trial, authority, committed, eventually
from vps import free_port, run, say, shop

NAMES = ("cloud-1", "cloud-2", "cloud-3")


class Balancer(Machine):
    """The load balancer: carries each connection to the server that answers
    200 at /health/leader, asked each second; it knows nothing else."""

    def __init__(self, servers, ca):
        self.name, self.servers, self.ca, self.slow = "balancer", servers, ca, servers[0].slow
        self.ports = {443: free_port()}
        self.leader, self.carried = None, set()
        ready = threading.Event()
        threading.Thread(target=lambda: asyncio.run(self._serve(ready)), daemon=True).start()
        ready.wait(10)

    async def _serve(self, ready):
        async with await asyncio.start_server(self._carry, "127.0.0.1", self.ports[443]):
            ready.set()
            await asyncio.gather(*(self._check(server) for server in self.servers))

    async def _check(self, server):
        missed = 0
        while True:
            leads = False
            with contextlib.suppress(Exception):
                asked = asyncio.to_thread(server.request, HOME, "/health/leader", ca=self.ca)
                leads = (await asyncio.wait_for(asked, self.patience(2)))[0] == 200
            if leads and self.leader is not server:
                self.leader = server
                # Those of the one before go nowhere.
                for task in list(self.carried):
                    task.cancel()
            missed = 0 if leads else missed + 1
            # Once is a machine out of breath.
            if missed == 2 and self.leader is server:
                self.leader = None
            await asyncio.sleep(1)

    async def _carry(self, reader, writer):
        task = asyncio.current_task()
        self.carried.add(task)
        out = None
        try:
            if self.leader is None:
                return
            back, out = await asyncio.open_connection("127.0.0.1", self.leader.ports[443])

            async def pour(source, target):
                while data := await source.read(65536):
                    target.write(data)
                    await target.drain()
                target.write_eof()

            await asyncio.gather(pour(reader, out), pour(back, writer))
        except (OSError, asyncio.CancelledError):
            pass
        finally:
            self.carried.discard(task)
            for one in (writer, out):
                if one:
                    one.close()


def quorum(machine, name, address, ticket=""):
    """What each server says of itself, in the configuration they share."""
    machine.sh(f"""
file=/etc/hostrix/hostrix.toml
sed -i -e '/^\\[quorum\\]$/,/^\\[/{{/^\\(listen\\|name\\|address\\|ticket\\) = /d}}' "$file"
sed -i -e 's|^\\[quorum\\]$|&\\nlisten = "0.0.0.0:7444"\\nname = "{name}"\\naddress = "{address}"{ticket}|' \\
  -e 's|^open_tcp = .*|open_tcp = [7443, 7444]|' "$file"
grep -A4 '^\\[quorum\\]' "$file" | grep -q '^name = "{name}"'
ufw allow 7443/tcp >/dev/null && ufw allow 7444/tcp >/dev/null
""")


def join(trial, owner, first, server, name, address):
    """Makes `server` one more of the quorum, as docs/en/servers.md says."""
    ticket = trial.work / f"{name}.json"
    ticket.write_text(json.dumps(owner.call("POST", "/v1/quorum/servers", {"name": name, "address": address})))
    trial.install(server, "HOSTRIX_START=0")
    shared = trial.work / f"etc-{name}"
    shared.mkdir()
    for file in ("hostrix.toml", "hostrix.env", "github-app.pem"):
        first.fetch(f"/etc/hostrix/{file}", shared / file)
        server.copy(shared / file, f"/etc/hostrix/{file}")
        (shared / file).unlink()
    server.copy(ticket, "/root/quorum.json")
    ticket.unlink()
    server.sh("""
cd /etc/hostrix && chown root:hostrix hostrix.toml hostrix.env github-app.pem
chmod 0640 hostrix.toml hostrix.env github-app.pem
install -m 0640 -g hostrix /root/quorum.json /etc/hostrix/quorum.json && rm /root/quorum.json
""")
    quorum(server, name, address, '\\nticket = "/etc/hostrix/quorum.json"')
    trial.install(server)


def seen(owner):
    return owner.call("GET", "/v1/quorum")["quorum"]


def whole(owner, within):
    """Waits until the loss of one server is stood."""
    def stood():
        with contextlib.suppress(AssertionError):
            found = seen(owner)
            follow = all(one["votes"] and (one["behind"] or 0) < 64 for one in found["members"])
            return found if len(found["members"]) == 3 and follow and found["spare"] == 1 else None

    return eventually("the loss of one server is stood", within, stood)


def another(balancer, but, within):
    """The server that leads, once it is not `but`."""
    return eventually("another server leads", within, lambda: (
        balancer.leader if balancer.leader not in (None, but) else None))


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--images", type=pathlib.Path, default=pathlib.Path.home() / ".cache/hostrix-images")
    parser.add_argument("--report", type=pathlib.Path, default=ROOT / "dist/demonstrations",
                        help="the folder of what was measured, in Markdown")
    parser.add_argument("--keep", action="store_true", help="leave the machines and their folder at a failure")
    given = parser.parse_args()
    report = Report()
    given.report.mkdir(parents=True, exist_ok=True)
    with Trial(given.images, keep=given.keep) as trial, concurrent.futures.ThreadPoolExecutor() as pool:
        say("three servers" + (" (no /dev/kvm: slowly)" if trial.slow else ""))
        committed(trial.work / "shop", "Version 1", files(1, instances=2, nodes=True))
        run("git", "clone", "-q", "--bare", str(trial.work / "shop"), str(trial.work / "git/acme/shop.git"))
        trial.image("debian-13")
        ports = {name: {7443: free_port(), 7444: free_port()} for name in NAMES}
        servers = list(pool.map(lambda name: trial.machine(name, "debian-13", ports[name]), NAMES))
        address = {name: f"{HOST}:{ports[name][7444]}" for name in NAMES}
        first = servers[0]

        trial.install(first, f"HOSTRIX_START=0 HOSTRIX_DOMAIN={HOME} HOSTRIX_EMAIL={EMAIL} "
                             f"HOSTRIX_PASSWORD='{PASSWORD}'")
        configured(first)
        quorum(first, NAMES[0], address[NAMES[0]])
        trial.install(first)
        ca = authority(first)
        balancer = Balancer(servers, ca)
        eventually("the first server leads", first.patience(60), lambda: balancer.leader)
        owner = Owner(balancer, ca)
        began = time.monotonic()
        for server, name in list(zip(servers, NAMES))[1:]:
            join(trial, owner, first, server, name, address[name])
        fence = whole(owner, first.patience(120))["fence"]
        assert balancer.leader is first
        report("Three servers instead of one",
               f"two servers added to the one there was, its data on each: {time.monotonic() - began:.0f} s, "
               "the first one never stopped")

        control = ",".join(f"{HOST}:{ports[name][7443]}" for name in NAMES)
        list(pool.map(lambda name: node(trial, owner, name, control), ("node-1", "node-2")))
        online = lambda: all(one["state"] == "online" for one in nodes(owner).values()) or None  # noqa: E731
        eventually("the nodes", first.patience(60), online)
        app = owner.call("POST", "/v1/apps", {"name": "shop", "repository": "acme/shop", "branch": "main"})["id"]
        release(trial, owner, 2, machines=servers, instances=2, nodes=True)
        shop(balancer, ca, {"version": 2})
        eventually("an instance on each node", first.patience(60), lambda: all(
            one["instances"] == 1 for one in nodes(owner).values()) or None)
        # Copied to the others a few seconds after it is made.
        time.sleep(first.patience(10))

        with Visitor(balancer, ca) as visitor:
            time.sleep(first.patience(5))
            owner.call("PATCH", f"/v1/apps/{app}/environments/production/variables", {"dotenv": "GREETING=kept\n"})
            # On a machine that is out of breath, the lead may have moved.
            one = balancer.leader
            assert one and leads(one, ca), "nobody leads before the loss"
            lost = time.monotonic()
            one.lose()
            two = another(balancer, one, first.patience(60))
            led = time.monotonic() - lost
            assert led > 1, "the server cut was not the one that led"
            shop(balancer, ca, {"version": 2})
            # What the one before wrote says nothing: heard by this one.
            heard = {name: one["last_seen_at"] for name, one in nodes(owner).items()}
            eventually("the nodes found it", first.patience(90), lambda: online() and all(
                one["last_seen_at"] > heard[name] for name, one in nodes(owner).items()) or None)
            found = time.monotonic() - lost
            time.sleep(first.patience(10))
        asked, failed, gap = visitor.tally(lost)
        late = visitor.since(time.monotonic() - first.patience(10))
        assert late and all(said for _, _, said in late), "requests fail once another server leads"
        assert seen(owner)["fence"] > fence
        began = release(trial, owner, 3, machines=[other for other in servers if other is not one],
                        instances=2, nodes=True)
        shop(balancer, ca, {"version": 3, "greeting": "kept"})
        report("6. The server that leads is lost",
               f"cut without a word; another one leads after {led:.0f} s, found by the load balancer alone, "
               f"then by the two nodes, {found:.0f} s after the loss",
               f"the site, for a visitor who never stops: {gap:.1f} s without an answer ({failed} of {asked} requests)",
               "the change made just before the loss is there, and the session of the owner goes on",
               f"the next push is deployed by the new one: {time.monotonic() - began:.0f} s")

        began = time.monotonic()
        one.wake()
        whole(owner, first.patience(120))
        assert balancer.leader is two, "the one that came back leads"
        assert not leads(one, ca)
        report("7. It comes back",
               f"it no longer leads, follows the two others, and one more may be lost: {time.monotonic() - began:.0f} s")

        with Visitor(balancer, ca) as visitor:
            time.sleep(first.patience(3))
            began = time.monotonic()
            owner.call("POST", f"/v1/quorum/servers/{NAMES[servers.index(one)]}/lead")
            another(balancer, two, first.patience(60))
            assert balancer.leader is one
            shop(balancer, ca, {"version": 3})
            handed = time.monotonic() - began
            time.sleep(first.patience(10))
        asked, failed, gap = visitor.tally(began)
        whole(owner, first.patience(120))
        machines = {one.name.replace(".", "-") for one in trial.machines if one.name.startswith("node-")}
        assert where(visitor, began) == machines, (where(visitor, began), machines)
        report("8. The lead handed over, as before an update",
               f"the one chosen leads after {handed:.0f} s",
               f"the site: {gap:.1f} s without an answer ({failed} of {asked} requests)")
    (given.report / "SERVERS.md").write_text("\n".join(report.lines))


def leads(machine, ca):
    """Whether `machine` says that it leads; the others take no visitor."""
    try:
        return machine.request(HOME, "/health/leader", ca=ca)[0] == 200
    except (OSError, http.client.HTTPException):
        return False


if __name__ == "__main__":
    main()
