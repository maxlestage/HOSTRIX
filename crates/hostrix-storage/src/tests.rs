use chrono::TimeZone as _;
use hostrix_core::ErrorKind;

use super::*;

fn write(path: &Path, bytes: usize) {
    std::fs::write(path, vec![0u8; bytes]).unwrap();
}

#[test]
fn volumes_are_folders_of_their_application() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Storage::new(dir.path().join("volumes"), 1000);
    let app = AppId::new();
    let data = storage.ensure(app, "data").unwrap();
    assert_eq!(data, dir.path().join(format!("volumes/{app}/data")));
    assert!(data.is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&data).unwrap().permissions().mode() & 0o777,
            0o770
        );
    }
    // Made once: what it holds stays.
    write(&data.join("kept"), 10);
    storage.ensure(app, "data").unwrap();
    assert!(data.join("kept").exists());
    for bad in ["", "../etc", "Data", "a/b"] {
        assert_eq!(
            storage.path(app, bad).unwrap_err().kind(),
            ErrorKind::InvalidInput,
            "{bad:?}"
        );
    }
}

#[test]
fn usage_adds_up_files_without_following_links() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Storage::new(dir.path().join("volumes"), 1000);
    let app = AppId::new();
    let data = storage.ensure(app, "data").unwrap();
    let uploads = storage.ensure(app, "uploads").unwrap();
    write(&data.join("a"), 100);
    std::fs::create_dir_all(data.join("deep/er")).unwrap();
    write(&data.join("deep/er/b"), 50);
    write(&uploads.join("c"), 7);
    // A link to a big file elsewhere counts as a link, not as the file.
    let outside = dir.path().join("outside");
    write(&outside, 100_000);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, uploads.join("link")).unwrap();

    let usage = storage.usage(app).unwrap();
    assert_eq!(
        usage[0],
        VolumeUsage {
            name: "data".into(),
            bytes: 150,
            files: 2
        }
    );
    assert_eq!(usage[1].name, "uploads");
    assert!(usage[1].bytes < 1000, "{usage:?}");
    assert!(storage.usage(AppId::new()).unwrap().is_empty());
}

#[test]
fn the_quota_is_watched_once_per_crossing() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Storage::new(dir.path().join("volumes"), 1000);
    let app = AppId::new();
    let data = storage.ensure(app, "data").unwrap();
    write(&data.join("a"), 500);
    assert_eq!(storage.state(app).unwrap().level, Level::Fine);
    assert!(storage.check().unwrap().is_empty());

    write(&data.join("b"), 400);
    let worse = storage.check().unwrap();
    assert_eq!(worse.len(), 1);
    assert_eq!(
        worse[0].1,
        QuotaState {
            used: 900,
            quota: 1000,
            level: Level::Near
        }
    );
    assert!(storage.check().unwrap().is_empty(), "said once");

    write(&data.join("c"), 200);
    let worse = storage.check().unwrap();
    assert_eq!(worse[0].1.level, Level::Over);
    assert!(storage.check().unwrap().is_empty());

    // Back below, then over again: said again.
    std::fs::remove_file(data.join("c")).unwrap();
    std::fs::remove_file(data.join("b")).unwrap();
    assert!(storage.check().unwrap().is_empty());
    write(&data.join("d"), 600);
    assert_eq!(storage.check().unwrap()[0].1.level, Level::Over);
}

#[test]
fn volumes_are_deleted_alone_or_with_their_application() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Storage::new(dir.path().join("volumes"), 1000);
    let app = AppId::new();
    storage.ensure(app, "data").unwrap();
    storage.ensure(app, "cache").unwrap();
    assert!(storage.remove(app, "cache").unwrap());
    assert!(!storage.remove(app, "cache").unwrap());
    assert_eq!(storage.usage(app).unwrap().len(), 1);
    storage.remove_app(app).unwrap();
    assert!(storage.usage(app).unwrap().is_empty());
    assert!(!dir.path().join(format!("volumes/{app}")).exists());
}

