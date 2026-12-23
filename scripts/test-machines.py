#!/usr/bin/env python3
"""Makes a real virtual machine, under systemd and with what
packaging/hostrix-machines.service says: the test `qemu` of hostrix-compute,
on the image of Debian. Run by the CI, on a machine with KVM, by someone who
may use sudo; in /var/lib/hostrix/machines-test, removed at the end.
"""

import hashlib
import json
import os
import re
import subprocess
import sys
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
UNIT = ROOT / "packaging/hostrix-machines.service"
DIR = Path("/var/lib/hostrix/machines-test")
IMAGES = "https://cloud.debian.org/images/cloud/trixie/latest"
IMAGE = "debian-13-genericcloud-amd64.qcow2"
# The lines of the unit that say what the service may do.
SAYS = re.compile(
    r"(CapabilityBoundingSet|NoNewPrivileges|Protect\w+|ReadWritePaths|PrivateTmp"
    r"|Restrict\w+|LockPersonality|LimitCORE)="
)


def test_program():
    """The path of the test, built."""
    built = subprocess.run(
        ["cargo", "test", "--locked", "--no-run", "--message-format=json",
         "-p", "hostrix-compute", "--test", "qemu"],
        cwd=ROOT, check=True, stdout=subprocess.PIPE,
    )
    for line in built.stdout.splitlines():
        message = json.loads(line)
        if message.get("executable") and message["target"]["name"] == "qemu":
            return message["executable"]
    sys.exit("no test was built")


def fetch(target):
    """The image of Debian, as its list of checksums has it."""
    with urllib.request.urlopen(f"{IMAGES}/SHA512SUMS", timeout=60) as answer:
        sums = dict(reversed(line.split()) for line in answer.read().decode().splitlines())
    digest = hashlib.sha512()
    with urllib.request.urlopen(f"{IMAGES}/{IMAGE}", timeout=60) as answer, target.open("wb") as file:
        while block := answer.read(1 << 20):
            digest.update(block)
            file.write(block)
    if digest.hexdigest() != sums[IMAGE]:
        sys.exit(f"{IMAGE} is not what its publisher says")


def main():
    if DIR.exists():
        sys.exit(f"{DIR} is there already")
    program = test_program()
    may = [line for line in UNIT.read_text().splitlines() if SAYS.match(line)]
    if len(may) < 8:
        sys.exit(f"{UNIT} says too little")
    uid, gid = os.getuid(), os.getgid()
    subprocess.run(["sudo", "install", "-d", "-o", str(uid), "-g", str(gid), DIR], check=True)
    try:
        # Out of the home folder, that the service does not see.
        test = DIR / "test"
        subprocess.run(["install", "-m", "0755", program, test], check=True)
        fetch(DIR / IMAGE)
        # Whoever runs this may use KVM, as the group kvm lets hostrix.
        subprocess.run(["sudo", "chmod", "0666", "/dev/kvm"], check=True)
        limits = [word for line in may for word in ("-p", line)]
        done = subprocess.run(
            ["sudo", "systemd-run", "--wait", "--pipe", "--collect", "--quiet", *limits,
             f"--uid={uid}", f"--gid={gid}", f"--working-directory={DIR}",
             "--setenv=PATH=/usr/bin:/bin", f"--setenv=HOSTRIX_MACHINE_IMAGE={DIR / IMAGE}",
             "--setenv=HOSTRIX_MACHINE_KVM=1", test, "--nocapture"],
            timeout=1200,
        )
        return done.returncode
    finally:
        subprocess.run(["sudo", "rm", "-rf", DIR], check=True)


if __name__ == "__main__":
    sys.exit(main())
