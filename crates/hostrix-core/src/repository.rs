//! What a repository is called.
//!
//! On GitHub, `owner/name`. Anywhere else, its address without `https://` nor
//! `.git`: `gitlab.com/acme/tools/shop`, `codeberg.org/acme/shop`.

use crate::error::{HostrixError, HostrixResult};

/// What follows the name of a repository in the addresses of its pages.
const PAGES: &[&str] = &[
    "actions", "blob", "branches", "commit", "commits", "issues", "pull", "pulls", "raw",
    "releases", "src", "tags", "tree", "wiki",
];

fn valid(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 100
        && part != "."
        && part != ".."
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// A name of the Internet, in lower case: no address, no port.
fn is_host(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    let label = |l: &&str| {
        (1..=63).contains(&l.len())
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !l.starts_with('-')
            && !l.ends_with('-')
    };
    host.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(label)
        && labels
            .last()
            .is_some_and(|last| last.bytes().any(|b| b.is_ascii_lowercase()))
}

/// The server that has `repository`; `None`: GitHub.
///
/// ```
/// use hostrix_core::repository::host;
/// assert_eq!(host("acme/shop"), None);
/// assert_eq!(host("gitlab.com/acme/shop"), Some("gitlab.com"));
/// ```
pub fn host(repository: &str) -> Option<&str> {
    let (host, rest) = repository.split_once('/')?;
    rest.contains('/').then_some(host)
}

/// The address of `repository`, for a browser; that of git is the same, with
/// `.git`. `github` is the address of the GitHub of this HOSTRIX.
///
/// ```
/// use hostrix_core::repository::address;
/// let github = "https://github.com/";
/// assert_eq!(address("acme/shop", github), "https://github.com/acme/shop");
/// assert_eq!(address("gitlab.com/acme/shop", github), "https://gitlab.com/acme/shop");
/// ```
pub fn address(repository: &str, github: &str) -> String {
    match host(repository) {
        Some(_) => format!("https://{repository}"),
        None => format!("{}/{repository}", github.trim_end_matches('/')),
    }
}

/// Checks that `repository` is written as HOSTRIX keeps it.
pub fn check(repository: &str) -> HostrixResult<()> {
    let parts: Vec<&str> = repository.split('/').collect();
    let good = match parts.as_slice() {
        [owner, name] => valid(owner) && valid(name),
        [host, path @ ..] if path.len() >= 2 => {
            is_host(host) && repository.len() <= 200 && path.iter().all(|part| valid(part))
        }
        _ => false,
    };
    if good {
        return Ok(());
    }
    Err(HostrixError::invalid(format!(
        "`{repository}` is not a repository: `owner/name` on GitHub, or its address elsewhere, \
         like `https://gitlab.com/owner/name`"
    )))
}

/// `text`, typed or pasted by a person, as HOSTRIX keeps it: the address of
/// the repository, of one of its pages, or what `git clone` is given.
/// `github` is the address of the GitHub of this HOSTRIX.
///
/// ```
/// use hostrix_core::repository::tidy;
/// let github = "https://github.com";
/// assert_eq!(tidy("https://github.com/acme/shop.git", github).unwrap(), "acme/shop");
/// assert_eq!(
///     tidy("https://gitlab.com/acme/web/shop/-/tree/main", github).unwrap(),
///     "gitlab.com/acme/web/shop"
/// );
/// ```
pub fn tidy(text: &str, github: &str) -> HostrixResult<String> {
    let text = text.trim();
    let text = text.split(['?', '#']).next().unwrap_or_default();
    let refused = |why: &str| Err(HostrixError::invalid(format!("this repository: {why}")));
    let address = if let Some((scheme, rest)) = text.split_once("://") {
        match scheme.to_ascii_lowercase().as_str() {
            "https" | "http" | "ssh" | "git+ssh" => rest.to_owned(),
            _ => return refused("give its https:// address"),
        }
    } else if let Some(rest) = text.strip_prefix("git@") {
        // As SSH writes it: git@host:owner/name.git
        rest.replacen(':', "/", 1)
    } else {
        text.to_owned()
    };
    let address = address.strip_prefix("git@").unwrap_or(&address);
    let (first, _) = address.split_once('/').unwrap_or((address, ""));
    if first.contains('@') {
        return refused("its address holds a password or a token: take it out, and give it apart");
    }
    if first.contains(':') {
        return refused("its server must answer in HTTPS on its usual port, 443");
    }
    let whole = address.trim_end_matches('/').ends_with(".git");
    let mut parts: Vec<&str> = address.split('/').filter(|part| !part.is_empty()).collect();
    if parts.len() > 2 || text.contains("://") || text.starts_with("git@") {
        let server = parts
            .first()
            .map(|host| host.to_ascii_lowercase())
            .unwrap_or_default();
        let server = server.strip_prefix("www.").unwrap_or(&server).to_owned();
        parts.drain(..1.min(parts.len()));
        if !whole {
            // A page of the repository, as a browser shows it.
            if let Some(at) = parts.iter().position(|part| *part == "-") {
                parts.truncate(at);
            }
            if parts.get(2).is_some_and(|part| PAGES.contains(part)) {
                parts.truncate(2);
            }
        }
        let path = parts.join("/");
        let path = path.strip_suffix(".git").unwrap_or(&path);
        let ours = github.split("://").nth(1).unwrap_or(github);
        let ours = ours.trim_end_matches('/').to_ascii_lowercase();
        let name = if server == ours {
            path.to_owned()
        } else {
            format!("{server}/{path}")
        };
        // `gitlab.com/acme`: a person or a group, not one of its repositories.
        if server != ours && !path.contains('/') {
            return refused("its address names its owner, then itself");
        }
        check(&name)?;
        return Ok(name);
    }
    // Nobody has a dot in their name on GitHub: this is a server.
    if parts.first().is_some_and(|owner| is_host(owner)) {
        return refused("its address names its owner, then itself");
    }
    let name = parts.join("/");
    let name = name.strip_suffix(".git").unwrap_or(&name);
    check(name)?;
    Ok(name.to_owned())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const GITHUB: &str = "https://github.com";

    #[test]
    fn a_pasted_address_becomes_the_name_of_the_repository() {
        for (text, name) in [
            ("acme/shop", "acme/shop"),
            (" acme/shop.git ", "acme/shop"),
            ("https://github.com/acme/shop", "acme/shop"),
            ("https://www.github.com/acme/shop/", "acme/shop"),
            ("github.com/acme/shop", "acme/shop"),
            (
                "https://github.com/acme/shop/tree/main/web?x=1#y",
                "acme/shop",
            ),
            ("git@github.com:acme/shop.git", "acme/shop"),
            ("ssh://git@github.com/acme/shop.git", "acme/shop"),
            ("https://GitLab.com/Acme/shop", "gitlab.com/Acme/shop"),
            (
                "https://gitlab.com/acme/web/shop.git",
                "gitlab.com/acme/web/shop",
            ),
            (
                "https://gitlab.com/acme/web/shop/-/issues",
                "gitlab.com/acme/web/shop",
            ),
            ("git@gitlab.com:acme/shop.git", "gitlab.com/acme/shop"),
            (
                "https://codeberg.org/acme/shop/src/branch/main",
                "codeberg.org/acme/shop",
            ),
            (
                "bitbucket.org/acme/shop/src/main/",
                "bitbucket.org/acme/shop",
            ),
            ("git.example.com/acme/shop", "git.example.com/acme/shop"),
        ] {
            assert_eq!(tidy(text, GITHUB).unwrap(), name, "{text}");
            check(name).unwrap();
        }
        // The GitHub of a company.
        assert_eq!(
            tidy(
                "https://git.acme.example/web/shop",
                "https://git.acme.example/"
            )
            .unwrap(),
            "web/shop"
        );
    }

    #[test]
    fn what_is_not_one_is_refused() {
        for text in [
            "",
            "shop",
            "acme/",
            "file:///etc/passwd",
            "https://github.com/acme",
            "https://gitlab.com/acme",
            "gitlab.com/acme",
            "https://me:token@gitlab.com/acme/shop",
            "https://git.example.com:8443/acme/shop",
            "https://10.0.0.1/acme/shop",
            "https://localhost/acme/shop",
            "https://gitlab.com/acme/../shop",
            "acme/sh op",
        ] {
            assert!(tidy(text, GITHUB).is_err(), "{text}");
        }
        let long = format!("gitlab.com/{}", ["a"; 100].join("/"));
        assert!(check(&long).is_err());
        for name in ["10.0.0.1/a/b", "Gitlab.com/a/b", "gitlab.com/a/..", "a/b/"] {
            assert!(check(name).is_err(), "{name}");
        }
    }

    #[test]
    fn where_a_repository_is() {
        assert_eq!(host("acme/shop"), None);
        assert_eq!(host("shop"), None);
        assert_eq!(host("gitlab.com/acme/web/shop"), Some("gitlab.com"));
    }
}