#[test]
fn what_can_no_longer_be_read_is_said() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Storage::new(dir.path().join("volumes"), 1 << 30);
    assert!(storage.unreadable().is_empty(), "no volume yet");
    let app = hostrix_core::id::AppId::new();
    let data = storage.ensure(app, "data").unwrap();
    std::fs::write(data.join("orders"), "order 1").unwrap();
    std::fs::create_dir_all(data.join("deep/er")).unwrap();
    std::fs::write(data.join("deep/er/file"), "x").unwrap();
    assert!(storage.unreadable().is_empty());

    // Rights taken away (as a failing disk would): said, by path. Root
    // reads anything, so only checked as another user.
    #[cfg(unix)]
    if std::env::var("USER").as_deref() != Ok("root") && !is_root() {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(data.join("orders"), std::fs::Permissions::from_mode(0o000))
            .unwrap();
        let problems = storage.unreadable();
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("orders"), "{problems:?}");
        std::fs::set_permissions(data.join("orders"), std::fs::Permissions::from_mode(0o600))
            .unwrap();
    }
}

#[cfg(unix)]
fn is_root() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("Uid:"))
                .map(|l| l.split_whitespace().nth(1) == Some("0"))
        })
        .unwrap_or(false)
}

#[test]
fn a_volume_is_replaced_at_once_or_not_at_all() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Storage::new(dir.path().join("volumes"), 1000);
    let app = AppId::new();
    let write = |text: &'static str| {
        move |folder: &Path| -> HostrixResult<()> {
            std::fs::write(folder.join("f"), text)?;
            Ok(())
        }
    };
    let read = || std::fs::read_to_string(storage.path(app, "data").unwrap().join("f")).unwrap();
    // Made when it was not there.
    storage.replace(app, "data", write("one")).unwrap();
    assert_eq!(read(), "one");
    storage.replace(app, "data", write("two")).unwrap();
    assert_eq!(read(), "two");
    // Half written: as before, and nothing left.
    let failed = storage.replace(app, "data", |folder| {
        std::fs::write(folder.join("f"), "half")?;
        Err(HostrixError::other("the disk is full"))
    });
    assert!(failed.is_err());
    assert_eq!(read(), "two");
    let left: Vec<_> = std::fs::read_dir(storage.root()).unwrap().collect();
    assert_eq!(left.len(), 1);
    // Cut short between the two moves: the volume set aside is the only
    // copy, and comes back before anything else.
    let aside = storage.root().join(format!(".old-{app}-data"));
    std::fs::rename(storage.path(app, "data").unwrap(), &aside).unwrap();
    storage.ensure(app, "data").unwrap();
    assert_eq!(read(), "two");
    std::fs::rename(storage.path(app, "data").unwrap(), &aside).unwrap();
    let failed = storage.replace(app, "data", |_| Err(HostrixError::other("no")));
    assert!(failed.is_err());
    assert_eq!(read(), "two");
    assert_eq!(storage.names(app), ["data"]);
    assert!(storage.replace(app, "../x", write("no")).is_err());
}

