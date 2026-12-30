use std::collections::BTreeMap;

use hostrix_contracts::model::{Artifact, ExecutionMode, InstanceSpec, ResourceLimits};
use hostrix_contracts::ports::NullLogs;
use hostrix_core::clock::SystemClock;
use hostrix_core::id::{BuildId, ReleaseId};
use hostrix_runtime::MemoryRuntime;

use super::*;

/// As many lines as may be.
fn all() -> Query {
    Query {
        limit: Some(MAX_LINES),
        ..Query::default()
    }
}

fn lines(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|t| (*t).to_owned()).collect()
}

#[test]
fn lines_are_numbered_and_searched() {
    let dir = tempfile::tempdir().unwrap();
    let store = LogStore::new(dir.path());
    let (app, one, two) = (AppId::new(), InstanceId::new(), InstanceId::new());
    store
        .append(
            app,
            Some(one),
            &lines(&["GET / 200", "GET /cart 500 Error", "ready"]),
        )
        .unwrap();
    store
        .append(app, Some(two), &lines(&["error: db down\n"]))
        .unwrap();
    store.append(app, None, &lines(&["restarted"])).unwrap();
    store
        .append(AppId::new(), None, &lines(&["another app"]))
        .unwrap();

    let all = store.search(app, &Query::default()).unwrap();
    assert_eq!(
        all.iter().map(|l| l.seq).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5]
    );
    assert_eq!(all[3].line, "error: db down", "no line ending kept");
    let errors = store
        .search(
            app,
            &Query {
                text: Some("ERROR".into()),
                ..Query::default()
            },
        )
        .unwrap();
    assert_eq!(errors.iter().map(|l| l.seq).collect::<Vec<_>>(), [2, 4]);
    let of_two = store
        .search(
            app,
            &Query {
                instance: Some(two),
                ..Query::default()
            },
        )
        .unwrap();
    assert_eq!(of_two.len(), 1);
    let last_two = store
        .search(
            app,
            &Query {
                limit: Some(2),
                ..Query::default()
            },
        )
        .unwrap();
    assert_eq!(last_two.iter().map(|l| l.seq).collect::<Vec<_>>(), [4, 5]);
    let after = store
        .search(
            app,
            &Query {
                after: Some(1),
                limit: Some(2),
                ..Query::default()
            },
        )
        .unwrap();
    assert_eq!(after.iter().map(|l| l.seq).collect::<Vec<_>>(), [2, 3]);
    let future = store
        .search(
            app,
            &Query {
                since: Some(Utc::now() + chrono::Duration::hours(1)),
                ..Query::default()
            },
        )
        .unwrap();
    assert!(future.is_empty());
    assert!(
        store
            .search(AppId::new(), &Query::default())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_long_journal_is_not_read_whole() {
    let dir = tempfile::tempdir().unwrap();
    let store = LogStore::new(dir.path()).rotating(600_000, 3);
    let app = AppId::new();
    // Lines of every length, some longer than what is read at once.
    let text = |n: u64| match n % 500 {
        0 => format!("{n} {}", "long ".repeat(30_000)),
        _ => format!("{n} {}", "x".repeat((n % 97) as usize)),
    };
    for part in 0..30 {
        let part: Vec<String> = (part * 100 + 1..=part * 100 + 100).map(text).collect();
        store.append(app, None, &part).unwrap();
    }
    assert!(store.rotated(app).len() >= 2, "{:?}", store.rotated(app));
    let kept = store.search(app, &all()).unwrap();
    let (first, last) = (kept[0].seq, 3000);
    assert_eq!(kept.last().unwrap().seq, last);
    for line in &kept {
        assert_eq!(line.line, text(line.seq));
    }
    // Found wherever they are, as if all had been read.
    for after in (first - 1..=last).step_by(37).chain([0, last - 1, last]) {
        let query = Query {
            after: Some(after),
            limit: Some(3),
            ..Query::default()
        };
        let found: Vec<u64> = (store.search(app, &query).unwrap().iter())
            .map(|line| line.seq)
            .collect();
        let expected: Vec<u64> = (first.max(after + 1)..=last).take(3).collect();
        assert_eq!(found, expected, "after {after}");
    }
    let query = Query {
        limit: Some(700),
        ..Query::default()
    };
    let found = store.search(app, &query).unwrap();
    assert_eq!(found, kept[kept.len() - 700..]);
    // The numbers go on, read from the end of the last one.
    let again = LogStore::new(dir.path());
    let line = again.append(app, None, &lines(&["more"])).unwrap();
    assert_eq!(line[0].seq, last + 1);
    // One being compressed is read as it was, once.
    let aside = store.rotated(app).pop().unwrap();
    std::fs::write(aside.with_extension(""), "").unwrap();
    assert_eq!(store.rotated(app).pop().unwrap(), aside.with_extension(""));
}

#[test]
fn journals_rotate_compressed_and_numbers_go_on() {
    let dir = tempfile::tempdir().unwrap();
    let store = LogStore::new(dir.path()).rotating(400, 2);
    let app = AppId::new();
    for n in 1..=40 {
        store
            .append(app, None, &[format!("line number {n}")])
            .unwrap();
    }
    let folder = dir.path().join(app.to_string());
    let gz = std::fs::read_dir(&folder)
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "gz"))
        .count();
    assert_eq!(gz, 2, "the oldest went");
    let kept = store
        .search(
            app,
            &Query {
                limit: Some(MAX_LINES),
                ..Query::default()
            },
        )
        .unwrap();
    assert_eq!(kept.last().unwrap().seq, 40);
    assert!(
        kept.first().unwrap().seq > 1,
        "the oldest lines went with their file"
    );
    assert!(
        kept.windows(2).all(|w| w[1].seq == w[0].seq + 1),
        "in order, none missing"
    );

    // After a restart, the numbers go on.
    let again = LogStore::new(dir.path()).rotating(400, 2);
    let next = again
        .append(app, None, &lines(&["after the restart"]))
        .unwrap();
    assert_eq!(next[0].seq, 41);
    again.remove_app(app).unwrap();
    assert!(!folder.exists());
}

