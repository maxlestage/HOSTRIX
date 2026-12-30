//! The files of an application that has no repository: sent by a person, as
//! an archive (`.zip`, `.tar.gz`) or one by one, and deployed from here.
//!
//! What comes is not trusted: nothing of an archive is written outside its
//! folder, its links stay inside, and what it unpacks to is limited. The tools
//! of a computer (`.git`, `node_modules`) and the files of secrets (`.env`)
//! are left out, and said so.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use hostrix_contracts::model::ExecutionMode;
use hostrix_contracts::prelude::{ErrorKind, HostrixError, HostrixResult};
use hostrix_core::id::{AppId, BuildId};
use hostrix_core::tree::left_out;
use tokio::sync::Semaphore;

use crate::{ArtifactStore, Retention, StoredArtifact, digest};

/// What is received at once, at most.
pub const LARGEST: u64 = 100 * 1024 * 1024;
/// What it unpacks to, at most.
pub const UNPACKED: u64 = 500 * 1024 * 1024;
/// How many files it has, at most.
pub const FILES: usize = 50_000;
/// The file that holds them, once kept.
const PACKED: &str = "files.tar.gz";
/// How many versions of an application are kept, beside those that run.
pub const KEPT: usize = 5;

/// How the name of an archive ends, whether it is read here or not.
const ARCHIVES: [&str; 14] = [
    ".zip", ".zipx", ".tar", ".gz", ".tgz", ".rar", ".7z", ".xz", ".txz", ".bz2", ".tbz2", ".zst",
    ".tzst", ".dmg",
];

fn refused(what: impl std::fmt::Display) -> HostrixError {
    HostrixError::invalid(format!("these files are refused: {what}"))
}

/// What came of an archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arrived {
    /// Where they are kept.
    pub stored: StoredArtifact,
    /// How many files there are.
    pub files: usize,
    /// What was left out, by name, each once.
    pub left_out: Vec<String>,
}

/// A link, made once every file is there.
struct Link {
    at: PathBuf,
    to: PathBuf,
    /// How many folders it goes up first.
    ups: usize,
}

fn outside(link: &Link) -> HostrixError {
    refused(format!("the link {} leads outside", link.at.display()))
}

/// A folder being filled.
struct Filling {
    dir: PathBuf,
    files: usize,
    room: u64,
    links: Vec<Link>,
    left_out: BTreeSet<String>,
}

