#!/usr/bin/env python3
"""A server on the last release published, updated to this one: what its owner
had goes on, on a real server (a cloud image in a virtual machine).

    gh release download --dir before -p 'hostrix-linux-x86_64.tar.gz' -p SHA256SUMS
    python3 scripts/test-upgrade.py before [debian-13]

1. The release before is installed, and used: an application of an organisation,
   a service of its own (native_isolation = "systemd") whose health is a
   command; its variables; a domain that does not point here, for a network in
   front of the server.
2. The installer is run again with the archive of dist/. A visitor never stops
   asking for the site: how long it did not answer is said.
3. All of it answers as before; the next push is deployed; a domain asked for
   from then on is not served before it is proved.
4. hostrixd restarts, then is killed: its application never stops, the same
   process answers every request, and none runs twice.

Needs dist/ (scripts/package.sh), qemu-system-x86_64, qemu-img, ssh and git.
"""

import argparse
import contextlib
import pathlib
import time

from demonstrate import Visitor
from vps import (
    BASE, CONFIG, EMAIL, HOLDS, HOME, IMAGES, MANIFEST, PASSWORD, SERVER, WEBHOOKS, Owner, Trial, authority,
    committed, eventually, published, push, run, say, shop,
)

FRONT, LATER = "shop.front.test", "shop.later.test"


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("before", type=pathlib.Path, help="the folder of the release published before")
    parser.add_argument("system", nargs="?", choices=IMAGES, default="debian-13")
    parser.add_argument("--images", type=pathlib.Path, default=pathlib.Path.home() / ".cache/hostrix-images")
    parser.add_argument("--keep", action="store_true", help="leave the machine and its folder at a failure")
    given = parser.parse_args()
    asks = "import os, urllib.request; urllib.request.urlopen('http://127.0.0.1:' + os.environ['PORT'])"
    by_command = MANIFEST.replace('path = "/"', f'''command = "python3 -c \\"{asks}\\""\ngrace_secs = 20''')
    assert by_command != MANIFEST
    with Trial(given.images, None, given.keep) as trial:
        repository, bare = trial.work / "shop", trial.work / "git/acme/shop.git"
        commit = committed(repository, "The shop", {"hostrix.toml": by_command, "server.py": SERVER})
        run("git", "clone", "-q", "--bare", str(repository), str(bare))
        machine = trial.machine("server", given.system)
        machine.sh("mkdir -p /root/before")
        for name in (trial.archive.name, "SHA256SUMS"):
            machine.copy(given.before / name, "/root/before/")
        old = f"HOSTRIX_ARCHIVE=/root/before/{trial.archive.name} bash /root/dist/install.sh 2>&1"
        machine.sh(f"HOSTRIX_START=0 HOSTRIX_DOMAIN={HOME} HOSTRIX_EMAIL={EMAIL} HOSTRIX_PASSWORD='{PASSWORD}' {old}")
        machine.sh(CONFIG.format(base=BASE, webhooks=WEBHOOKS))
        machine.sh("sed -i 's|^native_isolation = .*|native_isolation = \"systemd\"|' /etc/hostrix/hostrix.toml")
        machine.sh(old)
        version = machine.sh("hostrixd --version").split()[1]
        ca = authority(machine)
        published(machine, ca)

        owner = Owner(machine, ca)
        app = owner.call("POST", "/v1/apps", {"name": "shop", "repository": "acme/shop", "branch": "main"})["id"]
        owner.call("POST", "/v1/organizations", {"name": "acme"})
        owner.call("POST", "/v1/organizations/acme/projects", {"name": "web"})
        owner.call("PUT", f"/v1/apps/{app}/project", {"organization": "acme", "project": "web"})
        owner.call("PATCH", f"/v1/apps/{app}/environments/production/variables",
                   {"dotenv": "GREETING=hello\nAPI_TOKEN=0123456789abcdef\n"})
        owner.call("POST", f"/v1/apps/{app}/domains", {"hostname": FRONT})
        push(owner, commit)
        count = owner.deployed(app, 0)
        had = {"greeting": "hello", "token": 16}
        shop(machine, ca, had)

        def served(name):
            return machine.request(name)[0] == 200 or None

        eventually("its other domain", machine.patience(20), lambda: served(FRONT))
        say(f"HOSTRIX {version}: an application deployed, its two domains answer")

        with Visitor(machine, ca) as visitor:
            time.sleep(5)
            began = time.monotonic()
            said = trial.install(machine)
            assert "configuration kept" in said, said
            now = machine.sh("hostrixd --version").split()[1]
            shop(machine, ca, had)
            eventually("its other domain", machine.patience(20), lambda: served(FRONT))
            time.sleep(5)
            asked, failed, gap = visitor.tally(began)
        say(f"updated to HOSTRIX {now}: {asked} requests meanwhile, {failed} without an answer, "
            f"{gap:.1f} s at most without one; the application, its variables and its domains are there")
        published(machine, ca)
        print(machine.sh(HOLDS))
        # Its command is no longer run beside it, with the rights of HOSTRIX.
        machine.sh("journalctl -u hostrixd --no-pager | grep -q 'only their port is checked'")

        owner = Owner(machine, ca)
        commit = committed(repository, "Its page is asked for", {"hostrix.toml": MANIFEST})
        run("git", "-C", str(repository), "push", "-q", str(bare), "main")
        machine.sh("rm -rf /srv/git")
        machine.copy(trial.work / "git", "/srv/git")
        push(owner, commit)
        owner.deployed(app, count)
        shop(machine, ca, had)
        owner.call("POST", f"/v1/apps/{app}/domains", {"hostname": LATER})
        time.sleep(3)
        assert served(FRONT) and not served(LATER), "a domain nobody proved is served"

        running = "systemctl list-units --no-legend --plain --state=running 'hostrix-ins_*'"
        pid = ("systemctl show -p MainPID --value $(" + running + " | cut -d ' ' -f 1)")

        def alone():
            pids = machine.sh(pid).split()
            return pids if len(pids) == 1 else None

        # The release before finishes its requests, then stops.
        before = eventually("one instance alone", machine.patience(60), alone)
        with Visitor(machine, ca) as visitor:
            for how in ("systemctl restart hostrixd", "kill -9 $(systemctl show -p MainPID --value hostrixd)"):
                time.sleep(3)
                began = time.monotonic()
                machine.sh(how)
                eventually("hostrixd again", machine.patience(60),
                           lambda: machine.sh("curl -fsS http://127.0.0.1:7070/health"))
                shop(machine, ca, had)
                time.sleep(3)
                asked, failed, gap = visitor.tally(began)
                assert not failed, f"{how}: {failed} of {asked} requests without an answer"
                assert machine.sh(pid).split() == before, machine.sh(running)
                say(f"{how.split('$')[0].strip()}: the same process answered {asked} requests, all of them, "
                    f"the longest wait {gap:.1f} s")
        with contextlib.suppress(Exception):
            print(machine.sh("journalctl -u hostrixd -p warning --no-pager | tail -n 15"))
        say("a push deployed since; a domain that nobody proved is not served")


if __name__ == "__main__":
    main()
