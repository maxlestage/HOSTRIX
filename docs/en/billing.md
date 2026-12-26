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
| Application | What was measured: its processor, its memory, its volumes, its requests, and the bytes exchanged with its visitors |
| Machine | What it was given, used or not; its disk alone while it is stopped |
| Database | The same, once more for each copy that is there |
| Disk | Its size |
| Bucket | What it holds, every version of its objects, looked at once an hour, and what was sent to it and read from it |
| Backups | What those of an application, a database, a disk or a bucket take, on each destination, looked at once an hour |

- **Traffic**: the bodies of what the visitors send and receive, compressed when they are; not
  the headers, nor what an [edge](servers.md) answers from its cache, nor what an application
  asks of others by itself. That of the machines and of the databases is not counted.
- **Backups**: an unchanged piece of a disk or a bucket is kept once for all its copies, so
  these count for the last one alone. The snapshots of the machines do not count.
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

## What it costs

```sh
hostrix billing settings --seller "Acme Hosting" --tax 20 --currency EUR
hostrix billing set-prices --cpu 0.01 --memory 0.004 --disk 0.08 --traffic 0.01 --requests 0.20
hostrix billing set-prices --kind database --cpu 0.02   # the databases have their own
hostrix billing bill acme                               # what this month comes to
```

A price is for a core for an hour, a GiB of memory for an hour, a GiB of disk for a month of
730 hours, a GiB sent, and a million requests. What came in is free. Without prices, nothing
costs anything.

- **From a day on**: `--since 2027-01-01` prepares prices, `hostrix billing drop-prices` takes
  them back before they apply. The days before keep the prices they had. Only the first ones
  may start in the past.
- **By kind**: applications, machines, databases, volumes, buckets and backups may each have
  their own prices, all five of them, in place of the others.
- **Rounding**: each thing is worked out to the millionth over the month; the sum is rounded to
  the cent, once. The API gives whole numbers, millionths of the currency.

What there is to pay is worked out in this order: what was used, less what the plan includes,
plus what the plan costs, less the discount, less the credits, plus the taxes.

## Plans, credits and discounts

```sh
hostrix billing set-plan small --monthly 20 --included 25
hostrix billing subscribe acme small
hostrix billing credit acme 10 --reason "The outage of the 3rd" --expires 2027-03-31
hostrix billing discount acme 15 --reason "Association" --until 2027-06
hostrix billing show acme
```

- **A plan** costs so much a month and includes so much consumption. Months are whole: a first
  plan is for the month under way, another starts with the next one. Changing a plan changes
  nothing for who has it already.
- **A credit** is used when a month is closed, the first to end first. It pays before taxes. Until
  then it counts for the oldest month that is not closed: no month shows what another one takes.
- **A discount** applies to the plan and to what was used, from a month to another. One for a time
  takes the place of the one there was, which comes back after.

Only who manages the organisations of the server (`manage_organizations`) sets the prices and
gives any of this: the admin of one organisation cannot give credit to it.

## Invoices

```sh
hostrix billing close 2026-11                 # an invoice for each organisation
hostrix billing invoices --month 2026-11
hostrix billing invoice 2026-00001 --format html > invoice.html
```

Closing a month, from two hours after its end (UTC), makes an invoice for each organisation
that used or subscribed to something. It no longer changes, whatever becomes of the prices, of
who bills or of the organisation: one that was deleted still gets the invoice of its last month,
under its name. The numbers follow one another in each year, that of the day
it is closed. With `--automatic true` in the settings, a month closes by itself a day after its
end. An invoice is written as JSON, CSV, Markdown, or a page to print. They are in English.

HOSTRIX asks nobody to pay, and does not know what was paid. Check that what the invoices say is
what the law asks for where you are.

## Months, forecast and budget

The page **Billing** of the dashboard, `hostrix billing bill` and `hostrix billing bills` show
what an organisation pays, month by month, thing by thing, and where the month is going: what it
comes to if the days left cost what the last seven did on average, with the cheapest and the
dearest of them around it.

```sh
hostrix billing budget acme 50
```

An organisation says itself what it means to spend a month, taxes included. An
[alert](operations.md#monitoring-and-alerts) says when 80 % of it is spent, when all of it is, and when the
month is going past it: once each a month. Nothing stops. Who may see the bills of the organisation
gets it too, as the event `budget_alert`, and reads it beside the budget. The forecast goes by whole
days alone: neither the first day of an organisation nor the first one counted here says anything.

A bill holds all that an organisation uses: whoever an
[access rule](operations.md#programs-limited-tokens-rules-of-access) keeps from a part of it does
not see its bills, and old ones that name what is kept from them are not shown either.

## Whether it adds up

```sh
hostrix billing check --month 2026-11
```

compares, without changing anything:

| What | With what |
| --- | --- |
| Each invoice | What is counted now for that month, at its prices |
| The processor of each application | Its hours of use, measured apart: a tenth is let go |
| The time each thing was counted | The time there was: never more |
| Each machine, database, disk and bucket that is there | The time since it was made: what was not seen, while this server was stopped for instance, or never was |

The hours of use are kept for as long as the [measures](operations.md#monitoring-and-alerts): only the
days still known are compared.
