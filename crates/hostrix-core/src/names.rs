//! What a name may be, where one is written by somebody else.

/// Whether `text` is a short name: 1 to 32 lower-case letters, digits and
/// dashes. Safe in a path, a command and an identifier.
pub fn is_slug(text: &str) -> bool {
    (1..=32).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Whether `text` is the full name of a host on the Internet: lower case,
/// with a dot, never an address, nor a name that means this machine or its
/// own network.
pub fn is_dns_name(text: &str) -> bool {
    let labels: Vec<&str> = text.split('.').collect();
    let Some(last) = labels.last() else {
        return false;
    };
    text.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
        // `10.0.0.1`, `127.1`, `1.0x7f`: an address, however it is written.
        && !last.starts_with(|c: char| c.is_ascii_digit())
        && !["localhost", "local", "internal"].contains(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_names() {
        for good in ["a", "pushover", "my-plugin-2", &"x".repeat(32)] {
            assert!(is_slug(good), "{good}");
        }
        for bad in ["", "A", "a_b", "a.b", "../a", "é", "a b", &"x".repeat(33)] {
            assert!(!is_slug(bad), "{bad}");
        }
    }

    #[test]
    fn hosts_of_the_internet() {
        for good in [
            "api.pushover.net",
            "ntfy.sh",
            "a-b.example.org",
            "xn--caf-dma.fr",
        ] {
            assert!(is_dns_name(good), "{good}");
        }
        for bad in [
            "",
            "localhost",
            "printer",
            "a.localhost",
            "nas.local",
            "metadata.google.internal",
            "127.0.0.1",
            "127.1",
            "1.0x7f",
            "[::1]",
            "Api.example.org",
            "a..b",
            ".example.org",
            "example.org.",
            "-a.example.org",
            "a.example.org:8443",
            "user@example.org",
            "a.example.org/x",
            &format!("{}.org", "x".repeat(64)),
            &format!("{}org", "abcdefg.".repeat(40)),
        ] {
            assert!(!is_dns_name(bad), "{bad}");
        }
    }
}
