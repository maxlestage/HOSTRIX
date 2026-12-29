//! Where the backups of the server go, decided from the dashboard: a bucket,
//! tried whole before it is kept.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use hostrix_api::destination::{Bucket, NewBucket, Place, ServerBackups};
use hostrix_backup::{BackupTarget, Backups, PREFIX, S3Target, SUFFIX, taken_at};
use hostrix_config::{ChosenBackups, HostrixConfig, S3Settings};
use hostrix_contracts::prelude::*;
use hostrix_database::Database;

/// How long a bucket has to answer, all it is asked.
const PATIENCE: Duration = Duration::from_secs(30);
/// The least of a passphrase, in characters.
const PASSPHRASE: usize = 12;

/// The backups this hostrixd makes, when it makes some.
pub struct Sent {
    /// What makes them, and what of.
    pub by: Option<(Backups, Arc<Database>)>,
    /// Whether one asked from here is being made.
    pub running: Arc<AtomicBool>,
}

/// The region an address names, for those who put it there; `auto` else.
fn region_of(host: &str) -> &str {
    let mut labels = host.split('.');
    let first = labels.next().unwrap_or_default();
    let second = labels.next().unwrap_or_default();
    let ends = |suffixes: &[&str]| suffixes.iter().any(|suffix| host.ends_with(suffix));
    if host == "s3.amazonaws.com" {
        "us-east-1"
    } else if first == "s3"
        && ends(&[
            ".amazonaws.com",
            ".backblazeb2.com",
            ".scw.cloud",
            ".ovh.net",
            ".wasabisys.com",
        ])
    {
        second
    } else if ends(&[".digitaloceanspaces.com", ".your-objectstorage.com"]) {
        first
    } else {
        "auto"
    }
}

/// The bucket as it was typed, put in order: `https://` may be missing, the
/// bucket may be in the path of the address, as some providers show it.
pub fn in_order(new: &NewBucket) -> HostrixResult<S3Settings> {
    let invalid = |why: &str| HostrixError::InvalidInput(why.to_owned());
    let typed = new.endpoint.trim().trim_end_matches('/');
    let (scheme, rest) = match typed.split_once("://") {
        Some((scheme @ ("https" | "http"), rest)) => (scheme, rest),
        Some(_) => return Err(invalid("the address of the bucket begins with https://")),
        None => ("https", typed),
    };
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let named = new.bucket.trim();
    let bucket = match (named, path) {
        ("", "") => return Err(invalid("give the name of the bucket")),
        ("", path) => path,
        (named, "") => named,
        (named, path) if named == path => named,
        _ => {
            return Err(invalid(
                "the address names another bucket than the one given",
            ));
        }
    };
    if host.is_empty() || host.contains(['@', '?', '#']) || host.contains(char::is_whitespace) {
        return Err(invalid("the address of the bucket is not one"));
    }
    if bucket.contains(['/', '?', '#']) || bucket.contains(char::is_whitespace) {
        return Err(invalid("the name of the bucket is not one"));
    }
    let (id, key) = (new.access_key_id.trim(), new.secret_access_key.expose());
    if id.is_empty() || key.trim().is_empty() {
        return Err(invalid("give the id of the key, and the key"));
    }
    let region = match new.region.trim() {
        "" => region_of(host),
        region => region,
    };
    Ok(S3Settings {
        endpoint: format!("{scheme}://{host}"),
        bucket: bucket.to_owned(),
        prefix: new.prefix.trim().trim_matches('/').to_owned(),
        region: region.to_owned(),
        access_key_id: id.to_owned(),
        secret_access_key: Secret::new(key.trim().to_owned()),
    })
}

/// A passphrase of 24 letters and digits, by six: 120 bits.
fn new_passphrase() -> HostrixResult<String> {
    // Without those read one for the other.
    const OF: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut random = [0u8; 24];
    getrandom::fill(&mut random).map_err(|e| HostrixError::other(format!("no randomness: {e}")))?;
    let letters: Vec<char> = random
        .iter()
        .map(|byte| char::from(OF[usize::from(byte % 32)]))
        .collect();
    let groups: Vec<String> = letters.chunks(6).map(|six| six.iter().collect()).collect();
    Ok(groups.join("-"))
}

/// The passphrase to keep with it, and the one to say when it was made here.
pub fn passphrase(
    new: &NewBucket,
    chosen: Option<&ChosenBackups>,
) -> HostrixResult<(Secret<String>, Option<String>)> {
    let given = new.passphrase.as_ref().map(|said| said.expose().trim());
    match given.filter(|said| !said.is_empty()) {
        Some(said) if said.chars().count() < PASSPHRASE => Err(HostrixError::InvalidInput(
            format!("the passphrase of the backups must have {PASSPHRASE} characters or more"),
        )),
        Some(said) => Ok((Secret::new(said.to_owned()), None)),
        None => match chosen {
            Some(chosen) => Ok((chosen.passphrase.clone(), None)),
            None => {
                let made = new_passphrase()?;
                Ok((Secret::new(made.clone()), Some(made)))
            }
        },
    }
}

