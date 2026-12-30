//! Submodules: the repositories a commit pins in its `.gitmodules`.
//!
//! Each submodule is fetched at the exact commit its parent records, one
//! commit deep, into a bare repository kept inside the parent's
//! (`hostrix-modules/`), so the cache of the parent holds and cleans them
//! too. They are written where `.gitmodules` says, nested ones included,
//! up to [`MAX_NESTING`] levels.
//!
//! What is refused, as git does or more strictly: a path leaving the
//! checkout or going through a `.git` directory, and URLs other than
//! `https://` (an `ssh://` or `git@` address on GitHub is read over
//! HTTPS; `file://` only below a `file://` parent, for tests). The token of
//! the parent goes to submodules on the same host only.

use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;

use gix::bstr::ByteSlice;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};

use crate::{FetchRequest, failed, fetch};

/// How deep submodules of submodules go.
pub const MAX_NESTING: usize = 5;

/// Where, inside a cached repository, its submodules are kept.
pub const MODULES_DIR: &str = "hostrix-modules";

/// A submodule of a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submodule {
    /// Its name in `.gitmodules`.
    pub name: String,
    /// Where it goes, relative to the checkout (`/` separated).
    pub path: String,
    /// Where to fetch it from, resolved against the parent's URL.
    pub url: String,
    /// The commit the parent pins.
    pub commit: String,
}

/// The submodules `commit` pins, read from its `.gitmodules` and its tree.
/// Entries of `.gitmodules` with no commit in the tree, or with
/// `update = none`, are left out.
pub fn submodules(
    repo_dir: &Path,
    commit: &str,
    parent_url: &str,
) -> HostrixResult<Vec<Submodule>> {
    crate::check_commit(commit)?;
    let repo = gix::open_opts(repo_dir, gix::open::Options::isolated())
        .map_err(|e| failed("cannot open the repository", e))?;
    let id = gix::ObjectId::from_hex(commit.as_bytes())
        .map_err(|_| HostrixError::invalid(format!("{commit:?} is not a commit hash")))?;
    let tree = repo
        .find_commit(id)
        .map_err(|_| HostrixError::not_found("commit", commit))?
        .tree_id()
        .map_err(|e| failed("cannot read the commit", e))?;
    let index = repo
        .index_from_tree(&tree)
        .map_err(|e| failed("cannot read the tree", e))?;

    let mut modules_file = None;
    let mut gitlinks = Vec::new();
    for entry in index.entries() {
        let path = entry.path(&index);
        if entry.mode == gix::index::entry::Mode::COMMIT {
            gitlinks.push((path.to_str_lossy().into_owned(), entry.id.to_string()));
        } else if path == ".gitmodules" {
            modules_file = Some(entry.id);
        }
    }
    let Some(modules_file) = modules_file else {
        return Ok(Vec::new());
    };
    let blob = repo
        .find_object(modules_file)
        .map_err(|e| failed("cannot read .gitmodules", e))?;
    let config = gix::config::File::from_bytes_no_includes(
        &blob.data,
        gix::config::file::Metadata::from(gix::config::Source::Api),
        Default::default(),
    )
    .map_err(|e| HostrixError::invalid(format!(".gitmodules cannot be read: {e}")))?;

    let mut found = Vec::new();
    for section in config.sections_by_name("submodule").into_iter().flatten() {
        let Some(name) = section.header().subsection_name() else {
            continue;
        };
        let name = name.to_str_lossy().into_owned();
        let (Some(path), Some(url)) = (section.value("path"), section.value("url")) else {
            tracing::warn!(submodule = %name, "a submodule without path or url is left out");
            continue;
        };
        if section
            .value("update")
            .is_some_and(|u| u.as_bytes() == b"none")
        {
            continue;
        }
        let path = path.to_str_lossy().trim_end_matches('/').to_owned();
        check_path(&path)?;
        let Some((_, commit)) = gitlinks.iter().find(|(p, _)| *p == path) else {
            tracing::warn!(submodule = %name, %path, "no commit pinned for this submodule");
            continue;
        };
        found.push(Submodule {
            url: resolve_url(parent_url, &url.to_str_lossy())?,
            name,
            path,
            commit: commit.clone(),
        });
    }
    Ok(found)
}

/// Refuses paths leaving the checkout or going through `.git`.
pub(crate) fn check_path(path: &str) -> HostrixResult<()> {
    let refused = path.is_empty()
        || path.contains('\\')
        || Path::new(path).components().any(|c| match c {
            Component::Normal(part) => part.eq_ignore_ascii_case(".git"),
            _ => true,
        });
    if refused {
        Err(HostrixError::invalid(format!(
            "the submodule path {path:?} is not allowed"
        )))
    } else {
        Ok(())
    }
}

