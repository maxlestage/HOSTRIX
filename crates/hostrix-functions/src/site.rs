//! A site of plain files, served from the folder its build made.
//!
//! - `/about` finds `about.html` or `about/index.html`; a folder is never
//!   listed;
//! - what is not found shows the `404.html` of the site. A site whose only
//!   page is `index.html` is an application that reads the address itself
//!   (React, Vue, Svelte…): it gets that page, whatever the address;
//! - what the project keeps for itself (`.env`, `hostrix.toml`) and what a
//!   link takes out of the folder do not exist;
//! - a browser asks again before it shows a page it kept, by the content of
//!   the file: a release, or the return to the one before, is seen at once.
//!   Files named after their content (`index-DiwrgTda.js`) are kept a year.

use std::collections::HashMap;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_contracts::site::private;
use http::header::{
    ACCEPT, ACCEPT_RANGES, ALLOW, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG,
    HeaderMap, HeaderName, IF_NONE_MATCH, IF_RANGE, LOCATION, RANGE, X_CONTENT_TYPE_OPTIONS,
};
use http::{HeaderValue, Method, Request, Response, StatusCode};
use http_body_util::{BodyExt as _, StreamBody};
use sha2::{Digest as _, Sha256};

use crate::{Answer, plain};

/// How much of a file is read at once.
const PART: usize = 64 * 1024;

/// How many pages are looked for, to know whether the site has only one.
const LOOKED_AT: usize = 10_000;

/// A site.
#[derive(Debug)]
pub struct Site {
    root: PathBuf,
    /// Its only page is `index.html`.
    one_page: bool,
    /// What tells the content of a file, found once: an artifact never
    /// changes.
    marks: Mutex<HashMap<PathBuf, String>>,
}

/// What an address leads to.
#[derive(Debug, PartialEq, Eq)]
enum Found {
    File(PathBuf),
    /// Its right address.
    Elsewhere(String),
    Nothing,
}

impl Site {
    /// The site of `folder`.
    pub fn open(folder: &Path) -> HostrixResult<Self> {
        let root = folder.canonicalize().map_err(|error| {
            HostrixError::invalid(format!("no folder {}: {error}", folder.display()))
        })?;
        if !root.is_dir() {
            return Err(HostrixError::invalid(format!(
                "{} is not a folder",
                folder.display()
            )));
        }
        Ok(Site {
            one_page: root.join("index.html").is_file()
                && !root.join("404.html").is_file()
                && !other_pages(&root),
            root,
            marks: Mutex::default(),
        })
    }

    /// The file at `path`, relative and checked, when it is one of the site.
    fn file(&self, path: &str) -> Option<PathBuf> {
        let file = self.root.join(path).canonicalize().ok()?;
        (file.starts_with(&self.root) && file.is_file()).then_some(file)
    }

    fn find(&self, path: &str) -> Found {
        let Some(path) = decoded(path) else {
            return Found::Nothing;
        };
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        if parts.iter().any(|part| private(part)) || path.contains(['\\', '\0']) {
            return Found::Nothing;
        }
        let clean = parts.join("/");
        let folder = path.ends_with('/');
        if let Some(index) = self.file(format!("{clean}/index.html").trim_start_matches('/')) {
            // Its links are relative to the folder.
            return if folder {
                Found::File(index)
            } else {
                Found::Elsewhere(format!("/{}/", encoded(&clean)))
            };
        }
        if clean.is_empty() {
            return Found::Nothing;
        }
        let file = self
            .file(&clean)
            .or_else(|| self.file(&format!("{clean}.html")));
        match file {
            Some(_) if folder => Found::Elsewhere(format!("/{}", encoded(&clean))),
            Some(file) => Found::File(file),
            None => Found::Nothing,
        }
    }

    /// Answers one request.
    pub async fn answer<B>(self: Arc<Self>, request: Request<B>) -> Answer {
        let head = request.method() == Method::HEAD;
        if !head && request.method() != Method::GET {
            let mut answer = plain(StatusCode::METHOD_NOT_ALLOWED, "Only GET and HEAD.\n");
            answer
                .headers_mut()
                .insert(ALLOW, HeaderValue::from_static("GET, HEAD"));
            return answer;
        }
        let (parts, _) = request.into_parts();
        let read = tokio::task::spawn_blocking(move || {
            self.respond(parts.uri.path(), parts.uri.query(), &parts.headers, head)
        });
        read.await
            .unwrap_or_else(|_| plain(StatusCode::INTERNAL_SERVER_ERROR, "The site failed.\n"))
    }

