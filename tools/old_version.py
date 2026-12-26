#!/usr/bin/env python3
"""What a published version of HOSTRIX leaves on a server, for the tests to
open with the version of today.

    git archive v0.1.0 | tar x -C /tmp/v0.1.0
    cargo build -p hostrixd      # there
    tools/old_version.py /tmp/v0.1.0/target/debug/hostrixd

It runs that hostrixd on a server of its own (a temporary folder, a stand-in
for GitHub), makes a little of everything it can through its API, keeps what
the API answers, takes a backup, and packs it all in
`apps/hostrixd/tests/versions/<version>.tar.gz`. Once for each version, when it
is published: `apps/hostrixd/tests/versions.rs` opens each of them. Every key
and password in it is of that test alone.
"""

import argparse
import json
import pathlib
import tarfile
import tempfile
import threading
import time

import load

PASSPHRASE = "a passphrase kept elsewhere"
SECRET = "the value of the secret"

# What every version so far reads.
CONFIG = """[paths]
data_dir = "{data}"

[api]
listen = "127.0.0.1:0"

[proxy]
http_port = 16180
app_port_start = 16200
app_port_end = 16299

[backups]
dir = "{backups}"
every_hours = 1000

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
output = "public"

[health]
path = "/"
"""


class Old(load.Load):
    def __init__(self, folder, options):
        super().__init__(folder, options)
        self.config = folder / "hostrix.toml"

    def prepare(self):
        work, mirror = self.folder / "work", self.folder / "git"
        (work / "public").mkdir(parents=True)
        (mirror / "acme").mkdir(parents=True)
        (work / "public/index.html").write_text("<h1>Shop</h1>\n")
        (work / "hostrix.toml").write_text(MANIFEST)
        self.git("init", "-q", "-b", "main")
        self.git("add", ".")
        self.git("commit", "-q", "-m", "The shop")
        load.run("git", "clone", "-q", "--bare", str(work), str(mirror / "acme/shop.git"))
        self.commit = self.git("rev-parse", "HEAD").strip()
        key = self.folder / "github-app.pem"
        load.run("openssl", "genrsa", "-out", str(key), "2048")
        github = load.Server(("127.0.0.1", 0), load.GitHub)
        threading.Thread(target=github.serve_forever, daemon=True).start()
        self.config.write_text(CONFIG.format(
            data=self.folder / "data", backups=self.folder / "backups", mirror=mirror, key=key,
            github=f"http://127.0.0.1:{github.server_port}", secret=load.WEBHOOKS))
        self.program("--create-owner", load.EMAIL, "--name", "Owner",
                     env={"HOSTRIX_OWNER_PASSWORD": load.PASSWORD})

    def fill(self):
        """A little of everything; answers what only it knows."""
        good = lambda *words: self.api.good(*words)[0]
        app = good("POST", "/v1/apps", {"name": "shop", "repository": "acme/shop", "branch": "main"})
        self.ids = {0: app["id"]}
        good("POST", "/v1/apps", {"name": "blog"})
        good("POST", "/v1/users", {"email": "ada@example.com", "name": "Ada", "role": "developer",
                                   "password": "a long password of Ada"})
        token = good("POST", "/v1/tokens", {"name": "phone"})
        good("PUT", f"/v1/apps/{app['id']}/secrets/KEY", {"value": SECRET})
        good("POST", f"/v1/apps/{app['id']}/domains", {"hostname": "shop.example.com"})
        body = {
            "ref": "refs/heads/main", "before": "0" * 40, "after": self.commit, "deleted": False,
            "forced": False, "repository": {"full_name": "acme/shop"}, "pusher": {"name": "shop"},
            "head_commit": {"message": "The shop"}, "installation": {"id": 42}}
        self.announce(body)
        for _ in range(240):
            last = good("GET", f"/v1/apps/{app['id']}/deployments")[:1]
            if last and last[0]["status"] == "succeeded":
                break
            if last and last[0]["status"] in ("failed", "cancelled"):
                raise SystemExit(f"the deployment: {last}")
            time.sleep(0.5)
        else:
            raise SystemExit("never deployed")
        return app["id"], token["token"]

    def announce(self, body):
        text = json.dumps(body).encode()
        signed = load.hmac.new(load.WEBHOOKS.encode(), text, load.hashlib.sha256).hexdigest()
        status, answer, _ = self.api.call("POST", "/v1/webhooks/github", text, {
            "x-github-event": "push", "x-github-delivery": str(load.uuid.uuid4()),
            "x-hub-signature-256": f"sha256={signed}"})
        assert status < 300, (status, answer)


def main():
    words = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    words.add_argument("hostrixd", type=pathlib.Path)
    options = words.parse_args()
    options.hostrixd = str(options.hostrixd.resolve())
    options.apps, options.parallel = 1, 1
    with tempfile.TemporaryDirectory(prefix="hostrix-old-") as folder:
        folder = pathlib.Path(folder)
        old = Old(folder, options)
        try:
            old.prepare()
            old.start()
            app, token = old.fill()
            volume = folder / "data/volumes" / app / "data"
            volume.mkdir(parents=True)
            (volume / "orders.csv").write_text("1,a cat\n")
            get = lambda path: old.api.good("GET", path)[0]
            version = get("/v1/info")["version"]
            paths = ["/v1/me", "/v1/users", "/v1/tokens", "/v1/apps", "/v1/audit", *(
                f"/v1/apps/{app}{rest}" for rest in (
                    "", "/releases", "/deployments", "/domains", "/secrets", "/volumes"))]
            answers = {path: get(path) for path in paths}
            old.stop()
            old.program("--backup-now", env={"HOSTRIX_BACKUPS__PASSPHRASE": PASSPHRASE})
        finally:
            old.end()
        (folder / "kept.json").write_text(json.dumps({
            "version": version, "email": load.EMAIL, "password": load.PASSWORD, "token": token,
            "app": app, "commit": old.commit, "answers": answers}, indent=1))
        to = load.ROOT / "apps/hostrixd/tests/versions" / f"{version}.tar.gz"
        to.parent.mkdir(exist_ok=True)
        with tarfile.open(to, "w:gz") as packed:
            for name in ("kept.json", "backups", "git", "data/db", "data/secrets", "data/volumes"):
                packed.add(folder / name, name)
        load.say(f"{to}: {to.stat().st_size // 1024} KiB")


if __name__ == "__main__":
    main()