impl Filling {
    fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
            files: 0,
            room: UNPACKED,
            links: Vec::new(),
            left_out: BTreeSet::new(),
        }
    }

    /// Where `path` goes: `None` when it is left out, or the folder itself.
    fn place(&mut self, path: &Path) -> HostrixResult<Option<PathBuf>> {
        let mut inner = PathBuf::new();
        for part in path.components() {
            let name = match part {
                Component::CurDir => continue,
                Component::Normal(name) => name,
                _ => return Err(refused(format!("{} leaves its folder", path.display()))),
            };
            let Some(text) = name.to_str().filter(|n| !n.contains(char::is_control)) else {
                return Err(refused(format!("{} is not a name", path.display())));
            };
            if left_out(text) {
                self.left_out.insert(text.to_owned());
                return Ok(None);
            }
            inner.push(name);
        }
        Ok((!inner.as_os_str().is_empty()).then_some(inner))
    }

    fn one_more(&mut self) -> HostrixResult<()> {
        self.files += 1;
        match self.files > FILES {
            true => Err(refused(format!("there are more than {FILES}"))),
            false => Ok(()),
        }
    }

    fn folder(&self, inner: &Path) -> HostrixResult<()> {
        std::fs::create_dir_all(self.dir.join(inner))
            .map_err(|_| refused(format!("{} is a file and a folder", inner.display())))
    }

    fn file(&mut self, inner: &Path, from: &mut dyn Read, runs: bool) -> HostrixResult<()> {
        self.one_more()?;
        if let Some(parent) = inner.parent() {
            self.folder(parent)?;
        }
        let path = self.dir.join(inner);
        if path.is_dir() {
            return Err(refused(format!(
                "{} is a file and a folder",
                inner.display()
            )));
        }
        let mut file = std::fs::File::create(&path)?;
        // What is read, not what the archive says of its size.
        let mut limited = from.take(self.room + 1);
        let written = std::io::copy(&mut limited, &mut file)
            .map_err(|e| refused(format!("{} does not read: {e}", inner.display())))?;
        if written > self.room {
            return Err(refused(format!(
                "unpacked, they weigh more than {} MiB",
                UNPACKED / 1024 / 1024
            )));
        }
        self.room -= written;
        file.flush()?;
        runs_or_not(&path, runs)
    }

    /// Keeps the link `inner` for the end, when it leads inside.
    fn link(&mut self, inner: PathBuf, to: &Path) -> HostrixResult<()> {
        self.one_more()?;
        // Up first, then down: once every folder is a real one, a link never
        // leads above by going through another.
        let (mut ups, mut downs) = (0, 0);
        for part in to.components() {
            match part {
                Component::CurDir => {}
                Component::ParentDir if downs == 0 => ups += 1,
                Component::Normal(_) => downs += 1,
                _ => ups = usize::MAX,
            }
        }
        let link = Link {
            at: inner,
            to: to.to_owned(),
            ups,
        };
        if ups > FILES || (ups == 0 && downs == 0) {
            return Err(outside(&link));
        }
        self.links.push(link);
        Ok(())
    }

    /// The folder of the project, once its links are made; how many files it
    /// has and what was left out.
    fn finish(self) -> HostrixResult<(PathBuf, usize, Vec<String>)> {
        for link in &self.links {
            if let Some(parent) = link.at.parent() {
                self.folder(parent)?;
            }
        }
        let at_top = |link: &Link| link.at.components().count() == 1;
        let project = match self.links.iter().any(at_top) {
            true => self.dir.clone(),
            false => top(&self.dir)?,
        };
        for link in &self.links {
            let at = self.dir.join(&link.at);
            let inner = at.strip_prefix(&project).map_err(|_| outside(link))?;
            if link.ups >= inner.components().count() {
                return Err(outside(link));
            }
            #[cfg(unix)]
            std::os::unix::fs::symlink(&link.to, &at)
                .map_err(|_| refused(format!("{} is there twice", link.at.display())))?;
        }
        if self.files == 0 {
            return Err(refused("there is none"));
        }
        Ok((project, self.files, self.left_out.into_iter().collect()))
    }

    fn unzip(&mut self, archive: &Path) -> HostrixResult<()> {
        let bad = |error: zip::result::ZipError| refused(format!("this .zip: {error}"));
        let mut zip = zip::ZipArchive::new(std::fs::File::open(archive)?).map_err(bad)?;
        for index in 0..zip.len() {
            let mut entry = zip.by_index(index).map_err(bad)?;
            // Written by an old Windows, its folders are parted the other way.
            let name = entry.name().map_err(bad)?.replace('\\', "/");
            let Some(inner) = self.place(Path::new(&name))? else {
                continue;
            };
            if entry.is_dir() || name.ends_with('/') {
                self.folder(&inner)?;
            } else if entry.is_symlink() {
                let mut to = String::new();
                (&mut entry).take(4096).read_to_string(&mut to)?;
                self.link(inner, Path::new(&to))?;
            } else {
                let runs = entry.unix_mode().is_some_and(|mode| mode & 0o111 != 0);
                self.file(&inner, &mut entry, runs)?;
            }
        }
        Ok(())
    }

    fn untar(&mut self, from: impl Read) -> HostrixResult<()> {
        let bad = |error: std::io::Error| refused(format!("this archive does not read: {error}"));
        let mut tar = tar::Archive::new(from);
        for entry in tar.entries().map_err(bad)? {
            let mut entry = entry.map_err(bad)?;
            let kind = entry.header().entry_type();
            if kind.is_pax_global_extensions() {
                continue;
            }
            let path = entry.path().map_err(bad)?.into_owned();
            let Some(inner) = self.place(&path)? else {
                continue;
            };
            if kind.is_dir() {
                self.folder(&inner)?;
            } else if kind.is_file() || kind.is_contiguous() {
                let runs = entry.header().mode().is_ok_and(|mode| mode & 0o111 != 0);
                self.file(&inner, &mut entry, runs)?;
            } else if kind.is_symlink() {
                let to = entry.link_name().map_err(bad)?.unwrap_or_default();
                let to = to.into_owned();
                self.link(inner, &to)?;
            } else {
                return Err(refused(format!(
                    "{} is neither a file, a folder nor a link",
                    path.display()
                )));
            }
        }
        Ok(())
    }
}

