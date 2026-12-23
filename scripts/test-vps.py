#!/usr/bin/env python3
"""HOSTRIX on a real server, as one rents it: the cloud images of Debian,
Ubuntu, AlmaLinux… booted in virtual machines (QEMU), with their own kernel,
systemd, SELinux or AppArmor, and a firewall already on.

    python3 scripts/test-vps.py ubuntu-24.04 almalinux-10

On the first machine, from outside, as its owner and GitHub would go:

1. scripts/install.sh, with a name for the dashboard; the services run, the
   firewall of the system lets the web in and nothing else;
2. the dashboard answers at its name in HTTPS, not in HTTP;
3. an application is made there, its variables written in HOSTRIX, a push
   announced to its webhook: built in its sandbox, deployed, it answers with
   its variables;
4. a variable changed and applied by `hostrix env`, the application now a
   service of its own (native_isolation = "systemd");
5. hostrixd killed, then the machine restarted: the application answers again;
6. everything moves to the second machine, another Linux: the application
   answers there, with its variables, and is deployed again.

Needs dist/ (scripts/package.sh), qemu-system-x86_64, qemu-img, ssh and git.
With /dev/kvm, a few minutes; without, much longer. The images are kept in
--images. --prepare: a script run first on each machine, as root.
"""

import argparse
import concurrent.futures
import contextlib
import hashlib
import hmac
import http.client
import http.server
import json
import os
import pathlib
import platform
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
import uuid

ROOT = pathlib.Path(__file__).resolve().parent.parent
IMAGES = {
    "debian-12": "https://cloud.debian.org/images/cloud/bookworm/latest/debian-12-genericcloud-amd64.qcow2",
    "debian-13": "https://cloud.debian.org/images/cloud/trixie/latest/debian-13-genericcloud-amd64.qcow2",
    "ubuntu-24.04": "https://cloud-images.ubuntu.com/minimal/releases/noble/release/ubuntu-24.04-minimal-cloudimg-amd64.img",
    "almalinux-9": "https://repo.almalinux.org/almalinux/9/cloud/x86_64/images/AlmaLinux-9-GenericCloud-latest.x86_64.qcow2",
    "almalinux-10": "https://repo.almalinux.org/almalinux/10/cloud/x86_64/images/AlmaLinux-10-GenericCloud-latest.x86_64.qcow2",
}
HOME, BASE = "hostrix.example.test", "apps.example.test"
SHOP = f"shop.{BASE}"
EMAIL, PASSWORD = "owner@example.com", "correct horse battery staple"
WEBHOOKS, MOVE = "the secret of the webhook", "a passphrase to move"
# This machine, seen from the virtual ones.
OUTSIDE = "10.0.2.2"

MANIFEST = """[app]
stack = "static"
mode = "native"
[build]
output = "."
[run]
command = "exec python3 server.py"
[health]
path = "/"
"""

SERVER = '''import http.server, json, os, pwd

class Answer(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = json.dumps({
            "greeting": os.environ.get("GREETING"),
            "token": len(os.environ.get("API_TOKEN", "")),
            "user": pwd.getpwuid(os.getuid()).pw_name,
        }).encode()
        self.send_response(200)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

http.server.ThreadingHTTPServer(("127.0.0.1", int(os.environ["PORT"])), Answer).serve_forever()
'''

START = time.monotonic()


def say(text):
    print(f"[{time.monotonic() - START:5.0f} s] {text}", flush=True)


def run(*words, **options):
    return subprocess.run(words, check=True, capture_output=True, text=True, **options).stdout


def eventually(what, within, attempt):
    """What `attempt` answers, once it is not None."""
    until, last = time.monotonic() + within, None
    while time.monotonic() < until:
        try:
            answer = attempt()
            if answer is not None:
                return answer
        except (OSError, http.client.HTTPException, subprocess.SubprocessError) as error:
            last = error
        time.sleep(1)
    raise AssertionError(f"{what}: not within {within:.0f} s ({last})")


