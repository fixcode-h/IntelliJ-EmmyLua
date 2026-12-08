//! IntelliJ-EmmyLua: `emmy.memoryUsage`, the data behind the IDE's memory
//! window. Unlike the other commands it returns a value: the process totals
//! from the allocator plus `EmmyLuaAnalysis::memory_report`.

use std::sync::OnceLock;

use serde::Serialize;
use serde_json::Value;

use crate::context::{RequestOutcome, ServerContextSnapshot};

pub const MEMORY_USAGE_COMMAND: &str = "emmy.memoryUsage";

/// Process totals in bytes, as the allocator reports them.
#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessMemory {
    pub resident: u64,
    pub peak_resident: u64,
    pub committed: u64,
    pub peak_committed: u64,
}

static PROCESS_MEMORY: OnceLock<fn() -> ProcessMemory> = OnceLock::new();

/// The binary owns the allocator, so it supplies the process totals.
pub fn set_process_memory_reader(reader: fn() -> ProcessMemory) {
    let _ = PROCESS_MEMORY.set(reader);
}

pub async fn memory_usage(context: &ServerContextSnapshot) -> RequestOutcome<Value> {
    context
        .analysis()
        .query_blocking(|analysis| {
            let report = analysis.memory_report();
            // Measuring allocates and frees copies; hand that memory back
            // before reading the process size, or the window would mostly
            // show its own footprint.
            emmylua_code_analysis::return_freed_memory();
            let process = PROCESS_MEMORY.get().map(|reader| reader());
            let mut value = serde_json::to_value(report).ok()?;
            value
                .as_object_mut()?
                .insert("process".into(), serde_json::to_value(process).ok()?);
            Some(value)
        })
        .await
}
