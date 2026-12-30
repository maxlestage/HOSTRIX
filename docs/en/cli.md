# The command line

`hostrix` is HOSTRIX from a terminal or a script. It speaks to the
[API](api.md) as any other client, with the permissions of the account that
signed in.

[Français](../fr/cli.md) · [Español](../es/cli.md)

```sh
hostrix login https://hostrix.example.com   # asks the e-mail address and the password
hostrix apps
hostrix create shop --repository you/shop --branch main
hostrix create blog --image ghost:5           # an image already built, without a repository; `hostrix image blog ghost:6`
hostrix send shop --create                  # this folder, without a repository; `hostrix send shop site.zip`
hostrix deploy shop --wait                  # exits with 1 when the deployment fails
hostrix logs shop -f --grep error
hostrix rollback shop
hostrix call shop /report                   # asked, without waiting
hostrix run shop python manage.py migrate   # once, and says what it wrote
hostrix hook shop                           # an address another service calls to deploy it
hostrix lock shop                           # whoever has its password comes in; `hostrix unlock shop`
hostrix close shop                          # its visitors read a message; `hostrix open shop`
hostrix status                              # exits with 1 when something is critical
hostrix doctor
```

## Getting it

The installer puts `hostrix` on the server (`/usr/local/bin`), and updates keep
it at the same version. On another Linux (x86_64 or ARM64), copy it there from
the release archive; on another system, build it from the repository:
`cargo install --path apps/hostrix-cli`.

## Signing in

`hostrix login <address>` asks the e-mail address and the password (and the
code of the authenticator app, with two-factor authentication), makes an API
token for this computer, valid 90 days (`--valid-days`), and keeps only that
token: the password is not kept, and never goes on the command line. In a
script, the password is read from `HOSTRIX_PASSWORD`, or a token made
beforehand is read on the input: `hostrix login <address> --token-stdin`.

Signing in again to a server already known replaces its token.
`hostrix logout` revokes that token on the server and forgets the server.

The servers are kept in `~/.config/hostrix/config.toml` (or under
`$XDG_CONFIG_HOME`; `--config <file>` for another), readable by you alone.
An address in `http://` is refused, since the token would cross the network
in the clear; `--insecure` accepts it, for a private network.

## Several servers

Each `login` is kept under a name: the host of the address, or `--name`.

| Command | What it does |
| --- | --- |
| `hostrix servers` | The servers known, the current one marked `*` (never their tokens) |
| `hostrix use <name>` | The next commands go to that server |
| `hostrix --server <name> …` | This command goes to that server |

Without a file, as in CI, `HOSTRIX_API_URL` and `HOSTRIX_API_TOKEN` name the
server; `--server` wins over them.

## Commands

