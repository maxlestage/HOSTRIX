//! Lists the files of each folder of `templates/`, so that they are built
//! into HOSTRIX as they are: nothing to keep in step by hand.

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};

fn files(dir: &Path, root: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut entries = std::fs::read_dir(dir)?
        .map(|e| e.map(|e| e.path()))
        .collect::<io::Result<Vec<_>>>()?;
    entries.sort();
    for path in entries {
        if path.is_dir() {
            files(&path, root, out)?;
        } else {
            out.push(
                path.strip_prefix(root)
                    .map_err(io::Error::other)?
                    .to_path_buf(),
            );
        }
    }
    Ok(())
}

/// Writes the constant `name`: the files of each folder of `root`.
fn folders(code: &mut String, name: &str, root: &Path) -> io::Result<()> {
    println!("cargo:rerun-if-changed={}", root.display());
    let mut dirs = std::fs::read_dir(root)?
        .map(|e| e.map(|e| e.path()))
        .collect::<io::Result<Vec<_>>>()?;
    dirs.retain(|p| p.is_dir());
    dirs.sort();
    let _ = writeln!(code, "pub const {name}: &[(&str, &[(&str, &str)])] = &[");
    for dir in dirs {
        let named = dir
            .file_name()
            .ok_or_else(|| io::Error::other("a folder without a name"))?
            .to_string_lossy()
            .into_owned();
        let mut paths = Vec::new();
        files(&dir, &dir, &mut paths)?;
        let _ = writeln!(code, "    ({named:?}, &[");
        for path in paths {
            let full = dir.join(&path).canonicalize()?;
            println!("cargo:rerun-if-changed={}", full.display());
            let _ = writeln!(
                code,
                "        ({:?}, include_str!({:?})),",
                path.to_string_lossy(),
                full.display().to_string()
            );
        }
        code.push_str("    ]),\n");
    }
    code.push_str("];\n");
    Ok(())
}

fn main() -> io::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut code =
        String::from("/// The files of each template: its name, then its paths and contents.\n");
    folders(&mut code, "FILES", &root.join("templates"))?;
    code.push_str("/// Those of each service of the catalogue.\n");
    folders(&mut code, "SERVICES", &root.join("services"))?;
    let infrastructures = root.join("infrastructures");
    println!("cargo:rerun-if-changed={}", infrastructures.display());
    let mut paths = Vec::new();
    files(&infrastructures, &infrastructures, &mut paths)?;
    code.push_str(
        "/// The infrastructures, each in a file.\npub const INFRASTRUCTURES: &[&str] = &[\n",
    );
    for path in paths {
        let full = infrastructures.join(path).canonicalize()?;
        println!("cargo:rerun-if-changed={}", full.display());
        let _ = writeln!(code, "    include_str!({:?}),", full.display().to_string());
    }
    code.push_str("];\n");
    let out = PathBuf::from(std::env::var("OUT_DIR").map_err(io::Error::other)?);
    std::fs::write(out.join("templates.rs"), code)
}
