//! What a publisher offers: a folder anyone may serve (`index.json` and the
//! packages it names), signed, so that who serves it can change nothing.
//!
//! The packages are signed too, each for what it is; the index only says
//! which there are, and what they weigh.

use std::path::Path;

use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use serde::{Deserialize, Serialize};

use crate::{Keys, ReleaseKey, Releases, hex, is_version, sha256, unhex};

/// The file that lists the others.
pub const INDEX: &str = "index.json";
/// The format of an index written here.
pub const FORMAT: u32 = 1;
/// How many things an index lists, at most.
pub const MAX_ITEMS: usize = 500;
/// What an index weighs, at most.
pub const MAX_INDEX: usize = 1024 * 1024;
/// What a package weighs, at most.
pub const MAX_PACKAGE: u64 = 80 * 1024 * 1024;
/// What is signed starts with this.
const CONTEXT: &[u8] = b"hostrix index\n";

/// What something offered is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Offered {
    /// A plugin of HOSTRIX.
    Plugin,
    /// A service to install.
    Service,
}

/// Something offered, at one version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    /// What it is.
    pub kind: Offered,
    /// Its name.
    pub name: String,
    /// Its version.
    pub version: String,
    /// What it does, in English, on a line.
    pub about: String,
    /// The file it is in, beside the index.
    pub file: String,
    /// The SHA-256 of that file.
    pub sha256: String,
    /// What it weighs.
    pub bytes: u64,
}

/// What a publisher offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Index {
    /// The format it is written in.
    pub format: u32,
    /// One more each time it is written: an older one is known as such.
    pub number: u64,
    /// What there is.
    pub items: Vec<Item>,
}