| Command | What it does |
| --- | --- |
| `whoami` | The account the server takes you for |
| `apps`, `app <app>` | The applications; one with its environments and domains |
| `create <name>`, `set <app>`, `delete <app> --confirm <name>` | Makes, changes, deletes an application |
| `deploy <app> [--env] [--commit] [--wait]` | Deploys; `--wait` follows it to its end |
| `deployments <app>`, `releases <app>` | What was deployed, and the versions kept |
| `rollback <app> [--version] [--force]` | Goes back to the release before, or to a version |
| `restart <app>`, `scale <app> [--instances] [--memory-mib] [--cpu-millis]` | Starts again; changes the size |
| `logs <app> [-f] [--grep] [--instance] [--limit]` | The lines written; `-f` goes on with the new ones |
| `logs-to [<address>] [--app] [--header NAME=VALUE] [--remove]` | Where the logs are [sent as they are written](apps.md#logs-sent-elsewhere), outside the server: those of an application, or of all of them; `--header NAME` asks for the value |
| `env <app> [--env\|--project] [set\|unset\|import\|apply]` | The [variables](apps.md#variables) of an application: `set NAME=value` (`set NAME` asks for it), `unset NAME`, `import <file>`; `--apply` deploys again with them; `--project`: those its project gives to all its applications |
| `domains <app> [add\|verify\|forward\|remove <hostname>]` | The domains of an application |
| `triggers <app>`, `executions <app> [--state STATE] [--source SOURCE] [--name NAME] [--limit N]`, `executions <app> show\|retry\|cancel ID` | [What calls an application without a visitor](apps.md#calls-without-a-visitor): its queues, its events, its hours, its workflows; what became of each call, one tried again, one stopped |
| `backups <app> [now\|policy\|off]` | The backups an application has of its own: its policy and those kept; one now; how often, what is kept and where |
| `backups <app> check [<name>]` | One of them (the last one) restored aside, to know that it can be |
| `backups <app> restorable`, `backups <app> restore <name> --confirm <app>` | The backups it can be restored from; its volumes brought back, or one (`--volume`), what they replace backed up first |
| `volumes <app> [take NAME [--to FILE]]` | Its [volumes](apps.md#volumes) and what they hold; `take` writes all that one holds in one file, `APP-NAME.tar.gz` here unless said |
| `recovery [<app>] [--rpo <hours>] [--rto <minutes>]` | What would be lost and how long a restore takes, measured against the objectives; sets those of an application (`--as-server` forgets them) |
| `tokens [create NAME [--role ROLE] [--app APP] [--env ENV] [--org ORG] [--project PROJECT] [--days N] \| revoke ID]` | Your API tokens, [limited](operations.md#programs-limited-tokens-rules-of-access) if you say so |
| `service-accounts [create \| show \| set \| delete \| add-key \| revoke-key \| trust \| distrust]` | The [programs](operations.md#programs-limited-tokens-rules-of-access) that act by themselves, their keys, and those that need none |
| `exchange <account>` | A key of an hour for the CI that proves who it is |
| `access-rules [set NAME … \| enable NAME [--off] \| delete NAME]` | What is asked beside a role: from where, at which hours, with a second factor |
| `keys [rotate secrets \| rotate identities \| rotate nodes [--leave] \| forget --yes]` | The [keys of the server](operations.md#the-keys-of-the-server): what each protects, how old it is, and their replacement |
| `audit [--action A] [--region [SERVER]] [--before N] [--limit N]`, `audit --collection` | The [audit log](operations.md#the-audit-log): who did what; those [collected from the regions](operations.md#one-place-for-every-log); how far they were collected and sent on |
| `anomalies [--all] [--expected NUMBER]` | [What people and programs never do](operations.md#what-is-unusual), as the audit log says it; `--all` with what was expected, `--expected` to say that one was |
| `security-incidents [NUMBER] [--all]` | The [security incidents](operations.md#a-security-incident): one with its number, `open TITLE [--account EMAIL]`, `approve`, `refuse` or `undo` a measure, `close NUMBER CAUSE`; `--all` with those that are over |
| `consumption [--org ORG] [--month MONTH \| --from DAY [--to DAY]] [--days]` | [What was used](billing.md#what-was-used), thing by thing or, with `--days`, day by day |
| `billing bill ORG [--month MONTH]`, `billing bills ORG [--months N]`, `billing budget ORG AMOUNT\|none` | [What an organisation pays](billing.md#what-it-costs), where the month is going, and its budget |
| `billing settings`, `billing prices\|set-prices\|drop-prices`, `billing plans\|set-plan\|drop-plan` | Who bills, [the prices](billing.md#what-it-costs) and the plans |
| `billing show\|subscribe\|discount\|credit\|take-credit ORG …` | [Its plan, its discount, its credits](billing.md#plans-credits-and-discounts) |
| `billing close MONTH`, `billing invoices`, `billing invoice NUMBER [--org ORG] [--format FORMAT]`, `billing check` | [The invoices](billing.md#invoices), and [whether it adds up](billing.md#whether-it-adds-up) |
| `recommendations [NUMBER] [--all]`, `recommendations approve NUMBER --as CONDITIONS`, `recommendations refuse NUMBER [--note TEXT]` | [What could be better](advice.md), and the answer given |
| `forecast APP [--env ENV]` | [Where its memory and its CPU are going](advice.md#where-the-needs-are-going) |
| `estimate APP [--env ENV] [--instances N] [--memory-mib N] [--cpu-millis N]` | [What it would cost](advice.md#the-cost-before-deploying), and whether there is room; exits with 1 when there is none |
| `simulate [--lose NODE\|region:REGION] [--add COUNTxMIB/MILLIS [--label NAME=VALUE]] [--place COUNTxMIB/MILLIS [--region REGION]]` | [What a node lost or added would change](advice.md#if-a-node-were-lost); exits with 1 when something would have no place |
| `compliance [--look]` | What the [installation asks of itself](operations.md#what-the-installation-asks-of-itself), and who does not follow it; exits with 1 when a rule is not followed |
| `vulnerabilities [APP \| look APP \| accept APP NAME --reason WHY [--days N] \| refuse APP NAME]` | The [vulnerabilities](operations.md#what-runs-libraries-vulnerabilities-provenance) known in what the applications run; `accept` lives with one for a time |
| `sbom APP [--build BUILD]` | What the build in production, or another, is made of (CycloneDX) |
| `provenance APP [--build BUILD]`, `provenance --key` | What made it, signed (SLSA); `--key`: the public key that checks it |
| `edge <app>`, `purge <app> [--path] [--prefix] [--tag]` | [What answers before an application](apps.md#before-the-application); asks it again for what its cache kept, everywhere |
| `edges` | The nodes that answer the visitors near them |
| `status`, `incidents [--app] [--open]`, `nodes`, `regions [--drain R] [--reintegrate R]` | How the server is, what went wrong, the cluster, its regions and their machines |
| `incident NUMBER [take\|release\|note TEXT]`, `approvals` | One incident, whole: who sees to it, what was said of it and done about it; what waits for your answer |
| `clusters [NAME] [--register REGION --save FILE] [--deploy APP] [--restart APP] [--scale APP --instances N] [--cancel ORDER] [--remove]`, `clusters --uplink` | The servers of the other regions, what they run and what is asked of them; the link of this server with a global one |
| `machines [--org ORG] [images \| hosts \| create NAME --image IMAGE --key FILE [--host HOST] \| start \| stop \| restart \| retry \| resize \| usage \| console \| snapshot \| snapshots \| restore \| forget \| remove NAME]` | Virtual machines: how they are and how to open them; makes one, starts it, stops it, gives it another size, shows its console, keeps its disk as it is and puts it back, removes it |
| `disks [--org ORG] [create NAME --size MIB [--machine M] \| attach NAME MACHINE \| detach \| grow \| retry \| snapshot \| snapshots \| restore \| forget \| remove NAME]` | The disks apart from the virtual machines: makes one, gives it to a machine, takes it back, makes it larger, keeps it as it is and puts it back, removes it |
| `networks [--org ORG] [create NAME RANGE \| show \| join NAME MACHINE [--subnet S] [--address A] [--group G] \| leave \| subnet NAME SUBNET [RANGE] \| group NAME GROUP [--remove] \| allow NAME GROUP WHAT [--with WHO] [--out] \| revoke \| route NAME TO [MACHINE] \| open NAME ENTRANCE ADDRESS:PORT PORT --to WHO [--udp] [--from ADDRESSES] \| close \| name NAME CALLED [WHO] \| device NAME DEVICE [--key KEY] [--route ADDRESSES] [--group G] [--file FILE] \| link NAME [OTHER LINK] \| unlink NAME OTHER \| check NAME FROM TO WHAT \| remove NAME]` | [Private networks](servers.md#private-networks) of the virtual machines: makes one, puts a machine in it, says who may talk to whom, and what refuses it, opens entrances from outside, gives names, lets phones, computers and other networks in by WireGuard |
| `services [--org ORG] [catalog [--refresh] \| read SERVICE \| install SERVICE [NAME] [--project PROJECT] [--version VERSION] [--set NAME=VALUE] [--accept DIGEST] \| install-all WHAT NAME \| show NAME \| update NAME [--version VERSION] [--accept DIGEST] \| rollback NAME [--data --confirm NAME] \| retry NAME \| remove NAME [--keep-data] --confirm NAME]` | [Services](services.md) installed in one click: what there is, what one would do, installs it with its database, gives it a later version, goes back, takes it all away |
| `service check DIR`, `service publish DIR --to FOLDER` | To [publish one](services.md#publishing-one), signed |
| `databases [--org ORG] [engines \| create NAME ENGINE[:VERSION] [--memory MIB] [--disk MIB] [--app APP] \| show \| give NAME APP [--secret NAME] [--environment ENV] \| take-back NAME APP \| address \| new-password \| resize \| start \| stop \| restart \| retry \| export NAME [--to FILE] \| import NAME \| copy NAME COPY \| backups \| backup \| restore NAME [--at DATE] --confirm NAME \| update NAME [VERSION] \| standbys NAME COUNT \| switch NAME [SERVER] \| remove NAME]` | [Databases](storage.md#databases): PostgreSQL, MariaDB, MySQL, Valkey and Redis; makes one, gives it to an application, shows what it takes and its address, changes its password, puts it back as it was at any second, gives it a later version, keeps a copy following it on another server and has it take its place, removes it |
| `copies [--org ORG] [show NAME \| now NAME \| restore NAME [--at DATE] [--into DISK] --confirm NAME]` | The disks, the buckets and the databases copied elsewhere: of when, and where; makes a copy now, puts one back |
| `buckets [--org ORG] [create NAME \| change NAME \| remove NAME \| list BUCKET [PREFIX] \| put FILE BUCKET [KEY] \| get BUCKET KEY [FILE] \| delete BUCKET KEY \| link BUCKET KEY \| keys \| add-key NAME [--bucket BUCKET] [--write] \| revoke-key ID]` | [Buckets](storage.md#buckets): what they hold and do; sends a file, fetches it, gives an address that reads it; the keys of the programs that speak S3 |
| `quorum [--add SERVER --address ADDRESS --save FILE] [--lead SERVER] [--remove SERVER]` | The servers this HOSTRIX goes on with: who leads, who follows; adds one, gives it the lead, sends it away |
| `updates` | The version of HOSTRIX that runs, and how its last update went: the backup, each node |
| `plugins` | The external plugins: those installed, those waiting on the server, what is built in |
| `plugins install <name> [--accept <digest>]` | Says who signed a package and what it may do; with its digest, approves and installs it |
| `plugins enable\|disable <name>`, `plugins remove <name> --confirm <name>` | Lets one run, stops it, deletes it |
| `plugins revoke <what> --reason <why> --confirm <what>` | A key, a plugin or a version that never runs again there |
| `plugins available`, `plugins bring <name>` | What the publishers you name have; brings one to the server, to be approved |
| `plugin key\|pack\|read\|try\|publish` | To write a plugin, on your computer: see [Plugins](operations.md#writing-one) |
| `report [--days] [--format markdown\|csv]` | The report of the period |
| `doctor` | Whether this computer can speak to the server: the file of the tokens, TLS, the versions of both, the account, how long the token still holds, the status |
| `api <METHOD> <path> [--data JSON] [-q name=value]` | Any route of the [API](api.md) |
| `completions <shell>` | The completion script: bash, zsh, fish, elvish, powershell |

`hostrix <command> --help` lists every option. `hostrix doctor` looks from
your computer; what is wrong on the machine of the server is examined there
by [`hostrixd --doctor`](operations.md#troubleshooting).

## For scripts

`--json` writes what the API answered instead of a table. The output holds
only what was asked for; messages go to the error output. With `logs -f
--json`, each line is one JSON object.

| Exit code | What happened |
| --- | --- |
| 0 | Done |
| 1 | Something is wrong on the server: a critical status, a deployment that failed, a problem `doctor` found |
| 2 | The command is not understood, or its file cannot be used |
| 3 | Not signed in, or not allowed |
| 4 | Not found |
| 5 | Refused: invalid, a conflict |
| 6 | The server was not reached, or failed |

```sh
hostrix apps --json | jq -r '.[].name'
hostrix deploy shop --commit "$GITHUB_SHA" --wait || exit 1
```

## Completion

```sh
hostrix completions bash > ~/.local/share/bash-completion/completions/hostrix
hostrix completions zsh > ~/.zfunc/_hostrix
hostrix completions fish > ~/.config/fish/completions/hostrix.fish
```