/// Resolves the URL of a submodule against its parent's, the way git does
/// for `./` and `../`, and makes GitHub SSH addresses HTTPS.
pub fn resolve_url(parent: &str, url: &str) -> HostrixResult<String> {
    let url = url.trim();
    let resolved = if url.starts_with("./") || url.starts_with("../") {
        let mut base = parent.trim_end_matches('/').to_owned();
        let mut rest = url;
        loop {
            if let Some(next) = rest.strip_prefix("./") {
                rest = next;
            } else if let Some(next) = rest.strip_prefix("../") {
                rest = next;
                let Some(cut) = base.rfind('/').filter(|&cut| !base[..cut].ends_with('/')) else {
                    return Err(HostrixError::invalid(format!(
                        "the submodule URL {url:?} goes above {parent:?}"
                    )));
                };
                base.truncate(cut);
            } else {
                break;
            }
        }
        format!("{base}/{rest}")
    } else if let Some(path) = url.strip_prefix("git@github.com:") {
        format!("https://github.com/{path}")
    } else if let Some(path) = url
        .strip_prefix("ssh://git@github.com/")
        .or_else(|| url.strip_prefix("git://github.com/"))
    {
        format!("https://github.com/{path}")
    } else {
        url.to_owned()
    };
    // Only what everybody reads the same way.
    let plain = !resolved.contains(['?', '#', '\\', '%'])
        && !resolved.contains(|c: char| c.is_whitespace() || c.is_control());
    let allowed = plain
        && (host(&resolved).is_some() && resolved.starts_with("https://")
            || (resolved.starts_with("file://") && parent.starts_with("file://")));
    if allowed {
        Ok(resolved)
    } else {
        Err(HostrixError::invalid(format!(
            "the submodule URL {url:?} is not allowed: only https:// is"
        )))
    }
}

/// The host of `url` (and its port), when it has one that everybody reads the
/// same way: a token goes to the same host only.
pub(crate) fn host(url: &str) -> Option<&str> {
    let authority = url.strip_prefix("https://")?.split('/').next()?;
    let plain = |c: char| c.is_ascii_alphanumeric() || ".-:".contains(c);
    (!authority.is_empty() && authority.chars().all(plain)).then_some(authority)
}

/// The directory a submodule from `url` is cached in, inside `repo_dir`.
pub fn module_dir(repo_dir: &Path, url: &str) -> PathBuf {
    let mut name: String = url
        .trim_end_matches(".git")
        .split_once("://")
        .map_or(url, |(_, rest)| rest)
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '.' | '-' => c.to_ascii_lowercase(),
            _ => '_',
        })
        .take(150)
        .collect();
    name.push_str(".git");
    repo_dir.join(MODULES_DIR).join(name)
}

/// Writes `commit` into `dest`, then its submodules, nested ones included.
/// Answers how many files were written in all.
pub fn checkout_recursive(
    repo_dir: &Path,
    request: &FetchRequest,
    commit: &str,
    dest: &Path,
    interrupt: &AtomicBool,
) -> HostrixResult<usize> {
    // Nested submodules are cached next to the first level ones.
    let modules_root = repo_dir.to_path_buf();
    let budget = &mut crate::Budget::default();
    write_level(
        &modules_root,
        repo_dir,
        request,
        commit,
        dest,
        interrupt,
        budget,
        0,
    )
}

#[allow(clippy::too_many_arguments)]
fn write_level(
    modules_root: &Path,
    repo_dir: &Path,
    request: &FetchRequest,
    commit: &str,
    dest: &Path,
    interrupt: &AtomicBool,
    budget: &mut crate::Budget,
    level: usize,
) -> HostrixResult<usize> {
    let mut files = crate::checkout_within(repo_dir, commit, dest, interrupt, budget)?;
    let modules = submodules(repo_dir, commit, &request.url)?;
    if !modules.is_empty() && level >= MAX_NESTING {
        return Err(HostrixError::invalid(format!(
            "submodules are nested more than {MAX_NESTING} levels deep"
        )));
    }
    for module in modules {
        let same_host = host(&module.url).is_some() && host(&module.url) == host(&request.url);
        let sub_request = FetchRequest {
            url: module.url.clone(),
            branch: None,
            commit: Some(module.commit.clone()),
            depth: std::num::NonZeroU32::new(1),
            // A token of GitHub reads this repository alone; one of another
            // server, all that its owner has there: not for who writes this
            // `.gitmodules`.
            token: (request.token.clone()).filter(|_| same_host && request.redirects),
            submodules: true,
            lfs: request.lfs,
            redirects: request.redirects,
        };
        let sub_dir = module_dir(modules_root, &module.url);
        fetch(&sub_dir, &sub_request, interrupt)
            .map_err(|e| e.context(format!("submodule {}", module.path)))?;
        let target = dest.join(&module.path);
        files += write_level(
            modules_root,
            &sub_dir,
            &sub_request,
            &module.commit,
            &target,
            interrupt,
            budget,
            level + 1,
        )?;
        tracing::debug!(path = %module.path, commit = %module.commit, "submodule written");
    }
    Ok(files)
}
