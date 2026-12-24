//! What the instance of a request holds: its variables, its logs, and the
//! count of its memory.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use wasmtime::ResourceLimiter;
use wasmtime::component::ResourceTable;
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};
use wasmtime_wasi_http::{WasiHttpCtx, WasiHttpCtxView, WasiHttpView};

use crate::outbound::Outbound;

/// The entries the tables of an instance may hold, all together: its
/// functions called by pointer.
const TABLE_ENTRIES: usize = 1_000_000;

/// The memory a request used, read once it ended.
#[derive(Debug)]
pub(crate) struct Usage {
    /// What it may use, in MiB.
    pub(crate) most_mib: u32,
    /// What it used, in bytes: a memory never shrinks.
    pub(crate) memory: AtomicUsize,
    /// Whether it asked for more than it may use.
    pub(crate) refused: AtomicBool,
}

impl Usage {
    pub(crate) fn new(most_mib: u32) -> Self {
        Usage {
            most_mib,
            memory: AtomicUsize::new(0),
            refused: AtomicBool::new(false),
        }
    }
}

/// Counts what an instance asks for, all its memories together.
pub(crate) struct Limits {
    usage: Arc<Usage>,
    entries: usize,
}

impl ResourceLimiter for Limits {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let most = usize::try_from(self.usage.most_mib)
            .unwrap_or(usize::MAX)
            .saturating_mul(1024 * 1024);
        let used = self.usage.memory.load(Ordering::Relaxed);
        let after = used.saturating_add(desired.saturating_sub(current));
        if after > most {
            self.usage.refused.store(true, Ordering::Relaxed);
            return Ok(false);
        }
        self.usage.memory.store(after, Ordering::Relaxed);
        Ok(true)
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let after = self.entries.saturating_add(desired.saturating_sub(current));
        if after > TABLE_ENTRIES {
            return Ok(false);
        }
        self.entries = after;
        Ok(true)
    }

    fn instances(&self) -> usize {
        256
    }

    fn tables(&self) -> usize {
        256
    }

    fn memories(&self) -> usize {
        64
    }
}

/// The instance of a request.
pub(crate) struct Guest {
    wasi: WasiCtx,
    http: WasiHttpCtx,
    table: ResourceTable,
    outbound: Outbound,
    pub(crate) limits: Limits,
}

impl Guest {
    pub(crate) fn new(
        variables: &[(String, String)],
        usage: &Arc<Usage>,
        outbound: Outbound,
    ) -> Self {
        // Nothing else: no folder, no argument, no address to connect to.
        let wasi = WasiCtx::builder()
            .envs(variables)
            .inherit_stdout()
            .inherit_stderr()
            .build();
        Guest {
            wasi,
            http: WasiHttpCtx::new(),
            table: ResourceTable::new(),
            outbound,
            limits: Limits {
                usage: Arc::clone(usage),
                entries: 0,
            },
        }
    }
}

impl WasiView for Guest {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl WasiHttpView for Guest {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        WasiHttpCtxView {
            ctx: &mut self.http,
            table: &mut self.table,
            hooks: &mut self.outbound,
        }
    }
}
