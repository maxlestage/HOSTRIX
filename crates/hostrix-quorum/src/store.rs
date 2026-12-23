//! What a member keeps, in a database of its own (NUAGE, encrypted): the
//! log, its vote, and the objects the log made.
//!
//! Each step is a transaction, on the disk before it is acknowledged. The
//! objects change with the number of the entry that changed them: started
//! again, a member goes on exactly where it was.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Debug;
use std::io;
use std::ops::{Bound, RangeBounds};
use std::path::Path;
use std::sync::Arc;

use futures_util::{Stream, TryStreamExt as _};
use hostrix_contracts::prelude::*;
use hostrix_database::{Database, DatabaseOptions, db_error};
use memoire_orm::prelude::*;
use openraft::entry::RaftEntry as _;
use openraft::storage::{
    EntryResponder, IOFlushed, LogState, RaftLogStorage, RaftSnapshotBuilder, RaftStateMachine,
    Snapshot,
};
use openraft::{EntryPayload, OptionalSend, RaftLogReader};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::kinds::{
    Bytes, Command, Entry, Image, ImageMeta, Kinds, LogId, Membership, Object, Outcome, Vote,
};

/// An entry of the log.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "quorum_log")]
struct LogRow {
    #[memoire(primary_key)]
    number: i64,
    entry: Vec<u8>,
}

/// What goes with the log: the vote, and what was forgotten of it.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "quorum_vote")]
struct LogFact {
    #[memoire(primary_key)]
    name: String,
    value: String,
}

/// What goes with the objects: the last entry they hold.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "quorum_applied")]
struct ObjectFact {
    #[memoire(primary_key)]
    name: String,
    value: String,
}

/// An object, or the upload of one.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "quorum_objects")]
struct ObjectRow {
    #[memoire(primary_key)]
    upload: String,
    #[memoire(index)]
    name: String,
    parts: i64,
    /// Every part is there: this is the object of that name.
    whole: bool,
}

/// A part of an object.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "quorum_parts")]
struct PartRow {
    #[memoire(primary_key, auto_increment)]
    id: i64,
    #[memoire(index)]
    upload: String,
    part: i64,
    data: Vec<u8>,
}

type Tx = nuage::EmbeddedTransaction;
type Done<T> = memoire_orm::Result<T>;

