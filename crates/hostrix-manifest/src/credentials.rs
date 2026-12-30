//! A manifest is read by everyone who reads the repository: a value that
//! is plainly a credential is refused there, and set as a secret instead.
//!
//! Only what cannot be mistaken is recognised: a private key, an address
//! with its password, a token whose shape says who issued it. A value that
//! merely looks random is left alone.

/// Tokens known by how they start, with the fewest characters that follow.
const PREFIXES: &[(&str, usize, &str)] = &[
    ("ghp_", 30, "a GitHub token"),
    ("gho_", 30, "a GitHub token"),
    ("ghu_", 30, "a GitHub token"),
    ("ghs_", 30, "a GitHub token"),
    ("ghr_", 30, "a GitHub token"),
    ("github_pat_", 30, "a GitHub token"),
    ("glpat-", 20, "a GitLab token"),
    ("xoxb-", 20, "a Slack token"),
    ("xoxp-", 20, "a Slack token"),
    ("xoxa-", 20, "a Slack token"),
    ("sk_live_", 20, "a Stripe key"),
    ("rk_live_", 20, "a Stripe key"),
    ("npm_", 36, "an npm token"),
    ("hxs_", 20, "a HOSTRIX session"),
    ("hxt_", 20, "a HOSTRIX token"),
    ("hxi_", 20, "a HOSTRIX invitation"),
    ("hxd_", 20, "the address of a deployment"),
];

fn token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// A placeholder, or a reference to something set elsewhere: not a value.
fn placeholder(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    text.is_empty()
        || text.starts_with('$')
        || text.starts_with('<')
        || text.starts_with("{{")
        || text.chars().all(|c| c == 'x' || c == 'X' || c == '*')
        || ["password", "passwd", "secret", "changeme", "example"].contains(&lower.as_str())
}

/// The password of `scheme://user:password@host`, when there is one.
fn url_password(value: &str) -> Option<&str> {
    let (scheme, rest) = value.split_once("://")?;
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let (user, _host) = authority.rsplit_once('@')?;
    let (_, password) = user.split_once(':')?;
    Some(password)
}

/// A JSON Web Token: three parts of base64url, the first two being JSON.
fn jwt(value: &str) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    parts.len() == 3
        && parts[0].starts_with("eyJ")
        && parts[1].starts_with("eyJ")
        && parts
            .iter()
            .all(|p| p.len() >= 10 && p.chars().all(token_char))
}

/// An AWS access key: `AKIA` and sixteen capitals or digits.
fn aws_key(value: &str) -> bool {
    value.match_indices("AKIA").any(|(at, _)| {
        let rest = &value[at + 4..];
        let run = rest
            .chars()
            .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            .count();
        let before = value[..at].chars().next_back();
        run == 16 && !before.is_some_and(|c| c.is_ascii_alphanumeric())
    })
}

/// What `value` plainly is, when it is a credential.
pub fn credential(value: &str) -> Option<&'static str> {
    let value = value.trim();
    if value.contains("-----BEGIN ") && value.contains("PRIVATE KEY-----") {
        return Some("a private key");
    }
    if url_password(value).is_some_and(|password| !placeholder(password)) {
        return Some("an address with its password");
    }
    for (prefix, least, what) in PREFIXES {
        if value.match_indices(prefix).any(|(at, _)| {
            let before = value[..at].chars().next_back();
            let run = value[at + prefix.len()..]
                .chars()
                .take_while(|c| token_char(*c))
                .count();
            run >= *least && !before.is_some_and(token_char)
        }) {
            return Some(what);
        }
    }
    if jwt(value) {
        return Some("a signed token (JWT)");
    }
    if aws_key(value) {
        return Some("an AWS access key");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made here, so that no file of the repository holds what looks like
    /// a credential.
    fn made(prefix: &str, n: usize) -> String {
        format!("{prefix}{}", "a1B2".repeat(n.div_ceil(4)))
    }

    #[test]
    fn what_is_plainly_a_credential_is_recognised() {
        let key = format!(
            "-----BEGIN {}PRIVATE KEY-----\nMIIB\n-----END PRIVATE KEY-----",
            "OPENSSH "
        );
        let jwt = format!("{}.{}.{}", made("eyJ", 20), made("eyJ", 40), made("", 43));
        for (value, what) in [
            (key.as_str(), "a private key"),
            (
                "postgres://shop:s3cr3t-pass@db.internal:5432/shop",
                "an address with its password",
            ),
            (
                "redis://:hunter2hunter2@cache:6379/0",
                "an address with its password",
            ),
            (made("ghp_", 36).as_str(), "a GitHub token"),
            (made("github_pat_", 40).as_str(), "a GitHub token"),
            (made("glpat-", 20).as_str(), "a GitLab token"),
            (made("xoxb-", 24).as_str(), "a Slack token"),
            (made("sk_live_", 24).as_str(), "a Stripe key"),
            (made("npm_", 36).as_str(), "an npm token"),
            (made("hxt_", 40).as_str(), "a HOSTRIX token"),
            (
                format!("Bearer {}", made("ghp_", 36)).as_str(),
                "a GitHub token",
            ),
            (jwt.as_str(), "a signed token (JWT)"),
            (
                format!("AKIA{}", "ABCD1234".repeat(2)).as_str(),
                "an AWS access key",
            ),
        ] {
            assert_eq!(credential(value), Some(what), "{what}");
        }
    }

    #[test]
    fn what_is_a_setting_is_left_alone() {
        // A password set elsewhere and referred to is not one.
        for reference in ["$DB_PASSWORD", "${DB_PASSWORD}"] {
            let value = format!("postgres://shop:{reference}@db/shop");
            assert_eq!(credential(&value), None, "{value}");
        }
        for value in [
            "",
            "info",
            "production",
            "3600",
            "https://api.example.com/v1",
            "https://user@example.com/path",
            "postgres://localhost:5432/shop",
            "postgres://shop:<password>@db/shop",
            "postgres://shop:password@db/shop",
            "postgres://shop:xxxx@db/shop",
            "mailto:someone@example.com",
            "-C target-cpu=native",
            // Short of a token, or part of a word.
            "ghp_short",
            "sk_live_",
            "my_npm_packages_are_many_and_this_is_a_long_setting",
            "AKIAVIK",
            "MAKIA0123456789ABCDEF",
            "eyJ.eyJ.sig",
            "a.b.c",
            "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
        ] {
            assert_eq!(credential(value), None, "{value}");
        }
    }
}
