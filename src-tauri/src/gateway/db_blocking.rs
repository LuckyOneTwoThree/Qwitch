//! 网关热路径的存储层调用统一走阻塞池。
//!
//! `QwitchDatabase` 内部是一把同步 `Mutex<Connection>`：备份、迁移、批量写入持锁期间，
//! 在 async 上下文里直接同步调用会把 tokio worker 占住；并发请求一多，worker 池被占满，
//! 整个运行时（包括正在转发的 SSE 流）就会一起停摆。把每次存储调用包进 `spawn_blocking`，
//! 等锁的线程落在阻塞池，worker 始终可调度。
//!
//! 存储层仍然是单连接串行（WAL 下写本来就串行），这里只保证「等锁不占 worker」。

use std::sync::Arc;

use crate::storage::QwitchDatabase;

/// 在阻塞池里执行一次存储层调用，错误统一转成 `String`。
pub(super) async fn db_call<T, E, F>(db: &Arc<QwitchDatabase>, f: F) -> Result<T, String>
where
    F: FnOnce(&QwitchDatabase) -> Result<T, E> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
    T: Send + 'static,
{
    let db = Arc::clone(db);
    tokio::task::spawn_blocking(move || f(&db))
        .await
        .map_err(|e| format!("ERR_GATEWAY_DB_TASK_FAILED|{e}"))?
        .map_err(|e| e.to_string())
}

/// best-effort 写入：失败只记日志，不影响响应。
pub(super) async fn db_best_effort<T, E, F>(db: &Arc<QwitchDatabase>, ctx: &str, f: F)
where
    F: FnOnce(&QwitchDatabase) -> Result<T, E> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
    T: Send + 'static,
{
    if let Err(e) = db_call(db, f).await {
        eprintln!("[qwitch][gateway] {ctx} 写入失败: {e}");
    }
}
