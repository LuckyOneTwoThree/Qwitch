//! Agent 挂载门面。
//!
//! 实现已按 T4.3 迁入 [`crate::plugins::ingress`]（`common` 承载公共编排，6 个
//! `claude_desktop` / `codex_desktop` / `dsh` / `opencode` / `mimo` / `zcode` 模块
//! 各自实现一个 `IngressPlugin`）。本模块只保留稳定路径，不再承载任何按内置 Agent
//! 的业务分发。

pub use crate::plugins::ingress::common::*;