def free_port():
    with contextlib.closing(socket.socket()) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Quiet(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def send(self, status, body, kind="application/json"):
        self.send_response(status)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def serve(handler):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server.server_address[1]


class Machine:
    """A virtual machine, its ports 22, 80, 443 and 7070 reached from here."""

    def __init__(self, name, image, work, key, slow):
        self.name, self.work, self.key, self.slow = name, work / name, key, slow
        self.ports = {port: free_port() for port in (22, 80, 443, 7070)}
        self.work.mkdir()
        self.disk = self.work / "disk.qcow2"
        run("qemu-img", "create", "-q", "-f", "qcow2", "-b", str(image.resolve()), "-F", "qcow2",
            str(self.disk), "12G")
        public = key.with_suffix(".pub").read_text().strip()
        seed = {
            "/meta-data": f"instance-id: {uuid.uuid4()}\nlocal-hostname: {name.replace('.', '-')}\n",
            "/user-data": "#cloud-config\n" + json.dumps({
                "disable_root": False,
                "users": [{"name": "root", "ssh_authorized_keys": [public]}],
                "ssh_authorized_keys": [public],
                "package_update": False,
            }),
            "/vendor-data": "",
        }

        class Seed(Quiet):
            def do_GET(self):
                found = seed.get(self.path)
                self.send(404 if found is None else 200, (found or "").encode(), "text/plain")

        self.seed = serve(Seed)
        self.process = None

    def boot(self):
        forwards = ",".join(f"hostfwd=tcp:127.0.0.1:{here}-:{there}" for there, here in self.ports.items())
        fast = ["-accel", "kvm", "-cpu", "host"] if not self.slow else ["-accel", "tcg,thread=multi", "-cpu", "max"]
        self.process = subprocess.Popen([
            "qemu-system-x86_64", "-machine", "q35", *fast, "-smp", "2", "-m", "2048",
            "-display", "none", "-serial", f"file:{self.work / 'console.log'}", "-monitor", "none",
            "-drive", f"file={self.disk},if=virtio,cache=unsafe",
            "-device", "virtio-rng-pci",
            "-netdev", f"user,id=n,{forwards}", "-device", "virtio-net-pci,netdev=n",
            "-smbios", f"type=1,serial=ds=nocloud;s=http://{OUTSIDE}:{self.seed}/",
        ])
        self.up()

    def patience(self, seconds):
        return seconds * (6 if self.slow else 1)

    def up(self, not_boot=None):
        def booted():
            if self.process.poll() is not None:
                raise SystemExit(f"{self.name}: the machine stopped")
            boot = self.sh("cat /proc/sys/kernel/random/boot_id", timeout=20).strip()
            return boot if boot != not_boot else None

        try:
            return eventually(f"{self.name} answers in SSH", self.patience(180), booted)
        except AssertionError:
            print((self.work / "console.log").read_text(errors="replace")[-3000:], file=sys.stderr)
            raise

    def _ssh(self):
        return ["-i", str(self.key), "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null",
                "-o", "LogLevel=ERROR", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10"]

    def sh(self, script, timeout=None):
        """Runs `script` there, as root; what it prints."""
        done = subprocess.run(
            ["ssh", *self._ssh(), "-p", str(self.ports[22]), "root@127.0.0.1", "bash -euo pipefail -s"],
            input=script, capture_output=True, text=True, timeout=timeout or self.patience(600))
        if done.returncode != 0:
            raise subprocess.CalledProcessError(done.returncode, "ssh", done.stdout, done.stderr)
        return done.stdout

    def copy(self, here, there):
        run("scp", "-q", "-r", *self._ssh(), "-P", str(self.ports[22]), str(here), f"root@127.0.0.1:{there}")

    def fetch(self, there, here):
        run("scp", "-q", "-r", *self._ssh(), "-P", str(self.ports[22]), f"root@127.0.0.1:{there}", str(here))

    def request(self, host, path="/", method="GET", body=None, headers=None, ca=None):
        """From outside, at `host`: in HTTPS when `ca` is given."""
        data = body if isinstance(body, bytes) or body is None else json.dumps(body).encode()
        raw = socket.create_connection(("127.0.0.1", self.ports[443 if ca else 80]), timeout=self.patience(20))
        with contextlib.closing(raw):
            if ca:
                raw = ssl.create_default_context(cadata=ca).wrap_socket(raw, server_hostname=host)
            connection = http.client.HTTPConnection(host, timeout=self.patience(20))
            connection.sock = raw
            connection.request(method, path, data, {"content-type": "application/json", **(headers or {})})
            answer = connection.getresponse()
            return answer.status, dict(answer.getheaders()), answer.read()

    def stop(self):
        if self.process and self.process.poll() is None:
            self.process.terminate()
            self.process.wait(30)


# A firewall as people have one: on, only SSH let in. And git, to read the
# repository of the trial on the server itself (over HTTPS, HOSTRIX needs none).
FIREWALL = """
if command -v apt-get >/dev/null; then
  export DEBIAN_FRONTEND=noninteractive
  apt-get -o DPkg::Lock::Timeout=300 update -qq
  apt-get -o DPkg::Lock::Timeout=300 install -y -qq --no-install-recommends ufw python3 git >/dev/null
  ufw allow 22/tcp >/dev/null && ufw --force enable >/dev/null
  ufw status | grep -q "Status: active"
else
  dnf install -y -q firewalld python3 git-core >/dev/null
  systemctl enable --now firewalld >/dev/null 2>&1
  firewall-cmd --state
fi
"""

CONFIG = r"""
file=/etc/hostrix/hostrix.toml
sed -i -e 's|^certificates = .*|certificates = "local"|' \
  -e 's|^# base = .*|base = "{base}"|' -e 's|^acme_email = .*||' \
  -e 's|^url = "https://github.com"|url = "file:///srv/git"|' \
  -e 's|^api_url = .*|api_url = "http://127.0.0.1:9042"|' \
  -e 's|^# app_id = .*|app_id = 42|' \
  -e 's|^# private_key_path = .*|private_key_path = "/etc/hostrix/github-app.pem"|' "$file"
install -m 0640 -g hostrix /root/github-app.pem /etc/hostrix/github-app.pem
echo 'HOSTRIX_GITHUB__WEBHOOK_SECRET={webhooks}' > /etc/hostrix/hostrix.env
chown root:hostrix /etc/hostrix/hostrix.env && chmod 0640 /etc/hostrix/hostrix.env
"""

# The API of GitHub, that says yes to everything: on the server itself, the only
# place where HOSTRIX reaches it without HTTPS.
GITHUB = r"""
git config --system --add safe.directory '*'
cat > /usr/local/lib/github.py <<'END'
import http.server, json

class GitHub(http.server.BaseHTTPRequestHandler):
    def answer(self):
        self.rfile.read(int(self.headers.get("content-length", 0)))
        body = json.dumps({
            "id": 42, "slug": "vps", "name": "vps", "token": "ghs_vps",
            "expires_at": "2099-01-01T00:00:00Z", "permissions": {}, "repositories": [],
        }).encode()
        self.send_response(201 if self.command == "POST" else 200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_GET = do_POST = do_PATCH = answer

http.server.ThreadingHTTPServer(("127.0.0.1", 9042), GitHub).serve_forever()
END
cat > /etc/systemd/system/github.service <<'END'
[Service]
ExecStart=/usr/bin/python3 /usr/local/lib/github.py
[Install]
WantedBy=multi-user.target
END
systemctl daemon-reload
systemctl enable --now github.service 2>/dev/null
"""

# What must hold wherever HOSTRIX is installed.
HOLDS = """
for unit in hostrixd hostrixd.socket hostrix-agent; do
  systemctl is-active --quiet $unit || { systemctl status $unit --no-pager -l; journalctl -u $unit -n 40 --no-pager; exit 1; }
  systemctl is-enabled --quiet $unit
done
runuser -u hostrix -- /usr/local/bin/hostrixd --config /etc/hostrix/hostrix.toml --doctor > /tmp/doctor || true
cat /tmp/doctor
if grep -q "^  problem" /tmp/doctor; then exit 1; fi
if command -v getenforce >/dev/null; then echo "SELinux: $(getenforce)"; fi
grep -q 40000-41999 /proc/sys/net/ipv4/ip_local_reserved_ports
hostrix --version
"""


class Owner:
    """The owner, from outside, at the name of the dashboard."""

    def __init__(self, machine, ca):
        self.machine, self.ca, self.token = machine, ca, None
        self.token = self.call("POST", "/v1/auth/sign-in", {"email": EMAIL, "password": PASSWORD})["token"]

    def call(self, method, path, body=None, headers=None):
        headers = dict(headers or {})
        if self.token:
            headers["authorization"] = f"Bearer {self.token}"
        status, _, answer = self.machine.request(HOME, path, method, body, headers, self.ca)
        assert status < 300, f"{method} {path}: {status} {answer.decode(errors='replace')[:500]}"
        return json.loads(answer) if answer else None

    def deployed(self, app, before):
        """Waits for a deployment more than `before` to succeed."""
        def last():
            found = self.call("GET", f"/v1/apps/{app}/deployments")
            if len(found) <= before:
                return None
            if found[0]["status"] in ("failed", "cancelled"):
                raise SystemExit(f"the deployment ended: {json.dumps(found[0], indent=1)}")
            return found[0] if found[0]["status"] == "succeeded" else None

        eventually("the deployment", self.machine.patience(180), last)
        return len(self.call("GET", f"/v1/apps/{app}/deployments"))


def push(owner, commit):
    payload = json.dumps({
        "ref": "refs/heads/main", "before": "0" * 40, "after": commit, "deleted": False, "forced": False,
        "repository": {"full_name": "acme/shop"}, "pusher": {"name": "shop"},
        "head_commit": {"message": "The shop"}, "installation": {"id": 42},
    }).encode()
    signature = hmac.new(WEBHOOKS.encode(), payload, hashlib.sha256).hexdigest()
    status, _, answer = owner.machine.request(HOME, "/v1/webhooks/github", "POST", payload, {
        "x-github-event": "push", "x-github-delivery": str(uuid.uuid4()),
        "x-hub-signature-256": f"sha256={signature}",
    }, owner.ca)
    assert status < 300, f"the webhook: {status} {answer!r}"


def shop(machine, ca, wanted):
    """The application, once it answers with `wanted`."""
    def answered():
        status, _, body = machine.request(SHOP, ca=ca)
        said = json.loads(body) if status == 200 else {}
        return said if wanted.items() <= said.items() else None

    return eventually(f"the application with {wanted}", machine.patience(120), answered)


def authority(machine):
    return eventually("the root of the certificates", machine.patience(60), lambda: machine.sh(
        "cat /var/lib/hostrix/ssl/local-authority.pem"))


def published(machine, ca):
    """The dashboard at its name, and nothing past the firewall."""
    def page():
        status, _, body = machine.request(HOME, ca=ca)
        return body if status == 200 else None

    assert b'id="hostrix"' in eventually("the dashboard in HTTPS", machine.patience(60), page)
    status, headers, _ = machine.request(HOME, "/v1/info")
    assert status == 308 and headers["location"].startswith(f"https://{HOME}/"), (status, headers)
    with contextlib.suppress(OSError):
        with contextlib.closing(socket.create_connection(("127.0.0.1", machine.ports[7070]), timeout=5)) as s:
            s.sendall(b"GET /health HTTP/1.0\r\n\r\n")
            s.settimeout(5)
            assert not s.recv(1), "the API answers outside of the proxy"


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("first", choices=IMAGES)
    parser.add_argument("second", choices=IMAGES)
    parser.add_argument("--images", type=pathlib.Path, default=pathlib.Path.home() / ".cache/hostrix-images")
    parser.add_argument("--prepare", type=pathlib.Path, help="a script run first on each machine, as root")
    parser.add_argument("--keep", action="store_true", help="leave the machines and their folder at a failure")
    given = parser.parse_args()
    if platform.machine() != "x86_64":
        raise SystemExit("the images are for x86_64")
    slow = not os.access("/dev/kvm", os.R_OK | os.W_OK)
    archive = ROOT / "dist/hostrix-linux-x86_64.tar.gz"
    if not archive.is_file():
        raise SystemExit("dist/ is missing: scripts/package.sh")
    given.images.mkdir(parents=True, exist_ok=True)

    def image(name):
        file = given.images / f"{name}.qcow2"
        if not file.is_file():
            part = file.with_suffix(".part")
            with urllib.request.urlopen(IMAGES[name]) as source, part.open("wb") as target:
                shutil.copyfileobj(source, target, 1 << 20)
            part.rename(file)
        return file

    work = pathlib.Path(tempfile.mkdtemp(prefix="hostrix-vps-"))
    machines, passed = [], False
    try:
        key = work / "key"
        run("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(key))
        app_key = work / "github-app.pem"
        run("openssl", "genrsa", "-out", str(app_key), "2048")
        repository = work / "shop"
        repository.mkdir()
        (repository / "hostrix.toml").write_text(MANIFEST)
        (repository / "server.py").write_text(SERVER)
        for words in (["init", "-q", "-b", "main"], ["add", "."],
                      ["-c", "user.name=Shop", "-c", "user.email=shop@example.com", "commit", "-q", "-m", "The shop"]):
            run("git", "-C", str(repository), *words)
        commit = run("git", "-C", str(repository), "rev-parse", "HEAD").strip()
        run("git", "clone", "-q", "--bare", str(repository), str(work / "git/acme/shop.git"))
        say(f"machines: {given.first}, {given.second}" + (" (no /dev/kvm: slowly)" if slow else ""))

        def ready(place, name):
            machine = Machine(f"{place}-{name}", image(name), work, key, slow)
            machines.append(machine)
            machine.boot()
            if given.prepare:
                machine.sh(given.prepare.read_text())
            machine.sh(FIREWALL)
            machine.sh(GITHUB)
            machine.sh("mkdir -p /root/dist /srv")
            for file in (archive, ROOT / "dist/SHA256SUMS", ROOT / "scripts/install.sh"):
                machine.copy(file, "/root/dist/")
            machine.copy(work / "git", "/srv/git")
            say(f"{machine.name}: up, its firewall on")
            return machine

        with concurrent.futures.ThreadPoolExecutor() as pool:
            old, new = pool.map(ready, ("old", "new"), (given.first, given.second))

        # Not started before its certificates are its own: Let's Encrypt knows
        # nothing of these names.
        install = (f"HOSTRIX_ARCHIVE=/root/dist/{archive.name} HOSTRIX_DOMAIN={HOME} "
                   f"HOSTRIX_EMAIL={EMAIL} HOSTRIX_PASSWORD='{PASSWORD}' bash /root/dist/install.sh 2>&1")
        old.sh(f"export HOSTRIX_START=0; {install}")
        old.copy(app_key, "/root/github-app.pem")
        old.sh(CONFIG.format(base=BASE, webhooks=WEBHOOKS))
        said = old.sh(f"HOSTRIX_ARCHIVE=/root/dist/{archive.name} bash /root/dist/install.sh 2>&1")
        assert f"https://{HOME}" in said and "80 and 443 let in" in said, said
        ca = authority(old)
        published(old, ca)
        say("installed: the dashboard at its name, in HTTPS, through the firewall")
        print(old.sh(HOLDS))

        owner = Owner(old, ca)
        app = owner.call("POST", "/v1/apps", {"name": "shop", "repository": "acme/shop", "branch": "main"})["id"]
        owner.call("PATCH", f"/v1/apps/{app}/environments/production/variables",
                   {"dotenv": "GREETING=hello\nAPI_TOKEN=0123456789abcdef\n"})
        push(owner, commit)
        count = owner.deployed(app, 0)
        shop(old, ca, {"greeting": "hello", "token": 16, "user": "hostrix"})
        say("a push deployed, the application has its variables")

        old.sh("sed -i 's|^native_isolation = .*|native_isolation = \"systemd\"|' /etc/hostrix/hostrix.toml && "
               "systemctl restart hostrix-agent hostrixd")
        old.sh(f"printf '%s' '{owner.token}' > /root/token")
        eventually("hostrixd again", old.patience(60), lambda: old.sh("curl -fsS http://127.0.0.1:7070/health"))
        old.sh("export HOSTRIX_API_URL=http://127.0.0.1:7070; HOSTRIX_API_TOKEN=$(cat /root/token); "
               "export HOSTRIX_API_TOKEN; hostrix env shop set GREETING=again --apply")
        count = owner.deployed(app, count)
        found = shop(old, ca, {"greeting": "again", "token": 16})
        assert found["user"] != "hostrix", found
        # What it says since then, though its file is root's.
        instance = old.sh("ls -t /var/log/hostrix-apps | head -n 1").strip().removesuffix(".log")
        eventually("its logs", old.patience(20), lambda: any(
            line["instance"] == instance and "GET /" in line["line"]
            for line in owner.call("GET", f"/v1/apps/{app}/logs")) or None)
        say(f"a variable changed from the terminal; the application runs as {found['user']}")

        old.sh("kill -9 $(systemctl show -p MainPID --value hostrixd)")
        shop(old, ca, {"greeting": "again", "token": 16})
        boot = old.sh("cat /proc/sys/kernel/random/boot_id").strip()
        with contextlib.suppress(subprocess.CalledProcessError):
            old.sh("systemctl reboot")
        old.up(not_boot=boot)
        shop(old, ca, {"greeting": "again", "token": 16})
        published(old, ca)
        say("killed, then the machine restarted: the application answers again")

        old.sh(f"systemctl stop hostrixd; HOSTRIX_MOVE_PASSPHRASE='{MOVE}' runuser -u hostrix -- "
               "/usr/local/bin/hostrixd --config /etc/hostrix/hostrix.toml --move-out /var/lib/hostrix/move 2>&1")
        old.fetch("/var/lib/hostrix/move", work / "move")
        old.stop()
        new.copy(work / "move", "/root/hostrix-move")
        said = new.sh(f"HOSTRIX_ARCHIVE=/root/dist/{archive.name} HOSTRIX_MOVE_IN=/root/hostrix-move "
                      f"HOSTRIX_MOVE_PASSPHRASE='{MOVE}' bash /root/dist/install.sh 2>&1")
        assert "server brought here" in said and "80 and 443 let in" in said, said
        assert "/etc/hostrix/github-app.pem" in said and "/etc/hostrix/hostrix.env" in said, said
        ca = authority(new)
        published(new, ca)
        shop(new, ca, {"greeting": "again", "token": 16})
        print(new.sh(HOLDS))
        owner = Owner(new, ca)
        push(owner, commit)
        owner.deployed(app, count)
        shop(new, ca, {"greeting": "again", "token": 16})
        say(f"moved from {given.first} to {given.second}: the application, its variables, its pushes")
        passed = True
    except subprocess.CalledProcessError as error:
        print(error.stdout, error.stderr, sep="\n", file=sys.stderr)
        raise
    finally:
        if not passed:
            for machine in machines:
                with contextlib.suppress(Exception):
                    print(f"== {machine.name}\n" + machine.sh(
                        "journalctl -u hostrixd -u hostrix-agent -n 60 --no-pager; "
                        "journalctl -u 'hostrix-ins_*' -n 30 --no-pager || true; "
                        "tail -n 15 /var/log/hostrix-apps/*.log /var/lib/hostrix/logs/instances/*.log || true; "
                        "journalctl -k -n 400 --no-pager | grep -i denied | tail -20 || true", timeout=60),
                        file=sys.stderr)
        if passed or not given.keep:
            for machine in machines:
                machine.stop()
            shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
