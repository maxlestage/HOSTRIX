#!/usr/bin/env python3
"""The load test of the whole cloud: a global Control Plane and its regions.

    cargo build --release -p hostrixd
    tools/load_regions.py --regions 4 --apps 25 --out regions.json
    rythme tools/load_report.ry regions.json     # the table, and the limits

Real servers, each on its own ports of this machine, one step after the other:

1. join: the regions connect by themselves;
2. create: the applications of each region, until the global one has them all;
3. deploy: it orders every one of them deployed, all at once, until it knows
   that each serves;
4. alone: it is killed while every region is asked through its proxy, and
   while one application in ten is deployed there: no request may fail;
5. back: started again, until it knows all that happened meanwhile;
6. lost: a region is killed, until it is said to be; the others are asked.

What each region is given to run, and how it is asked, is in tools/load.py.
"""

import argparse
import concurrent.futures
import json
import os
import pathlib
import tempfile
import time

import load
from load import EMAIL, PASSWORD, Load, say, summary

LISTEN = "127.0.0.1:16500"

GLOBAL = """[paths]
data_dir = "{data}"
[api]
listen = "127.0.0.1:0"
rate_limit_per_second = 100000
rate_limit_burst = 100000
[proxy]
http_port = 16080
[cluster]
listen = "{listen}"
heartbeat_timeout_secs = 15
[log]
format = "json"
"""


def ports(nth):
    """Those of a region: 1,400 from 17000, under those Linux gives."""
    first = 17000 + nth * 1500
    return {"proxy": first, "tls": first + 1, "apps": (first + 10, first + 709),
            "services": (first + 710, first + 1409)}


class Above(Load):
    """The global Control Plane: it runs nothing itself."""

    def prepare(self):
        self.config = self.folder / "hostrix.toml"
        self.config.write_text(GLOBAL.format(data=self.folder / "data", listen=LISTEN))
        self.program("--create-owner", EMAIL, "--name", "Owner", env={"HOSTRIX_OWNER_PASSWORD": PASSWORD})

    def kill(self):
        self.hostrixd.kill()
        self.hostrixd.wait()

    def cluster(self, nth):
        return self.api.good("GET", f"/v1/clusters/c{nth}")


