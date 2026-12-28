#!/usr/bin/env python3
"""The whole cloud, demonstrated on one machine, with real programs: an
organisation, its applications, databases, files, virtual machines and private
network, two regions, and the bill.

    scripts/package.sh
    python3 scripts/demonstrate-cloud.py [--report FOLDER]

Two hostrixd of the archive, on ports of this machine: the global one, and a
region of it. A stand-in answers for GitHub; the rest is real: Docker for the
databases, QEMU (KVM when there is one), git, and the builds. One step after
the other, each checked from outside then measured:

1. an organisation: what it may have, and nothing past it;
2. an application and its memory: two databases, one given to the application
   that counts its visits there, through its own address in HTTP;
3. a mistake undone: a table emptied, put back as it was a second before;
4. files: sent and read by a program that only knows a signed address;
5. two virtual machines in a private network: one answers the outside through
   an entrance, with what the other one says; the others are refused;
6. a region: deployed there from the global server, that is then killed: the
   region answers every request; started again, it has everything;
7. the bill, thing by thing.

Needs Docker, QEMU, passt, git and openssl. As someone who may use Docker and
/dev/kvm, never as root: the databases run as whoever runs hostrixd. In a temporary folder, removed at the end with what it started.
"""

import argparse
import datetime
import json
import os
import pathlib
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import urllib.error
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "scripts")]

import load  # noqa: E402
from load import CONFIG, EMAIL, PASSWORD, WEBHOOKS, GitHub, Load, Server, run  # noqa: E402
from vps import MANIFEST, eventually, say  # noqa: E402

KVM = os.access("/dev/kvm", os.R_OK | os.W_OK)
ORG = "/v1/organizations/acme"
CLUSTER = "127.0.0.1:16500"
OBJECTS = "127.0.0.1:16600"
ENTRANCE = "127.0.0.1:16700"
IMAGE = "debian-13"

GLOBAL = """
[cluster]
listen = "{cluster}"
heartbeat_timeout_secs = 15
[databases]
enabled = true
cpus = 2
memory_mib = 1024
disk_mib = 8192
port_start = 16800
port_end = 16819
[objects]
enabled = true
listen = "{objects}"
[compute]
enabled = true
cpus = 2
memory_mib = 2048
disk_mib = 16384
ssh_port_start = 16900
ssh_port_end = 16909
entrances = ["{entrance}"]
emulate = {emulate}
"""
REGION = """
[region]
enrollment = "{enrollment}"
control = "{cluster}"
"""

# Counts its visits in the database it was given; nothing but the standard library.
SHOP = '''import http.server, json, os, socket, urllib.parse

def visits():
    at = urllib.parse.urlsplit(os.environ.get("REDIS_URL", ""))
    if not at.hostname:
        return None
    with socket.create_connection((at.hostname, at.port), 5) as link:
        said = link.makefile("rwb")
        for words in (["AUTH", at.username, at.password], ["INCR", "visits"]):
            said.write(b"*%d\\r\\n" % len(words))
            for word in words:
                said.write(b"$%d\\r\\n%s\\r\\n" % (len(word), word.encode()))
            said.flush()
            answer = said.readline().decode().strip()
        return int(answer.removeprefix(":"))

class Answer(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        said = {"shop": "acme"} if self.path == "/health" else {"shop": "acme", "visits": visits()}
        body = json.dumps(said).encode()
        self.send_response(200)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

http.server.ThreadingHTTPServer(("127.0.0.1", int(os.environ["PORT"])), Answer).serve_forever()
'''

# What the machines do from their first start: `data` has something to say,
# `web` says it to the outside.
DATA = """#!/bin/sh
mkdir -p /srv/said && echo "from the private network" > /srv/said/index.html
systemd-run --unit said python3 -m http.server 8000 --directory /srv/said
"""
WEB = """#!/bin/sh
cat > /srv/web.py <<'EOF'
import http.server, urllib.request
class Answer(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        try:
            said = urllib.request.urlopen("http://data.internal:8000/", timeout=5).read()
        except OSError as error:
            said = repr(error).encode()
        self.send_response(200)
        self.end_headers()
        self.wfile.write(said)
http.server.ThreadingHTTPServer(("0.0.0.0", 80), Answer).serve_forever()
EOF
systemd-run --unit web python3 /srv/web.py
"""


