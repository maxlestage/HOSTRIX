//! `hostrix buckets`: files kept by name, for the programs that speak S3.

use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Args, Subcommand};
use futures_util::TryStreamExt as _;
use hostrix_sdk::Client;
use hostrix_sdk::models::{Bucket, BucketListing, ObjectKey, ObjectQuery};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::machines::organization;
use crate::{Done, Failure, NOT_FOUND, Out, REFUSED, UNREACHED, table};

/// How long the server may say nothing, a file on its way.
const SILENCE: Duration = Duration::from_secs(300);
/// What is read of a file at once.
const PIECE: usize = 256 * 1024;

/// The buckets of an organisation, and what is in them.
#[derive(Debug, Args)]
#[group(skip)]
pub struct Buckets {
    /// The organisation; not needed when you are in one only.
    #[arg(long, value_name = "ORGANISATION", global = true)]
    org: Option<String>,
    #[command(subcommand)]
    action: Option<Action>,
}

/// What a bucket does; what is not said stays as it is.
#[derive(Debug, Args)]
struct Does {
    /// The most it holds, in MiB.
    #[arg(long, value_name = "MIB")]
    limit: Option<u64>,
    /// Whether anyone may read its objects, without a key.
    #[arg(long, value_name = "true|false")]
    public: Option<bool>,
    /// Whether what is replaced or deleted is kept, as an older version.
    #[arg(long, value_name = "true|false")]
    versions: Option<bool>,
    /// For how many days a version cannot be removed, by anyone. It only
    /// grows: nothing takes it back.
    #[arg(long, value_name = "DAYS")]
    keep: Option<u32>,
    /// After how many days an object is deleted; 0: never.
    #[arg(long, value_name = "DAYS")]
    expire: Option<u32>,
    /// For how many days an older version is kept; 0: always.
    #[arg(long, value_name = "DAYS")]
    old: Option<u32>,
}

impl Does {
    fn on(&self, settings: &mut hostrix_sdk::models::BucketSettings) {
        settings.public = self.public.unwrap_or(settings.public);
        settings.versions = self.versions.unwrap_or(settings.versions);
        settings.keep_days = self.keep.or(settings.keep_days);
        let days = |said: Option<u32>, now| said.map_or(now, |days| (days > 0).then_some(days));
        settings.expire_days = days(self.expire, settings.expire_days);
        settings.old_days = days(self.old, settings.old_days);
    }
}

#[derive(Debug, Subcommand)]
enum Action {
    /// Makes a bucket.
    Create {
        /// Its name: unique on the server, in lower case.
        name: String,
        #[command(flatten)]
        does: Does,
    },
    /// Changes what a bucket does, or the most it holds.
    Change {
        /// Its name.
        name: String,
        #[command(flatten)]
        does: Does,
    },
    /// Removes a bucket, once it is empty.
    Remove {
        /// Its name.
        name: String,
        /// Its name again: nothing is removed without it.
        #[arg(long, value_name = "NAME")]
        confirm: String,
    },
    /// What is in a bucket, a folder at a time.
    List {
        /// The bucket.
        bucket: String,
        /// The keys that begin so: `photos/2026/`.
        #[arg(default_value = "")]
        prefix: String,
        /// What is in the folders too.
        #[arg(long)]
        all: bool,
        /// The older versions, and what was deleted, too.
        #[arg(long)]
        versions: bool,
    },
    /// Sends a file: 5 GiB at most. More takes a program that speaks S3.
    Put {
        /// The file.
        file: PathBuf,
        /// The bucket.
        bucket: String,
        /// Its key there; the name of the file unless said. After a `/`, it
        /// is put in that folder.
        key: Option<String>,
    },
    /// Fetches an object.
    Get {
        /// The bucket.
        bucket: String,
        /// Its key.
        key: String,
        /// Where to; the end of its key, here, unless said.
        file: Option<PathBuf>,
    },
    /// Deletes an object.
    Delete {
        /// The bucket.
        bucket: String,
        /// Its key.
        key: String,
        /// This version of it, for good.
        #[arg(long)]
        version: Option<String>,
    },
    /// An address that reads one object, for whoever has it.
    Link {
        /// The bucket.
        bucket: String,
        /// The key of the object.
        key: String,
        /// One that writes it, with PUT.
        #[arg(long)]
        write: bool,
        /// For how long, in seconds: up to 7 days.
        #[arg(long, value_name = "SECONDS", default_value_t = 3600)]
        seconds: u64,
    },
    /// The keys programs reach the buckets with.
    Keys,
    /// Makes a key for a program. Its secret is shown this once.
    AddKey {
        /// What it is for.
        name: String,
        /// The one bucket it reaches; all those of the organisation unless
        /// said.
        #[arg(long)]
        bucket: Option<String>,
        /// It may write and delete too.
        #[arg(long)]
        write: bool,
    },
    /// Revokes a key.
    RevokeKey {
        /// Its identifier.
        id: String,
    },
}