    fn respond(&self, path: &str, query: Option<&str>, headers: &HeaderMap, head: bool) -> Answer {
        match self.find(path) {
            Found::File(file) => self.show(&file, StatusCode::OK, headers, head),
            Found::Elsewhere(address) => {
                let address = match query {
                    Some(query) => format!("{address}?{query}"),
                    None => address,
                };
                let mut answer = plain(StatusCode::TEMPORARY_REDIRECT, "");
                match HeaderValue::from_str(&address) {
                    Ok(address) => {
                        answer.headers_mut().insert(LOCATION, address);
                        answer
                    }
                    Err(_) => not_found(),
                }
            }
            Found::Nothing => {
                // A page, not a script or an image that is gone.
                let page = headers
                    .get(ACCEPT)
                    .and_then(|accept| accept.to_str().ok())
                    .is_some_and(|accept| accept.contains("text/html"));
                let hidden = decoded(path).is_none_or(|path| path.split('/').any(private));
                if self.one_page && page && !hidden {
                    let index = self.root.join("index.html");
                    return self.show(&index, StatusCode::OK, headers, head);
                }
                match self.file("404.html") {
                    Some(file) => self.show(&file, StatusCode::NOT_FOUND, headers, head),
                    None => not_found(),
                }
            }
        }
    }

    fn show(&self, file: &Path, status: StatusCode, headers: &HeaderMap, head: bool) -> Answer {
        self.open_file(file, status, headers, head)
            .unwrap_or_else(|error| {
                eprintln!("{}: {error}", file.display());
                plain(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "The file was not read.\n",
                )
            })
    }

    fn open_file(
        &self,
        path: &Path,
        status: StatusCode,
        headers: &HeaderMap,
        head: bool,
    ) -> std::io::Result<Answer> {
        let mut file = std::fs::File::open(path)?;
        let size = file.metadata()?.len();
        let mark = self.mark(path)?;
        let said = |name: HeaderName| headers.get(name).and_then(|value| value.to_str().ok());
        let relative = path.strip_prefix(&self.root).unwrap_or(path);
        let set = |answer: &mut Answer, name: HeaderName, value: &str| {
            if let Ok(value) = HeaderValue::from_str(value) {
                answer.headers_mut().insert(name, value);
            }
        };
        let common = |answer: &mut Answer| {
            set(answer, ETAG, &mark);
            set(answer, CACHE_CONTROL, kept(relative, status));
            set(answer, X_CONTENT_TYPE_OPTIONS, "nosniff");
        };
        let same = |given: &str| {
            given
                .split(',')
                .map(|one| one.trim().trim_start_matches("W/"))
                .any(|one| one == mark || one == "*")
        };
        if status == StatusCode::OK && said(IF_NONE_MATCH).is_some_and(same) {
            let mut answer = empty(StatusCode::NOT_MODIFIED);
            common(&mut answer);
            return Ok(answer);
        }
        // A part of another content is of no use.
        let asked = said(RANGE)
            .filter(|_| status == StatusCode::OK)
            .filter(|_| said(IF_RANGE).is_none_or(|given| given == mark))
            .map_or(Part::Whole, |range| part(range, size));
        let (from, to) = match asked {
            Part::Whole => (0, size),
            Part::Of(from, to) => (from, to),
            Part::Outside => {
                let mut answer = empty(StatusCode::RANGE_NOT_SATISFIABLE);
                set(&mut answer, CONTENT_RANGE, &format!("bytes */{size}"));
                return Ok(answer);
            }
        };
        let mut answer = if head {
            empty(status)
        } else {
            file.seek(SeekFrom::Start(from))?;
            let parts = futures_util::stream::try_unfold((file, to - from), read_part);
            Response::new(
                StreamBody::new(futures_util::TryStreamExt::map_ok(
                    parts,
                    hyper::body::Frame::data,
                ))
                .boxed_unsync(),
            )
        };
        *answer.status_mut() = status;
        if let Part::Of(..) = asked {
            *answer.status_mut() = StatusCode::PARTIAL_CONTENT;
            let range = format!("bytes {from}-{}/{size}", to - 1);
            set(&mut answer, CONTENT_RANGE, &range);
        }
        common(&mut answer);
        set(&mut answer, ACCEPT_RANGES, "bytes");
        set(&mut answer, CONTENT_TYPE, kind(path));
        set(&mut answer, CONTENT_LENGTH, &(to - from).to_string());
        Ok(answer)
    }

    /// What tells the content of `file`: not its date, older when one goes
    /// back to the release before.
    fn mark(&self, path: &Path) -> std::io::Result<String> {
        let marks = || self.marks.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(mark) = marks().get(path) {
            return Ok(mark.clone());
        }
        let mut file = std::fs::File::open(path)?;
        let (mut hash, mut buffer) = (Sha256::new(), vec![0; PART]);
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hash.update(&buffer[..read]);
        }
        let digest: String = hash.finalize()[..12]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let mark = format!("\"{digest}\"");
        marks().insert(path.to_owned(), mark.clone());
        Ok(mark)
    }
}

/// The next part of what is left of a file.
async fn read_part(
    (file, left): (std::fs::File, u64),
) -> Result<Option<(Bytes, (std::fs::File, u64))>, crate::BodyError> {
    if left == 0 {
        return Ok(None);
    }
    let read = tokio::task::spawn_blocking(move || {
        let mut file = file;
        let most = usize::try_from(left).map_or(PART, |left| left.min(PART));
        let mut buffer = vec![0; most];
        file.read_exact(&mut buffer)?;
        Ok::<_, std::io::Error>((Bytes::from(buffer), file, left - most as u64))
    });
    let (bytes, file, left) = read.await??;
    Ok(Some((bytes, (file, left))))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Whole,
    /// From a byte to another, that one left out.
    Of(u64, u64),
    Outside,
}