def fetch(url, data=None, method=None):
    """Straight there, through no proxy: the status, and what it says."""
    asked = urllib.request.Request(url, data=data, method=method)
    direct = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with direct.open(asked, timeout=20) as answer:
            return answer.status, answer.read()
    except urllib.error.HTTPError as error:
        return error.code, error.read()


class Hostrix(Load):
    """One hostrixd, with one application to deploy: the shop."""

    def prepare(self):
        work, bare = self.folder / "work", self.folder / "bare.git"
        work.mkdir()
        (work / "hostrix.toml").write_text(MANIFEST.replace('path = "/"', 'path = "/health"'))
        (work / "server.py").write_text(SHOP)
        self.git("init", "-q", "-b", "main")
        self.commit = self.push_commit()
        (self.folder / "git/acme").mkdir(parents=True)
        (self.folder / "git/acme/shop.git").symlink_to(bare)
        key = self.folder / "app.pem"
        run("openssl", "genrsa", "-out", str(key), "2048")
        github = Server(("127.0.0.1", 0), GitHub)
        threading.Thread(target=github.serve_forever, daemon=True).start()
        self.config = self.folder / "hostrix.toml"
        self.config.write_text(CONFIG.format(
            data=self.folder / "data", parallel=1, **self.ports, mirror=self.folder / "git",
            github=f"http://127.0.0.1:{github.server_port}", key=key, secret=WEBHOOKS) + self.more)
        self.program("--create-owner", EMAIL, "--name", "Owner", env={"HOSTRIX_OWNER_PASSWORD": PASSWORD})

    def good(self, method, path, body=None):
        return self.api.good(method, path, body)[0]

    def shop(self):
        """What the shop answers through the proxy, or None."""
        link = load.http.client.HTTPConnection("127.0.0.1", self.ports["proxy"], timeout=20)
        try:
            link.request("GET", "/", headers={"host": "shop.apps.test"})
            answer = link.getresponse()
            said = answer.read()
            return json.loads(said) if answer.status == 200 else None
        except OSError:
            return None
        finally:
            link.close()

    def deploy(self):
        """Deploys the shop, until it is there."""
        self.good("POST", f"/v1/apps/{self.app}/environments/production/deploy", {})
        self.followed()

    def followed(self):
        def done():
            last = (self.good("GET", f"/v1/apps/{self.app}/deployments") or [{}])[0]
            assert last.get("status") not in ("failed", "cancelled"), last
            return last if last.get("status") == "succeeded" else None
        return eventually("the shop deployed", 240, done)


def ready(cloud, kind, name, fine, within):
    """The resource `name`, once `fine` says so."""
    def look():
        found = cloud.good("GET", f"{ORG}/{kind}/{name}")
        assert found["state"] != "failed", found
        return found if fine(found) else None
    return eventually(f"{kind} {name}", within, look)


def organisation(cloud, report):
    cloud.good("POST", "/v1/organizations", {"name": "acme", "title": "Acme"})
    cloud.good("POST", f"{ORG}/projects", {"name": "sales"})
    cloud.good("PUT", f"{ORG}/capacity", {"limits": {"databases": 2, "networks": 1}})
    cloud.good("POST", "/v1/billing/tariffs", {"rates": {
        "cpu_hour": 1_000_000, "memory_gib_hour": 400_000, "disk_gib_month": 80_000_000,
        "traffic_gib": 10_000, "million_requests": 200_000}, "kinds": {}})
    # Counted from here on: what the bill says is what follows.
    cloud.app = cloud.good("POST", "/v1/apps", {
        "name": "shop", "repository": "acme/shop", "branch": "main", "organization": "acme",
        "project": "sales"})["id"]
    report("1. An organisation", "`acme`, its project `sales`, two databases and one private network at most")