fn runs_or_not(path: &Path, runs: bool) -> HostrixResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = if runs { 0o755 } else { 0o644 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = (path, runs);
    Ok(())
}

/// What the file at `path` is, by its first bytes.
enum Kind {
    Zip,
    Gzip,
    Tar,
    Plain,
}

fn kind_of(path: &Path) -> HostrixResult<Kind> {
    let mut start = Vec::new();
    std::fs::File::open(path)?
        .take(512)
        .read_to_end(&mut start)?;
    Ok(match start.as_slice() {
        [b'P', b'K', 3 | 5, 4 | 6, ..] => Kind::Zip,
        [0x1f, 0x8b, ..] => Kind::Gzip,
        all if all.get(257..262) == Some(b"ustar") => Kind::Tar,
        _ => Kind::Plain,
    })
}

/// The folder that has the project: `dir`, or the only one in it, as GitHub
/// and the phones pack them.
fn top(dir: &Path) -> HostrixResult<PathBuf> {
    let mut entries = std::fs::read_dir(dir)?;
    let (first, second) = (entries.next().transpose()?, entries.next());
    Ok(match (first, second) {
        (Some(only), None) if only.file_type()?.is_dir() => only.path(),
        _ => dir.to_owned(),
    })
}

/// Unpacks what was sent (`files`: a name and where it is) in `dir`: one
/// archive, or the files themselves. Answers the folder of the project, how
/// many files it has and what was left out.
fn unpack(files: &[(String, PathBuf)], dir: &Path) -> HostrixResult<(PathBuf, usize, Vec<String>)> {
    std::fs::create_dir_all(dir)?;
    let mut filling = Filling::new(dir);
    match files {
        [] => return Err(refused("there is none")),
        [(name, path)] => match kind_of(path)? {
            Kind::Zip => filling.unzip(path)?,
            Kind::Gzip => {
                let file = std::io::BufReader::new(std::fs::File::open(path)?);
                filling.untar(flate2::read::GzDecoder::new(file))?;
            }
            Kind::Tar => filling.untar(std::io::BufReader::new(std::fs::File::open(path)?))?,
            Kind::Plain => {
                let page = name.to_ascii_lowercase();
                // Of another kind, or cut on its way: not a project of one file.
                if ARCHIVES.iter().any(|ending| page.ends_with(ending)) {
                    return Err(refused(format!(
                        "{name} does not read as a .zip nor a .tar.gz: make it again, as one of these"
                    )));
                }
                // A page alone is the site.
                let page = page.ends_with(".html") || page.ends_with(".htm");
                let name = if page { "index.html" } else { name.as_str() };
                filling.plain(name, path)?;
            }
        },
        several => {
            for (name, path) in several {
                filling.plain(name, path)?;
            }
        }
    }
    filling.finish()
}