impl Default for Index {
    fn default() -> Self {
        Index {
            format: FORMAT,
            number: 0,
            items: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Signed {
    index: String,
    signature: String,
}

fn wrong(what: impl std::fmt::Display) -> HostrixError {
    HostrixError::invalid(format!("this index is not right: {what}"))
}

impl Index {
    /// That written as `bytes`, signed by one of `keys`.
    pub fn open(bytes: &[u8], keys: &Keys) -> HostrixResult<Self> {
        if bytes.len() > MAX_INDEX {
            return Err(wrong(format!("{MAX_INDEX} bytes at most")));
        }
        let signed: Signed =
            serde_json::from_slice(bytes).map_err(|_| wrong("it does not read"))?;
        let signature = unhex(&signed.signature).unwrap_or_default();
        if keys
            .signer(CONTEXT, signed.index.as_bytes(), &signature)
            .is_none()
        {
            return Err(wrong("nobody trusted signed it as it is"));
        }
        let index: Index = serde_json::from_str(&signed.index).map_err(wrong)?;
        index.check()?;
        Ok(index)
    }

    /// Written, and signed with `key`.
    pub fn sign(&self, key: &ReleaseKey) -> HostrixResult<Vec<u8>> {
        self.check()?;
        let index = serde_json::to_string(self).map_err(|e| HostrixError::other(e.to_string()))?;
        let signature = hex(&key.sign_for(CONTEXT, index.as_bytes()));
        serde_json::to_vec_pretty(&Signed { index, signature })
            .map_err(|e| HostrixError::other(e.to_string()))
    }

    fn check(&self) -> HostrixResult<()> {
        if self.format != FORMAT {
            return Err(wrong(format!(
                "its format is {}, this HOSTRIX reads {FORMAT}",
                self.format
            )));
        }
        if self.items.len() > MAX_ITEMS {
            return Err(wrong(format!("{MAX_ITEMS} things at most")));
        }
        let slug = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        // One file, beside the index: never a path that leads elsewhere.
        let file = |b: u8| b.is_ascii_alphanumeric() || b"-_.+".contains(&b);
        for item in &self.items {
            let named = !item.name.is_empty() && item.name.len() <= 32;
            if !named || !item.name.bytes().all(slug) || !is_version(&item.version) {
                return Err(wrong(format!("{:?} {:?}", item.name, item.version)));
            }
            if item.file.starts_with('.')
                || item.file.is_empty()
                || item.file.len() > 120
                || !item.file.bytes().all(file)
                || item.sha256.len() != 64
                || item.bytes > MAX_PACKAGE
                || item.about.chars().count() > 200
                || item.about.chars().any(char::is_control)
            {
                return Err(wrong(format!("what it says of {}", item.name)));
            }
        }
        Ok(())
    }

    /// Adds `item`, in place of the same version when it is there.
    pub fn put(&mut self, item: Item) {
        let same = |one: &Item| {
            one.kind == item.kind && one.name == item.name && one.version == item.version
        };
        self.items.retain(|one| !same(one));
        self.items.push(item);
        self.items.sort_by(|a, b| {
            (a.kind, &a.name)
                .cmp(&(b.kind, &b.name))
                .then_with(|| crate::numbers(&b.version).cmp(&crate::numbers(&a.version)))
        });
    }
}

/// The index at `from`, signed by one of `keys`.
pub async fn index(from: &dyn Releases, keys: &Keys) -> HostrixResult<Index> {
    Index::open(&from.fetch_at_most(INDEX, MAX_INDEX as u64).await?, keys)
}

/// The package of `item`, as the index says it is.
pub async fn package(from: &dyn Releases, item: &Item) -> HostrixResult<Vec<u8>> {
    let bytes = from.fetch_at_most(&item.file, item.bytes).await?;
    if bytes.len() as u64 != item.bytes || sha256(&bytes) != item.sha256.to_ascii_lowercase() {
        return Err(HostrixError::invalid(format!(
            "{} is not the file the index says it is",
            item.file
        )));
    }
    Ok(bytes)
}

/// Adds the packages `items` to the folder `dir`, and writes its index
/// again, signed with `key`: what it listed stays, when the same key signed
/// it. Answers the index.
pub fn publish(dir: &Path, items: Vec<(Item, Vec<u8>)>, key: &ReleaseKey) -> HostrixResult<Index> {
    std::fs::create_dir_all(dir)?;
    let at = dir.join(INDEX);
    let mut index = match std::fs::read(&at) {
        Ok(bytes) => Index::open(&bytes, &Keys::parse(&[key.public()])?)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Index::default(),
        Err(e) => return Err(e.into()),
    };
    for (mut item, bytes) in items {
        let before = index
            .items
            .iter()
            .find(|one| {
                one.kind == item.kind && one.name == item.name && one.version == item.version
            })
            .map(|one| one.sha256.clone());
        item.sha256 = sha256(&bytes);
        item.bytes = bytes.len() as u64;
        if before.is_some_and(|before| before != item.sha256) {
            // Somebody has it already: a version is one thing, for ever.
            return Err(HostrixError::Conflict(format!(
                "{} {} is published already, and is something else: give it another version",
                item.name, item.version
            )));
        }
        index.put(item.clone());
        index.check()?;
        std::fs::write(dir.join(&item.file), &bytes)?;
    }
    index.number += 1;
    let beside = dir.join("index.json.new");
    std::fs::write(&beside, index.sign(key)?)?;
    std::fs::rename(&beside, &at)?;
    Ok(index)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::DirReleases;

    fn item(name: &str, version: &str) -> Item {
        Item {
            kind: Offered::Plugin,
            name: name.into(),
            version: version.into(),
            about: "Says it elsewhere".into(),
            file: format!("{name}-{version}.hostrix-plugin"),
            sha256: String::new(),
            bytes: 0,
        }
    }

    #[tokio::test]
    async fn what_a_publisher_offers_is_read_from_a_folder_it_signed() {
        let dir = tempfile::tempdir().unwrap();
        let (key, _) = ReleaseKey::generate().unwrap();
        let (other, _) = ReleaseKey::generate().unwrap();
        let keys = Keys::parse(&[key.public()]).unwrap();
        publish(
            dir.path(),
            vec![(item("ntfy", "1.2.0"), b"two".to_vec())],
            &key,
        )
        .unwrap();
        publish(
            dir.path(),
            vec![(item("ntfy", "1.10.0"), b"ten".to_vec())],
            &key,
        )
        .unwrap();

        let from = DirReleases(dir.path().to_path_buf());
        let read = index(&from, &keys).await.unwrap();
        assert_eq!(read.number, 2);
        let versions: Vec<_> = read.items.iter().map(|i| i.version.as_str()).collect();
        assert_eq!(versions, ["1.10.0", "1.2.0"], "the newest first");
        assert_eq!(package(&from, &read.items[0]).await.unwrap(), b"ten");

        // The same version is the same thing for ever.
        let again = vec![(item("ntfy", "1.2.0"), b"other".to_vec())];
        assert!(publish(dir.path(), again, &key).is_err());
        // Neither who serves it nor another publisher changes anything.
        std::fs::write(dir.path().join(&read.items[1].file), b"bad").unwrap();
        assert!(package(&from, &read.items[1]).await.is_err());
        let strangers = Keys::parse(&[other.public()]).unwrap();
        assert!(index(&from, &strangers).await.is_err());
        assert!(publish(dir.path(), Vec::new(), &other).is_err());
    }

    #[test]
    fn an_index_names_no_file_elsewhere() {
        let (key, _) = ReleaseKey::generate().unwrap();
        for file in ["../plugin", ".hidden", "a/b", ""] {
            let mut index = Index::default();
            index.items.push(Item {
                file: file.into(),
                sha256: "0".repeat(64),
                ..item("ntfy", "1.0.0")
            });
            assert!(index.sign(&key).is_err(), "{file}");
        }
    }
}
