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
import pathlib
import subprocess

from vps import (
    BASE, CONFIG, EMAIL, HOLDS, HOME, IMAGES, LANGUAGES, MANIFEST, MOVE, PASSWORD, SERVER, WEBHOOKS, Owner, Trial,
    authority, committed, eventually, languages, published, push, run, say, shop,
)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("first", choices=IMAGES)
    parser.add_argument("second", choices=IMAGES)
    parser.add_argument("--images", type=pathlib.Path, default=pathlib.Path.home() / ".cache/hostrix-images")
    parser.add_argument("--prepare", type=pathlib.Path, help="a script run first on each machine, as root")
    parser.add_argument("--keep", action="store_true", help="leave the machines and their folder at a failure")
    given = parser.parse_args()
    with Trial(given.images, given.prepare, given.keep) as trial:
        commit = committed(trial.work / "shop", "The shop", {"hostrix.toml": MANIFEST, "server.py": SERVER})
        run("git", "clone", "-q", "--bare", str(trial.work / "shop"), str(trial.work / "git/acme/shop.git"))
        commits = {name: committed(trial.work / name, name, files) for name, files in LANGUAGES.items()}
        for name in commits:
            run("git", "clone", "-q", "--bare", str(trial.work / name), str(trial.work / f"git/acme/{name}.git"))
        say(f"machines: {given.first}, {given.second}" + (" (no /dev/kvm: slowly)" if trial.slow else ""))
        with concurrent.futures.ThreadPoolExecutor() as pool:
            old, new = pool.map(trial.machine, ("old", "new"), (given.first, given.second))

        # Not started before its certificates are its own: Let's Encrypt knows
        # nothing of these names.
        trial.install(old, f"HOSTRIX_START=0 HOSTRIX_DOMAIN={HOME} HOSTRIX_EMAIL={EMAIL} HOSTRIX_PASSWORD='{PASSWORD}'")
        old.sh(CONFIG.format(base=BASE, webhooks=WEBHOOKS))
        said = trial.install(old)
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
        for name, its in commits.items():
            made = owner.call("POST", "/v1/apps", {"name": name, "repository": f"acme/{name}", "branch": "main"})
            push(owner, its, name)
            owner.deployed(made["id"], 0)
        languages(old, ca)
        say(f"deployed too, on a server that has nothing of them: {', '.join(commits)}")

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
        # A circle in the order of the services: systemd drops one of them, not
        # always the same.
        circle = old.sh("journalctl -b -o cat --no-pager | grep -iE 'ordering cycle|found dependency on' || true")
        assert "hostrix" not in circle, circle
        shop(old, ca, {"greeting": "again", "token": 16})
        published(old, ca)
        say("killed, then the machine restarted: the application answers again")

        old.sh(f"systemctl stop hostrixd; HOSTRIX_MOVE_PASSPHRASE='{MOVE}' runuser -u hostrix -- "
               "/usr/local/bin/hostrixd --config /etc/hostrix/hostrix.toml --move-out /var/lib/hostrix/move 2>&1")
        old.fetch("/var/lib/hostrix/move", trial.work / "move")
        old.stop()
        new.copy(trial.work / "move", "/root/hostrix-move")
        said = trial.install(new, f"HOSTRIX_MOVE_IN=/root/hostrix-move HOSTRIX_MOVE_PASSPHRASE='{MOVE}'")
        assert "server brought here" in said and "80 and 443 let in" in said, said
        assert "/etc/hostrix/github-app.pem" in said and "/etc/hostrix/hostrix.env" in said, said
        ca = authority(new)
        published(new, ca)
        shop(new, ca, {"greeting": "again", "token": 16})
        languages(new, ca)
        print(new.sh(HOLDS))
        owner = Owner(new, ca)
        push(owner, commit)
        owner.deployed(app, count)
        shop(new, ca, {"greeting": "again", "token": 16})
        say(f"moved from {given.first} to {given.second}: the application, its variables, its pushes")


if __name__ == "__main__":
    main()
