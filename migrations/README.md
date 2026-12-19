# Migrations

Database migrations applied by `hostrix-database` (and consumed by
`hostrix-snapshot` / `hostrix-backup` / `hostrix-recovery`).

Migrations are ordered, versioned and reversible. Use one file per change and
keep them forward-only where the data does not support a clean rollback.
