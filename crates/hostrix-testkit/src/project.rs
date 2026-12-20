//! Temporary projects on disk.

use std::path::{Path, PathBuf};

use tempfile::TempDir;

/// A project in a temporary directory, removed when dropped.
#[derive(Debug)]
pub struct Project {
    dir: TempDir,
}

impl Project {
    /// An empty project.
    ///
    /// # Panics
    /// When no temporary directory can be made (a broken test machine).
    pub fn empty() -> Self {
        #[allow(clippy::expect_used)]
        let dir = tempfile::Builder::new()
            .prefix("hostrix-test-")
            .tempdir()
            .expect("a temporary directory");
        Self { dir }
    }

    /// A project made of `files` (`(path, content)`).
    pub fn with_files(files: &[(&str, &str)]) -> Self {
        let project = Self::empty();
        for (path, content) in files {
            project.write(path, content);
        }
        project
    }

    /// A Rust web application (axum).
    pub fn rust_app() -> Self {
        Self::with_files(&[
            (
                "Cargo.toml",
                "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\naxum = \"0.8\"\ntokio = { version = \"1\", features = [\"full\"] }\n",
            ),
            ("Cargo.lock", "# generated\nversion = 4\n"),
            (
                "src/main.rs",
                "fn main() {\n    println!(\"listening on {}\", std::env::var(\"PORT\").unwrap_or_default());\n}\n",
            ),
        ])
    }

    /// A Node.js application (Express, npm).
    pub fn node_app() -> Self {
        Self::with_files(&[
            (
                "package.json",
                "{\n  \"name\": \"shop\",\n  \"scripts\": { \"start\": \"node server.js\", \"build\": \"echo built\" },\n  \"dependencies\": { \"express\": \"^5.1.0\" }\n}\n",
            ),
            ("package-lock.json", "{ \"lockfileVersion\": 3 }\n"),
            (
                "server.js",
                "require('express')().listen(process.env.PORT);\n",
            ),
        ])
    }

    /// A Python application (FastAPI, uv).
    pub fn python_app() -> Self {
        Self::with_files(&[
            (
                "pyproject.toml",
                "[project]\nname = \"shop\"\nversion = \"0.1.0\"\ndependencies = [\"fastapi>=0.120\", \"uvicorn\"]\n",
            ),
            ("uv.lock", "version = 1\n"),
            ("main.py", "from fastapi import FastAPI\napp = FastAPI()\n"),
        ])
    }

    /// A static site.
    pub fn static_site() -> Self {
        Self::with_files(&[("index.html", "<!doctype html><title>Hello</title>\n")])
    }

    /// A project with a Dockerfile.
    pub fn docker_app() -> Self {
        Self::with_files(&[(
            "Dockerfile",
            "FROM alpine:3.23\nCMD [\"sh\", \"-c\", \"echo hello\"]\n",
        )])
    }

    /// Writes a file, making its directories.
    ///
    /// # Panics
    /// When the file cannot be written.
    #[allow(clippy::expect_used)]
    pub fn write(&self, path: &str, content: &str) -> &Self {
        let file = self.dir.path().join(path);
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).expect("making a directory of the project");
        }
        std::fs::write(&file, content).expect("writing a file of the project");
        self
    }

    /// Reads a file of the project.
    pub fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.path().join(path)).ok()
    }

    /// Removes a file of the project.
    pub fn remove(&self, path: &str) -> &Self {
        let _ = std::fs::remove_file(self.dir.path().join(path));
        self
    }

    /// Where the project is.
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Where the project is, owned.
    pub fn path_buf(&self) -> PathBuf {
        self.dir.path().to_path_buf()
    }
}