/// Does what is asked.
pub async fn run(hostrix: &Client, out: &Out, asked: Buckets) -> Done {
    let org = organization(hostrix, asked.org).await?;
    match asked.action {
        None => out.show(&hostrix.buckets(&org).await?, |all| buckets(all)),
        Some(Action::Create { name, does }) => {
            let mut settings = hostrix_sdk::models::BucketSettings::default();
            does.on(&mut settings);
            let made = hostrix.create_bucket(&org, &name, does.limit, &settings);
            out.show(&made.await?, |made| buckets(std::slice::from_ref(made)))
        }
        Some(Action::Change { name, does }) => {
            let now = hostrix.bucket(&org, &name).await?;
            let mut settings = now.settings.clone();
            does.on(&mut settings);
            let changed =
                hostrix.change_bucket(&org, &name, &settings, does.limit, Some(now.version));
            out.show(&changed.await?, |now| buckets(std::slice::from_ref(now)))
        }
        Some(Action::Remove { name, confirm }) => {
            if name != confirm {
                return Err(Failure::usage(format!(
                    "nothing is removed: say --confirm {name}"
                )));
            }
            hostrix.remove_bucket(&org, &name).await?;
            out.show(&serde_json::json!({ "removed": name }), |_| {
                format!("{name} is gone.\n")
            })
        }
        Some(Action::List {
            bucket,
            prefix,
            all,
            versions,
        }) => {
            let mut wanted = ObjectQuery {
                prefix: Some(prefix).filter(|prefix| !prefix.is_empty()),
                all,
                versions,
                limit: Some(1000),
                ..ObjectQuery::default()
            };
            let mut found = hostrix.objects(&org, &bucket, &wanted).await?;
            while let Some(after) = found.next.take() {
                wanted.after = Some(after);
                wanted.after_version = found.next_version.take();
                let more = hostrix.objects(&org, &bucket, &wanted).await?;
                found.objects.extend(more.objects);
                found.folders.extend(more.folders);
                (found.next, found.next_version) = (more.next, more.next_version);
            }
            out.show(&found, |found| listing(found, versions))
        }
        Some(Action::Put { file, bucket, key }) => {
            let key = key_of(&file, key)?;
            // Opened first: nothing is asked for a file that is not there.
            let opened = tokio::fs::File::open(&file).await;
            let opened = opened.map_err(|e| told(&file, &e))?;
            let about = opened.metadata().await.map_err(|e| told(&file, &e))?;
            if !about.is_file() {
                return Err(Failure::usage(format!("{} is no file", file.display())));
            }
            let link = hostrix.link_object(&org, &bucket, &key, true, None).await?;
            send(&link.url, opened, about.len()).await?;
            let done = serde_json::json!({ "bucket": bucket, "key": key, "size": about.len() });
            out.show(&done, |_| format!("{key} is in {bucket}.\n"))
        }
        Some(Action::Get { bucket, key, file }) => {
            let file = match file {
                Some(file) => file,
                None => match key.rsplit('/').next() {
                    Some(name) if !matches!(name, "" | "." | "..") => name.into(),
                    _ => return Err(Failure::usage("say the file to write it to")),
                },
            };
            let link = hostrix
                .link_object(&org, &bucket, &key, false, None)
                .await?;
            let size = fetch(&link.url, &file).await?;
            let done = serde_json::json!({ "file": file, "size": size });
            out.show(&done, |_| format!("{key} is in {}.\n", file.display()))
        }
        Some(Action::Delete {
            bucket,
            key,
            version,
        }) => {
            let gone = hostrix.remove_object(&org, &bucket, &key, version.as_deref());
            gone.await?;
            out.show(&serde_json::json!({ "deleted": key }), |_| {
                format!("{key} is deleted.\n")
            })
        }
        Some(Action::Link {
            bucket,
            key,
            write,
            seconds,
        }) => {
            let link = hostrix.link_object(&org, &bucket, &key, write, Some(seconds));
            out.show(&link.await?, |link| format!("{}\n", link.url))
        }
        Some(Action::Keys) => out.show(&hostrix.object_keys(&org).await?, |all| keys(all)),
        Some(Action::AddKey {
            name,
            bucket,
            write,
        }) => {
            let made = hostrix.create_object_key(&org, &name, bucket.as_deref(), write);
            out.show(&made.await?, |made| {
                format!(
                    "Endpoint: {}\nRegion: us-east-1\nAccess key ID: {}\nSecret access key: {}\n\
                     The secret is shown this once. The bucket goes in the path (path-style).\n",
                    made.endpoint, made.key.id, made.secret
                )
            })
        }
        Some(Action::RevokeKey { id }) => {
            hostrix.revoke_object_key(&org, &id).await?;
            out.show(&serde_json::json!({ "revoked": id }), |_| {
                format!("{id} opens nothing any more.\n")
            })
        }
    }
}

