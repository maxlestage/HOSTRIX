//! The engines there are, and their versions: the images their publishers
//! keep up on Docker Hub.
//!
//! A database is at an exact version, which changes only when it is asked
//! to. A series (`18`) stands for the newest one this HOSTRIX knows; any
//! later version of a series it knows can be asked for by its number.

use hostrix_contracts::cloud::Engine;
use hostrix_contracts::prelude::*;
use serde::Serialize;

/// Versions that read the same files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Series {
    /// What keeps the data.
    pub engine: Engine,
    /// Its name (`18`, `8.4`).
    pub name: &'static str,
    /// The newest version known here.
    pub newest: &'static str,
    /// What the tags of its images end with.
    #[serde(skip)]
    system: &'static str,
}

const fn series(
    engine: Engine,
    name: &'static str,
    newest: &'static str,
    system: &'static str,
) -> Series {
    Series {
        engine,
        name,
        newest,
        system,
    }
}

/// The series there are, the one made without being asked for one first,
/// for each engine.
pub const SERIES: &[Series] = &[
    series(Engine::Postgresql, "18", "18.7", "trixie"),
    series(Engine::Postgresql, "19", "19.0", "trixie"),
    series(Engine::Postgresql, "17", "17.12", "trixie"),
    series(Engine::Postgresql, "16", "16.16", "trixie"),
    series(Engine::Mariadb, "12.3", "12.3.4", "noble"),
    series(Engine::Mariadb, "11.8", "11.8.10", "noble"),
    series(Engine::Mariadb, "11.4", "11.4.14", "noble"),
    series(Engine::Mariadb, "10.11", "10.11.20", "noble"),
    series(Engine::Mysql, "9.7", "9.7.4", "oraclelinux9"),
    series(Engine::Mysql, "8.4", "8.4.13", "oraclelinux9"),
    series(Engine::Valkey, "9.2", "9.2.2", "trixie"),
    series(Engine::Valkey, "8.1", "8.1.13", "trixie"),
    series(Engine::Redis, "8.12", "8.12.2", "trixie"),
    series(Engine::Redis, "7.4", "7.4.12", "bookworm"),
];

/// The series `version` is of.
pub fn series_of(engine: Engine, version: &str) -> Option<&'static Series> {
    SERIES.iter().find(|series| {
        let rest = version.strip_prefix(series.name);
        series.engine == engine && rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    })
}

/// The exact version `wanted` stands for: itself, the newest of a series,
/// or, without one, that of the first series.
pub fn version(engine: Engine, wanted: Option<&str>) -> HostrixResult<String> {
    let Some(wanted) = wanted else {
        let mut all = SERIES.iter().filter(|series| series.engine == engine);
        let first = all.next();
        return first
            .map(|series| series.newest.to_owned())
            .ok_or_else(|| HostrixError::not_found("database engine", engine));
    };
    let series = series_of(engine, wanted).ok_or_else(|| {
        HostrixError::not_found("version", format!("{} {wanted}", engine.title()))
    })?;
    if wanted == series.name {
        return Ok(series.newest.to_owned());
    }
    let dots = |version: &str| version.matches('.').count();
    let numbers = wanted.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    if !numbers || dots(wanted) != dots(series.newest) || wanted.ends_with('.') {
        return Err(HostrixError::invalid(format!(
            "`{wanted}` is not a whole version, as {}",
            series.newest
        )));
    }
    Ok(wanted.to_owned())
}

/// The later versions one at `version` may go to: the newest of its series,
/// then those of the later series, the nearest first.
pub fn newer(engine: Engine, version: &str) -> Vec<String> {
    let mut all: Vec<&str> = SERIES
        .iter()
        .filter(|series| series.engine == engine)
        .map(|series| series.newest)
        .filter(|newest| numbers(newest) > numbers(version))
        .collect();
    all.sort_by_key(|newest| numbers(newest));
    all.into_iter().map(str::to_owned).collect()
}

/// The numbers of a version, to compare them.
pub fn numbers(version: &str) -> Vec<u32> {
    let parts = version.split('.');
    parts.map(|part| part.parse().unwrap_or(0)).collect()
}

/// The image of a version.
pub fn image(engine: Engine, version: &str) -> HostrixResult<String> {
    let series = series_of(engine, version).ok_or_else(|| {
        HostrixError::not_found("version", format!("{} {version}", engine.title()))
    })?;
    let repository = match engine {
        Engine::Postgresql => "docker.io/library/postgres",
        Engine::Mariadb => "docker.io/library/mariadb",
        Engine::Mysql => "docker.io/library/mysql",
        Engine::Valkey => "docker.io/valkey/valkey",
        Engine::Redis => "docker.io/library/redis",
    };
    Ok(format!("{repository}:{version}-{}", series.system))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_series_stands_for_its_newest_version() {
        for engine in Engine::ALL {
            let first = version(engine, None).unwrap();
            assert!(image(engine, &first).unwrap().contains(&first));
        }
        let of = |wanted| version(Engine::Postgresql, Some(wanted));
        assert_eq!(of("17").unwrap(), "17.12");
        assert_eq!(of("17.13").unwrap(), "17.13", "later than this HOSTRIX");
        for wrong in ["9", "1", "17.", "17.1.2", "17.12-alpine", "17.x", "177"] {
            assert!(of(wrong).is_err(), "{wrong}");
        }
        let mysql = version(Engine::Mysql, Some("8.4")).unwrap();
        assert_eq!(
            image(Engine::Mysql, &mysql).unwrap(),
            "docker.io/library/mysql:8.4.13-oraclelinux9"
        );
        assert!(numbers("10.11.20") > numbers("10.11.9"));
        assert_eq!(newer(Engine::Mariadb, "11.8.9"), ["11.8.10", "12.3.4"]);
        assert!(newer(Engine::Postgresql, "20.0").is_empty());
    }
}
