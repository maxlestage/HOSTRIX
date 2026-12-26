# What is used, and what it costs

HOSTRIX counts what each thing takes, for the whole server and for each
[organisation](operations.md#organisations). It is counted here, and asks no
payment provider for anything.

## What was used

```sh
hostrix consumption                              # this month, thing by thing
hostrix consumption --org acme --month 2026-11   # an organisation, another month
hostrix consumption --from 2026-11-01 --to 2026-11-15 --days
```

| What | How it counts |
| --- | --- |
| Application | What was measured: its processor, its memory, its volumes, its traffic, its requests |
| Machine | What it was given, used or not; its disk alone while it is stopped |
| Database | The same, once more for each copy that is there |
| Disk | Its size |
| Bucket | What it holds, every version of its objects, looked at once an hour |

- **Hours**: a core-hour is one core for an hour, or two for half an hour. Memory and disk
  count in hours of a GiB.
- **It stays**: what was deleted, or went to another organisation, still counts where it was,
  up to then. The days are kept for good, in the database and its backups.
- **What was not seen is not counted**: neither the time this server was down, past fifteen
  minutes, nor what does not work. A machine or a database that cannot start counts for its
  disk alone, and one that waits for room counts for the size it still has. The last minutes
  before a machine, a database, a disk or a bucket is deleted may be missing (five, an hour for
  a bucket), and those before this server stops all at once.
- The volumes of an application count while it sleeps or is stopped too.
- Days are in UTC.

`GET /v1/consumption` and `GET /v1/organizations/:org/consumption` say the same, with whole
numbers to add up (`cpu_milli_secs`, `memory_mib_secs`, `disk_mib_secs`) beside the hours. It
takes `view_metrics` on what is asked: the role **billing** has it. What an
[access rule](operations.md#programs-limited-tokens-rules-of-access) keeps from whoever asks is left out.
