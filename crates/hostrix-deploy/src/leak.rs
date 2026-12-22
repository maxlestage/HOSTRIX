//! Secrets stay out of what a build makes, and a deployment says plainly
//! why a variable it expects is not given.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::Path;

use hostrix_contracts::prelude::HostrixResult;
use hostrix_secrets::Names;

/// Values shorter than this are not looked for: they would be found by
/// chance.
pub const MIN_VALUE: usize = 8;

const CHUNK: usize = 256 * 1024;

fn holds(haystack: &[u8], needle: &[u8]) -> bool {
    let Some(first) = needle.first() else {
        return false;
    };
    let mut from = 0;
    while let Some(at) = haystack[from..].iter().position(|b| b == first) {
        let start = from + at;
        if haystack[start..].starts_with(needle) {
            return true;
        }
        from = start + 1;
    }
    false
}

fn in_file(path: &Path, needles: &[(&String, &[u8])]) -> std::io::Result<Option<String>> {
    let longest = needles.iter().map(|(_, n)| n.len()).max().unwrap_or(0);
    let mut file = std::fs::File::open(path)?;
    // What is read, after the end of what was read before: a value across
    // two reads is found too.
    let mut window: Vec<u8> = Vec::with_capacity(CHUNK + longest);
    let mut chunk = vec![0u8; CHUNK];
    loop {
        let read = file.read(&mut chunk)?;
        if read == 0 {
            return Ok(None);
        }
        window.extend_from_slice(&chunk[..read]);
        for (variable, needle) in needles {
            if holds(&window, needle) {
                return Ok(Some((*variable).clone()));
            }
        }
        let keep = longest.saturating_sub(1).min(window.len());
        window.drain(..window.len() - keep);
    }
}

/// The first file under `dir` that holds one of `values` (by variable), as
/// it is: the variable, and the file from `dir`. Links are not followed.
pub fn find(
    dir: &Path,
    values: &BTreeMap<String, String>,
) -> HostrixResult<Option<(String, String)>> {
    let needles: Vec<(&String, &[u8])> = values
        .iter()
        .filter(|(_, value)| value.len() >= MIN_VALUE)
        .map(|(variable, value)| (variable, value.as_bytes()))
        .collect();
    if needles.is_empty() {
        return Ok(None);
    }
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&folder)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file()
                && let Some(variable) = in_file(&path, &needles)?
            {
                let file = path
                    .strip_prefix(dir)
                    .unwrap_or(&path)
                    .display()
                    .to_string();
                return Ok(Some((variable, file)));
            }
        }
    }
    Ok(None)
}

/// Why the variables `missing` the application expects are not given, and
/// what to do: set, set again after a revocation, or given to the
/// instances too.
pub fn expected(missing: &[String], run: &Names, build: &Names) -> String {
    let it = |names: &[&String]| if names.len() == 1 { "it" } else { "them" };
    let list = |names: &[&String]| {
        names
            .iter()
            .map(|name| name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let revoked: Vec<&String> = missing
        .iter()
        .filter(|name| run.revoked.contains(*name))
        .collect();
    let build_only: Vec<&String> = missing
        .iter()
        .filter(|name| !revoked.contains(name) && build.given.contains_key(*name))
        .collect();
    let unset: Vec<&String> = missing
        .iter()
        .filter(|name| !revoked.contains(name) && !build_only.contains(name))
        .collect();
    let mut said = Vec::new();
    if !unset.is_empty() {
        said.push(format!(
            "set {} in the secrets of the application, or in [env] of hostrix.toml",
            it(&unset)
        ));
    }
    if !revoked.is_empty() {
        said.push(format!(
            "{} was revoked, set {} again",
            list(&revoked),
            it(&revoked)
        ));
    }
    if !build_only.is_empty() {
        said.push(format!(
            "{} is given to the builds only, give {} to the instances too",
            list(&build_only),
            it(&build_only)
        ));
    }
    format!(
        "the application expects {}: {}",
        missing.join(", "),
        said.join("; ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_written_by_a_build_is_found_wherever_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("dist/assets")).unwrap();
        std::fs::write(root.join("dist/index.html"), "<p>hello</p>").unwrap();
        // Across two reads, in the middle of other bytes.
        let mut big = vec![b'x'; CHUNK - 5];
        big.extend_from_slice(b"npm-token-0001");
        big.extend_from_slice(&[0, 159, 146, 150]);
        std::fs::write(root.join("dist/assets/app.js"), &big).unwrap();
        let values = BTreeMap::from([
            ("NPM_TOKEN".to_owned(), "npm-token-0001".to_owned()),
            ("SHORT".to_owned(), "hello".to_owned()),
        ]);
        let found = find(root, &values).unwrap();
        assert_eq!(
            found,
            Some(("NPM_TOKEN".to_owned(), "dist/assets/app.js".to_owned()))
        );
        // A short value is not looked for; nothing given, nothing read.
        std::fs::remove_file(root.join("dist/assets/app.js")).unwrap();
        assert_eq!(find(root, &values).unwrap(), None);
        assert_eq!(find(root, &BTreeMap::new()).unwrap(), None);
        // A value at the very start, at the very end, or nearly there.
        std::fs::write(root.join("a"), "npm-token-0001 and more").unwrap();
        assert!(find(root, &values).unwrap().is_some());
        std::fs::write(root.join("a"), "before npm-token-0001").unwrap();
        assert!(find(root, &values).unwrap().is_some());
        std::fs::write(root.join("a"), "before npm-token-000").unwrap();
        assert_eq!(find(root, &values).unwrap(), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_artifact_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("env"), "TOKEN=npm-token-0001").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("linked")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("env"), dir.path().join("file")).unwrap();
        let values = BTreeMap::from([("NPM_TOKEN".to_owned(), "npm-token-0001".to_owned())]);
        assert_eq!(find(dir.path(), &values).unwrap(), None);
    }

    #[test]
    fn what_is_expected_and_not_given_says_why() {
        let name = |n: &str| n.to_owned();
        let mut run = Names::default();
        let mut build = Names::default();
        assert_eq!(
            expected(&[name("API_TOKEN")], &run, &build),
            "the application expects API_TOKEN: set it in the secrets of the application, or in \
             [env] of hostrix.toml"
        );
        run.revoked.insert(name("DB_URL"));
        build
            .given
            .insert(name("NPM_TOKEN"), (name("NPM_TOKEN"), 1));
        let all = [
            name("API_TOKEN"),
            name("DB_URL"),
            name("NPM_TOKEN"),
            name("X"),
        ];
        assert_eq!(
            expected(&all, &run, &build),
            "the application expects API_TOKEN, DB_URL, NPM_TOKEN, X: set them in the secrets \
             of the application, or in [env] of hostrix.toml; DB_URL was revoked, set it again; \
             NPM_TOKEN is given to the builds only, give it to the instances too"
        );
    }
}
