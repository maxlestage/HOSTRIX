//! The package of a plugin: one file, signed, kept as it came and never
//! unpacked on the disk.
//!
//! ```text
//! "HOSTRIX-PLUGIN 1\n" | length of the manifest (4 bytes, big-endian) | manifest
//! | Ed25519 signature (64 bytes) | the files, in the order of the manifest
//! ```
//!
//! The signature is of the manifest, which holds the SHA-256 of each file:
//! it holds them all. It is checked before the manifest is read.

use std::io::Read;
use std::path::Path;

use hostrix_core::prelude::{HostrixResult, ResultExt};
use hostrix_update::{Keys, ReleaseKey, sha256};

use crate::manifest::{File, MAX_FILES, MAX_FILES_BYTES, MAX_MANIFEST, Manifest, wrong};

/// What a package starts with.
const MAGIC: &[u8] = b"HOSTRIX-PLUGIN 1\n";
/// What is signed starts with this: the signature of a release of HOSTRIX
/// is never one of a plugin, nor the reverse.
const CONTEXT: &[u8] = b"hostrix plugin\n";
const SIGNATURE: usize = 64;

/// What a package may weigh.
pub const MAX_PACKAGE: u64 = (MAGIC.len() + 4 + MAX_MANIFEST + SIGNATURE) as u64 + MAX_FILES_BYTES;
/// What the name of a package ends with, after a dot.
pub const EXTENSION: &str = "hostrix-plugin";
/// The file of a folder that says what the plugin in it is: its manifest,
/// without `files`.
pub const DESCRIPTION: &str = "plugin.json";

/// A package, its signature and all its files checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    /// What the plugin is.
    pub manifest: Manifest,
    /// What identifies it: the SHA-256 of its manifest, as signed.
    pub digest: String,
    /// The public key it is signed with, one of those trusted.
    pub key: String,
    /// Its files: path and contents.
    pub files: Vec<(String, Vec<u8>)>,
}

/// The start of a package: the manifest as it is written, and its signature.
fn start(from: &mut impl Read) -> HostrixResult<(Vec<u8>, [u8; SIGNATURE])> {
    fn fill(from: &mut impl Read, bytes: &mut [u8]) -> HostrixResult<()> {
        from.read_exact(bytes).map_err(|e| match e.kind() {
            std::io::ErrorKind::UnexpectedEof => wrong("the package is cut short"),
            _ => e.into(),
        })
    }
    let mut magic = [0; MAGIC.len()];
    fill(from, &mut magic)?;
    if magic != MAGIC {
        return Err(wrong("this is not the package of a plugin"));
    }
    let mut length = [0; 4];
    fill(from, &mut length)?;
    let length = usize::try_from(u32::from_be_bytes(length)).unwrap_or(usize::MAX);
    if length > MAX_MANIFEST {
        return Err(wrong(format!("the manifest is over {MAX_MANIFEST} bytes")));
    }
    let mut manifest = vec![0; length];
    fill(from, &mut manifest)?;
    let mut signature = [0; SIGNATURE];
    fill(from, &mut signature)?;
    Ok((manifest, signature))
}

impl Package {
    /// The package `bytes`, signed by one of `keys`, whole and as it was
    /// signed.
    pub fn open(bytes: &[u8], keys: &Keys) -> HostrixResult<Self> {
        let mut rest = bytes;
        let (manifest, digest, key) = Self::head(&mut rest, keys)?;
        // Compared first: nothing is hashed for a package that cannot be right.
        let announced: u64 = manifest.files.iter().map(|f| f.bytes).sum();
        if rest.len() as u64 != announced {
            return Err(wrong(format!(
                "the files of the package weigh {} bytes, its manifest says {announced}",
                rest.len()
            )));
        }
        let mut files = Vec::with_capacity(manifest.files.len());
        for file in &manifest.files {
            let (contents, after) = usize::try_from(file.bytes)
                .ok()
                .and_then(|size| rest.split_at_checked(size))
                .ok_or_else(|| wrong("the package is cut short"))?;
            if sha256(contents) != file.sha256 {
                return Err(wrong(format!(
                    "{} is not the file that was signed",
                    file.path
                )));
            }
            files.push((file.path.clone(), contents.to_vec()));
            rest = after;
        }
        Ok(Package {
            manifest,
            digest,
            key,
            files,
        })
    }

