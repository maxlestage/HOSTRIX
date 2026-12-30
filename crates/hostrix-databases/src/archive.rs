//! What a database is put back from: whole copies of it (its *bases*), and
//! every change since, as its engine writes them (its *logs*).
//!
//! - **An instant is a base and the logs after it**: the newest base made
//!   before, then each change until that second.
//! - **Lines**: a database put back goes on from there on another line,
//!   which begins with a base of its own. What was before stays: one can go
//!   back to an instant of it too.
//! - **Kept a while**: a base goes once a newer one covers the oldest
//!   instant kept, and the logs before it with it.
//!
//! In the folder of a database: `archive/<line>/bases/<name>/`,
//! `archive/<line>/logs/`, and `archive/about.json`, which says it all.

use std::io::{BufRead, BufReader, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, Utc};
use hostrix_contracts::cloud::{DatabaseBackups, DatabaseBase, DatabaseSpan, Engine};
use hostrix_contracts::prelude::*;
use serde::{Deserialize, Serialize};

/// All that is kept to put a database back.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Archive {
    /// Its lines, as they were begun; those of a copy come when it is put
    /// back.
    pub lines: Vec<Line>,
}

/// What a database wrote, from when it was made or put back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    /// Its number, that of its folder.
    pub number: u32,
    /// When another one took over; none: it is written now.
    #[serde(default)]
    pub until: Option<DateTime<Utc>>,
    /// Its bases, the oldest first.
    #[serde(default)]
    pub bases: Vec<Base>,
}

/// A whole copy of a database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Base {
    /// The first instant it serves.
    pub at: DateTime<Utc>,
    /// Its folder.
    pub name: String,
    /// The version that made it.
    pub version: String,
    /// The first log to read after it.
    pub first: u64,
    /// Where to read it from.
    #[serde(default)]
    pub position: u64,
    /// What it takes on the disk.
    pub bytes: u64,
}

/// The name of a base made at this instant.
pub fn named(at: DateTime<Utc>) -> String {
    at.format("%Y%m%dT%H%M%SZ").to_string()
}