def databases(cloud, report):
    began = time.monotonic()
    small = {"cpu_millis": 500, "memory_mib": 256, "disk_mib": 2048}
    for name, engine in (("shop-db", "postgresql"), ("visits", "valkey")):
        cloud.good("POST", f"{ORG}/databases", {"name": name, "engine": engine, "size": small})
    status, said, _ = cloud.api.call("POST", f"{ORG}/databases", {"name": "more", "engine": "redis", "size": small})
    assert said.get("code") == "limit_exceeded", (status, said)
    for name in ("shop-db", "visits"):
        ready(cloud, "databases", name, lambda found: found["ready"], 420)
    made = time.monotonic() - began
    cloud.good("PUT", f"{ORG}/databases/visits/apps/{cloud.app}", {})
    ready(cloud, "databases", "visits", lambda found: found["apps"][0]["given"], 60)
    began = time.monotonic()
    cloud.deploy()
    counted = [cloud.shop()["visits"] for _ in range(3)]
    assert counted == list(range(counted[0], counted[0] + 3)), counted
    report("2. An application and its databases",
           f"PostgreSQL and Valkey ready in {made:.0f} s (their images fetched), a third one refused: past the limit",
           f"the shop deployed in {time.monotonic() - began:.0f} s; it counts its visits in the database "
           "it was given, without anybody copying a password")


def undone(cloud, report):
    version = cloud.good("GET", f"{ORG}/databases/shop-db")["engine_version"]
    image = next(one for one in run("docker", "ps", "--format", "{{.Image}}").split()
                 if "postgres" in one)
    address = cloud.good("POST", f"{ORG}/databases/shop-db/address")["address"]

    def sql(text):
        return run("docker", "run", "--rm", "--network", "host", "--entrypoint", "psql", image,
                   "-v", "ON_ERROR_STOP=1", "-At", address, "-c", text).strip()

    sql("create table orders as select generate_series(1, 1000) as number")
    time.sleep(3)
    before = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    time.sleep(3)
    sql("delete from orders")
    assert sql("select count(*) from orders") == "0"

    def kept():
        spans = cloud.good("GET", f"{ORG}/databases/shop-db/backups")["spans"]
        return spans if any(one["from"] <= before for one in spans) else None
    eventually("a copy to go back to", 120, kept)
    began = time.monotonic()
    cloud.good("POST", f"{ORG}/databases/shop-db/restore", {"at": before, "confirm": "shop-db"})

    def back():
        found = cloud.good("GET", f"{ORG}/databases/shop-db")
        if not found["restored"] or not found["ready"]:
            return None
        assert not found["restored"]["error"], found["restored"]
        return sql("select count(*) from orders") == "1000" or None
    eventually("the orders are back", 180, back)
    report("3. A mistake undone",
           f"PostgreSQL {version}: 1,000 orders deleted, there again {time.monotonic() - began:.0f} s after "
           "asking for the second before")


def files(cloud, report):
    cloud.good("POST", f"{ORG}/buckets", {"name": "photos", "limit_mib": 1024,
                                          "settings": {"public": False, "versions": True}})
    link = lambda does: cloud.good("POST", f"{ORG}/buckets/photos/links", {"key": "2026/cat.bin", "does": does})["url"]
    photo = os.urandom(4 << 20)
    began = time.monotonic()
    status, said = fetch(link("write"), photo, "PUT")
    assert status == 200, said
    status, read = fetch(link("read"))
    took = time.monotonic() - began
    assert (status, read) == (200, photo)
    status, _ = fetch(link("read").split("?")[0])
    assert status == 403, status
    assert not any(photo[:64] in file.read_bytes() for file in (cloud.folder / "data/objects").rglob("*")
                   if file.is_file()), "the file is on the disk as it was sent"
    report("4. Files", f"4 MiB sent then read again in {took:.2f} s by a signed address, refused without it, "
                       "and encrypted on the disk")


