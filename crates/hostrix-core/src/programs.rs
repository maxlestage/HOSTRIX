//! What a project installed for itself, found again wherever it runs.
//!
//! The dependencies of a project go in its own folder: those of Python in
//! [`PYTHON`] (its user base, `pip install --user`), those of JavaScript in
//! `node_modules`. The programs they bring (`gunicorn`, `next`…) are first in
//! the `PATH` of its builds and of its instances, in whatever folder those
//! are: that of the build, that of the artifact, the one of another server.

use std::collections::BTreeMap;
use std::path::Path;

/// Where the dependencies of a Python project are, in its folder.
pub const PYTHON: &str = ".python";

/// Where the tools that only build are (uv, Poetry…), in the folder of the
/// project: they do not go in the artifact.
pub const TOOLS: &str = ".hostrix-tools";

/// Where the tools of Mix are, in the folder of an Elixir project: it does not
/// start without them.
pub const MIX: &str = ".mix";

/// Puts the programs installed in the project at `dir` first in the `PATH`
/// of `env` (`usual` when it says none), and says where its Python packages
/// and the tools of Mix are.
pub fn with_programs(env: &mut BTreeMap<String, String>, dir: &str, usual: &str) {
    let dir = dir.trim_end_matches('/');
    let path = env.get("PATH").map_or(usual, String::as_str);
    let path = format!("{dir}/{PYTHON}/bin:{dir}/node_modules/.bin:{path}");
    env.insert("PATH".to_owned(), path);
    env.entry("PYTHONUSERBASE".to_owned())
        .or_insert_with(|| format!("{dir}/{PYTHON}"));
    env.entry("MIX_HOME".to_owned())
        .or_insert_with(|| format!("{dir}/{MIX}"));
}

/// Whether the project at `dir` installed programs.
pub fn has_programs(dir: &Path) -> bool {
    dir.join(PYTHON).is_dir() || dir.join(MIX).is_dir() || dir.join("node_modules/.bin").is_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_programs_of_a_project_come_first() {
        let mut env = BTreeMap::new();
        with_programs(&mut env, "/app/", "/usr/bin:/bin");
        assert_eq!(
            env["PATH"],
            "/app/.python/bin:/app/node_modules/.bin:/usr/bin:/bin"
        );
        assert_eq!(env["PYTHONUSERBASE"], "/app/.python");
        assert_eq!(env["MIX_HOME"], "/app/.mix");

        // What the application says stays.
        let mut env = BTreeMap::from([
            ("PATH".to_owned(), "/opt/go/bin".to_owned()),
            ("PYTHONUSERBASE".to_owned(), "/elsewhere".to_owned()),
        ]);
        with_programs(&mut env, "/app", "/usr/bin");
        assert!(env["PATH"].ends_with(":/opt/go/bin"));
        assert_eq!(env["PYTHONUSERBASE"], "/elsewhere");
    }
}