    /// The manifest of the package `from` holds, its digest and the one of
    /// `keys` that signed it. The files are not looked at: this says what a
    /// package is, not that it is whole.
    pub fn head(from: &mut impl Read, keys: &Keys) -> HostrixResult<(Manifest, String, String)> {
        let (manifest, signature) = start(from)?;
        if keys.is_empty() {
            return Err(wrong("no key to check the signature of the package with"));
        }
        let key = keys
            .signer(CONTEXT, &manifest, &signature)
            .ok_or_else(|| wrong("the package is signed by no key known here"))?;
        Ok((Manifest::read(&manifest)?, sha256(&manifest), key))
    }

    /// What the package `from` holds says, whoever signed it, and its
    /// digest: to show it to a person who has no key, never to run it.
    pub fn unverified(from: &mut impl Read) -> HostrixResult<(Manifest, String)> {
        let (manifest, _) = start(from)?;
        Ok((Manifest::read(&manifest)?, sha256(&manifest)))
    }

    /// Packs the plugin of the folder `dir`: its `plugin.json`, then every
    /// other file, signed with `key`. The package and its digest.
    ///
    /// A link or a hidden file is refused rather than left out: what is
    /// packed is what the folder shows.
    pub fn pack(dir: &Path, key: &ReleaseKey) -> HostrixResult<(Vec<u8>, String)> {
        let described = dir.join(DESCRIPTION);
        let text = std::fs::read(&described)
            .with_context(|| format!("reading {}", described.display()))?;
        let mut manifest = Manifest::parse(&text)?;
        if !manifest.files.is_empty() {
            return Err(wrong(format!(
                "`files` is written when the plugin is packed: take it out of {DESCRIPTION}"
            )));
        }
        let mut files = Vec::new();
        collect(dir, "", &mut files)?;
        // The same folder gives the same package, wherever it is.
        files.sort();
        for (path, contents) in &files {
            // A secret key left beside the plugin would be given to everybody.
            let is_the_key = std::str::from_utf8(contents)
                .ok()
                .and_then(|text| ReleaseKey::parse(text).ok())
                .is_some_and(|found| found.public() == key.public());
            if is_the_key {
                return Err(wrong(format!(
                    "{path} holds the secret key: keep it out of the folder"
                )));
            }
        }
        manifest.files = files
            .iter()
            .map(|(path, contents)| File {
                path: path.clone(),
                bytes: contents.len() as u64,
                sha256: sha256(contents),
            })
            .collect();
        let manifest = serde_json::to_vec(&manifest)
            .map_err(|e| wrong(format!("the manifest does not write: {e}")))?;
        // By the rules of who will read it.
        Manifest::read(&manifest)?;
        let mut package = MAGIC.to_vec();
        let length =
            u32::try_from(manifest.len()).map_err(|_| wrong("the manifest is too long"))?;
        package.extend_from_slice(&length.to_be_bytes());
        package.extend_from_slice(&manifest);
        package.extend_from_slice(&key.sign_for(CONTEXT, &manifest));
        for (_, contents) in &files {
            package.extend_from_slice(contents);
        }
        Ok((package, sha256(&manifest)))
    }
}

/// Adds the files of `dir` to `files`, their paths starting with `inside`.
fn collect(dir: &Path, inside: &str, files: &mut Vec<(String, Vec<u8>)>) -> HostrixResult<()> {
    let reading = || format!("reading {}", dir.display());
    for entry in std::fs::read_dir(dir).with_context(reading)? {
        let entry = entry.with_context(reading)?;
        let name = entry.file_name();
        let path = format!("{inside}{}", name.to_string_lossy());
        if path == DESCRIPTION {
            continue;
        }
        if name.to_string_lossy().starts_with('.') {
            return Err(wrong(format!(
                "{path} is hidden: take it out of the folder, or rename it"
            )));
        }
        // Of the entry itself: a link is not followed.
        let kind = entry.file_type().with_context(reading)?;
        if kind.is_dir() {
            collect(&entry.path(), &format!("{path}/"), files)?;
            continue;
        }
        if !kind.is_file() {
            return Err(wrong(format!("{path} is not a file: a link is not packed")));
        }
        if files.len() == MAX_FILES {
            return Err(wrong(format!("a plugin holds {MAX_FILES} files at most")));
        }
        let held: u64 = files
            .iter()
            .map(|(_, contents)| contents.len() as u64)
            .sum();
        let mut contents = Vec::new();
        std::fs::File::open(entry.path())
            .and_then(|file| {
                file.take(MAX_FILES_BYTES - held + 1)
                    .read_to_end(&mut contents)
            })
            .with_context(|| format!("reading {path}"))?;
        if held + contents.len() as u64 > MAX_FILES_BYTES {
            return Err(wrong(format!(
                "the files of a plugin weigh {MAX_FILES_BYTES} bytes at most, together"
            )));
        }
        files.push((path, contents));
    }
    Ok(())
}