fn told(file: &Path, error: &std::io::Error) -> Failure {
    Failure::usage(format!("{}: {error}", file.display()))
}

/// The key a file is sent under.
fn key_of(file: &Path, said: Option<String>) -> Result<String, Failure> {
    let name = || {
        let name = file.file_name().and_then(|name| name.to_str());
        name.ok_or_else(|| Failure::usage("say its key: the file has no name it can take"))
    };
    match said {
        None => Ok(name()?.to_owned()),
        Some(folder) if folder.ends_with('/') => Ok(folder + name()?),
        Some(key) => Ok(key),
    }
}

/// Without the token of the user: the address is enough.
fn client() -> Result<reqwest::Client, Failure> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| failed(&e))
}

fn failed(error: &reqwest::Error) -> Failure {
    // Its address would sign for whoever reads the message.
    let mut why = error.to_string();
    if let Some(url) = error.url() {
        why = why.replace(url.as_str(), "the buckets");
    }
    Failure {
        code: UNREACHED,
        message: format!("the buckets were not reached: {why}"),
    }
}

/// What the server says of a refusal, out of its XML.
async fn accepted(answer: reqwest::Response) -> Result<reqwest::Response, Failure> {
    let status = answer.status();
    if status.is_success() {
        return Ok(answer);
    }
    let said = answer.text().await.unwrap_or_default();
    let message = said.split_once("<Message>").map_or("", |(_, rest)| rest);
    let message = message
        .split_once("</Message>")
        .map_or("", |(told, _)| told);
    Err(Failure {
        code: match status.as_u16() {
            404 => NOT_FOUND,
            500.. => UNREACHED,
            _ => REFUSED,
        },
        message: match message {
            "" => format!("the buckets answered {status}"),
            message => format!("the buckets refused: {message}"),
        },
    })
}

async fn send(url: &str, file: tokio::fs::File, size: u64) -> Result<(), Failure> {
    let pieces = futures_util::stream::try_unfold(file.take(size), |mut file| async move {
        let mut piece = vec![0; PIECE];
        let read = file.read(&mut piece).await?;
        piece.truncate(read);
        Ok::<_, std::io::Error>((read > 0).then_some((piece, file)))
    });
    let answer = client()?
        .put(url)
        .header("content-length", size)
        .body(reqwest::Body::wrap_stream(pieces))
        .send()
        .await
        .map_err(|e| failed(&e))?;
    accepted(answer).await.map(drop)
}

