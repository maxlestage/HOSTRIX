//! Reading a `.env` file: `NAME=value`, a line each.
//!
//! - Blank lines, `# comments` and a leading `export` are skipped;
//! - a value between double quotes may span lines and escape `\n`, `\r`,
//!   `\t`, `\"`, `\\` and `\$`; between single quotes, it is taken as it is;
//! - without quotes, it ends at the end of the line, or at a ` #`;
//! - `$OTHER` is not replaced: the value is what is written;
//! - a name given twice has its last value.
//!
//! An error names the line, never what it holds: it may be a secret.

use std::collections::BTreeMap;

use hostrix_contracts::prelude::{HostrixError, HostrixResult};

/// Whether `name` can be the name of a variable.
fn is_name(name: &str) -> bool {
    name.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The value between `quote`s at the start of `text` (after the first), and
/// what follows it; none when it does not end.
fn between(text: &str, quote: char) -> Option<(String, &str)> {
    let mut value = String::new();
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        if c == quote {
            return Some((value, &text[at + 1..]));
        }
        if c != '\\' || quote == '\'' {
            value.push(c);
            continue;
        }
        match chars.next()?.1 {
            'n' => value.push('\n'),
            'r' => value.push('\r'),
            't' => value.push('\t'),
            c @ ('"' | '\\' | '$') => value.push(c),
            other => value.extend(['\\', other]),
        }
    }
    None
}

/// The variables `text` gives, by name.
pub fn parse(text: &str) -> HostrixResult<BTreeMap<String, String>> {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut found = BTreeMap::new();
    let mut rest = text.as_str();
    while !rest.is_empty() {
        let line_number = text[..text.len() - rest.len()].matches('\n').count() + 1;
        let wrong =
            |what: &str| HostrixError::invalid(format!("line {line_number} of the .env: {what}"));
        let (line, after) = rest.split_once('\n').unwrap_or((rest, ""));
        let said = line.trim_start();
        if said.trim_end().is_empty() || said.starts_with('#') {
            rest = after;
            continue;
        }
        let said = said
            .strip_prefix("export")
            .filter(|s| s.starts_with([' ', '\t']))
            .map_or(said, str::trim_start);
        let (name, value) = said
            .split_once('=')
            .ok_or_else(|| wrong("no `=` in it (NAME=value)"))?;
        let name = name.trim_end();
        if !is_name(name) {
            return Err(wrong(
                "what comes before `=` is not a name (letters, digits and _)",
            ));
        }
        let start = value.trim_start_matches([' ', '\t']);
        let value = match start.chars().next() {
            Some(quote @ ('"' | '\'')) => {
                // From here to the end of the text: it may span lines.
                let from = rest.len() - after.len() - usize::from(rest.len() > line.len());
                let opened = &rest[from - start.len() + 1..];
                let (value, left) =
                    between(opened, quote).ok_or_else(|| wrong("its quotes are not closed"))?;
                let (end, next) = left.split_once('\n').unwrap_or((left, ""));
                let end = end.trim();
                if !end.is_empty() && !end.starts_with('#') {
                    return Err(wrong("something follows its closing quote"));
                }
                rest = next;
                value
            }
            _ => {
                rest = after;
                let end = if start.starts_with('#') {
                    0
                } else {
                    [" #", "\t#"]
                        .iter()
                        .filter_map(|mark| start.find(mark))
                        .min()
                        .unwrap_or(start.len())
                };
                start[..end].trim_end().to_owned()
            }
        };
        found.insert(name.to_owned(), value);
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_as_people_write_them() {
        let text = "\u{feff}# the shop\r\nA=1\r\n\n  export B = two words  # said\n\
                    C=\"with # and \\\"quotes\\\"\\n\\$x \\d\" # after\nD='raw \\n $x'\nE=\n\
                    F=a#b\nG=# nothing\nexported=yes\nURL=postgres://u:p@h/d?x=y\n\
                    KEY=\"-----BEGIN\nline = 2\n-----END\"\nA=last\nH=é\"x";
        let found = parse(text).unwrap();
        let expected = [
            ("A", "last"),
            ("B", "two words"),
            ("C", "with # and \"quotes\"\n$x \\d"),
            ("D", "raw \\n $x"),
            ("E", ""),
            ("F", "a#b"),
            ("G", ""),
            ("H", "é\"x"),
            ("KEY", "-----BEGIN\nline = 2\n-----END"),
            ("URL", "postgres://u:p@h/d?x=y"),
            ("exported", "yes"),
        ];
        let found: Vec<(&str, &str)> = found
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(found, expected);
        assert!(parse("").unwrap().is_empty());
        assert_eq!(parse("A='x'").unwrap()["A"], "x");
        assert_eq!(parse("A=\"x\"\n\nB=\"\"").unwrap().len(), 2);
    }

    #[test]
    fn an_error_names_the_line_and_not_what_it_holds() {
        for (text, line) in [
            ("A=1\nhunter2", 2),
            ("A=\"x\ny\"\n\n1B=hunter2", 4),
            ("# x\nA=\"hunter2\nB=1", 2),
            ("A='x' hunter2", 1),
            ("=hunter2", 1),
        ] {
            let error = parse(text).unwrap_err().to_string();
            assert!(error.contains(&format!("line {line} ")), "{error}");
            assert!(!error.contains("hunter2"), "{error}");
        }
    }
}