/// What `range` (`bytes=0-99`) asks of `size` bytes. Several parts at once,
/// or what is not understood, get the whole: it is allowed.
fn part(range: &str, size: u64) -> Part {
    let Some((from, to)) = range
        .strip_prefix("bytes=")
        .filter(|range| !range.contains(','))
        .and_then(|range| range.trim().split_once('-'))
    else {
        return Part::Whole;
    };
    let (from, to) = match (from.parse::<u64>(), to.parse::<u64>()) {
        (Ok(from), Ok(to)) if from <= to => (from, size.min(to.saturating_add(1))),
        (Ok(from), Err(_)) if to.is_empty() => (from, size),
        // The last bytes.
        (Err(_), Ok(last)) if from.is_empty() => (
            if last == 0 {
                size
            } else {
                size.saturating_sub(last)
            },
            size,
        ),
        _ => return Part::Whole,
    };
    if from < to {
        Part::Of(from, to)
    } else {
        Part::Outside
    }
}

/// Whether the site has a page besides its `index.html`.
fn other_pages(root: &Path) -> bool {
    let (mut folders, mut seen) = (vec![root.to_path_buf()], 0);
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            seen += 1;
            if seen > LOOKED_AT {
                return true;
            }
            let (path, name) = (entry.path(), entry.file_name());
            let name = name.to_string_lossy();
            if private(&name) {
                continue;
            }
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => folders.push(path),
                Ok(_) if name.ends_with(".html") && path != root.join("index.html") => return true,
                _ => {}
            }
        }
    }
    false
}

/// The path of an address, its `%20` read.
fn decoded(path: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.bytes();
    while let Some(byte) = rest.next() {
        if byte == b'%' {
            let digit = |byte: Option<u8>| char::from(byte?).to_digit(16);
            let (high, low) = (digit(rest.next())?, digit(rest.next())?);
            bytes.push(u8::try_from(high * 16 + low).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).ok()
}

/// The reverse, for a path.
fn encoded(path: &str) -> String {
    path.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// How long a browser keeps `file` without asking.
fn kept(file: &Path, status: StatusCode) -> &'static str {
    const ASK: &str = "public, max-age=0, must-revalidate";
    const YEAR: &str = "public, max-age=31536000, immutable";
    // Where Next.js, Astro, SvelteKit and Nuxt put what they name after its
    // content.
    const FOLDERS: &[&str] = &["_next/static", "_astro", "_app/immutable", "_nuxt"];
    if status == StatusCode::OK
        && (FOLDERS.iter().any(|folder| file.starts_with(folder)) || named_after_content(file))
    {
        YEAR
    } else {
        ASK
    }
}

/// Whether `file` is a script or a style named by Vite
/// (`assets/index-DiwrgTda.js`: eight characters of a hash, small letters
/// alone being a word) or by Angular (`main-FFKXMKQB.js`).
fn named_after_content(file: &Path) -> bool {
    let text = |part: Option<&std::ffi::OsStr>| {
        part.and_then(|p| p.to_str()).unwrap_or_default().to_owned()
    };
    let (stem, extension) = (text(file.file_stem()), text(file.extension()));
    let Some((name, hash)) = stem
        .len()
        .checked_sub(8)
        .and_then(|at| stem.split_at_checked(at))
    else {
        return false;
    };
    let any = |of: fn(&char) -> bool| hash.chars().any(|c| of(&c));
    let vite = file.starts_with("assets")
        && hash
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        && any(char::is_ascii_uppercase)
        && any(char::is_ascii_lowercase);
    let angular = hash.chars().all(|c| matches!(c, 'A'..='Z' | '2'..='7'));
    matches!(extension.as_str(), "js" | "mjs" | "css") && name.ends_with('-') && (vite || angular)
}

/// What a file holds, by its name.
fn kind(file: &Path) -> &'static str {
    let extension = file
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "txt" | "text" => "text/plain; charset=utf-8",
        "md" => "text/markdown; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "ics" => "text/calendar; charset=utf-8",
        "vcf" => "text/vcard; charset=utf-8",
        "xml" => "application/xml",
        "rss" => "application/rss+xml",
        "atom" => "application/atom+xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" | "tgz" => "application/gzip",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "bmp" => "image/bmp",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "ogv" => "video/ogg",
        "mov" => "video/quicktime",
        _ => "application/octet-stream",
    }
}

fn not_found() -> Answer {
    plain(StatusCode::NOT_FOUND, "Not found.\n")
}

fn empty(status: StatusCode) -> Answer {
    let mut answer = plain(status, "");
    answer.headers_mut().remove(CONTENT_TYPE);
    answer
}
