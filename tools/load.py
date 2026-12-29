#!/usr/bin/env python3
"""The load test of HOSTRIX: a real hostrixd, many applications on it.

    cargo build --release -p hostrixd
    tools/load.py --apps 100 --out load.json
    rythme tools/load_report.ry load.json     # the table, and the limits

On a server of its own (a temporary folder, a stand-in for GitHub, a small
program as application, tools/load/app.rs), one step after the other:

1. create: the applications, made through the API;
2. deploy: every one pushed at once (signed webhooks), then built and deployed,
   the API asked meanwhile;
3. traffic: requests to all of them through the proxy;
4. logs: every application writes many lines at once, all of them found again;
5. redeploy: one in ten pushed again under traffic: no request may fail;
6. restart: hostrixd stopped as systemd does, started again, every application
   answering.

Needs git, openssl, rustc, and nothing but the standard library of Python.
"""

import argparse
import concurrent.futures
import hashlib
import hmac
import http.client
import http.server
import json
import os
import pathlib
import signal
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
import uuid

ROOT = pathlib.Path(__file__).resolve().parent.parent
EMAIL, PASSWORD = "owner@example.com", "correct horse battery staple"
WEBHOOKS = "the secret of the webhook"
# Away from the ports of the tests, and from those Linux gives by itself.
PORTS = {"proxy": 16080, "tls": 16443, "apps": (10000, 12999), "services": (13000, 15999)}

CONFIG = """[paths]
data_dir = "{data}"
[api]
listen = "127.0.0.1:0"
rate_limit_per_second = 100000
rate_limit_burst = 100000
[proxy]
http_port = {proxy}
https_port = {tls}
certificates = "acme"
app_port_start = {apps[0]}
app_port_end = {apps[1]}
[network]
service_port_start = {services[0]}
service_port_end = {services[1]}
[builds]
max_parallel = {parallel}
[domains]
base = "apps.test"
[log]
format = "json"
[github]
url = "file://{mirror}"
api_url = "{github}"
app_id = 42
private_key_path = "{key}"
webhook_secret = "{secret}"
"""

MANIFEST = """[app]
stack = "static"
mode = "native"
[build]
output = "."
[run]
command = "exec ./app $PORT"
[health]
path = "/"
interval_secs = 10
"""


def say(text):
    print(text, file=sys.stderr, flush=True)


def run(*words, **options):
    return subprocess.run(words, check=True, capture_output=True, text=True, **options).stdout