class Cloud:
    def __init__(self, folder, options):
        self.options = options
        self.above = Above(folder / "global", options)
        self.regions = []
        for nth in range(options.regions):
            here = folder / f"region{nth}"
            more = f'[region]\nenrollment = "{here}/region.json"\ncontrol = "{LISTEN}"\n'
            self.regions.append(Load(here, options, ports(nth), more))

    def each(self, what, items=None, threads=16):
        with concurrent.futures.ThreadPoolExecutor(threads) as pool:
            return list(pool.map(what, self.places if items is None else items))

    @property
    def places(self):
        return list(enumerate(self.regions))

    def end(self):
        for server in [self.above, *self.regions]:
            server.end()

    def why(self, nth, region, known):
        """What stopped the applications of a region that do not run its commit;
        `known`: what the global Control Plane says of them."""
        listed, _ = region.api.good("GET", "/v1/apps")
        for app in listed:
            if known.get(app["name"]) != region.commit:
                did, _ = region.api.good("GET", f"/v1/apps/{app['id']}/deployments")
                yield f"  r{nth} {app['name']}: known there at {known.get(app['name'])}, here {did[:1]}"

    def until(self, what, within, fine, serving=False):
        """How long until `fine` says so, in seconds, and the times of the API;
        `serving`: every application is awaited at the commit of its region."""
        since, times = time.monotonic(), []
        while True:
            answers = [self.above.cluster(nth) for nth, _ in self.places]
            times += [took for _, took in answers]
            self.above.memory()
            if fine([said for said, _ in answers]):
                return time.monotonic() - since, times
            if time.monotonic() - since > within:
                said = [line for (nth, region), (one, _) in zip(self.places, answers) if serving
                        for line in self.why(nth, region, {app["name"]: app["commit"] for app in one["apps"]})]
                raise SystemExit("\n".join([f"{what}: not within {within} s", *said]))
            time.sleep(0.25)

    def asked(self, regions, work):
        """What each region answers through its proxy while `work` is done."""
        asking = [region.ask(self.options.seconds) for region in regions]
        done = work()
        told = [json.loads(one.communicate()[0]) for one in asking]
        return done, {
            "wrong": sum(one["wrong"] for one in told),
            "per_second": round(sum(one["per_second"] for one in told)),
            "p99_ms": max(one["p99_ms"] for one in told)}

    def connected(self, answers):
        return all(one["cluster"]["state"] == "online" for one in answers)

    def steps(self):
        apps, regions = self.options.apps, len(self.regions)
        total = apps * regions
        self.above.start()
        for nth, region in self.places:
            self.above.api.good("POST", "/v1/regions", {"name": f"r{nth}"})
            given, _ = self.above.api.good("POST", "/v1/clusters", {"name": f"c{nth}", "region": f"r{nth}"})
            (region.folder / "region.json").write_text(json.dumps(given))
        since = time.monotonic()
        self.each(lambda place: place[1].start())
        self.until("the regions connected", 60, self.connected)
        yield "join", {"seconds": round(time.monotonic() - since, 2)}

        since = time.monotonic()
        names = [(region, n) for _, region in self.places for n in range(apps)]
        self.each(lambda one: one[0].api.good("POST", "/v1/apps", {
            "name": f"load-{one[1]}", "repository": f"acme/load-{one[1]}", "branch": "main"}), names)
        made = time.monotonic() - since
        _, times = self.until("every application known", 60, lambda answers: all(
            len(one["apps"]) == apps for one in answers))
        yield "create", {"seconds": round(made, 2), "known_seconds": round(time.monotonic() - since, 2),
                         **summary(times)}

        since = time.monotonic()
        orders = self.each(lambda one: self.above.api.good("POST", f"/v1/clusters/c{one[0]}/orders", {
            "do": "deploy", "app": f"load-{one[1]}", "commit": self.regions[one[0]].commit})[1],
            [(nth, n) for nth, _ in self.places for n in range(apps)], threads=32)
        _, times = self.until("every application deployed", 60 + total * 3, lambda answers: all(
            sum(app["commit"] == region.commit for app in one["apps"]) == apps
            for one, (_, region) in zip(answers, self.places)), serving=True)
        took = time.monotonic() - since
        yield "deploy", {"seconds": round(took, 1), "per_minute": round(total / took * 60),
                         "orders": summary(orders), "api": summary(times)}

        some = range(0, apps, 10)

        def alone():
            self.above.kill()
            def there(place):
                region = place[1]
                region.commit = region.push_commit()
                listed, _ = region.api.good("GET", "/v1/apps")
                region.ids = {int(app["name"].removeprefix("load-")): app["id"] for app in listed}
                for n in some:
                    region.push(n)
                region.deployed(some, 120)
            self.each(there)

        _, traffic = self.asked(self.regions, alone)
        yield "alone", {"deployed": len(some) * regions, "traffic": traffic}

        since = time.monotonic()
        ready = self.above.start()
        self.until("what happened meanwhile", 90, lambda answers: self.connected(answers) and all(
            sum(app["commit"] == region.commit for app in one["apps"]) == len(some)
            for one, (_, region) in zip(answers, self.places)))
        yield "back", {"ready_seconds": round(ready, 2), "seconds": round(time.monotonic() - since, 1)}

        gone, others = self.regions[0], self.regions[1:]

        def lose():
            gone.end()
            return self.until("the region lost", 60, lambda answers: answers[0]["cluster"]["state"] != "online")[0]

        seconds, traffic = self.asked(others, lose)
        yield "lost", {"seconds": round(seconds, 1), "traffic": traffic}
        yield "memory", {"now_mib": self.above.memory(), "peak_mib": self.above.peak}


def main():
    words = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    words.add_argument("--regions", type=int, default=4, help="from 2 to 10")
    words.add_argument("--apps", type=int, default=25, help="in each region, 100 at most")
    words.add_argument("--hostrixd", default=str(load.ROOT / "target/release/hostrixd"))
    words.add_argument("--parallel", type=int, default=2, help="builds at once, in each region")
    words.add_argument("--clients", type=int, default=20, help="connections asking each region at once")
    words.add_argument("--seconds", type=int, default=20, help="how long they ask")
    words.add_argument("--out", type=pathlib.Path, help="the measures, in JSON")
    options = words.parse_args()
    if not (2 <= options.regions <= 10 and 1 <= options.apps <= 100):
        words.error("from 2 to 10 regions, and from 1 to 100 applications in each")
    measures = {"regions": options.regions, "apps": options.regions * options.apps, "cpus": os.cpu_count()}
    with tempfile.TemporaryDirectory(prefix="hostrix-regions-") as folder:
        folder = pathlib.Path(folder).resolve()
        for name in ["global", *(f"region{n}" for n in range(options.regions))]:
            (folder / name).mkdir()
        cloud = Cloud(folder, options)
        try:
            cloud.each(lambda server: server.prepare(), [cloud.above, *cloud.regions], threads=4)
            for name, measured in cloud.steps():
                say(f"{name}: {json.dumps(measured)}")
                measures[name] = measured
        finally:
            cloud.end()
    text = json.dumps(measures, indent=2)
    if options.out:
        options.out.write_text(text + "\n")
    print(text)


if __name__ == "__main__":
    main()