/// Packs what is in `dir` in `to`, always the same way: the same files make
/// the same archive, whenever and wherever they were packed before.
fn pack(dir: &Path, to: &Path) -> HostrixResult<()> {
    fn walk(tar: &mut tar::Builder<impl Write>, dir: &Path, inner: &Path) -> HostrixResult<()> {
        let mut entries = std::fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let (path, inner) = (entry.path(), inner.join(entry.file_name()));
            let about = entry.metadata()?;
            let mut header = tar::Header::new_gnu();
            header.set_size(0);
            header.set_mode(0o755);
            if about.is_dir() {
                header.set_entry_type(tar::EntryType::Directory);
                tar.append_data(&mut header, &inner, std::io::empty())?;
                walk(tar, &path, &inner)?;
            } else if about.is_symlink() {
                header.set_entry_type(tar::EntryType::Symlink);
                tar.append_link(&mut header, &inner, std::fs::read_link(&path)?)?;
            } else {
                header.set_size(about.len());
                header.set_mode(if is_run(&about) { 0o755 } else { 0o644 });
                tar.append_data(&mut header, &inner, std::fs::File::open(&path)?)?;
            }
        }
        Ok(())
    }
    let file = std::io::BufWriter::new(std::fs::File::create(to)?);
    let gzip = flate2::GzBuilder::new().write(file, flate2::Compression::default());
    let mut tar = tar::Builder::new(gzip);
    walk(&mut tar, dir, Path::new(""))?;
    let file = tar.into_inner()?.finish()?;
    let file = file.into_inner().map_err(|e| e.into_error())?;
    file.sync_all()?;
    Ok(())
}