def machines(cloud, report):
    began = time.monotonic()
    size = {"cpus": 1, "memory_mib": 768, "disk_mib": 4096}
    cloud.good("POST", f"{ORG}/networks", {"name": "office", "range": "10.1.0.0/16"})
    made = cloud.good("GET", f"{ORG}/networks/office")
    kept = {"subnets": [{"name": one["name"], "range": one["range"]} for one in made["subnets"]], "groups": [
        {"name": "default", "inbound": [{"protocol": "tcp", "ports": "80"}], "outbound": [{}]},
        {"name": "data", "inbound": [{"protocol": "tcp", "ports": "8000", "with": "group:default"}],
         "outbound": [{}]}]}
    cloud.good("PUT", f"{ORG}/networks/office", kept)
    for name, setup in (("data", DATA), ("web", WEB)):
        cloud.good("POST", f"{ORG}/machines", {"name": name, "image": IMAGE, "size": size, "setup": setup})
        cloud.good("PUT", f"{ORG}/networks/office/members/{name}",
                   {"groups": ["data"] if name == "data" else ["default"]})
    cloud.good("PUT", f"{ORG}/networks/office", {**kept, "entrances": [
        {"name": "web", "listen": ENTRANCE, "port": 80, "protocol": "tcp", "to": "web"}]})
    for name in ("data", "web"):
        ready(cloud, "machines", name, lambda found: found["running"], 600)
    running = time.monotonic() - began
    fetched = lambda: fetch(f"http://{ENTRANCE}/")[1] == b"from the private network\n" or None
    eventually("the machines answer through the entrance", 180 if KVM else 1200, fetched)
    may = lambda port: cloud.good(
        "GET", f"{ORG}/networks/office/check?from=web&to=data&protocol=tcp&port={port}")["allowed"]
    assert may(8000) and not may(22)
    report("5. Virtual machines and their private network",
           f"two Debian 13 running {running:.0f} s after they were asked for (their image fetched), "
           f"{'KVM' if KVM else 'without KVM'}",
           f"`web` answers the outside with what `data.internal` tells it, {time.monotonic() - began:.0f} s after; "
           "`data` lets in nothing else, and the outside does not reach it")


def region(cloud, far, report):
    cloud.good("POST", "/v1/regions", {"name": "west"})
    given = cloud.good("POST", "/v1/clusters", {"name": "west-1", "region": "west"})
    (far.folder / "region.json").write_text(json.dumps(given))
    began = time.monotonic()
    far.start()
    seen = lambda: cloud.good("GET", "/v1/clusters/west-1")
    eventually("the region connected", 60, lambda: seen()["cluster"]["state"] == "online" or None)
    joined = time.monotonic() - began
    far.app = far.good("POST", "/v1/apps", {"name": "shop", "repository": "acme/shop", "branch": "main"})["id"]
    eventually("its application known", 60, lambda: seen()["apps"] or None)
    cloud.good("POST", "/v1/clusters/west-1/orders", {"do": "deploy", "app": "shop", "commit": far.commit})
    eventually("the shop in the region", 240, far.shop)
    visits = cloud.shop()["visits"]

    # The global server dies; then it comes back.
    answers, over = [], threading.Event()

    def ask():
        while not over.is_set():
            answers.append(far.shop() is not None)
            time.sleep(0.02)
    asking = threading.Thread(target=ask)
    asking.start()
    try:
        cloud.hostrixd.kill()
        cloud.hostrixd.wait()
        time.sleep(5)
        back = cloud.start()
        eventually("the region connected again", 90, lambda: seen()["cluster"]["state"] == "online" or None)
    finally:
        over.set()
        asking.join()
    assert answers and all(answers), f"{answers.count(False)} requests of {len(answers)} failed in the region"
    again = eventually("the shop answers again", 60, cloud.shop)
    assert again["visits"] == visits + 1, (again, visits)
    for kind, name in (("databases", "shop-db"), ("databases", "visits")):
        ready(cloud, kind, name, lambda found: found["ready"], 120)
    report("6. A region",
           f"joined in {joined:.0f} s; its shop deployed from the global server",
           f"the global server killed: {len(answers)} requests to the region meanwhile, none failed; "
           f"ready again in {back:.1f} s, the visits of the shop still counted")