/// Writes it beside, then under its name: whole or not at all.
async fn fetch(url: &str, file: &Path) -> Result<u64, Failure> {
    let answer = client()?.get(url).send().await.map_err(|e| failed(&e))?;
    let answer = accepted(answer).await?;
    let folder = match file.parent() {
        Some(folder) if folder != Path::new("") => folder,
        _ => Path::new("."),
    };
    let partial = tempfile::NamedTempFile::new_in(folder).map_err(|e| told(folder, &e))?;
    let copy = partial.reopen().map_err(|e| told(file, &e))?;
    let mut to = tokio::fs::File::from_std(copy);
    let mut size = 0;
    let mut pieces = answer.bytes_stream();
    loop {
        let piece = tokio::time::timeout(SILENCE, pieces.try_next()).await;
        let piece = piece.map_err(|_| Failure {
            code: UNREACHED,
            message: "the buckets say nothing any more".into(),
        })?;
        let Some(piece) = piece.map_err(|e| failed(&e))? else {
            break;
        };
        size += piece.len() as u64;
        to.write_all(&piece).await.map_err(|e| told(file, &e))?;
    }
    to.sync_all().await.map_err(|e| told(file, &e))?;
    partial.persist(file).map_err(|e| told(file, &e.error))?;
    Ok(size)
}

/// `1.5 GiB`.
#[allow(clippy::cast_precision_loss)]
fn bytes(count: u64) -> String {
    let mut size = count as f64;
    for unit in ["B", "KiB", "MiB", "GiB"] {
        if size < 1024.0 {
            return match unit {
                "B" => format!("{count} B"),
                _ => format!("{size:.1} {unit}"),
            };
        }
        size /= 1024.0;
    }
    format!("{size:.1} TiB")
}

fn buckets(all: &[Bucket]) -> String {
    if all.is_empty() {
        return "No bucket: `hostrix buckets create` makes one.\n".into();
    }
    let rows: Vec<Vec<String>> = all
        .iter()
        .map(|bucket| {
            let settings = &bucket.settings;
            let mut does = Vec::new();
            if settings.public {
                does.push("read by anyone".to_owned());
            }
            if settings.versions {
                does.push("versions".to_owned());
            }
            for (days, what) in [
                (settings.keep_days, "kept"),
                (settings.expire_days, "deleted after"),
                (settings.old_days, "old ones gone after"),
            ] {
                does.extend(days.map(|days| format!("{what} {days} days")));
            }
            if !bucket.broken.is_empty() {
                does.push(format!("{} DAMAGED", bucket.broken.len()));
            }
            vec![
                bucket.name.clone(),
                bucket.held.objects.to_string(),
                format!(
                    "{} of {}",
                    bytes(bucket.held.bytes),
                    bytes(bucket.limit_mib << 20)
                ),
                bucket.url.clone(),
                match does.is_empty() {
                    true => "-".into(),
                    false => does.join(", "),
                },
            ]
        })
        .collect();
    let mut text = table(&["NAME", "OBJECTS", "HOLDS", "ADDRESS", "DOES"], &rows);
    for bucket in all {
        for broken in &bucket.broken {
            text += &format!("{}/{}: {}\n", bucket.name, broken.key, broken.why);
        }
    }
    text
}

fn listing(found: &BucketListing, versions: bool) -> String {
    if found.objects.is_empty() && found.folders.is_empty() {
        return "Nothing there.\n".into();
    }
    let mut rows: Vec<Vec<String>> = Vec::new();
    for folder in &found.folders {
        rows.push(vec![folder.clone(), "-".into(), "-".into()]);
    }
    for object in &found.objects {
        let mut row = vec![
            object.key.clone(),
            match object.deleted {
                true => "deleted".into(),
                false => bytes(object.size),
            },
            object.written_at.format("%Y-%m-%d %H:%M UTC").to_string(),
        ];
        if versions {
            row.push(match object.latest {
                true => format!("{} (now)", object.version),
                false => object.version.clone(),
            });
        }
        rows.push(row);
    }
    match versions {
        true => {
            for row in &mut rows {
                row.resize(4, "-".into());
            }
            table(&["KEY", "SIZE", "WRITTEN", "VERSION"], &rows)
        }
        false => table(&["KEY", "SIZE", "WRITTEN"], &rows),
    }
}

fn keys(all: &[ObjectKey]) -> String {
    if all.is_empty() {
        return "No key: `hostrix buckets add-key` makes one.\n".into();
    }
    let rows: Vec<Vec<String>> = all
        .iter()
        .map(|key| {
            vec![
                key.id.clone(),
                key.name.clone(),
                key.bucket.clone().unwrap_or_else(|| "all".into()),
                if key.write { "reads, writes" } else { "reads" }.into(),
                key.created_at.format("%Y-%m-%d").to_string(),
            ]
        })
        .collect();
    table(&["ID", "NAME", "BUCKET", "MAY", "MADE"], &rows)
}
