//! Where the tasks are saved.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use hostrix_contracts::prelude::*;

use crate::TaskRecord;

/// Saves the tasks, so that they survive a restart. The nuage store comes with
/// the database (phase 2); [`MemoryTaskStore`] is for tests.
pub trait TaskStore: Send + Sync {
    /// Saves a task (creates or replaces it).
    fn save(&self, record: &TaskRecord) -> HostrixResult<()>;

    /// Every task not finished, to resume them.
    fn unfinished(&self) -> HostrixResult<Vec<TaskRecord>>;

    /// One task.
    fn get(&self, id: TaskId) -> HostrixResult<Option<TaskRecord>>;
}

/// Tasks kept in memory.
#[derive(Debug, Default)]
pub struct MemoryTaskStore {
    records: Mutex<BTreeMap<TaskId, TaskRecord>>,
}

impl TaskStore for MemoryTaskStore {
    fn save(&self, record: &TaskRecord) -> HostrixResult<()> {
        self.records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(record.id, record.clone());
        Ok(())
    }

    fn unfinished(&self) -> HostrixResult<Vec<TaskRecord>> {
        Ok(self
            .records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|r| !r.state.is_finished())
            .cloned()
            .collect())
    }

    fn get(&self, id: TaskId) -> HostrixResult<Option<TaskRecord>> {
        Ok(self
            .records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&id)
            .cloned())
    }
}