class GitHub(http.server.BaseHTTPRequestHandler):
    """The API of GitHub, that says yes to everything."""

    protocol_version = "HTTP/1.1"

    def answer(self):
        self.rfile.read(int(self.headers.get("content-length", 0)))
        body = json.dumps({
            "id": 42, "slug": "load", "name": "load", "token": "ghs_load",
            "expires_at": "2099-01-01T00:00:00Z", "permissions": {}, "repositories": [],
        }).encode()
        self.send_response(201 if self.command == "POST" else 200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_GET = do_POST = do_PATCH = answer

    def log_message(self, *_):
        pass


class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    request_queue_size = 512

    def handle_error(self, *_):
        """hostrixd stopped in the middle of a request: as expected."""


class Api:
    """The API of hostrixd: one connection kept by thread."""

    def __init__(self, address):
        self.address, self.token, self.local = address, None, threading.local()

    def call(self, method, path, body=None, headers=None):
        """The status, what it says, and the time it took in milliseconds."""
        data = body if isinstance(body, bytes) else json.dumps(body).encode() if body is not None else b""
        headers = {"content-type": "application/json", **(headers or {})}
        if self.token:
            headers.setdefault("authorization", f"Bearer {self.token}")
        since = time.monotonic()
        for attempt in (1, 2):
            link = getattr(self.local, "link", None)
            if link is None:
                link = self.local.link = http.client.HTTPConnection(self.address, timeout=60)
            try:
                link.request(method, path, data, headers)
                answer = link.getresponse()
                text = answer.read()
                break
            except (http.client.RemoteDisconnected, BrokenPipeError, ConnectionResetError):
                # Kept too long and closed by the server: once more, on a new one.
                link.close()
                self.local.link = None
                if attempt == 2:
                    raise
        took = (time.monotonic() - since) * 1000
        return answer.status, json.loads(text) if text else None, took

    def good(self, *words, **options):
        status, said, took = self.call(*words, **options)
        if status >= 300:
            raise SystemExit(f"{words[0]} {words[1]}: {status} {said}")
        return said, took


def summary(times):
    times = sorted(times)
    at = lambda share: round(times[min(int(len(times) * share), len(times) - 1)], 1) if times else 0
    return {"count": len(times), "median_ms": at(0.5), "p99_ms": at(0.99)}


class Load:
    def __init__(self, folder, options, ports=PORTS, more=""):
        self.folder, self.options, self.hostrixd = folder, options, None
        self.ports, self.more = ports, more
        self.log = open(folder / "hostrixd.log", "ab")
        self.app = folder / "work" / "app"
        self.peak = 0

    def prepare(self):
        mirror, work = self.folder / "git", self.folder / "work"
        (mirror / "acme").mkdir(parents=True)
        work.mkdir()
        run("rustc", "--edition", "2024", "-O", "-C", "strip=symbols", "-o", str(self.app),
            str(ROOT / "tools/load/app.rs"))
        (work / "hostrix.toml").write_text(MANIFEST)
        self.git("init", "-q", "-b", "main")
        self.commit = self.push_commit()
        # One repository, under the name of each application.
        for n in range(self.options.apps):
            (mirror / "acme" / f"load-{n}.git").symlink_to(self.folder / "bare.git")
        key = self.folder / "app.pem"
        run("openssl", "genrsa", "-out", str(key), "2048")
        github = Server(("127.0.0.1", 0), GitHub)
        threading.Thread(target=github.serve_forever, daemon=True).start()
        self.config = self.folder / "hostrix.toml"
        self.config.write_text(CONFIG.format(
            data=self.folder / "data", parallel=self.options.parallel, **self.ports,
            mirror=mirror, github=f"http://127.0.0.1:{github.server_port}", key=key, secret=WEBHOOKS) + self.more)
        self.program("--create-owner", EMAIL, "--name", "Owner", env={"HOSTRIX_OWNER_PASSWORD": PASSWORD})

    def git(self, *words):
        who = {f"GIT_{role}_{what}": value for role in ("AUTHOR", "COMMITTER")
               for what, value in (("NAME", "Load"), ("EMAIL", "load@example.com"))}
        return run("git", *words, cwd=self.folder / "work", env={**os.environ, **who})

    def push_commit(self):
        self.git("add", "-A")
        self.git("commit", "-q", "--allow-empty", "-m", "A version")
        bare = self.folder / "bare.git"
        if bare.exists():
            self.git("push", "-q", str(bare), "main")
        else:
            self.git("clone", "-q", "--bare", ".", str(bare))
        return self.git("rev-parse", "HEAD").strip()

    def environment(self, more=None):
        kept = {k: v for k, v in os.environ.items() if not k.startswith("HOSTRIX_")}
        return {**kept, **(more or {})}

    def program(self, *words, env=None):
        return run(self.options.hostrixd, "--config", str(self.config), *words, env=self.environment(env))

    def start(self):
        """Starts hostrixd: the time until it is ready, in seconds."""
        since = time.monotonic()
        self.hostrixd = subprocess.Popen(
            [self.options.hostrixd, "--config", str(self.config)],
            stdout=subprocess.PIPE, stderr=self.log, env=self.environment(), start_new_session=True)
        for line in self.hostrixd.stdout:
            self.log.write(line)
            if b"hostrixd is ready" in line:
                break
        else:
            raise SystemExit(f"hostrixd did not start: see {self.log.name}")
        threading.Thread(target=self.keep, args=(self.hostrixd.stdout,), daemon=True).start()
        self.api = Api(json.loads(line)["fields"]["api"])
        said, _ = self.api.good("POST", "/v1/auth/sign-in", {"email": EMAIL, "password": PASSWORD})
        self.api.token = said["token"]
        return time.monotonic() - since

    def keep(self, output):
        for line in output:
            self.log.write(line)

    def stop(self):
        """Stops hostrixd: the time it took, in seconds."""
        since = time.monotonic()
        self.hostrixd.send_signal(signal.SIGTERM)
        self.hostrixd.wait(timeout=120)
        return time.monotonic() - since

    def end(self):
        """Nothing is left running: the applications lead their own groups."""
        if self.hostrixd and self.hostrixd.poll() is None:
            self.hostrixd.kill()
            self.hostrixd.wait()
        mine = str(self.folder).encode()
        for process in pathlib.Path("/proc").iterdir():
            try:
                if process.name.isdigit() and os.readlink(process / "cwd").encode().startswith(mine):
                    os.kill(int(process.name), signal.SIGKILL)
            except OSError:
                pass

    def memory(self):
        """What hostrixd holds, in MiB."""
        for line in pathlib.Path(f"/proc/{self.hostrixd.pid}/status").read_text().splitlines():
            if line.startswith("VmRSS:"):
                now = int(line.split()[1]) // 1024
                self.peak = max(self.peak, now)
                return now
        return 0

    def each(self, what, items, threads=16):
        with concurrent.futures.ThreadPoolExecutor(threads) as pool:
            return list(pool.map(what, items))

    def push(self, n):
        """GitHub says that the application `n` has a new commit."""
        return self.pushed(f"acme/load-{n}", self.commit)

    def pushed(self, repository, commit):
        """The same of any `repository`: the time it took to be heard."""
        body = json.dumps({
            "ref": "refs/heads/main", "before": "0" * 40, "after": commit, "deleted": False,
            "forced": False, "repository": {"full_name": repository}, "pusher": {"name": "load"},
            "head_commit": {"message": "A version"}, "installation": {"id": 42},
        }).encode()
        sign = hmac.new(WEBHOOKS.encode(), body, hashlib.sha256).hexdigest()
        return self.api.good("POST", "/v1/webhooks/github", body, headers={
            "x-github-event": "push", "x-github-delivery": str(uuid.uuid4()),
            "x-hub-signature-256": f"sha256={sign}"})[1]

    def deployed(self, wanted, within):
        """Waits until the applications `wanted` run the commit pushed: the
        times of the API meanwhile."""
        until, waiting, times, asked = time.monotonic() + within, set(wanted), [], 0
        while waiting:
            if time.monotonic() > until:
                raise SystemExit(f"{len(waiting)} of {len(wanted)} not deployed within {within} s")
            time.sleep(0.5)
            self.memory()
            # A few at a time: what is measured is the server, not the questions.
            for n in sorted(waiting)[:20]:
                said, took = self.api.good("GET", f"/v1/apps/{self.ids[n]}/deployments")
                times.append(took)
                last = said[0] if said else {}
                if last.get("commit") != self.commit:
                    break
                if last["status"] in ("failed", "cancelled"):
                    raise SystemExit(f"load-{n}: {last}")
                if last["status"] == "succeeded":
                    waiting.discard(n)
            asked += 1
            if asked % 5 == 1:
                times.append(self.api.good("GET", "/v1/apps")[1])
                say(f"  {len(wanted) - len(waiting)} of {len(wanted)} deployed")
        return times

    def ask(self, seconds):
        clients = str(self.options.clients)
        return subprocess.Popen([str(self.app), "ask", str(self.ports["proxy"]), str(self.options.apps), clients, str(seconds)],
                                stdout=subprocess.PIPE, text=True)

    def through_proxy(self, n, path):
        link = http.client.HTTPConnection("127.0.0.1", self.ports["proxy"], timeout=60)
        try:
            link.request("GET", path, headers={"host": f"load-{n}.apps.test"})
            answer = link.getresponse()
            answer.read()
            return answer.status == 200
        except OSError:
            return False
        finally:
            link.close()

    def steps(self):
        apps, every = self.options.apps, range(self.options.apps)
        yield "start", {"seconds": round(self.start(), 2)}

        since = time.monotonic()
        made = self.each(lambda n: self.api.good("POST", "/v1/apps", {
            "name": f"load-{n}", "repository": f"acme/load-{n}", "branch": "main"}), every)
        self.ids = [app["id"] for app, _ in made]
        yield "create", {"seconds": round(time.monotonic() - since, 2), **summary([took for _, took in made])}

        since = time.monotonic()
        pushed = self.each(self.push, every, threads=64)
        acknowledged = summary(pushed)
        times = self.deployed(every, 60 + apps * 3)
        took = time.monotonic() - since
        yield "deploy", {"seconds": round(took, 1), "per_minute": round(apps / took * 60),
                         "webhooks": acknowledged, "api": summary(times)}

        ready = self.each(lambda n: self.through_proxy(n, "/"), every, threads=32)
        yield "traffic", {"answering": sum(ready), **json.loads(self.ask(self.options.seconds).communicate()[0])}

        lines, since = 200, time.monotonic()
        wrote = sum(self.each(lambda n: self.through_proxy(n, f"/log/{lines}"), every, threads=32))
        found = 0
        last = f"line {lines} of {lines}:"
        for _ in range(60):
            seen = self.each(lambda n: last in json.dumps(
                self.api.good("GET", f"/v1/apps/{self.ids[n]}/logs?limit=5")[0]), every)
            found = sum(seen)
            if found == apps:
                break
            time.sleep(0.5)
        yield "logs", {"seconds": round(time.monotonic() - since, 2), "lines": wrote * lines, "found": found}

        some = range(0, apps, 10)
        self.commit = self.push_commit()
        asking = self.ask(self.options.seconds + len(some) // 2)
        since = time.monotonic()
        self.each(self.push, some, threads=64)
        times = self.deployed(some, 60 + len(some) * 5)
        took = time.monotonic() - since
        yield "redeploy", {"count": len(some), "seconds": round(took, 1),
                           "traffic": json.loads(asking.communicate()[0]), "api": summary(times)}

        yield "memory", {"now_mib": self.memory(), "peak_mib": self.peak}

        stopped = round(self.stop(), 1)
        since = time.monotonic()
        ready = round(self.start(), 1)
        while (up := sum(self.each(lambda n: self.through_proxy(n, "/"), every, threads=32))) < apps:
            if time.monotonic() - since > 60 + apps:
                break
            time.sleep(0.5)
        yield "restart", {"stop_seconds": stopped, "ready_seconds": ready,
                          "all_answer_seconds": round(time.monotonic() - since, 1), "answering": up}


def main():
    words = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    words.add_argument("--apps", type=int, default=100)
    words.add_argument("--hostrixd", default=str(ROOT / "target/release/hostrixd"))
    words.add_argument("--parallel", type=int, default=os.cpu_count(), help="builds at once")
    words.add_argument("--clients", type=int, default=50, help="connections asking at once")
    words.add_argument("--seconds", type=int, default=10, help="how long they ask")
    words.add_argument("--out", type=pathlib.Path, help="the measures, in JSON")
    words.add_argument("--keep", type=pathlib.Path, help="work in this folder, and leave it")
    options = words.parse_args()
    with tempfile.TemporaryDirectory(prefix="hostrix-load-") as folder:
        if options.keep:
            options.keep.mkdir(parents=True)
        load = Load((options.keep or pathlib.Path(folder)).resolve(), options)
        measures = {"apps": options.apps, "cpus": os.cpu_count(), "parallel": options.parallel}
        try:
            load.prepare()
            for name, measured in load.steps():
                say(f"{name}: {json.dumps(measured)}")
                measures[name] = measured
        finally:
            load.end()
    text = json.dumps(measures, indent=2)
    if options.out:
        options.out.write_text(text + "\n")
    print(text)


if __name__ == "__main__":
    main()
