//! The images on this server: fetched once, checked, and shared by the
//! machines made from them, whose disks keep only what they changed.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use hostrix_contracts::cloud::{Checksum, Image};
use hostrix_contracts::prelude::*;
use hostrix_dependency::install::Fetch;
use serde::Deserialize;
use sha2::{Digest, Sha256, Sha512};

/// How long an image nothing uses is kept.
const KEPT: Duration = Duration::from_secs(7 * 24 * 3600);

/// An image, there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Local {
    /// Where.
    pub file: PathBuf,
    /// `qcow2` or `raw`.
    pub format: String,
    /// The disk it holds, in MiB.
    pub disk_mib: u64,
}

/// The images, in a folder.
#[derive(Debug, Clone)]
pub struct Images {
    folder: PathBuf,
    fetch: Arc<dyn Fetch>,
    /// One at a time: the same is not fetched twice.
    fetching: Arc<tokio::sync::Mutex<()>>,
}

/// The checksum of a file named `name` in the list `text`: `sum  name`,
/// `sum *name` or `SHA256 (name) = sum`.
fn listed(text: &str, name: &str) -> Option<Checksum> {
    let sum = text.lines().find_map(|line| {
        if let Some((what, sum)) = line.split_once(") = ") {
            return (what.split_once(" (")?.1 == name).then(|| sum.trim());
        }
        let (sum, file) = line.split_once([' ', '\t'])?;
        let file = file.trim().trim_start_matches('*');
        (file == name).then_some(sum)
    })?;
    if !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let sum = sum.to_ascii_lowercase();
    match sum.len() {
        64 => Some(Checksum::Sha256(sum)),
        128 => Some(Checksum::Sha512(sum)),
        _ => None,
    }
}

fn hash<D: Digest>(file: &Path) -> HostrixResult<String> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(file)?;
    let mut hasher = D::new();
    let mut buffer = vec![0; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// What `qemu-img info` says of a disk.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Info {
    format: String,
    virtual_size: u64,
    backing_filename: Option<String>,
    format_specific: Option<serde_json::Value>,
}

/// Runs `qemu-img`, and gives what it says.
pub(crate) async fn qemu_img(args: &[&std::ffi::OsStr]) -> HostrixResult<Vec<u8>> {
    let run = tokio::process::Command::new("qemu-img")
        .args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = match run.await {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(HostrixError::Unavailable(
                "qemu-img is not on this server: install QEMU".into(),
            ));
        }
        Err(e) => return Err(e.into()),
    };
    if out.status.success() {
        return Ok(out.stdout);
    }
    let said = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    Err(HostrixError::other(format!("qemu-img: {said}")))
}

/// Looks at an image, and refuses one that would read another file of the
/// server through it.
async fn look(file: &Path) -> HostrixResult<(String, u64)> {
    let args = ["info".as_ref(), "--output=json".as_ref(), file.as_os_str()];
    let info: Info = serde_json::from_slice(&qemu_img(&args).await?)
        .map_err(|e| HostrixError::other(format!("qemu-img info: {e}")))?;
    let refused = |why: &str| {
        Err(HostrixError::invalid(format!(
            "the image is refused: {why}"
        )))
    };
    if !["qcow2", "raw"].contains(&info.format.as_str()) {
        return refused(&format!("{} is neither qcow2 nor raw", info.format));
    }
    let data = info.format_specific.as_ref();
    let data = data.and_then(|v| v.pointer("/data/data-file"));
    if info.backing_filename.is_some() || data.is_some() {
        return refused("it reads another file");
    }
    Ok((info.format, info.virtual_size.div_ceil(1024 * 1024)))
}

impl Images {
    /// Those of `folder`, fetched with `fetch`.
    pub fn new(folder: impl Into<PathBuf>, fetch: Arc<dyn Fetch>) -> Self {
        Self {
            folder: folder.into(),
            fetch,
            fetching: Arc::default(),
        }
    }

    /// The image, fetched when it is not there as its publisher has it now.
    pub async fn get(&self, image: &Image) -> HostrixResult<Local> {
        let _one = self.fetching.lock().await;
        let sum = match &image.checksum {
            Checksum::Listed(url) => {
                let name = image.url.rsplit('/').next().unwrap_or_default();
                let list = self.fetch.text(url).await?;
                listed(&list, name).ok_or_else(|| {
                    HostrixError::Unavailable(format!("{url} says nothing of {name}"))
                })?
            }
            pinned => pinned.clone(),
        };
        let (kind, sum) = match sum {
            Checksum::Sha256(sum) => ("sha256", sum.to_ascii_lowercase()),
            Checksum::Sha512(sum) => ("sha512", sum.to_ascii_lowercase()),
            Checksum::Listed(url) => return Err(HostrixError::invalid(url)),
        };
        // Named by its content: there, it was checked.
        let file = self.folder.join(format!("{kind}-{sum}.img"));
        if !file.is_file() {
            tokio::fs::create_dir_all(&self.folder).await?;
            let partial = self.folder.join("fetching");
            tracing::info!(image = %image.name, url = %image.url, "fetching an image");
            let fetched = async {
                self.fetch.download(&image.url, &partial).await?;
                let path = partial.clone();
                let found = tokio::task::spawn_blocking(move || match kind {
                    "sha256" => hash::<Sha256>(&path),
                    _ => hash::<Sha512>(&path),
                });
                let found = found
                    .await
                    .map_err(|e| HostrixError::other(e.to_string()))??;
                if found != sum {
                    // The list and the file change one after the other at a
                    // publication: true again in a moment.
                    return Err(HostrixError::Unavailable(format!(
                        "{} is not what its publisher says: {kind} {found}, not {sum}",
                        image.url
                    )));
                }
                look(&partial).await?;
                tokio::fs::File::open(&partial).await?.sync_all().await?;
                tokio::fs::rename(&partial, &file).await?;
                HostrixResult::Ok(())
            };
            if let Err(error) = fetched.await {
                let _ = tokio::fs::remove_file(&partial).await;
                return Err(error);
            }
        }
        std::fs::File::options()
            .append(true)
            .open(&file)?
            .set_modified(SystemTime::now())?;
        let (format, disk_mib) = look(&file).await?;
        Ok(Local {
            file,
            format,
            disk_mib,
        })
    }

    /// Removes those that none of `used` is, and that were not for a week.
    pub async fn clean(&self, used: &[PathBuf]) {
        let _one = self.fetching.lock().await;
        let Ok(all) = std::fs::read_dir(&self.folder) else {
            return;
        };
        for entry in all.flatten() {
            let path = entry.path();
            let modified = entry.metadata().and_then(|m| m.modified());
            let old = modified.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > KEPT));
            if old && !used.contains(&path) && std::fs::remove_file(&path).is_ok() {
                tracing::info!(image = %path.display(), "an image nothing uses is removed");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_lists_of_every_publisher_are_read() {
        let (short, long) = ("ab".repeat(32), "CD".repeat(64));
        let list = format!(
            "{long}  debian.qcow2\n{short} *ubuntu.img\n# rocky.qcow2: 5 bytes\n\
             SHA256 (rocky.qcow2) = {short}\n{short}  other-debian.qcow2\nzz  bad\nabcd  small\n"
        );
        let of = |name| listed(&list, name);
        assert_eq!(of("debian.qcow2"), Some(Checksum::Sha512("cd".repeat(64))));
        assert_eq!(of("ubuntu.img"), Some(Checksum::Sha256(short.clone())));
        assert_eq!(of("rocky.qcow2"), Some(Checksum::Sha256(short)));
        assert_eq!((of("bad"), of("small"), of("absent")), (None, None, None));
    }
}