def bill(cloud, report):
    def all_there():
        found = cloud.good("GET", f"{ORG}/bill")
        kinds = {one["kind"] for one in found["lines"] if one["amount"] > 0}
        return found if kinds >= {"application", "machine", "database"} else None
    found = eventually("everything on the bill", 900, all_there)
    lines = [f"{one['kind']} `{one['name']}`: {one['amount'] / 1e6:.4f} {found['currency']}"
             for one in found["lines"]]
    report("7. The bill", f"{found['usage'] / 1e6:.2f} {found['currency']} so far for {found['organization']}, "
                          "at the prices of this trial", *lines)


def emptied(cloud):
    """Nothing of the trial stays in Docker, nor any machine."""
    try:
        for kind in ("databases", "machines"):
            for one in cloud.good("GET", f"{ORG}/{kind}"):
                for given in one.get("apps", []):
                    cloud.good("DELETE", f"{ORG}/{kind}/{one['id']}/apps/{given['app']}")
                cloud.api.call("DELETE", f"{ORG}/{kind}/{one['id']}")
        eventually("everything removed", 90, lambda: not any(
            cloud.good("GET", f"{ORG}/{kind}") for kind in ("databases", "machines")) or None)
    except (AssertionError, OSError, SystemExit) as error:
        print(f"something may be left in Docker: {error}", file=sys.stderr)


def main():
    words = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    words.add_argument("--report", type=pathlib.Path, default=ROOT / "dist/demonstrations")
    words.add_argument("--only", nargs="*", help="these steps, by the name of their function")
    options = words.parse_args()
    if os.getuid() == 0:
        words.error("not as root: HOSTRIX and its databases have no privilege")
    options.clients = 1
    options.report.mkdir(parents=True, exist_ok=True)
    lines = ["# The whole cloud", ""]

    def report(what, *measured):
        say(what)
        lines.append(f"- **{what}**")
        for one in measured:
            print(f"    {one}", flush=True)
            lines.append(f"  - {one}")

    # Short: the sockets of the machines are there.
    with tempfile.TemporaryDirectory(prefix="hxcloud-", dir="/tmp", ignore_cleanup_errors=True) as folder:
        folder = pathlib.Path(folder).resolve()
        with tarfile.open(next((ROOT / "dist").glob("hostrix-linux-*.tar.gz"))) as archive:
            archive.extractall(folder, filter="data")
        options.hostrixd = str(next(folder.glob("hostrix-linux-*/hostrixd")))
        for name in ("cloud", "west"):
            (folder / name).mkdir()
        cloud = Hostrix(folder / "cloud", options, more=GLOBAL.format(
            cluster=CLUSTER, objects=OBJECTS, entrance=ENTRANCE, emulate=str(not KVM).lower()))
        ports = {"proxy": 17000, "tls": 17001, "apps": (17010, 17109), "services": (17110, 17209)}
        far = Hostrix(folder / "west", options, ports, REGION.format(
            enrollment=folder / "west/region.json", cluster=CLUSTER))
        try:
            cloud.prepare()
            far.prepare()
            service = subprocess.Popen([options.hostrixd, "--config", str(cloud.config), "--machines"],
                                       stdout=cloud.log, stderr=cloud.log, env=cloud.environment())
            cloud.start()
            for step in (organisation, databases, undone, files, machines, region, bill):
                if options.only is None or step.__name__ in options.only:
                    step(*((cloud, far) if step is region else (cloud,)), report)
        except BaseException:
            for server in (cloud, far):
                server.log.flush()
                print(f"== {server.folder.name}\n" + "\n".join(
                    pathlib.Path(server.log.name).read_text(errors="replace").splitlines()[-60:]), file=sys.stderr)
            raise
        finally:
            if cloud.hostrixd and cloud.hostrixd.poll() is None:
                emptied(cloud)
            for server in (far, cloud):
                server.end()
            if "service" in locals():
                service.terminate()
                service.wait(120)
    (options.report / "CLOUD.md").write_text("\n".join([*lines, ""]))


if __name__ == "__main__":
    main()