impl Archive {
    /// Reads it from the folder `dir`; there is none yet: empty.
    pub fn read(dir: &Path) -> HostrixResult<Self> {
        match std::fs::read(dir.join("about.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| HostrixError::other(format!("what is kept in {dir:?}: {e}"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Its text, to write.
    pub fn text(&self) -> HostrixResult<Vec<u8>> {
        serde_json::to_vec_pretty(self)
            .map_err(|e| HostrixError::other(format!("writing what is kept: {e}")))
    }

    /// The line `number`, made when it is not there.
    pub fn line(&mut self, number: u32) -> &mut Line {
        let at = self.lines.iter().position(|line| line.number == number);
        let at = at.unwrap_or_else(|| {
            self.lines.push(Line {
                number,
                until: None,
                bases: Vec::new(),
            });
            self.lines.len() - 1
        });
        &mut self.lines[at]
    }

    /// The highest number of its lines.
    pub fn last_number(&self) -> u32 {
        self.lines.iter().map(|line| line.number).max().unwrap_or(0)
    }

    /// The newest base of the line `number`.
    pub fn newest(&self, number: u32) -> Option<&Base> {
        let line = self.lines.iter().find(|line| line.number == number)?;
        line.bases.last()
    }

    /// What to put a database back from, as it was at `at`; none: as it was
    /// last.
    pub fn choose(&self, at: Option<DateTime<Utc>>) -> HostrixResult<(&Line, &Base)> {
        let newest_first = self.lines.iter().rev();
        let mut of = newest_first.filter_map(|line| {
            let mut bases = line.bases.iter().rev();
            let base = match at {
                None => bases.next()?,
                Some(at) if line.until.is_some_and(|until| until < at) => return None,
                Some(at) => bases.find(|base| base.at <= at)?,
            };
            Some((line, base))
        });
        of.next().ok_or_else(|| {
            let spans = self.told().spans;
            let show = |at: DateTime<Utc>| at.format("%Y-%m-%d %H:%M:%S UTC").to_string();
            let kept: Vec<String> = spans
                .iter()
                .map(|span| {
                    let to = span.to.map_or_else(|| "now".to_owned(), show);
                    format!("from {} to {to}", show(span.from))
                })
                .collect();
            HostrixError::Conflict(if kept.is_empty() {
                "no backup of it is there yet".into()
            } else {
                format!("it is not kept as it was then, but {}", kept.join(", "))
            })
        })
    }

    /// Forgets what no instant after `oldest` needs; the current line keeps
    /// a base always. Answers the folders of `dir` that go away.
    pub fn forget(&mut self, oldest: DateTime<Utc>) -> Vec<PathBuf> {
        let mut gone = Vec::new();
        self.lines.retain(|line| {
            let keeps = line.until.is_none_or(|until| until >= oldest);
            if !keeps {
                gone.push(PathBuf::from(line.number.to_string()));
            }
            keeps
        });
        for line in &mut self.lines {
            let first = line.bases.iter().rposition(|base| base.at <= oldest);
            for base in line.bases.drain(..first.unwrap_or(0)) {
                gone.push(
                    Path::new(&line.number.to_string())
                        .join("bases")
                        .join(base.name),
                );
            }
        }
        gone
    }

    /// What it is for people.
    pub fn told(&self) -> DatabaseBackups {
        let spans = self.lines.iter().filter_map(|line| {
            Some(DatabaseSpan {
                from: line.bases.first()?.at,
                to: line.until,
            })
        });
        let bases = self.lines.iter().flat_map(|line| &line.bases);
        let bases = bases.map(|base| DatabaseBase {
            at: base.at,
            version: base.version.clone(),
            bytes: base.bytes,
        });
        DatabaseBackups {
            spans: spans.collect(),
            bases: bases.collect(),
            bytes: 0,
        }
    }
}

/// The number of a log, in the order they are written; none: `name` is not
/// one.
pub fn number(engine: Engine, name: &str) -> Option<u64> {
    let digits = |text: &str, radix| {
        let fine = !text.is_empty() && text.bytes().all(|b| (b as char).is_digit(radix));
        fine.then(|| u64::from_str_radix(text, radix).ok())?
    };
    match engine {
        // The history it is of, then where it is in it. Kept, it is
        // compressed: one a minute is as good as empty.
        Engine::Postgresql => {
            let name = name.strip_suffix(".gz").unwrap_or(name);
            let (history, place) = name.split_at_checked(8).filter(|_| name.len() == 24)?;
            digits(history, 16)?;
            digits(place, 16)
        }
        Engine::Mariadb | Engine::Mysql => digits(name.strip_prefix("binlog.")?, 10),
        Engine::Valkey | Engine::Redis => {
            let name = name.strip_prefix("appendonly.aof.")?;
            digits(name.strip_suffix(".incr.aof")?, 10)
        }
    }
}

/// Keeps in `to` the logs that are in `from`: the same files, so that what is
/// still written to them is kept too.
pub fn keep(engine: Engine, from: &Path, to: &Path) -> HostrixResult<()> {
    for (_, log) in logs(engine, from, 0)? {
        let kept = to.join(log.file_name().unwrap_or_default());
        match std::fs::hard_link(&log, &kept) {
            // Its engine wrote a base in its place and removes it by itself,
            // a little later: it was kept while it was written.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !log.exists() => {}
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

/// The logs of `dir` from the one numbered `first`, in order.
pub fn logs(engine: Engine, dir: &Path, first: u64) -> HostrixResult<Vec<(u64, PathBuf)>> {
    let mut all = Vec::new();
    let entries = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(all),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        let number = entry.file_name().to_str().and_then(|n| number(engine, n));
        if let Some(number) = number.filter(|number| *number >= first) {
            all.push((number, entry.path()));
        }
    }
    all.sort();
    Ok(all)
}

/// Refuses logs of which one is missing in the middle. PostgreSQL numbers
/// them by 256 in each group of its own.
pub fn whole(engine: Engine, first: u64, logs: &[(u64, PathBuf)]) -> HostrixResult<()> {
    let after = |n: u64| match engine {
        Engine::Postgresql if n & 0xffff_ffff == 0xff => ((n >> 32) + 1) << 32,
        _ => n + 1,
    };
    let mut wanted = first;
    for (number, _) in logs {
        if *number != wanted {
            return Err(HostrixError::Unavailable(format!(
                "one of its logs is missing, before {number}"
            )));
        }
        wanted = after(wanted);
    }
    Ok(())
}

/// A log as it was copied, up to an instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cut {
    /// Whether there was more, later.
    pub more: bool,
    /// Where its last transaction ends; none: it has none.
    pub ends: Option<u64>,
}

/// Copies the binary log `from` to `to` without the transactions begun
/// after `until`, nor what only says that the log ends.
pub fn cut_binlog(from: &Path, to: &Path, until: DateTime<Utc>) -> HostrixResult<Cut> {
    let mut file = BufReader::new(std::fs::File::open(from)?);
    let length = file.get_ref().metadata()?.len();
    // Its mark, then the events: when, what, by whom, how long…
    let mut at = 4;
    let (mut end, mut more, mut some) = (length, false, false);
    while at + 19 <= length {
        file.seek(SeekFrom::Start(at))?;
        let mut head = [0u8; 13];
        file.read_exact(&mut head)?;
        let word =
            |at: usize| u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
        // What begins a transaction, in MySQL (33, 34, 42) and MariaDB.
        let begins = matches!(head[4], 33 | 34 | 42 | 162);
        let later = begins && i64::from(word(0)) > until.timestamp();
        if later || matches!(head[4], 3 | 4) {
            (end, more) = (at, later);
            break;
        }
        some |= begins;
        let next = at + u64::from(word(9)).max(19);
        if next > length {
            // The server stopped as it wrote it.
            end = at;
            break;
        }
        at = next;
    }
    copy(from, to, end)?;
    let ends = some.then_some(end);
    Ok(Cut { more, ends })
}

/// Copies the log of commands `from` to `to` without what was asked after
/// `until`. Answers whether there was some.
pub fn cut_commands(from: &Path, to: &Path, until: DateTime<Utc>) -> HostrixResult<bool> {
    let mut file = BufReader::new(std::fs::File::open(from)?);
    let mut at = 0u64;
    let mut line = Vec::new();
    // Each command: how many parts, then each part, how long it is first.
    // Between two, a comment may say when it is.
    let end = loop {
        line.clear();
        let read = file.read_until(b'\n', &mut line)? as u64;
        if read == 0 {
            break at;
        }
        let said = String::from_utf8_lossy(&line);
        let said = said.trim_end();
        if let Some(when) = said.strip_prefix("#TS:") {
            if when
                .parse::<i64>()
                .is_ok_and(|when| when > until.timestamp())
            {
                copy(from, to, at)?;
                return Ok(true);
            }
        } else if let Some(parts) = said.strip_prefix('*') {
            let mut long = 0;
            for _ in 0..parts.parse::<u64>().unwrap_or(0) {
                line.clear();
                long += file.read_until(b'\n', &mut line)? as u64;
                let size = String::from_utf8_lossy(&line);
                let size = size
                    .trim_end()
                    .strip_prefix('$')
                    .and_then(|n| n.parse().ok());
                let size: i64 = size.unwrap_or(0) + 2;
                file.seek_relative(size)?;
                long += size.unsigned_abs();
            }
            at += long;
        }
        at += read;
    };
    copy(from, to, end.min(std::fs::metadata(from)?.len()))?;
    Ok(false)
}

fn copy(from: &Path, to: &Path, bytes: u64) -> HostrixResult<()> {
    let mut to = std::fs::File::create_new(to)?;
    std::io::copy(&mut std::fs::File::open(from)?.take(bytes), &mut to)?;
    to.flush()?;
    Ok(to.sync_all()?)
}

/// Stands for a folder in the names of a copy, which has none and takes
/// letters, digits, `.`, `-` and `_` only.
const FOLDER: &str = "--";

/// The name in a copy of the file `path` of the archive `dir`.
pub fn flat(dir: &Path, path: &Path) -> HostrixResult<String> {
    let name = path.strip_prefix(dir).ok().and_then(Path::to_str);
    let name = name.ok_or_else(|| HostrixError::other(format!("a file of no copy: {path:?}")))?;
    Ok(name.replace('/', FOLDER))
}

/// The line a file of a copy is of, and its place in it; none: it is not one
/// of them.
pub fn unflat(name: &str) -> Option<(u32, PathBuf)> {
    let (line, rest) = name.split_once(FOLDER)?;
    let rest = PathBuf::from(rest.replace(FOLDER, "/"));
    let mut parts = rest.components();
    let within = parts.all(|part| matches!(part, std::path::Component::Normal(_)));
    let line = line.parse().ok()?;
    within.then_some((line, rest))
}

/// The files of the folder `dir`, by name.
pub fn files(dir: &Path) -> HostrixResult<Vec<(String, PathBuf)>> {
    let mut all = Vec::new();
    for file in std::fs::read_dir(dir)? {
        let file = file?;
        if file.file_type()?.is_file() {
            all.push((file.file_name().to_string_lossy().into_owned(), file.path()));
        }
    }
    Ok(all)
}

/// Where a dump of MariaDB or MySQL says its logs go on: their number, and
/// where in it.
pub fn dumped_at(dump: &Path) -> HostrixResult<(u64, u64)> {
    let file = flate2::read::GzDecoder::new(std::fs::File::open(dump)?);
    let head = BufReader::new(file.take(64 * 1024));
    let after = |line: &str, what: &str, until: char| {
        let rest = line.split_once(what)?.1;
        Some(rest.split_once(until)?.0.to_owned())
    };
    for line in head.split(b'\n') {
        let line = line?;
        let line = String::from_utf8_lossy(&line);
        let Some(file) = after(&line, "_LOG_FILE='", '\'') else {
            continue;
        };
        let position = after(&line, "_LOG_POS=", ';').and_then(|n| n.parse().ok());
        if let Some(found) = number(Engine::Mysql, &file).zip(position) {
            return Ok(found);
        }
    }
    Err(HostrixError::other(
        "the copy does not say where its logs go on",
    ))
}

/// What the manifest of Valkey or Redis lists: its base, and the first of
/// its logs.
pub fn listed(manifest: &str) -> Option<(String, u64)> {
    let of = |kind: &str| {
        manifest.lines().find_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            let has = words.windows(2).any(|pair| pair == ["type", kind]);
            has.then(|| words.get(1).map(ToString::to_string)).flatten()
        })
    };
    Some((of("b")?, number(Engine::Valkey, &of("i")?)?))
}

/// The oldest instant kept, `days` being kept.
pub fn oldest(now: DateTime<Utc>, days: u32) -> DateTime<Utc> {
    now - Duration::days(i64::from(days))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn at(minutes: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + minutes * 60, 0).unwrap()
    }

    fn base(minutes: i64) -> Base {
        Base {
            at: at(minutes),
            name: named(at(minutes)),
            version: "18.7".into(),
            first: 1,
            position: 0,
            bytes: 10,
        }
    }

    /// Made at 0, put back at 100.
    fn archive() -> Archive {
        let mut archive = Archive::default();
        archive.line(1).bases = vec![base(0), base(50)];
        archive.line(1).until = Some(at(100));
        archive.line(2).bases = vec![base(101), base(150)];
        archive
    }

    #[test]
    fn a_log_its_engine_removes_at_that_moment_is_no_error() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        for folder in [&from, &to] {
            std::fs::create_dir(folder).unwrap();
        }
        let over = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !over.load(std::sync::atomic::Ordering::Relaxed) {
                    for number in 0..20 {
                        let log = from.join(format!("appendonly.aof.{number}.incr.aof"));
                        std::fs::write(&log, "a").unwrap();
                        std::fs::remove_file(log).unwrap();
                    }
                }
            });
            let kept = (0..3000).try_for_each(|_| keep(Engine::Valkey, &from, &to));
            over.store(true, std::sync::atomic::Ordering::Relaxed);
            kept.unwrap();
        });
        // Nowhere to keep them is one.
        std::fs::write(from.join("appendonly.aof.30.incr.aof"), "a").unwrap();
        assert!(keep(Engine::Valkey, &from, &dir.path().join("none")).is_err());
    }

    #[test]
    fn an_instant_is_the_newest_base_before_it() {
        let archive = archive();
        let of = |minutes| {
            let (line, base) = archive.choose(Some(at(minutes))).unwrap();
            (line.number, base.at)
        };
        assert_eq!(of(0), (1, at(0)));
        assert_eq!(of(70), (1, at(50)));
        assert_eq!(of(100), (1, at(50)));
        assert_eq!(of(120), (2, at(101)));
        assert_eq!(of(500), (2, at(150)));
        assert_eq!(archive.choose(None).unwrap().1.at, at(150));
        for minutes in [-1, 100] {
            let error = archive.choose(Some(at(minutes) + Duration::seconds(30)));
            assert_eq!(error.unwrap_err().kind(), ErrorKind::Conflict);
        }
        let none = Archive::default().choose(None).unwrap_err().to_string();
        assert!(none.contains("no backup"), "{none}");
    }

    #[test]
    fn what_no_instant_kept_needs_goes_away() {
        let mut all = archive();
        assert!(all.forget(at(49)).is_empty());
        let gone = all.forget(at(60));
        let first = Path::new("1/bases").join(named(at(0)));
        assert_eq!(gone, [first]);
        // The line before with its last instant, a base always.
        assert_eq!(all.forget(at(10_000)).len(), 2);
        assert_eq!(all.lines.len(), 1);
        assert_eq!(all.lines[0].bases, [base(150)]);
        assert_eq!(all.told().spans[0].to, None);
    }

    #[test]
    fn logs_are_in_order_and_none_is_missing() {
        let pg = |name| number(Engine::Postgresql, name);
        assert_eq!(pg("0000000100000002000000FF"), Some(0x2_0000_00ff));
        assert_eq!(pg("0000000100000002000000FF.gz"), Some(0x2_0000_00ff));
        assert_eq!(pg("00000002.history.gz"), None);
        assert_eq!(pg("000000010000000200000001.partial"), None);
        assert_eq!(number(Engine::Mysql, "binlog.000042"), Some(42));
        assert_eq!(number(Engine::Mysql, "binlog.index"), None);
        let name = "appendonly.aof.12.incr.aof";
        assert_eq!(number(Engine::Redis, name), Some(12));
        assert_eq!(number(Engine::Redis, "appendonly.aof.12.base.rdb"), None);

        let logs = |all: &[u64]| -> Vec<(u64, PathBuf)> {
            all.iter().map(|n| (*n, PathBuf::new())).collect()
        };
        let follow = logs(&[0x1_0000_00fe, 0x1_0000_00ff, 0x2_0000_0000]);
        whole(Engine::Postgresql, 0x1_0000_00fe, &follow).unwrap();
        whole(Engine::Mysql, 3, &logs(&[3, 4])).unwrap();
        whole(Engine::Mysql, 3, &[]).unwrap();
        for missing in [&[3, 5][..], &[4]] {
            assert!(whole(Engine::Mysql, 3, &logs(missing)).is_err());
        }
    }

    #[test]
    fn the_files_of_a_copy_have_one_place_each() {
        let dir = Path::new("/a/archive");
        let flat = flat(dir, &dir.join("2/logs/binlog.000001")).unwrap();
        assert_eq!(flat, "2--logs--binlog.000001");
        assert_eq!(
            unflat(&flat),
            Some((2, PathBuf::from("logs/binlog.000001")))
        );
        for not in ["about.json", "2--..--..--x", "2----etc--x", "x--logs"] {
            assert_eq!(unflat(not), None, "{not}");
        }
    }

    #[test]
    fn the_commands_after_an_instant_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("log");
        // A value that looks like the time is only a value.
        let first = "#TS:1800000000\r\n*3\r\n$3\r\nSET\r\n$1\r\na\r\n$16\r\n#TS:1900000000\r\n\r\n";
        let second = "#TS:1800000060\r\n*1\r\n$8\r\nFLUSHALL\r\n";
        std::fs::write(&from, format!("{first}{second}")).unwrap();
        let cut = |to: &str, minutes| {
            let to = dir.path().join(to);
            let less = cut_commands(&from, &to, at(minutes)).unwrap();
            (less, std::fs::read_to_string(to).unwrap())
        };
        assert_eq!(cut("0", 0), (true, first.to_owned()));
        assert_eq!(cut("1", 1), (false, format!("{first}{second}")));
        assert_eq!(cut("-1", -1), (true, String::new()));
    }

    #[test]
    fn the_transactions_after_an_instant_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("binlog.000001");
        let event = |minutes: i64, what: u8, long: usize| {
            let mut event = vec![0u8; long];
            let when = u32::try_from(at(minutes).timestamp()).unwrap();
            event[..4].copy_from_slice(&when.to_le_bytes());
            event[4] = what;
            event[9..13].copy_from_slice(&u32::try_from(long).unwrap().to_le_bytes());
            event
        };
        let mut log = b"\xfebin".to_vec();
        log.extend(event(0, 15, 120));
        log.extend(event(1, 33, 77));
        // Written late, of a transaction begun in time.
        log.extend(event(3, 2, 40));
        let kept = log.len();
        log.extend(event(2, 33, 77));
        std::fs::write(&from, &log).unwrap();
        let to = dir.path().join("cut");
        let ends = u64::try_from(kept).unwrap();
        let cut = |more, ends| Cut {
            more,
            ends: Some(ends),
        };
        assert_eq!(cut_binlog(&from, &to, at(1)).unwrap(), cut(true, ends));
        assert_eq!(std::fs::read(&to).unwrap(), log[..kept]);
        // That it ends is left out; without a transaction, it has no end.
        let ends = u64::try_from(log.len()).unwrap();
        let more = [log.clone(), event(2, 3, 23)].concat();
        std::fs::write(&from, more).unwrap();
        let all = dir.path().join("all");
        assert_eq!(cut_binlog(&from, &all, at(2)).unwrap(), cut(false, ends));
        let none = cut_binlog(&from, &dir.path().join("none"), at(0)).unwrap();
        assert_eq!(none.ends, None);
        assert_eq!(std::fs::read(&all).unwrap(), log);
    }

    #[test]
    fn a_dump_and_a_manifest_say_where_the_logs_go_on() {
        let dir = tempfile::tempdir().unwrap();
        let dump = dir.path().join("dump.gz");
        for said in [
            "-- CHANGE MASTER TO MASTER_LOG_FILE='binlog.000003', MASTER_LOG_POS=656;",
            "-- CHANGE REPLICATION SOURCE TO SOURCE_LOG_FILE='binlog.000003', SOURCE_LOG_POS=656;",
        ] {
            let file = std::fs::File::create(&dump).unwrap();
            let mut gz = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
            writeln!(gz, "-- a dump\n\n{said}\nCREATE TABLE t (a int);").unwrap();
            gz.finish().unwrap();
            assert_eq!(dumped_at(&dump).unwrap(), (3, 656));
        }
        let manifest = "file appendonly.aof.2.base.rdb seq 2 type b\n\
                        file appendonly.aof.1.incr.aof seq 1 type h\n\
                        file appendonly.aof.3.incr.aof seq 3 type i\n";
        let base = "appendonly.aof.2.base.rdb".to_owned();
        assert_eq!(listed(manifest), Some((base, 3)));
        assert_eq!(listed(""), None);
    }
}