fn target(s3: &S3Settings) -> HostrixResult<S3Target> {
    S3Target::new(
        &s3.endpoint,
        &s3.bucket,
        &s3.prefix,
        &s3.region,
        &s3.access_key_id,
        s3.secret_access_key.clone(),
    )
}

/// What `target` holds of the backups of a server: how many, the newest.
async fn held(target: &dyn BackupTarget) -> HostrixResult<(u64, Option<DateTime>)> {
    let mut all = target.list_of(PREFIX).await?;
    all.retain(|one| one.name.ends_with(SUFFIX));
    let newest = all.iter().filter_map(|one| taken_at(&one.name)).max();
    Ok((u64::try_from(all.len()).unwrap_or(u64::MAX), newest))
}

type DateTime = chrono::DateTime<chrono::Utc>;

/// Why the bucket did not take the small file, for who typed it.
fn refused(error: &str, s3: &S3Settings) -> String {
    let said = |codes: &[&str]| codes.iter().any(|code| error.contains(code));
    let host = &s3.endpoint;
    if said(&["SignatureDoesNotMatch"]) {
        format!("{host} refuses the secret key: it is not the one of this id")
    } else if said(&["InvalidAccessKeyId", "Unauthorized"]) {
        format!("{host} knows no key with this id")
    } else if said(&["AuthorizationHeaderMalformed", "InvalidRegionName"]) {
        format!(
            "{host} is not in the region `{}`: give the one your provider shows",
            s3.region
        )
    } else if said(&["AccessDenied"]) {
        format!(
            "this key may not write, read, list and delete in the bucket {}",
            s3.bucket
        )
    } else if said(&["NoSuchBucket"]) {
        format!("there is no bucket {} at {host}", s3.bucket)
    } else if said(&["error sending request"]) {
        format!("{host} cannot be reached: is its address right?")
    } else {
        format!("a small file could not be written, read, listed and deleted there: {error}")
    }
}

/// Writes in the bucket, reads it back, lists and deletes it: all that a
/// backup asks of it.
pub async fn tried(s3: &S3Settings, mine: bool, aside: &Path) -> HostrixResult<()> {
    let target = target(s3)?;
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|e| HostrixError::other(format!("no randomness: {e}")))?;
    let name = format!("check-{:016x}", u64::from_le_bytes(random));
    let (sent, back) = (aside.join(&name), aside.join(format!("{name}.back")));
    let trial = async {
        tokio::fs::write(&sent, name.as_bytes()).await?;
        target.put(&name, &sent).await?;
        let read = target.get(&name, &back).await;
        let same = match &read {
            Ok(()) => tokio::fs::read(&back).await? == name.as_bytes(),
            Err(_) => false,
        };
        let listed = held(&target).await;
        // Whatever it said: nothing of the trial is left there.
        let deleted = target.delete(&name).await;
        read?;
        let (kept, _) = listed?;
        deleted?;
        if !same {
            return Err(HostrixError::other(
                "it does not give back what it was given",
            ));
        }
        Ok(kept)
    };
    let outcome = tokio::time::timeout(PATIENCE, trial).await;
    for file in [&sent, &back] {
        let _ = tokio::fs::remove_file(file).await;
    }
    let kept = match outcome {
        Ok(Ok(kept)) => kept,
        Ok(Err(HostrixError::NotFound { .. })) => {
            return Err(HostrixError::InvalidInput(format!(
                "there is no bucket {} at {}",
                s3.bucket, s3.endpoint
            )));
        }
        Ok(Err(error)) => {
            return Err(HostrixError::InvalidInput(refused(&error.to_string(), s3)));
        }
        Err(_) => {
            return Err(HostrixError::InvalidInput(format!(
                "{} did not answer in {} seconds",
                s3.endpoint,
                PATIENCE.as_secs()
            )));
        }
    };
    if kept > 0 && !mine {
        return Err(HostrixError::Conflict(format!(
            "{kept} backups are there already: give a folder of its own to this server, \
             or say that they are its own"
        )));
    }
    Ok(())
}

impl Sent {
    /// How they go. `file`: the configuration without what was chosen here.
    pub async fn seen(
        &self,
        file: &HostrixConfig,
        running: &HostrixConfig,
        chosen: Option<&ChosenBackups>,
    ) -> ServerBackups {
        let mut seen = ServerBackups {
            why_not: file.backups.is_configured().then(|| {
                "decided in the configuration file of this server, in [backups]".to_owned()
            }),
            every_hours: running.backups.every_hours,
            sealed: running.backups.passphrase.is_some(),
            running: self.running.load(Ordering::SeqCst),
            ..ServerBackups::default()
        };
        if seen.why_not.is_none() {
            seen.bucket = chosen.map(|chosen| Bucket {
                endpoint: chosen.s3.endpoint.clone(),
                bucket: chosen.s3.bucket.clone(),
                prefix: chosen.s3.prefix.clone(),
                region: chosen.s3.region.clone(),
                access_key_id: chosen.s3.access_key_id.clone(),
            });
        }
        let Some((backups, _)) = &self.by else {
            return seen;
        };
        seen.last_error = backups.state().last_error;
        let names = running.backups.every_destination();
        let asked = names.iter().zip(backups.targets()).map(|(said, target)| {
            let target = Arc::clone(target);
            async move {
                let found = tokio::time::timeout(PATIENCE / 2, held(target.as_ref())).await;
                let (kept, newest_at, error) = match found {
                    Ok(Ok((kept, newest))) => (kept, newest, None),
                    Ok(Err(error)) => (0, None, Some(error.to_string())),
                    Err(_) => (0, None, Some("it does not answer".to_owned())),
                };
                Place {
                    name: said.name.clone(),
                    at: target.describe(),
                    kept,
                    newest_at,
                    error,
                }
            }
        });
        seen.places = futures_util::future::join_all(asked).await;
        seen
    }

