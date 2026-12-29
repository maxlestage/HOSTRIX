#!/usr/bin/env python3
"""From which version the packages of Python and of Ruby go with each version of
their language.

A package written in C or in Rust brings programs made for each version of the
language: pinned at a version from before, it has none for a newer one, and is
refused, or compiled by the server, which mostly fails. This tool asks PyPI and
RubyGems for the first version of each package that goes with each Python and
each Ruby, and writes the tables that HOSTRIX reads
(`crates/hostrix-dependency/src/aged/*.txt`):

    python3 tools/pins.py

A line has a package, then for each Python the first version that goes with it;
`3.13=1.10.19,2.9.0` when a newer major version came first without it.

To run again when a Python or a Ruby comes out, once the packages have caught up.
"""

import json
import pathlib
import re
import urllib.request
from concurrent.futures import ThreadPoolExecutor

TABLES = pathlib.Path(__file__).parent.parent / "crates/hostrix-dependency/src/aged"
OLDEST = 8
# What brings programs, and is asked for by many.
WHEELS = """aiohttp argon2-cffi-bindings asyncpg blis brotli catboost cffi confluent-kafka cymem
    duckdb faiss-cpu fiona frozenlist gevent greenlet grpcio grpcio-tools h5py hiredis httptools kiwisolver
    lxml matplotlib msgpack multidict murmurhash numba numpy
    onnxruntime opencv-python orjson pandas pillow preshed psycopg-binary psycopg2-binary
    pyarrow pydantic-core pymongo pymssql pyproj pyyaml pyzmq rasterio regex rpds-py
    scikit-image scikit-learn scipy sentencepiece shapely spacy sqlalchemy thinc tiktoken
    tensorflow tokenizers torch torchaudio torchvision uvloop wrapt yarl zstandard""".split()
# Without programs, and that stop on a newer Python: what they say of
# themselves.
SAYS = ["django", "pydantic"]
GEMS = ["ffi", "google-protobuf", "grpc", "nokogiri", "sqlite3", "tiny_tds"]
RUBIES = [(2, 6), (2, 7), (3, 0), (3, 1), (3, 2), (3, 3), (3, 4), (4, 0), (4, 1)]
# What its guide says: it is written in Ruby, and stops on a newer one.
RAILS = "rails 2.6=5.2.3 2.7=5.2.4 3.0=6.1 3.1=7.0 3.2=7.0.4 3.3=7.1 3.4=7.2 4.0=8.0 4.1=8.0"


def ask(path, at="https://pypi.org/pypi"):
    """What PyPI, or another, says at `path`."""
    address = f"{at}/{path}.json" if "ruby" in at else f"{at}/{path}/json"
    request = urllib.request.Request(address, headers={"User-Agent": "pins-table"})
    with urllib.request.urlopen(request, timeout=60) as answer:
        return json.load(answer)


def number(version):
    """A stable version as numbers, to compare them."""
    return tuple(map(int, version.split("."))) if re.fullmatch(r"\d+(\.\d+)*", version) else None


def pythons(filename):
    """The versions 3.x of Python that a wheel for Linux is made for; those that
    go with any say nothing."""
    _, python, abi, platform = filename.removesuffix(".whl").rsplit("-", 3)
    if not ("manylinux" in platform and "x86_64" in platform) or re.fullmatch(r"cp3\d+t", abi):
        return []
    found = [int(tag[3:]) for tag in python.split(".") if re.fullmatch(r"cp3\d+", tag)]
    # One made for the stable part of Python goes with the ones after.
    return range(min(found), 100) if "abi3" in abi and found else found


def firsts(versions):
    """For each Python, the first version that goes with it, and that of the
    major versions that began without it; `versions` says for each, in any
    order, the Pythons it goes with."""
    versions = sorted((number(version), set(minors)) for version, minors in versions if number(version))
    began, table = {}, {}
    for at, minors in versions:
        began.setdefault(at[0], at)
        for minor in minors:
            found = table.setdefault(minor, [])
            if not found or found[-1][0] != at[0] and at[0] not in {f[0] for f in found}:
                found.append(at)
    return {minor: [at for i, at in enumerate(found) if i == 0 or at != began[at[0]]]
            for minor, found in table.items()}


def of_wheels(package):
    """The first versions of `package` with a wheel for each Python."""
    said = []
    for version, files in ask(package)["releases"].items():
        wheels = [f["filename"] for f in files if f["filename"].endswith(".whl") and not f["yanked"]]
        if files:
            said.append((version, [minor for wheel in wheels for minor in pythons(wheel)]))
    return firsts(said)


def of_words(package):
    """The first versions of `package` that say they go with each Python."""
    versions = [v for v in ask(package)["releases"] if (number(v) or (0,)) >= (1, 8)]
    with ThreadPoolExecutor(8) as pool:
        told = pool.map(lambda v: ask(f"{package}/{v}")["info"]["classifiers"], versions)
    word = re.compile(r"Programming Language :: Python :: 3\.(\d+)")
    return firsts([(version, [int(found[1]) for line in lines if (found := word.fullmatch(line))])
                   for version, lines in zip(versions, told)])


def of_gems(gem):
    """The first versions of `gem` with programs for each Ruby."""
    said = {}
    for version in ask(gem, "https://rubygems.org/api/v1/versions"):
        rubies = said.setdefault(version["number"], [])
        # `>= 3.2, < 4.1.dev`; that of the sources has no end.
        end = re.search(r"< (\d+)\.(\d+)", version["ruby_version"] or "")
        if version["platform"] in ("x86_64-linux", "x86_64-linux-gnu") and end:
            start = re.search(r">= (\d+)\.(\d+)", version["ruby_version"])
            start = tuple(map(int, start.groups())) if start else RUBIES[0]
            rubies += [r for r in RUBIES if start <= r < tuple(map(int, end.groups()))]
    return firsts(list(said.items()))


def write(name, what, lines):
    """Writes the table `name`."""
    (TABLES / name).write_text(f"# Made by tools/pins.py: the first version of each package for each {what}.\n"
                               + "\n".join(sorted(lines)) + "\n")
    print(f"{name}: {len(lines)} packages")


def line(package, first, names):
    """The line of `package`, for the versions of the language in `names`."""
    said = (f"{name}={','.join('.'.join(map(str, at)) for at in first[key])}"
            for key, name in names if key in first)
    return " ".join([package, *said])


def main():
    with ThreadPoolExecutor(8) as pool:
        tables = list(zip(WHEELS, pool.map(of_wheels, WHEELS)))
        gems = list(zip(GEMS, pool.map(of_gems, GEMS)))
    tables += [(name, of_words(name)) for name in SAYS]
    # The newest that is out, and that its packages have caught up with.
    newest = max(minor for _, first in tables if 99 not in first for minor in first)
    names = [(minor, f"3.{minor}") for minor in range(OLDEST, newest + 1)]
    write("python.txt", "Python", [line(package, first, names) for package, first in tables])
    names = [(ruby, f"{ruby[0]}.{ruby[1]}") for ruby in RUBIES]
    write("ruby.txt", "Ruby", [line(gem, first, names) for gem, first in gems] + [RAILS])


if __name__ == "__main__":
    main()
