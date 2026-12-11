//! Agent 挂载门面。
//!
//! 实现已按 T4.3 迁入 [`crate::plugins::ingress`]：`common` 承载公共编排，各内置
//! 入口插件（`claude_code` / `claude_desktop` / `codex_desktop` / `dsh` /
//! `minimax_code` / `mimo` / `opencode` / `zcode`）各自实现一个 `IngressPlugin`。
//! 完整清单以 [`crate::plugins::ingress::create_builtin_ingress_plugins`] 为准，
//! 不要在此处另行维护数量或名单。
//!
//! 本模块只保留稳定路径，不再承载任何按内置 Agent 的业务分发。

pub use crate::plugins::ingress::common::*;