fn wrong(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

fn unreadable(error: serde_json::Error) -> memoire_orm::Error {
    memoire_orm::Error::Validation(format!("the log of the quorum: {error}"))
}

/// The number of an entry, as the database keeps it.
fn row(number: u64) -> i64 {
    i64::try_from(number).unwrap_or(i64::MAX)
}

fn parse<T: DeserializeOwned>(text: Option<String>) -> Done<Option<T>> {
    text.map(|text| serde_json::from_str(&text).map_err(unreadable))
        .transpose()
}

fn text<T: Serialize>(value: &T) -> io::Result<String> {
    serde_json::to_string(value).map_err(wrong)
}

/// What a member keeps. A clone is the same one.
#[derive(Debug, Clone)]
pub struct Store {
    db: Arc<Database>,
}

impl Store {
    /// What is kept in `options`, made the first time.
    pub async fn open(options: DatabaseOptions) -> HostrixResult<Self> {
        let db = Database::open(options)?;
        let make = async {
            db.db().create_table_if_not_exists::<LogRow>().await?;
            db.db().create_table_if_not_exists::<LogFact>().await?;
            db.db().create_table_if_not_exists::<ObjectFact>().await?;
            db.db().create_table_if_not_exists::<ObjectRow>().await?;
            db.db().create_table_if_not_exists::<PartRow>().await
        };
        make.await.map_err(db_error)?;
        Ok(Self { db: Arc::new(db) })
    }

    /// Where it is.
    pub fn dir(&self) -> &Path {
        self.db.dir()
    }

    /// Everything on the disk, the last call before the process ends.
    pub fn close(&self) -> HostrixResult<()> {
        self.db.close()
    }

    async fn log_fact<T: DeserializeOwned>(&self, name: &str) -> io::Result<Option<T>> {
        let found = LogFact::query()
            .filter(LogFact::NAME.eq(name))
            .first(self.db.db())
            .await
            .map_err(wrong)?;
        parse(found.map(|fact| fact.value)).map_err(wrong)
    }

    async fn keep_log_fact<T: Serialize>(&self, name: &'static str, value: &T) -> io::Result<()> {
        let value = text(value)?;
        let kept = self.db.transaction(move |tx| {
            let value = value.clone();
            Box::pin(async move { set_log_fact(tx, name, value).await })
        });
        kept.await.map_err(wrong)
    }

    /// The names of the objects that start with `prefix`.
    pub async fn names(&self, prefix: &str) -> HostrixResult<Vec<String>> {
        let whole = ObjectRow::query()
            .filter(ObjectRow::WHOLE.eq(true))
            .order_by(ObjectRow::NAME.asc())
            .all(self.db.db())
            .await
            .map_err(db_error)?;
        let names = whole.into_iter().map(|object| object.name);
        Ok(names.filter(|name| name.starts_with(prefix)).collect())
    }

    /// The object `name`.
    pub async fn object(&self, name: &str) -> HostrixResult<Option<Vec<u8>>> {
        let name = name.to_owned();
        let read = self.db.transaction(move |tx| {
            let name = name.clone();
            Box::pin(async move {
                let found = ObjectRow::query()
                    .filter(ObjectRow::NAME.eq(name.as_str()))
                    .filter(ObjectRow::WHOLE.eq(true))
                    .first(tx)
                    .await?;
                match found {
                    Some(object) => {
                        let parts = parts_of(tx, &object.upload).await?;
                        Ok(Some(parts.into_iter().flat_map(|part| part.0).collect()))
                    }
                    None => Ok(None),
                }
            })
        });
        read.await.map_err(db_error)
    }

    /// Every object, by name.
    pub async fn objects(&self) -> HostrixResult<BTreeMap<String, Vec<u8>>> {
        let (_, _, image) = self.image().await?;
        let whole = image.0.into_iter().filter(|object| object.whole);
        Ok(whole
            .map(|object| {
                let data = object.parts.into_iter().flat_map(|part| part.0);
                (object.name, data.collect())
            })
            .collect())
    }

    /// Every object, unfinished uploads included (their next parts are in
    /// the entries that follow), and the last entry they hold.
    async fn image(&self) -> io::Result<(Option<LogId>, Membership, Image)> {
        let read = self.db.transaction(|tx| {
            Box::pin(async move {
                let (applied, members) = applied(tx).await?;
                let rows = ObjectRow::query()
                    .order_by(ObjectRow::UPLOAD.asc())
                    .all(tx)
                    .await?;
                let mut parts: HashMap<String, Vec<Bytes>> = HashMap::new();
                let all = PartRow::query()
                    .order_by(PartRow::PART.asc())
                    .all(tx)
                    .await?;
                for part in all {
                    parts.entry(part.upload).or_default().push(Bytes(part.data));
                }
                let mut objects = Vec::with_capacity(rows.len());
                for row in rows {
                    objects.push(Object {
                        parts: parts.remove(&row.upload).unwrap_or_default(),
                        name: row.name,
                        upload: row.upload,
                        whole: row.whole,
                    });
                }
                Ok((applied, members, Image(objects)))
            })
        });
        read.await.map_err(wrong)
    }
}

async fn set_log_fact(tx: &Tx, name: &str, value: String) -> Done<()> {
    LogFact::delete_many()
        .filter(LogFact::NAME.eq(name))
        .execute(tx)
        .await?;
    let mut fact = LogFact {
        name: name.to_owned(),
        value,
    };
    fact.insert(tx).await
}

async fn set_object_fact(tx: &Tx, name: &str, value: String) -> Done<()> {
    ObjectFact::delete_many()
        .filter(ObjectFact::NAME.eq(name))
        .execute(tx)
        .await?;
    let mut fact = ObjectFact {
        name: name.to_owned(),
        value,
    };
    fact.insert(tx).await
}

/// The last entry the objects hold, and who the members were then.
async fn applied(tx: &Tx) -> Done<(Option<LogId>, Membership)> {
    let mut facts = ObjectFact::query().all(tx).await?;
    let mut take = |name: &str| {
        let at = facts.iter().position(|fact| fact.name == name)?;
        Some(facts.swap_remove(at).value)
    };
    let entry = parse::<Option<LogId>>(take("entry"))?.flatten();
    let members = parse::<Membership>(take("members"))?.unwrap_or_default();
    Ok((entry, members))
}

async fn parts_of(tx: &Tx, upload: &str) -> Done<Vec<Bytes>> {
    let parts = PartRow::query()
        .filter(PartRow::UPLOAD.eq(upload))
        .order_by(PartRow::PART.asc())
        .all(tx)
        .await?;
    Ok(parts.into_iter().map(|part| Bytes(part.data)).collect())
}

/// Removes the objects `name`: the `whole` one, or its unfinished uploads.
async fn forget(tx: &Tx, name: &str, whole: bool) -> Done<()> {
    let found = ObjectRow::query()
        .filter(ObjectRow::NAME.eq(name))
        .filter(ObjectRow::WHOLE.eq(whole))
        .all(tx)
        .await?;
    for object in found {
        PartRow::delete_many()
            .filter(PartRow::UPLOAD.eq(object.upload.as_str()))
            .execute(tx)
            .await?;
        ObjectRow::delete_many()
            .filter(ObjectRow::UPLOAD.eq(object.upload.as_str()))
            .execute(tx)
            .await?;
    }
    Ok(())
}

async fn obey(tx: &Tx, command: &Command, term: u64) -> Done<Outcome> {
    let (Command::Put { term: asked, .. } | Command::Delete { term: asked, .. }) = command;
    if *asked != term {
        return Ok(Outcome::Refused);
    }
    let (name, upload, part, last, data) = match command {
        Command::Delete { name, .. } => {
            forget(tx, name, true).await?;
            forget(tx, name, false).await?;
            return Ok(Outcome::Done);
        }
        Command::Put {
            name,
            upload,
            part,
            last,
            data,
            ..
        } => (name, upload, i64::from(*part), *last, data),
    };
    let found = ObjectRow::query()
        .filter(ObjectRow::UPLOAD.eq(upload.as_str()))
        .first(tx)
        .await?;
    let mut object = match found {
        Some(object) if part > 0 && object.parts == part && !object.whole => object,
        None if part == 0 => {
            // One that stopped before its end (its leader was lost).
            forget(tx, name, false).await?;
            let mut object = ObjectRow {
                upload: upload.clone(),
                name: name.clone(),
                parts: 0,
                whole: false,
            };
            object.insert(tx).await?;
            object
        }
        _ => return Ok(Outcome::Refused),
    };
    let mut row = PartRow {
        id: 0,
        upload: upload.clone(),
        part,
        data: data.0.clone(),
    };
    row.insert(tx).await?;
    if last {
        forget(tx, name, true).await?;
    }
    object.parts = part + 1;
    object.whole = last;
    object.update(tx).await?;
    Ok(Outcome::Done)
}

impl RaftLogReader<Kinds> for Store {
    async fn try_get_log_entries<RB>(&mut self, range: RB) -> Result<Vec<Entry>, io::Error>
    where
        RB: RangeBounds<u64> + Clone + Debug + OptionalSend,
    {
        let from = match range.start_bound() {
            Bound::Included(from) => *from,
            Bound::Excluded(before) => before.saturating_add(1),
            Bound::Unbounded => 0,
        };
        let before = match range.end_bound() {
            Bound::Included(last) => last.saturating_add(1),
            Bound::Excluded(end) => *end,
            Bound::Unbounded => u64::MAX,
        };
        let rows = LogRow::query()
            .filter(LogRow::NUMBER.ge(row(from)))
            .filter(LogRow::NUMBER.lt(row(before)))
            .order_by(LogRow::NUMBER.asc())
            .all(self.db.db())
            .await
            .map_err(wrong)?;
        let entries = rows.iter().map(|row| serde_json::from_slice(&row.entry));
        entries.collect::<Result<_, _>>().map_err(wrong)
    }

    async fn read_vote(&mut self) -> Result<Option<Vote>, io::Error> {
        self.log_fact("vote").await
    }
}

impl RaftLogStorage<Kinds> for Store {
    type LogReader = Self;

    async fn get_log_state(&mut self) -> Result<LogState<Kinds>, io::Error> {
        let last_purged_log_id = self.log_fact("purged").await?;
        let last = LogRow::query()
            .order_by(LogRow::NUMBER.desc())
            .first(self.db.db())
            .await
            .map_err(wrong)?;
        let last_log_id = match last {
            Some(row) => Some(
                serde_json::from_slice::<Entry>(&row.entry)
                    .map_err(wrong)?
                    .log_id(),
            ),
            None => last_purged_log_id,
        };
        Ok(LogState {
            last_purged_log_id,
            last_log_id,
        })
    }

    async fn get_log_reader(&mut self) -> Self {
        self.clone()
    }

    async fn save_vote(&mut self, vote: &Vote) -> Result<(), io::Error> {
        self.keep_log_fact("vote", vote).await
    }

    async fn append<I>(&mut self, entries: I, callback: IOFlushed<Kinds>) -> Result<(), io::Error>
    where
        I: IntoIterator<Item = Entry> + OptionalSend,
        I::IntoIter: OptionalSend,
    {
        let rows = entries
            .into_iter()
            .map(|entry| {
                Ok(LogRow {
                    number: row(entry.log_id().index()),
                    entry: serde_json::to_vec(&entry).map_err(wrong)?,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        let rows = Arc::new(rows);
        let kept = self.db.transaction(|tx| {
            let rows = Arc::clone(&rows);
            Box::pin(async move {
                for row in rows.iter() {
                    row.clone().insert(tx).await?;
                }
                Ok(())
            })
        });
        let kept = kept.await.map_err(wrong);
        // The transaction is on the disk once it is committed.
        let told = match &kept {
            Ok(()) => Ok(()),
            Err(error) => Err(wrong(error)),
        };
        callback.io_completed(told);
        kept
    }

    async fn truncate_after(&mut self, last: Option<LogId>) -> Result<(), io::Error> {
        let from = last.map_or(0, |id| id.index() + 1);
        LogRow::delete_many()
            .filter(LogRow::NUMBER.ge(row(from)))
            .execute(self.db.db())
            .await
            .map(drop)
            .map_err(wrong)
    }

    async fn purge(&mut self, upto: LogId) -> Result<(), io::Error> {
        let (number, value) = (row(upto.index()), text(&upto)?);
        let purged = self.db.transaction(move |tx| {
            let value = value.clone();
            Box::pin(async move {
                set_log_fact(tx, "purged", value).await?;
                LogRow::delete_many()
                    .filter(LogRow::NUMBER.le(number))
                    .execute(tx)
                    .await
                    .map(drop)
            })
        });
        purged.await.map_err(wrong)
    }
}

impl RaftSnapshotBuilder<Kinds> for Store {
    type SnapshotData = Image;

    async fn build_snapshot(
        &mut self,
    ) -> Result<openraft::type_config::alias::SnapshotOf<Kinds, Image>, io::Error> {
        let (last_log_id, last_membership, snapshot) = self.image().await?;
        let meta = ImageMeta {
            last_log_id,
            last_membership,
        };
        Ok(Snapshot { meta, snapshot })
    }
}

impl RaftStateMachine<Kinds> for Store {
    type SnapshotData = Image;
    type SnapshotBuilder = Self;

    async fn applied_state(&mut self) -> Result<(Option<LogId>, Membership), io::Error> {
        let read = self
            .db
            .transaction(|tx| Box::pin(async move { applied(tx).await }));
        read.await.map_err(wrong)
    }

    async fn apply<S>(&mut self, mut entries: S) -> Result<(), io::Error>
    where
        S: Stream<Item = Result<EntryResponder<Kinds>, io::Error>> + Unpin + OptionalSend,
    {
        while let Some((entry, answer)) = entries.try_next().await? {
            let number = text(&Some(entry.log_id()))?;
            let members = match &entry.payload {
                EntryPayload::Membership(members) => Some(text(&Membership::new(
                    Some(entry.log_id()),
                    members.clone(),
                ))?),
                _ => None,
            };
            let entry = Arc::new(entry);
            let done = self.db.transaction(|tx| {
                let (entry, number, members) =
                    (Arc::clone(&entry), number.clone(), members.clone());
                Box::pin(async move {
                    set_object_fact(tx, "entry", number).await?;
                    if let Some(members) = members {
                        set_object_fact(tx, "members", members).await?;
                    }
                    match &entry.payload {
                        EntryPayload::Normal(command) => {
                            obey(tx, command, entry.log_id().leader_id.term).await
                        }
                        _ => Ok(Outcome::Done),
                    }
                })
            });
            let outcome = done.await.map_err(wrong)?;
            if let Some(answer) = answer {
                answer.send(outcome);
            }
        }
        Ok(())
    }

    async fn get_snapshot_builder(&mut self) -> Self {
        self.clone()
    }

    async fn install_snapshot(&mut self, meta: &ImageMeta, image: Image) -> Result<(), io::Error> {
        let number = text(&meta.last_log_id)?;
        let members = text(&meta.last_membership)?;
        let image = Arc::new(image);
        let installed = self.db.transaction(|tx| {
            let (number, members) = (number.clone(), members.clone());
            let image = Arc::clone(&image);
            Box::pin(async move {
                ObjectRow::delete_many()
                    .filter(ObjectRow::PARTS.ge(0))
                    .execute(tx)
                    .await?;
                PartRow::delete_many()
                    .filter(PartRow::PART.ge(0))
                    .execute(tx)
                    .await?;
                for object in &image.0 {
                    for (part, data) in (0..).zip(&object.parts) {
                        let mut row = PartRow {
                            id: 0,
                            upload: object.upload.clone(),
                            part,
                            data: data.0.clone(),
                        };
                        row.insert(tx).await?;
                    }
                    let mut row = ObjectRow {
                        upload: object.upload.clone(),
                        name: object.name.clone(),
                        parts: i64::try_from(object.parts.len()).unwrap_or(i64::MAX),
                        whole: object.whole,
                    };
                    row.insert(tx).await?;
                }
                set_object_fact(tx, "entry", number).await?;
                set_object_fact(tx, "members", members).await
            })
        });
        installed.await.map_err(wrong)
    }

    async fn get_current_snapshot(
        &mut self,
    ) -> Result<Option<openraft::type_config::alias::SnapshotOf<Kinds, Image>>, io::Error> {
        // The objects as they are: always as new as any copy made before.
        let image = self.build_snapshot().await?;
        Ok(image.meta.last_log_id.is_some().then_some(image))
    }
}
