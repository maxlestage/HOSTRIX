"""Servers as one rents them, for the trials of HOSTRIX: the cloud images of
Debian, Ubuntu, AlmaLinux… in virtual machines (QEMU), what their owner and
GitHub do from outside. For scripts/test-vps.py, scripts/demonstrate.py and
scripts/demonstrate-servers.py."""

import contextlib
import hashlib
import hmac
import http.client
import json
import os
import pathlib
import platform
import random
import shutil
import signal
import socket
import ssl
import subprocess
import sys
import tempfile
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
HOST = "10.0.2.2"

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

# Projects as people have them, without a hostrix.toml, in languages the server
# has nothing of: each answers with the name of its own.
LANGUAGES = {
    "node": {
        "package.json": json.dumps({
            "name": "node", "scripts": {"start": "node index.js"}, "dependencies": {"express": "^5"}}),
        "index.js": """const app = require("express")();
app.get("/", (_, answer) => answer.json({ language: "node" }));
app.listen(process.env.PORT);
""",
    },
    "python": {
        "requirements.txt": "flask\n",
        "app.py": """from flask import Flask

app = Flask(__name__)


@app.get("/")
def home():
    return {"language": "python"}
""",
    },
}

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


# Below those the system gives to connections (from 32768): a port chosen now
# is still free when its machine starts, or starts again. Each given once.
PORTS = iter(random.sample(range(20000, 32000), 12000))


def free_port():
    for port in PORTS:
        with contextlib.closing(socket.socket()) as s:
            try:
                s.bind(("127.0.0.1", port))
            except OSError:
                continue
            return port
    raise SystemExit("no port is free")


