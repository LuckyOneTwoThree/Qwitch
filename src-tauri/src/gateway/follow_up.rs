//! 空回合自动追问的轨迹记录通道。
//!
//! 追问发生在 Trae 适配器内部（整段缓冲或逐帧转换任务），路由层拿不到它的
//! 发生次数与耗时。适配器把每次追问写进 `FollowUpTracker`，路由层在响应收尾时
//! 取出并补成独立的 `RoutingAttempt`，让排障时能看出这一轮实际打了两次上游。

use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub(crate) struct FollowUpRecord {
    pub(crate) latency_ms: u64,
    pub(crate) detail: String,
}

#[derive(Clone, Default)]
pub struct FollowUpTracker {
    records: Arc<Mutex<Vec<FollowUpRecord>>>,
}

impl FollowUpTracker {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn record(&self, record: FollowUpRecord) {
        let mut guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        guard.push(record);
    }

    pub(crate) fn take(&self) -> Vec<FollowUpRecord> {
        let mut guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard)
    }
}