    /// Makes one now, in the background.
    pub fn back_up(&self) -> HostrixResult<()> {
        let Some((backups, database)) = self.by.clone() else {
            return Err(HostrixError::Conflict(
                "the backups of this server go nowhere yet: say where first".into(),
            ));
        };
        let running = Arc::clone(&self.running);
        if running.swap(true, Ordering::SeqCst) {
            return Err(HostrixError::Conflict(
                "a backup is being made already".into(),
            ));
        }
        tokio::spawn(async move {
            if let Err(error) = backups.run(&database).await {
                tracing::error!(%error, "the backup failed");
            }
            running.store(false, Ordering::SeqCst);
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn typed(endpoint: &str, bucket: &str) -> NewBucket {
        NewBucket {
            endpoint: endpoint.into(),
            bucket: bucket.into(),
            prefix: " /shop/ ".into(),
            region: String::new(),
            access_key_id: " AKIA ".into(),
            secret_access_key: Secret::new("s3cr3t-key\n".into()),
            passphrase: None,
            mine: false,
        }
    }

    #[test]
    fn a_bucket_is_understood_as_its_provider_shows_it() {
        let read = |endpoint: &str, bucket: &str| {
            let s3 = in_order(&typed(endpoint, bucket)).unwrap();
            assert_eq!(
                (s3.prefix.as_str(), s3.access_key_id.as_str()),
                ("shop", "AKIA")
            );
            assert_eq!(s3.secret_access_key.expose(), "s3cr3t-key");
            (s3.endpoint, s3.bucket, s3.region)
        };
        let is = |a: &str, b: &str, c: &str| (a.to_owned(), b.to_owned(), c.to_owned());
        // Cloudflare R2 gives the bucket in the address.
        let r2 = "https://abc.r2.cloudflarestorage.com";
        assert_eq!(read(&format!("{r2}/kept/"), ""), is(r2, "kept", "auto"));
        assert_eq!(read(&format!("{r2}/kept"), "kept"), is(r2, "kept", "auto"));
        for (host, region) in [
            ("s3.eu-west-3.amazonaws.com", "eu-west-3"),
            ("s3.amazonaws.com", "us-east-1"),
            ("s3.fr-par.scw.cloud", "fr-par"),
            ("s3.gra.io.cloud.ovh.net", "gra"),
            ("s3.eu-central-003.backblazeb2.com", "eu-central-003"),
            ("fsn1.your-objectstorage.com", "fsn1"),
            ("ams3.digitaloceanspaces.com", "ams3"),
            ("minio.example.com:9000", "auto"),
        ] {
            assert_eq!(
                read(host, "kept"),
                is(&format!("https://{host}"), "kept", region)
            );
        }
        for (endpoint, bucket) in [
            ("https://s3.example.com", ""),
            ("https://s3.example.com/one", "two"),
            ("ftp://s3.example.com", "one"),
            ("https://me@s3.example.com", "one"),
            ("", "one"),
            ("https://s3.example.com/one/two", ""),
        ] {
            assert!(in_order(&typed(endpoint, bucket)).is_err(), "{endpoint}");
        }
    }

    #[test]
    fn a_refusal_says_what_to_correct() {
        let s3 = in_order(&typed("https://s3.example.com", "kept")).unwrap();
        let of = |code: &str| refused(&format!("unavailable: the bucket (x): 403 {code}"), &s3);
        assert!(of("SignatureDoesNotMatch").contains("the secret key"));
        assert!(of("InvalidAccessKeyId").contains("no key with this id"));
        assert!(of("AuthorizationHeaderMalformed").contains("region `auto`"));
        assert!(of("AccessDenied").contains("may not write"));
        assert!(of("SlowDown").contains("SlowDown"));
    }

    #[test]
    fn a_passphrase_is_made_once_and_kept_after() {
        let mut new = typed("https://s3.example.com", "kept");
        let (kept, said) = passphrase(&new, None).unwrap();
        let said = said.unwrap();
        assert_eq!(kept.expose(), &said);
        assert_eq!(said.len(), 27, "{said}");
        let chosen = ChosenBackups {
            s3: in_order(&new).unwrap(),
            passphrase: kept,
        };
        let (again, none) = passphrase(&new, Some(&chosen)).unwrap();
        assert_eq!((again.expose(), none), (&said, None));
        new.passphrase = Some(Secret::new("short".into()));
        assert!(passphrase(&new, Some(&chosen)).is_err());
    }
}