class Machine:
    """A virtual machine, its ports 22, 80, 443 and 7070 reached from here.

    `ports`: more of them, or those another machine had. The other machines
    reach them at `HOST`, as the ports of this one."""

    def __init__(self, name, image, work, key, slow, ports=None):
        self.name, self.work, self.key, self.slow = name, work / name, key, slow
        self.ports = {port: free_port() for port in (22, 80, 443, 7070)} | (ports or {})
        self.work.mkdir()
        self.disk = self.work / "disk.qcow2"
        run("qemu-img", "create", "-q", "-f", "qcow2", "-b", str(image.resolve()), "-F", "qcow2",
            str(self.disk), "12G")
        public = key.with_suffix(".pub").read_text().strip()
        # Given on a disk of its own, as many providers do: read before there is
        # a network. Over HTTP, a restart that finds it late starts from
        # nothing, and closes SSH to root.
        self.seed = self.work / "seed"
        self.seed.mkdir()
        (self.seed / "meta-data").write_text(
            f"instance-id: {uuid.uuid4()}\nlocal-hostname: {name.replace('.', '-')}\n")
        (self.seed / "user-data").write_text("#cloud-config\n" + json.dumps({
            "disable_root": False,
            "users": [{"name": "root", "ssh_authorized_keys": [public]}],
            "ssh_authorized_keys": [public],
            "package_update": False,
        }))
        self.process = None

    def boot(self):
        forwards = ",".join(f"hostfwd=tcp:127.0.0.1:{here}-:{there}" for there, here in self.ports.items())
        fast = ["-accel", "kvm", "-cpu", "host"] if not self.slow else ["-accel", "tcg,thread=multi", "-cpu", "max"]
        self.process = subprocess.Popen([
            "qemu-system-x86_64", "-machine", "q35", *fast, "-smp", "2", "-m", "2048",
            "-display", "none", "-serial", f"file:{self.work / 'console.log'}", "-monitor", "none",
            "-drive", f"file={self.disk},if=virtio,cache=unsafe",
            "-drive", f"driver=vvfat,dir={self.seed},label=cidata,if=virtio,read-only=on",
            "-device", "virtio-rng-pci",
            "-netdev", f"user,id=n,{forwards}", "-device", "virtio-net-pci,netdev=n",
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

    def lose(self):
        """The machine is lost at once: nothing is said to anyone, and what is
        sent there is not even refused."""
        self.process.send_signal(signal.SIGSTOP)

    def wake(self):
        """It goes on from where it was, as if no time had passed."""
        self.process.send_signal(signal.SIGCONT)

    def stop(self):
        if self.process and self.process.poll() is None:
            self.process.send_signal(signal.SIGCONT)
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

# The API of GitHub, that says yes to everything, with one repository: on the server itself, the only
# place where HOSTRIX reaches it without HTTPS.
GITHUB = r"""
git config --system --add safe.directory '*'
cat > /usr/local/lib/github.py <<'END'
import http.server, json

class GitHub(http.server.BaseHTTPRequestHandler):
    def answer(self):
        self.rfile.read(int(self.headers.get("content-length", 0)))
        said = {
            "id": 42, "slug": "vps", "name": "vps", "token": "ghs_vps",
            "expires_at": "2099-01-01T00:00:00Z", "permissions": {}, "repositories": [
                {"full_name": "acme/shop", "default_branch": "main", "private": True}],
        }
        if self.path.startswith("/app/installations?"):
            said = [{"id": 42, "account": {"login": "acme", "type": "Organization"},
                     "repository_selection": "all"}]
        elif self.path == "/repos/acme/shop":
            said = said["repositories"][0]
        body = json.dumps(said).encode()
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
grep -q 40000-42099,43000-43099 /proc/sys/net/ipv4/ip_local_reserved_ports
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


def push(owner, commit, name="shop"):
    payload = json.dumps({
        "ref": "refs/heads/main", "before": "0" * 40, "after": commit, "deleted": False, "forced": False,
        "repository": {"full_name": f"acme/{name}"}, "pusher": {"name": "shop"},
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


def languages(machine, ca):
    for name in LANGUAGES:
        def answered():
            status, _, body = machine.request(f"{name}.{BASE}", ca=ca)
            return status == 200 and json.loads(body) == {"language": name}

        eventually(f"the application in {name}", machine.patience(180), answered)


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


def committed(repository, message, files, identity=("Shop", "shop@example.com")):
    """Writes `files` in `repository` and commits them; the commit."""
    if not repository.is_dir():
        repository.mkdir()
        run("git", "-C", str(repository), "init", "-q", "-b", "main")
    for name, text in files.items():
        (repository / name).write_text(text)
    run("git", "-C", str(repository), "add", ".")
    run("git", "-C", str(repository), "-c", f"user.name={identity[0]}", "-c", f"user.email={identity[1]}",
        "commit", "-q", "-m", message)
    return run("git", "-C", str(repository), "rev-parse", "HEAD").strip()


class Trial:
    """The folder of a trial, its keys and its machines, stopped at its end."""

    def __init__(self, images, prepare=None, keep=False):
        if platform.machine() != "x86_64":
            raise SystemExit("the images are for x86_64")
        self.archive = ROOT / "dist/hostrix-linux-x86_64.tar.gz"
        if not self.archive.is_file():
            raise SystemExit("dist/ is missing: scripts/package.sh")
        self.slow = not os.access("/dev/kvm", os.R_OK | os.W_OK)
        self.images, self.prepare, self.keep, self.machines = images, prepare, keep, []
        images.mkdir(parents=True, exist_ok=True)

    def __enter__(self):
        self.work = pathlib.Path(tempfile.mkdtemp(prefix="hostrix-vps-"))
        self.key, self.app_key = self.work / "key", self.work / "github-app.pem"
        run("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(self.key))
        run("openssl", "genrsa", "-out", str(self.app_key), "2048")
        return self

    def __exit__(self, kind, error, _):
        if isinstance(error, subprocess.CalledProcessError):
            print(error.stdout, error.stderr, sep="\n", file=sys.stderr)
        if kind:
            for machine in self.machines:
                with contextlib.suppress(Exception):
                    print(f"== {machine.name}\n" + machine.sh(TOLD, timeout=60), file=sys.stderr)
        if not kind or not self.keep:
            for machine in self.machines:
                machine.stop()
            shutil.rmtree(self.work, ignore_errors=True)

    def image(self, name):
        file = self.images / f"{name}.qcow2"
        if not file.is_file():
            part = file.with_suffix(f".{uuid.uuid4().hex[:8]}")
            with urllib.request.urlopen(IMAGES[name]) as source, part.open("wb") as target:
                shutil.copyfileobj(source, target, 1 << 20)
            part.rename(file)
        return file

    def machine(self, place, system, ports=None, github=True):
        """One of `system`, up, its firewall on, with the archive of HOSTRIX in
        /root/dist and the repositories of `git/` in /srv/git."""
        machine = Machine(f"{place}-{system}", self.image(system), self.work, self.key, self.slow, ports)
        self.machines.append(machine)
        machine.boot()
        if self.prepare:
            machine.sh(self.prepare.read_text())
        machine.sh(FIREWALL)
        machine.sh("mkdir -p /root/dist /srv")
        for file in (self.archive, ROOT / "dist/SHA256SUMS", ROOT / "scripts/install.sh"):
            machine.copy(file, "/root/dist/")
        if github:
            machine.sh(GITHUB)
            machine.copy(self.work / "git", "/srv/git")
            machine.copy(self.app_key, "/root/github-app.pem")
        say(f"{machine.name}: up, its firewall on")
        return machine

    def install(self, machine, options=""):
        """Runs the installer there; what it says."""
        return machine.sh(f"{options} HOSTRIX_ARCHIVE=/root/dist/{self.archive.name} "
                          "bash /root/dist/install.sh 2>&1")


# What a machine says of a failure.
TOLD = r"""
journalctl -u hostrixd -u hostrix-agent -u hostrix-node -n 60 --no-pager
journalctl -u 'hostrix-ins_*' -n 30 --no-pager || true
tail -n 15 /var/log/hostrix-apps/*.log /var/lib/hostrix/logs/instances/*.log || true
journalctl -k -n 400 --no-pager | grep -i denied | tail -20 || true
"""
