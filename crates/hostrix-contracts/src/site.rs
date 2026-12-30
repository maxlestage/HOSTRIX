//! A site of plain files: the program of HOSTRIX serves the folder its build
//! made, as it hosts a function ([`HOST_VARIABLE`]).

use crate::function::HOST_VARIABLE;

/// The first argument asking a program of HOSTRIX to serve a site.
pub const SITE_MODE: &str = "site";

/// The command that serves `folder` of an artifact, for a shell.
pub fn command(folder: &str) -> String {
    format!(
        "exec \"${{{HOST_VARIABLE}:-hostrixd}}\" {SITE_MODE} '{}'",
        folder.replace('\'', "'\\''")
    )
}

/// Whether `segment` of an address is a file kept for the project itself:
/// `.env`, `.git`… (not `.well-known`), `hostrix.toml`, and what says how the
/// site answers (`_redirects`).
pub fn private(segment: &str) -> bool {
    (segment.starts_with('.') && segment != ".well-known")
        || matches!(
            segment,
            "hostrix.toml" | "_redirects" | "_headers" | "netlify.toml" | "vercel.json"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_stays_one_word_for_the_shell() {
        assert_eq!(
            command("dist"),
            "exec \"${HOSTRIX_FUNCTIONS:-hostrixd}\" site 'dist'"
        );
        assert!(command("it's").ends_with(" site 'it'\\''s'"));
    }

    #[test]
    fn what_is_private() {
        for name in [
            ".env",
            ".git",
            ".",
            "..",
            "hostrix.toml",
            ".well-known2",
            "_redirects",
        ] {
            assert!(private(name), "{name}");
        }
        for name in [".well-known", "index.html", "a.env"] {
            assert!(!private(name), "{name}");
        }
    }
}
