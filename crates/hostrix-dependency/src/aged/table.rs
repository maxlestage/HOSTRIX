//! The tables that `tools/pins.py` writes: from which version each package goes
//! with each version of its language.

use std::cmp::Ordering;

/// A version, however many numbers it has.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Numbers(pub(super) Vec<u64>);

impl Numbers {
    pub(super) fn read(text: &str) -> Option<Self> {
        let end = text
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(text.len());
        let mut numbers: Vec<u64> = text[..end]
            .split('.')
            .map_while(|part| part.parse().ok())
            .collect();
        if numbers.is_empty() {
            return None;
        }
        while numbers.len() > 1 && numbers.last() == Some(&0) {
            numbers.pop();
        }
        Some(Numbers(numbers))
    }
}

/// The highest version of a package that a project accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Pin {
    pub(super) package: String,
    /// It, or the first that is refused.
    pub(super) version: Numbers,
    pub(super) refused: bool,
    /// As it is written.
    pub(super) said: String,
}

impl Pin {
    /// The highest major version that is accepted.
    fn major(&self) -> u64 {
        match self.version.0.as_slice() {
            [major] if self.refused => major.saturating_sub(1),
            [major, ..] => *major,
            [] => 0,
        }
    }

    /// Whether a version from `first` on is accepted.
    fn reaches(&self, first: &Numbers) -> bool {
        match first.cmp(&self.version) {
            Ordering::Less => true,
            Ordering::Equal => !self.refused,
            Ordering::Greater => false,
        }
    }
}

/// A version of a language: `3.14`.
pub(super) type Line = (u64, u64);

fn line(name: &str) -> Option<Line> {
    let (major, minor) = name.split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// The last version of the language that `pin` goes with in `table`, the oldest
/// one when it goes with none; `None` when the table does not know the package.
pub(super) fn last_of(table: &str, pin: &Pin) -> Option<Line> {
    let columns = table
        .lines()
        .find_map(|line| line.strip_prefix(pin.package.as_str())?.strip_prefix(' '))?;
    let mut last = None;
    let mut oldest = None;
    for column in columns.split(' ') {
        let (name, firsts) = column.split_once('=')?;
        let at = line(name)?;
        let firsts: Vec<Numbers> = firsts.split(',').filter_map(Numbers::read).collect();
        oldest = oldest.or(Some(at));
        // That of its major version, when it began without this one.
        let own = firsts
            .iter()
            .rfind(|first| first.0.first() <= Some(&pin.major()));
        if own.is_some_and(|first| pin.reaches(first)) {
            last = Some(at);
        }
    }
    last.or(oldest)
}

/// The newest version of the language that `table` knows.
pub(super) fn newest(table: &str) -> Option<Line> {
    table
        .split([' ', '\n'])
        .filter_map(|column| line(column.split_once('=')?.0))
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tables_are_read_whole() {
        for (table, packages) in [
            (include_str!("python.txt"), 60),
            (include_str!("ruby.txt"), 6),
        ] {
            let mut names: Vec<&str> = Vec::new();
            for row in table.lines().filter(|line| !line.starts_with('#')) {
                let (name, columns) = row.split_once(' ').unwrap();
                names.push(name);
                for column in columns.split(' ') {
                    let (version, firsts) = column.split_once('=').unwrap();
                    assert!(line(version).is_some(), "{row}");
                    assert!(
                        firsts.split(',').all(|f| Numbers::read(f).is_some()),
                        "{row}"
                    );
                }
            }
            assert!(names.is_sorted() && names.len() >= packages, "{names:?}");
            assert!(newest(table).is_some());
        }
    }
}
