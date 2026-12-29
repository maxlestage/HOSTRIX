//! Java projects whose Gradle does not run on a newer Java.

use super::table::Numbers;

/// The first Gradle that runs on each long-term Java, from its guide.
const GRADLE: &[(&str, u64)] = &[("9.1", 25), ("8.5", 21), ("7.3", 17), ("5.0", 11)];

/// The last long-term Java that the `gradle` of a project runs on.
pub(crate) fn last_java(gradle: &str) -> Option<u64> {
    let version = Numbers::read(gradle)?;
    let last = GRADLE
        .iter()
        .find(|(first, _)| Numbers::read(first).is_some_and(|first| first <= version));
    Some(last.map_or(8, |(_, java)| *java))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_gradle_says_the_last_java() {
        for (gradle, java) in [
            ("9.4.0", 25),
            ("9.0.0", 21),
            ("8.14.3", 21),
            ("8.4", 17),
            ("7.2", 11),
            ("4.10.3", 8),
        ] {
            assert_eq!(last_java(gradle), Some(java), "{gradle}");
        }
    }
}