#[cfg(unix)]
fn is_run(about: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    about.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_run(_: &std::fs::Metadata) -> bool {
    false
}

impl Filling {
    /// A file sent by itself.
    fn plain(&mut self, name: &str, from: &Path) -> HostrixResult<()> {
        // Some browsers say where it was.
        let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
        match self.place(Path::new(name))? {
            Some(inner) => self.file(&inner, &mut std::fs::File::open(from)?, false),
            None => Ok(()),
        }
    }
}

/// The files sent for each application, some of the last versions.
#[derive(Debug, Clone)]
pub struct Sent(ArtifactStore, Arc<Semaphore>);

/// Removes a folder when it goes.
struct Gone(PathBuf);

impl Drop for Gone {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Sent {
    /// Those kept in `store`, that keeps nothing else.
    pub fn new(store: ArtifactStore) -> Self {
        // What a server that stopped was receiving.
        let _ = std::fs::remove_dir_all(store.root().join(".incoming"));
        // What is unpacked at once does not fill the disk.
        Self(store, Arc::new(Semaphore::new(2)))
    }

    /// Where they are kept.
    pub fn store(&self) -> &ArtifactStore {
        &self.0
    }

    /// A folder of its own to receive files in, on the same disk; to be
    /// removed after.
    pub fn incoming(&self) -> HostrixResult<PathBuf> {
        let dir = self
            .0
            .root()
            .join(".incoming")
            .join(BuildId::new().to_string());
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    /// Keeps for `app` what was received in `dir` (`files`: the name each had
    /// and where it is now), then removes `dir`. The same files are kept once.
    pub async fn keep(
        &self,
        app: AppId,
        dir: PathBuf,
        files: Vec<(String, PathBuf)>,
    ) -> HostrixResult<Arrived> {
        let _gone = Gone(dir.clone());
        let _turn = self.1.acquire().await;
        let into = dir.join("unpacked");
        let packed = dir.join("packed");
        let (packed, files, left_out, sha256) = tokio::task::spawn_blocking(move || {
            let (project, count, left_out) = unpack(&files, &into)?;
            std::fs::create_dir_all(&packed)?;
            pack(&project, &packed.join(PACKED))?;
            let sha256 = digest(&packed)?;
            Ok::<_, HostrixError>((packed, count, left_out, sha256))
        })
        .await
        .map_err(|e| HostrixError::other(format!("the files were not unpacked: {e}")))??;
        let stored = match self.find(app, &sha256).await? {
            Some(there) => there,
            None => {
                let (build, mode) = (BuildId::new(), ExecutionMode::Native);
                self.0.adopt(app, build, &packed, mode, None).await?
            }
        };
        Ok(Arrived {
            stored,
            files,
            left_out,
        })
    }

    /// The version of `app` whose files have this digest.
    pub async fn find(&self, app: AppId, sha256: &str) -> HostrixResult<Option<StoredArtifact>> {
        let all = self.0.list(app).await?;
        Ok(all.into_iter().find(|one| one.sha256 == sha256))
    }

    /// Writes in `into`, that is not there yet, the version of `app` whose
    /// files have this digest.
    pub async fn write(&self, app: AppId, sha256: &str, into: &Path) -> HostrixResult<()> {
        let Some(stored) = self.find(app, sha256).await? else {
            return Err(HostrixError::Conflict(
                "the files of this version are not kept any more: send them again".into(),
            ));
        };
        self.0
            .verify(&stored)
            .await
            .map_err(|error| match error.kind() {
                ErrorKind::Conflict => HostrixError::Conflict(
                    "the files of this version changed on the disk: send them again".into(),
                ),
                _ => error,
            })?;
        let (from, into) = (self.0.files(&stored).join(PACKED), into.to_owned());
        tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&into)?;
            let mut filling = Filling::new(&into);
            let file = std::io::BufReader::new(std::fs::File::open(from)?);
            filling.untar(flate2::read::GzDecoder::new(file))?;
            filling.finish().map(drop)
        })
        .await
        .map_err(|e| HostrixError::other(format!("the files were not unpacked: {e}")))?
    }

    /// Removes the oldest versions of `app`: the last ones stay, and those of
    /// `in_use`, by their digests.
    pub async fn clean(&self, app: AppId, in_use: &[String]) -> HostrixResult<usize> {
        let all = self.0.list(app).await?;
        let builds: Vec<BuildId> = (all.iter())
            .filter(|one| in_use.contains(&one.sha256))
            .map(|one| one.build)
            .collect();
        let least = Retention {
            keep: KEPT,
            max_age: None,
            max_bytes: None,
        };
        Ok(self
            .0
            .cleanup_with(app, least, &builds)
            .await?
            .removed
            .len())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use hostrix_core::clock::SystemClock;

    use super::*;

    type Entry<'a> = (&'a str, &'a str);

    fn zipped(path: &Path, files: &[Entry<'_>], links: &[Entry<'_>]) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (name, text) in files {
            let mode = if name.ends_with(".sh") { 0o755 } else { 0o600 };
            zip.start_file(*name, options.unix_permissions(mode))
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        for (name, to) in links {
            zip.add_symlink(*name, *to, options).unwrap();
        }
        zip.finish().unwrap();
    }

    fn tarred(path: &Path, files: &[Entry<'_>], links: &[Entry<'_>]) {
        let file = std::fs::File::create(path).unwrap();
        let gzip = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut tar = tar::Builder::new(gzip);
        let mut put = |name: &str, kind, text: &[u8], to: Option<&str>| {
            let mut header = tar::Header::new_gnu();
            // As written: what a tool would not write is written too.
            let field = &mut header.as_old_mut().name;
            field[..name.len()].copy_from_slice(name.as_bytes());
            header.set_entry_type(kind);
            header.set_size(text.len() as u64);
            header.set_mode(0o644);
            if let Some(to) = to {
                header.as_old_mut().linkname[..to.len()].copy_from_slice(to.as_bytes());
            }
            header.set_cksum();
            tar.append(&header, text).unwrap();
        };
        for (name, text) in files {
            put(name, tar::EntryType::Regular, text.as_bytes(), None);
        }
        for (name, to) in links {
            put(name, tar::EntryType::Symlink, b"", Some(to));
        }
        tar.into_inner().unwrap().finish().unwrap();
    }

    struct Here {
        _dir: tempfile::TempDir,
        sent: Sent,
        app: AppId,
    }

    impl Here {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = ArtifactStore::new(dir.path().join("sent"), Arc::new(SystemClock));
            Here {
                _dir: dir,
                sent: Sent::new(store),
                app: AppId::new(),
            }
        }

        async fn send(&self, name: &str, write: impl FnOnce(&Path)) -> HostrixResult<Arrived> {
            let dir = self.sent.incoming()?;
            let file = dir.join("0");
            write(&file);
            let done = self
                .sent
                .keep(self.app, dir.clone(), vec![(name.into(), file)]);
            let done = done.await;
            assert!(!dir.exists(), "what was received stays");
            done
        }

        /// Where it is written, to be deployed.
        async fn written(&self, one: &Arrived) -> PathBuf {
            let into = self._dir.path().join(BuildId::new().to_string());
            let done = self.sent.write(self.app, &one.stored.sha256, &into);
            done.await.unwrap();
            into
        }
    }

    #[tokio::test]
    async fn an_archive_is_unpacked_without_what_is_not_of_the_project() {
        let here = Here::new();
        let files = [
            ("shop-main/index.html", "<h1>Shop</h1>"),
            ("shop-main/run.sh", "echo"),
            ("shop-main/.env", "PASSWORD=x"),
            ("shop-main/web/.env.production", "MODE=1"),
            ("shop-main/web/.env.local", "KEY=x"),
            ("shop-main/.git/config", "[core]"),
            ("shop-main/web/node_modules/a/index.js", "1"),
            ("__MACOSX/shop-main/._index.html", "?"),
        ];
        let links = [("shop-main/web/home.html", "../index.html")];
        let zip = here.send("shop.zip", |to| zipped(to, &files, &links)).await;
        let zip = zip.unwrap();
        let at = here.written(&zip).await;
        let text = |name: &str| std::fs::read_to_string(at.join(name)).ok();
        assert_eq!(text("index.html").as_deref(), Some("<h1>Shop</h1>"));
        assert_eq!(text("web/home.html").as_deref(), Some("<h1>Shop</h1>"));
        assert_eq!(text("web/.env.production").as_deref(), Some("MODE=1"));
        assert_eq!(text(".env"), None);
        assert_eq!(zip.files, 4);
        assert_eq!(
            zip.left_out,
            [".env", ".env.local", ".git", "__MACOSX", "node_modules"]
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |name: &str| {
                std::fs::metadata(at.join(name))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777
            };
            assert_eq!((mode("run.sh"), mode("index.html")), (0o755, 0o644));
        }

        // The same, packed otherwise, is not kept twice.
        let files: Vec<Entry<'_>> = files
            .iter()
            .filter(|f| f.0 != "shop-main/run.sh")
            .copied()
            .collect();
        let one = here.send("a.zip", |to| zipped(to, &files, &links)).await;
        let same = here.send("a.tgz", |to| tarred(to, &files, &links)).await;
        let (one, same) = (one.unwrap(), same.unwrap());
        assert_eq!(one.stored, same.stored);
        assert_ne!(one.stored.sha256, zip.stored.sha256);

        // It is written where it is deployed from.
        let into = here._dir.path().join("work/one");
        here.sent
            .write(here.app, &one.stored.sha256, &into)
            .await
            .unwrap();
        assert!(into.join("web/home.html").is_symlink());
        assert!(into.join("index.html").is_file());
        let none = here.sent.write(here.app, "00", &into).await.unwrap_err();
        assert_eq!(none.kind(), ErrorKind::Conflict);
    }

    #[tokio::test]
    async fn a_page_alone_is_a_site() {
        let here = Here::new();
        let write = |to: &Path| std::fs::write(to, "<p>Hello</p>").unwrap();
        let page = here.send("My page.HTML", write).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(here.written(&page).await.join("index.html"))
                .ok()
                .as_deref(),
            Some("<p>Hello</p>")
        );
        let write = |to: &Path| std::fs::write(to, "export default 1").unwrap();
        let other = here.send("C:\\web\\server.js", write).await.unwrap();
        assert!(here.written(&other).await.join("server.js").is_file());
        // An archive that is none, or of another kind, is not a page.
        for name in ["shop.zip", "shop.RAR", "shop.tar.gz"] {
            let write = |to: &Path| std::fs::write(to, "not one").unwrap();
            let said = here.send(name, write).await.unwrap_err().to_string();
            assert!(said.contains(name) && said.contains(".tar.gz"), "{said}");
        }
    }

    #[tokio::test]
    async fn nothing_leaves_its_folder() {
        let here = Here::new();
        let page = [("index.html", "1")];
        for bad in ["../out", "a/../../out", "/etc/out"] {
            let error = here.send("a", |to| tarred(to, &[(bad, "1")], &[])).await;
            assert_eq!(error.unwrap_err().kind(), ErrorKind::InvalidInput, "{bad}");
        }
        for to in [
            "/etc/passwd",
            "../out",
            "sub/../..",
            "..",
            ".",
            "a/b/../../../../out",
        ] {
            for pack in [zipped, tarred] {
                let error = here.send("a", |at| pack(at, &page, &[("link", to)])).await;
                assert_eq!(error.unwrap_err().kind(), ErrorKind::InvalidInput, "{to}");
            }
        }
        // Inside the archive, but not inside the project.
        let packed = [("shop/web/index.html", "1")];
        for (to, good) in [("../web", true), ("../../shop", false)] {
            let link = [("shop/web/link", to)];
            let done = here.send("a", |at| tarred(at, &packed, &link)).await;
            // Its only folder is `shop`, that has only `web`: one is taken off.
            assert_eq!(done.is_ok(), good, "{to}");
            if let Ok(done) = done {
                here.sent.store().forget(done.stored.app).await.unwrap();
            }
        }
        // Through a link: the file would be written where it leads.
        let through = [("web/page.html", "1")];
        let error = here
            .send("a", |at| tarred(at, &through, &[("web", "other")]))
            .await;
        assert_eq!(error.unwrap_err().kind(), ErrorKind::InvalidInput);
        let error = here
            .send("a", |at| std::fs::write(at, b"PK\x03\x04 no").unwrap())
            .await;
        assert_eq!(error.unwrap_err().kind(), ErrorKind::InvalidInput);
        let error = here
            .send("a", |at| tarred(at, &[(".env", "A=1")], &[]))
            .await;
        assert!(error.unwrap_err().to_string().contains("there is none"));
        assert!(here.sent.store().every().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn what_weighs_too_much_unpacked_is_refused() {
        let here = Here::new();
        let write = |to: &Path| {
            let file = std::fs::File::create(to).unwrap();
            let gzip = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
            let mut tar = tar::Builder::new(gzip);
            let mut header = tar::Header::new_gnu();
            header.set_path("big").unwrap();
            header.set_size(UNPACKED + 1);
            header.set_cksum();
            tar.append(&header, std::io::repeat(0).take(UNPACKED + 1))
                .unwrap();
            tar.into_inner().unwrap().finish().unwrap();
        };
        let error = here.send("big.tgz", write).await.unwrap_err();
        assert!(error.to_string().contains("500 MiB"), "{error}");
    }

    #[tokio::test]
    async fn the_last_versions_are_kept_and_those_that_run() {
        let here = Here::new();
        let mut all = Vec::new();
        for n in 0..KEPT + 3 {
            let text = n.to_string();
            let write = |to: &Path| std::fs::write(to, text).unwrap();
            all.push(here.send("a.txt", write).await.unwrap().stored);
        }
        let running = all[0].sha256.clone();
        assert_eq!(here.sent.clean(here.app, &[running]).await.unwrap(), 2);
        let there = |n: usize| here.sent.find(here.app, &all[n].sha256);
        assert!(there(0).await.unwrap().is_some());
        assert!(there(1).await.unwrap().is_none());
        assert!(there(KEPT + 2).await.unwrap().is_some());
    }
}
