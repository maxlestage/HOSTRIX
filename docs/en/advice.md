# Recommendations

Every hour HOSTRIX looks at what was measured, spent and broken, and says what
could be better. **Nothing is applied by itself**: a person approves or refuses,
from the page Recommendations of the dashboard, with `hostrix recommendations`,
or through the API.

All of it is worked out on the server, with fixed rules and your own measures;
nothing leaves it.

## What is recommended

| Kind | What makes it say so | What approving does |
| --- | --- | --- |
| `oversized` | More memory, CPU or instances than was taken over 7 days | A scale, as if by hand |
| `tight` | An instance reached nine tenths of its limit | A scale |
| `growth` | At the pace of the last days, the limit is reached within two weeks | A scale |
| `placement` | Every instance in one place when they could be apart, or on a node to be emptied | The instances are placed again |
| `cost` | A day cost far more than usual | Nothing: someone takes it up |
| `recurring` | The same fault several times in 7 days, with what those have in common: after a release, at the same hour | Nothing: someone takes it up |
| `unused` | A machine or a database that is off, a disk nothing uses, for more than two weeks | Nothing: someone takes it up |
| `capacity` | This server will be full within a month | Nothing: someone takes it up |

Each says why, the measures it comes from, how sure it is (in percent), what it
would do, whether that may cut something (`interrupts`), what it changes to what
is paid a month, how to go back, and until when it can be approved.

One recommendation is made about each thing: it is updated when the measures
change, and closed (`obsolete`) when it no longer holds. A new one is told as an
[alert](operations.md#monitoring-and-alerts) of level `info`, without any amount.

## Answering

```sh
hostrix recommendations             # what waits for an answer
hostrix recommendations 12          # one of them, whole, and how to approve it
hostrix recommendations approve 12 --as 'CONDITIONS' --note "seen with Sam"
hostrix recommendations refuse 12 --note "kept for the sales"
```

**What is applied is what was read.** An approval sends back the `conditions`
read; HOSTRIX works them out again right before acting. If they changed, if the
recommendation is too old, or if someone answered already, it refuses (409) and
nothing is done. Two approvals at once act once.

Who may answer:

| What it is about | What it takes |
| --- | --- |
| An application | `deploy` on the environment |
| A machine, a database or a disk of an organisation | `manage_apps` on the organisation |
| The server | `manage_settings` |

Seeing them takes `view_metrics` at the same place. Each answer is in the
[audit log](operations.md#the-audit-log). A refusal is kept to for 30 days,
unless the conditions change.

## What it gave

An approval is followed: `applying`, then `done` once in place, or `failed` if
it is not after an hour. It is never asked a second time by itself.

After a day or more, HOSTRIX looks at what it gave: `held`, `not_held` (the
application lacked memory since, say) or `unknown` (too little was measured).
What did not hold makes the next one about the same thing less sure.
`hostrix recommendations --all` shows the history; it is kept for a year.

## Where the needs are going

`hostrix forecast shop` takes the highest of each day, over 30 days at most, and
draws a slope from them: what will be taken in 30 days, and the day the limit is
reached. The slope is the median of every pair of days: one odd day does not
change it. Nothing is said before 7 days of measures, nor when the days differ
more than they rise. It carries the past on: a campaign or a new version is not
in it.

## The cost before deploying

```sh
hostrix estimate shop --instances 3 --memory-mib 512
```

says what the environment costs a month and what it would cost, in two ways: if
it goes on taking what it takes, and if it takes all it may, all month. And
whether there is room for it, beside what runs (the command exits with 1 when
there is none: a CI can stop there).

Only the CPU and the memory are counted, at the [prices](billing.md#what-it-costs)
of today, before any plan, discount or tax: not the bytes exchanged with the
visitors, nor the disks, nor the backups.

## If a node were lost

```sh
hostrix simulate --lose node-2                       # a node lost
hostrix simulate --lose region:eu                    # a whole region
hostrix simulate --add 2x8192/4000 --label region=eu # two more nodes
hostrix simulate --place 3x2048/500                  # three more instances
```

The real placement answers, on the nodes as they are now: what would go on
elsewhere, what would have no place and why, what would be left. No node is
touched. The command exits with 1 when something would have no place. Without a
cluster, this server is the only node (`this-server`). It takes
`manage_settings`.

## Settings

`[healing] advice = false` stops the looking; `advice_days` says how many days a
recommendation can be approved. See the
[configuration](configuration.md#healing).
