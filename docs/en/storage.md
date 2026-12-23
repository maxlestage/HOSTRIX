# Storage

What the applications keep, and where: their [volumes](apps.md) are folders of the server,
backed up with it; the buckets, below, hold files by name for any program that speaks S3.

## Buckets

A bucket is a store of files (*objects*), each with its key: `photos/2026/cat.jpg`. The
programs that write to Amazon S3 write to it the same way, with another address: nothing
leaves your server.

In `/etc/hostrix/hostrix.toml`:

```toml
[objects]
enabled = true
domain = "s3.example.com"   # its DNS points to this server; without it, this server only
```

then `systemctl restart hostrixd`. The proxy publishes this name in HTTPS, with its own
certificate. Then, from the **Buckets** page or a terminal:

```bash
hostrix buckets create photos --limit 51200 --versions true   # 50 GiB at most
hostrix buckets put cat.jpg photos 2026/                      # sends a file
hostrix buckets list photos 2026/
hostrix buckets get photos 2026/cat.jpg
hostrix buckets link photos 2026/cat.jpg --seconds 600        # an address that reads it, 10 minutes
hostrix buckets add-key website --bucket photos --write       # for a program
hostrix buckets                                               # what each holds and does
```

### From a program

`add-key` gives what every S3 program asks for: the endpoint, the region (`us-east-1`), the
access key ID and the secret, shown this once and kept nowhere. A key reads only unless
`--write` is said, and reaches one bucket with `--bucket`. Revoked, it opens nothing any
more, the addresses signed with it included.

```bash
export AWS_ACCESS_KEY_ID=HXK… AWS_SECRET_ACCESS_KEY=…
aws configure set default.s3.addressing_style path
aws --endpoint-url https://s3.example.com --region us-east-1 s3 sync ./photos s3://photos/2026
```

Give them to an application as secrets: `hostrix secrets`.

What to know:

- **The bucket goes in the path** (`https://s3.example.com/photos/…`), never in the name of
  the server: ask the program for *path-style*.
- **The signature is version 4** (`s3v4`). boto3 still signs its *links* the old way: give it
  `Config(signature_version="s3v4")`.
- **What is there**: reading, by ranges and under conditions; writing, copying, in parts
  (*multipart*) too; listings, versions, deletions by groups, signed links, CORS, the checks
  by CRC32, SHA-256 and MD5 (the other sums are taken, and not checked). 5 GiB at most at
  once, more in parts.
- **What is not** answers `NotImplemented` rather than pretending: ACLs, policies, tags,
  website hosting, notifications, legal holds, encryption with a key of the client.
- Tried with boto3, the AWS command line and s3cmd.

### What a bucket does

| Setting | Effect |
| --- | --- |
| `--limit MIB` | The most it holds, every version counted; 10 GiB unless said. What does not fit is refused before it is written. It counts in what the organisation may have |
| `--versions true` | What is replaced or deleted is kept, as an older version. `hostrix buckets list photos --versions` shows them |
| `--old DAYS` | An older version goes away this many days after it was replaced |
| `--expire DAYS` | An object is deleted this many days after it was written |
| `--keep DAYS` | Until then no version can be removed, by anyone, owner included. It only grows. Needs the versions |
| `--public true` | Anyone reads its objects, without a key, if they know the address; nobody lists them |

A bucket is removed once it is empty. The rights are those of the organisation: seeing its
applications lets one see its buckets, managing them lets one write there; the keys take
`manage_secrets`.

### How they are kept

- **Encrypted**: the files are in `data_dir/objects`, each bucket under its own key
  (XChaCha20-Poly1305), itself sealed by the master key of the server. A stolen disk without
  `data_dir/secrets` reads nothing. Changing the master key does not rewrite the files.
  Removing a bucket destroys its key: a copy of its files is unreadable.
- **Whole or not at all**: an object appears once all of it is on the disk. A power cut leaves
  the one there was. What is sent and never finished goes away after seven days.
- **Checked**: each object is read again every `check_days` (30). One that was altered is
  never answered as if it were good: the reading stops, an alert is raised, and the page and
  `hostrix buckets` say which. Send it again, or take an older version back.
- **On one server, once**: the files are in no backup of HOSTRIX yet, nor copied to another
  server. For what you cannot lose, keep a copy elsewhere (`aws s3 sync`, `rclone`). For the
  same reason `[objects]` and `[quorum]` are refused together. They do follow the server to
  [another VPS](install.md#moving-to-another-vps).
