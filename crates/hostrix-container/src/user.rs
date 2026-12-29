//! Who an image runs as.

/// The user that `said` (`1000`, `1000:1000`) gives in numbers, with its
/// group; inside, `None` for root. `None`: `said` has a name in it.
pub(crate) fn numbers(said: &str) -> Option<Option<String>> {
    let (user, group) = said.split_once(':').unwrap_or((said, ""));
    let user: u32 = user.parse().ok()?;
    let group: u32 = match group {
        "" => user,
        group => group.parse().ok()?,
    };
    Some((user != 0).then(|| format!("{user}:{group}")))
}

/// The same for names, that `users` (`/etc/passwd`) and `groups`
/// (`/etc/group`) of the image give the numbers of. `None` for root, whatever
/// its name, and for one that is not there.
pub(crate) fn named(said: &str, users: &str, groups: &str) -> Option<String> {
    let line = |text: &str, name: &str| -> Option<Vec<String>> {
        let mut lines = text.lines().map(|line| line.split(':'));
        let found = lines.find(|line| line.clone().next() == Some(name))?;
        Some(found.map(str::to_owned).collect())
    };
    let (user, group) = said.split_once(':').unwrap_or((said, ""));
    let (user, own): (u32, Option<u32>) = match user.parse() {
        Ok(user) => (user, None),
        Err(_) => {
            let found = line(users, user)?;
            (found.get(2)?.parse().ok()?, found.get(3)?.parse().ok())
        }
    };
    let group = match group {
        "" => own.unwrap_or(user),
        group => match group.parse() {
            Ok(group) => group,
            Err(_) => line(groups, group)?.get(2)?.parse().ok()?,
        },
    };
    (user != 0).then(|| format!("{user}:{group}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_is_known_by_its_numbers() {
        assert_eq!(numbers("1000"), Some(Some("1000:1000".to_owned())));
        assert_eq!(numbers("1000:33"), Some(Some("1000:33".to_owned())));
        assert_eq!(numbers("0"), Some(None));
        assert_eq!(numbers("0:1000"), Some(None));
        assert_eq!(numbers("node"), None);
        assert_eq!(numbers("1000:node"), None);

        let users = "root:x:0:0:root:/root:/bin/sh\n\
                     admin:x:0:0::/:/bin/sh\n\
                     node:x:1000:1001::/home/node:/bin/sh\n";
        let groups = "root:x:0:\nweb:x:33:\n";
        let named = |said| named(said, users, groups);
        assert_eq!(named("node").as_deref(), Some("1000:1001"));
        assert_eq!(named("node:web").as_deref(), Some("1000:33"));
        assert_eq!(named("1000:web").as_deref(), Some("1000:33"));
        assert_eq!(named("node:5").as_deref(), Some("1000:5"));
        assert_eq!(named("root"), None);
        assert_eq!(named("admin"), None, "root under another name");
        assert_eq!(named("nobody"), None);
    }
}
