# Migrations

The migrations of the database are written in
[`crates/hostrix-database/src/migrations.rs`](../crates/hostrix-database/src/migrations.rs),
numbered, each in its own transaction, recorded in the database, never run
twice.

## Expand, then contract

Going back to the previous HOSTRIX must stay possible: `hostrix-agent` puts the
previous version back when an update does not answer. So a change of the
schema comes in two steps:

1. **Expand** (`Change::expand`): only adds, tables or columns. The previous
   HOSTRIX still runs on the database, ignoring what it does not know.
2. **Contract** (`Change::contract`, naming the expand it completes): removes
   what the expand replaced, in a later version, once no HOSTRIX in use needs
   it. Only a contract keeps an older HOSTRIX from starting on the database.

The kind is in the name of the migration (`expand:…`, `contract:…`): a HOSTRIX
that does not know a migration still tells whether it may run beside it. The
tests check that each change keeps to its kind (`check`): an expand that
drops, deletes, truncates or renames is refused.