#[tokio::test]
async fn lines_are_followed_live() {
    let dir = tempfile::tempdir().unwrap();
    let store = LogStore::new(dir.path());
    let app = AppId::new();
    store.append(app, None, &lines(&["one", "two"])).unwrap();
    let got = store.follow(app, 0, Duration::from_secs(1)).await.unwrap();
    assert_eq!(got.len(), 2);

    // Nothing new: it waits, and wakes when lines come.
    let writer = store.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        writer
            .append(app, None, &lines(&["three", "four"]))
            .unwrap();
    });
    let started = std::time::Instant::now();
    let got = store.follow(app, 2, Duration::from_secs(5)).await.unwrap();
    assert!(started.elapsed() >= Duration::from_millis(100));
    assert_eq!(
        got.iter().map(|l| l.line.as_str()).collect::<Vec<_>>(),
        ["three", "four"]
    );

    // Still nothing: empty once the wait is over.
    let got = store
        .follow(app, 4, Duration::from_millis(100))
        .await
        .unwrap();
    assert!(got.is_empty());
}

#[tokio::test]
async fn the_output_of_instances_is_collected_whole_lines_only() {
    let dir = tempfile::tempdir().unwrap();
    let files = dir.path().join("instances");
    std::fs::create_dir_all(&files).unwrap();
    let instances = Instances::new(
        MemoryRuntime::new(),
        hostrix_events::EventBus::new(16, 16),
        Arc::new(SystemClock),
    );
    let app = AppId::new();
    let spec = InstanceSpec {
        listens: None,
        placement: Default::default(),
        instance: InstanceId::new(),
        app,
        release: ReleaseId::new(),
        artifact: Artifact {
            build: BuildId::new(),
            location: "/a".into(),
            sha256: "0".repeat(64),
            mode: ExecutionMode::Native,
            start_command: Some("./server".into()),
        },
        port: 41000,
        env: BTreeMap::new(),
        limits: ResourceLimits::default(),
        volumes: Vec::new(),
        secrets: Default::default(),
    };
    instances.start(&spec, &NullLogs).await.unwrap();
    let mut other = spec.clone();
    (other.instance, other.port) = (InstanceId::new(), 41001);
    instances.start(&other, &NullLogs).await.unwrap();
    // What the instance was given is never kept, whoever prints it.
    let masks = hostrix_core::secret::Masks::default();
    masks.add(app, ["tok-0001-secret".to_owned()]);
    let store = LogStore::new(dir.path().join("apps")).masking(masks);
    let collector =
        Collector::new(&files, instances, store.clone()).forgetting_after(Duration::ZERO);
    let file = files.join(format!("{}.log", spec.instance));
    std::fs::write(&file, "connecting with tok-0001-secret\n").unwrap();
    assert_eq!(collector.collect().unwrap(), 1);
    let kept = store.search(app, &Query::default()).unwrap();
    assert_eq!(kept[0].line, "connecting with ***");
    let live = store.follow(app, 0, Duration::from_secs(1)).await.unwrap();
    assert_eq!(live[0].line, "connecting with ***");
    let on_disk = std::fs::read_to_string(dir.path().join(format!("apps/{app}/current.log")));
    assert!(!on_disk.unwrap().contains("tok-0001"));
    store.remove_app(app).unwrap();
    std::fs::write(&file, "listening on 41000\nhalf a li").unwrap();
    assert_eq!(collector.collect().unwrap(), 1);
    assert_eq!(collector.collect().unwrap(), 0, "nothing new");
    // One that cannot be read is said, and keeps nobody else from being read.
    let unreadable = files.join(format!("{}.log", other.instance));
    std::fs::create_dir(&unreadable).unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap()
        .write_all(b"ne\n")
        .unwrap();
    assert!(collector.collect().is_err());
    std::fs::remove_dir(&unreadable).unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap()
        .write_all(b"GET / 200\n")
        .unwrap();
    assert_eq!(collector.collect().unwrap(), 1);
    let kept: Vec<String> = store
        .search(app, &Query::default())
        .unwrap()
        .into_iter()
        .map(|l| l.line)
        .collect();
    assert_eq!(kept, ["listening on 41000", "half a line", "GET / 200"]);
    assert!(
        store
            .search(app, &Query::default())
            .unwrap()
            .iter()
            .all(|l| l.instance == Some(spec.instance))
    );

    // Without an end of line, or without an end: kept in pieces, and the file
    // starts again from nothing.
    let small = Collector::new(&files, collector.instances.clone(), store.clone());
    let small = small.emptying_after(100_000);
    std::fs::write(&file, vec![b'x'; 200_000]).unwrap();
    assert!(small.collect().unwrap() >= 2);
    assert_eq!(std::fs::metadata(&file).unwrap().len(), 0);
    let longest = store.search(app, &Query::default()).unwrap();
    let longest = longest.iter().map(|l| l.line.len()).max().unwrap();
    assert!(longest <= hostrix_core::lines::LONGEST, "{longest}");
    std::fs::write(&file, "after\n").unwrap();
    assert!(small.collect().unwrap() >= 1);
    store.remove_app(app).unwrap();

    // Truncated: read again from its start.
    std::fs::write(&file, "fresh\n").unwrap();
    assert_eq!(collector.collect().unwrap(), 1);

    // Another run of HOSTRIX, the instance never stopped: what was read is not
    // read again, and a line half read is whole.
    let append = |text: &str| {
        let file = std::fs::OpenOptions::new().append(true).open(&file);
        file.unwrap().write_all(text.as_bytes()).unwrap();
    };
    append("whole\nhalf ");
    assert_eq!(collector.collect().unwrap(), 1);
    let next = Collector::new(&files, collector.instances.clone(), store.clone());
    append("then whole\n");
    assert_eq!(next.collect().unwrap(), 1);
    let last = store.search(app, &Query::default()).unwrap();
    let last: Vec<&str> = last.iter().map(|l| l.line.as_str()).collect();
    assert_eq!(last, ["fresh", "whole", "half then whole"]);
    let elsewhere = Collector::new(dir.path(), collector.instances.clone(), store.clone());
    assert_ne!(elsewhere.kept, next.kept);

    // The file of an instance no longer known goes.
    let stray = files.join(format!("{}.log", InstanceId::new()));
    std::fs::write(&stray, "old\n").unwrap();
    collector.collect().unwrap();
    assert!(!stray.exists());
    assert!(file.exists(), "a known instance keeps its file");
}