#[test]
fn the_volumes_of_a_deleted_application_are_set_aside_then_given_back() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Storage::new(dir.path().join("volumes"), 1000);
    let at = |day: u32| {
        chrono::Utc
            .with_ymd_and_hms(2026, 12, day, 8, 0, 0)
            .unwrap()
    };
    let [old, new, other] = [AppId::new(), AppId::new(), AppId::new()];
    assert!(!storage.set_aside(old, "shop", at(1), None).unwrap());
    write(&storage.ensure(old, "data").unwrap().join("orders"), 10);
    write(&storage.ensure(old, "files").unwrap().join("photo"), 20);
    write(&storage.ensure(other, "data").unwrap().join("notes"), 5);
    assert!(storage.set_aside(old, "shop", at(1), Some(at(20))).unwrap());
    assert!(
        !storage.set_aside(old, "shop", at(2), None).unwrap(),
        "done"
    );
    assert!(storage.usage(old).unwrap().is_empty());
    assert!(storage.check().unwrap().is_empty());
    assert_eq!(storage.apps(), [other]);
    let aside = storage.deleted().unwrap();
    assert_eq!(aside.len(), 1);
    assert_eq!((aside[0].app, aside[0].name.as_str()), (old, "shop"));
    assert_eq!((aside[0].deleted_at, aside[0].until), (at(1), Some(at(20))));
    let held: Vec<_> = aside[0].volumes.iter().map(|v| v.bytes).collect();
    assert_eq!(held, [10, 20]);

    // Made again, it has started on nothing: what it wrote is not lost.
    write(&storage.ensure(new, "data").unwrap().join("empty"), 1);
    let to = (new, "shop");
    let given = storage.give(&aside[0].id, to, at(3), Some(at(21))).unwrap();
    assert_eq!(given, ["data", "files"]);
    assert!(storage.path(new, "data").unwrap().join("orders").exists());
    assert!(storage.path(new, "files").unwrap().join("photo").exists());
    let again = storage.give(&aside[0].id, to, at(3), None).unwrap_err();
    assert_eq!(again.kind(), ErrorKind::NotFound);
    let left = storage.deleted().unwrap();
    assert_eq!(
        (left.len(), left[0].app, left[0].volumes[0].bytes),
        (1, new, 1)
    );

    // They go when their time has come, unless they are kept.
    storage
        .set_aside(other, "blog", at(3), Some(at(21)))
        .unwrap();
    storage.keep_aside(other).unwrap();
    assert_eq!(storage.delete_due(at(20)).unwrap(), 0);
    assert_eq!(storage.delete_due(at(21)).unwrap(), 1);
    let kept = storage.deleted().unwrap();
    assert_eq!((kept.len(), kept[0].app, kept[0].until), (1, other, None));
    for bad in ["", "..", "../volumes", "a/b", "nothing"] {
        let error = storage.delete_aside(bad).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound, "{bad}");
    }
    storage.delete_aside(&kept[0].id).unwrap();
    assert!(storage.deleted().unwrap().is_empty());

    // For good: those set aside too.
    storage.ensure(other, "data").unwrap();
    storage.set_aside(other, "blog", at(4), None).unwrap();
    storage.remove_app(other).unwrap();
    assert!(storage.deleted().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn all_a_volume_holds_is_one_file() {
    use std::io::Read as _;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    let dir = tempfile::tempdir().unwrap();
    let storage = Storage::new(dir.path().join("volumes"), 1 << 20);
    let app = AppId::new();
    let data = storage.ensure(app, "data").unwrap();
    std::fs::write(dir.path().join("secret"), "of another").unwrap();
    std::fs::create_dir_all(data.join("a/b")).unwrap();
    std::fs::create_dir(data.join("empty")).unwrap();
    std::fs::write(data.join("a/b/été.txt"), "hot").unwrap();
    std::fs::write(data.join("x".repeat(150)), "long").unwrap();
    std::fs::set_permissions(
        data.join("a/b/été.txt"),
        std::os::unix::fs::PermissionsExt::from_mode(0o640),
    )
    .unwrap();
    symlink("../../../secret", data.join("link")).unwrap();
    symlink(dir.path(), data.join("folder")).unwrap();
    // Made by a short name: that of a socket has 107 bytes at most.
    let short = tempfile::tempdir_in("/tmp").unwrap();
    let _pipe = std::os::unix::net::UnixListener::bind(short.path().join("s")).unwrap();
    std::fs::rename(short.path().join("s"), data.join("socket")).unwrap();

    let mut file = Vec::new();
    storage.archive(app, "data", &mut file).unwrap();
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(&file[..]));
    let mut found: Vec<(String, String)> = archive
        .entries()
        .unwrap()
        .map(|entry| {
            let mut entry = entry.unwrap();
            let name = entry.path().unwrap().display().to_string();
            let mut held = String::new();
            entry.read_to_string(&mut held).unwrap();
            if let Some(to) = entry.link_name().unwrap() {
                held = format!("-> {}", to.display());
            }
            (name.trim_end_matches('/').to_owned(), held)
        })
        .collect();
    found.sort();
    let outside = format!("-> {}", dir.path().display());
    let wanted = [
        ("a", ""),
        ("a/b", ""),
        ("a/b/été.txt", "hot"),
        ("empty", ""),
        ("folder", outside.as_str()),
        ("link", "-> ../../../secret"),
        (&"x".repeat(150), "long"),
    ];
    let wanted = wanted.map(|(name, held)| (name.to_owned(), held.to_owned()));
    assert_eq!(found, wanted);
    // Put somewhere else by who took it.
    let back = tempfile::tempdir().unwrap();
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(&file[..]));
    archive.unpack(back.path()).unwrap();
    let mode = std::fs::metadata(back.path().join("a/b/été.txt")).unwrap();
    assert_eq!(mode.permissions().mode() & 0o777, 0o640);

    // The volume itself made a link by hand: nothing is followed.
    std::fs::remove_dir_all(&data).unwrap();
    symlink(dir.path(), &data).unwrap();
    assert!(storage.archive(app, "data", Vec::new()).is_err());
    assert!(storage.archive(app, "none", Vec::new()).is_err());
    let unread = storage.unreadable_in(app, "none").unwrap();
    assert!(unread.is_empty(), "{unread:?}");
}
