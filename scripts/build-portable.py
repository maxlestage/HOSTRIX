#!/usr/bin/env python3
"""Builds the programs of HOSTRIX for old and new Linux systems alike.

Compiled as usual, a program needs the C library of the machine that built
it, or a newer one: a release made on a recent system would start on few
servers. Linked with Zig against glibc 2.28 (2018), it starts on Debian 10,
Ubuntu 20.04, RHEL, AlmaLinux and Rocky Linux 8, and on everything after.

    python3 scripts/build-portable.py          # into target/portable/bin
    HOSTRIX_BINARIES=target/portable/bin sh scripts/package.sh

Zig and cargo-zigbuild come from PyPI, their versions and hashes in
packaging/portable-requirements.txt, into target/portable/tools.
"""

import hashlib
import os
import platform
import re
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "target" / "portable"
REQUIREMENTS = ROOT / "packaging" / "portable-requirements.txt"
GLIBC = (2, 28)
PROGRAMS = {
    "hostrixd": "hostrixd",
    "hostrix-agent": "hostrix-agent",
    "hostrix-node": "hostrix-node",
    "hostrix-cli": "hostrix",
}


def tools() -> Path:
    """The tools, installed once for each version of the requirements."""
    wanted = hashlib.sha256(REQUIREMENTS.read_bytes()).hexdigest()
    home = OUT / "tools"
    mark = home / "installed"
    if not mark.is_file() or mark.read_text() != wanted:
        shutil.rmtree(home, ignore_errors=True)
        subprocess.run(
            [sys.executable, "-m", "pip", "install", "--quiet", "--no-deps",
             "--disable-pip-version-check", "--only-binary", ":all:",
             "--require-hashes", "--target", home, "-r", REQUIREMENTS],
            check=True,
        )
        mark.write_text(wanted)
    return home


def needs(program: Path) -> tuple[int, int]:
    """The most recent glibc `program` asks for."""
    found = re.findall(rb"GLIBC_(\d+)\.(\d+)", program.read_bytes())
    return max(((int(a), int(b)) for a, b in found), default=(0, 0))


def main() -> int:
    machine = platform.machine()
    if machine not in ("x86_64", "aarch64"):
        print(f"HOSTRIX is not built for {machine}", file=sys.stderr)
        return 1
    target = f"{machine}-unknown-linux-gnu"
    home = tools()
    env = dict(os.environ)
    env["PATH"] = f"{home / 'bin'}{os.pathsep}{env['PATH']}"
    env["CARGO_ZIGBUILD_ZIG_PATH"] = str(home / "ziglang" / "zig")
    subprocess.run(["rustup", "target", "add", target], check=True, cwd=ROOT)
    command = ["cargo", "zigbuild", "--release", "--locked", "--target-dir", str(OUT),
               "--target", f"{target}.{GLIBC[0]}.{GLIBC[1]}"]
    for package in PROGRAMS:
        command += ["-p", package]
    subprocess.run(command, check=True, cwd=ROOT, env=env)
    binaries = OUT / "bin"
    binaries.mkdir(parents=True, exist_ok=True)
    too_new = False
    for name in PROGRAMS.values():
        built = OUT / target / "release" / name
        glibc = needs(built)
        too_new |= glibc > GLIBC
        shutil.copy2(built, binaries / name)
        print(f"{name}: glibc {glibc[0]}.{glibc[1]}, {built.stat().st_size >> 20} MiB")
    if too_new:
        print(f"a program needs more than glibc {GLIBC[0]}.{GLIBC[1]}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
