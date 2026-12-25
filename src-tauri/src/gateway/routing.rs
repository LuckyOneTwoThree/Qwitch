//! 请求 → 号池 / 模型的解析、路由诊断、轨迹与亲和记录。
//!
//! 「请求的模型由哪个号池接」的解析与失败原因诊断、路由轨迹的归属推断与落库日志、
//! 账号冷却时长策略，以及会话亲和键的隔离与淘汰都在这里；
//! 具体候选账号的调度在 `scheduler`，连接处理在 `http_ingress`。

use std::sync::Arc;

use serde_json::json;

use super::db_blocking::db_best_effort;
use super::upstream_classify::{
    account_unusable_recovery_ms, ACCOUNT_UNUSABLE_COOLDOWN_MAX_MS, ACCOUNT_UNUSABLE_COOLDOWN_MS,
};
use super::{GatewayInner, GatewayRuntime};
use crate::domain::{AccountPool, AgentId, PoolMember, RoutingAttempt, TargetAgentId};
use crate::storage::QwitchDatabase;

/// Format current local time as `HH:MM:SS` for routing trace entries.
pub(super) fn now_local_hms() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

/// 失败或无候选成员时，从请求模型前缀或最后一次尝试推断归属订阅工具 ID，
/// 避免所有失败记录在「路由观测」里都被错标成 `custom_api_key`。
pub(super) fn infer_trace_tool_id(requested_model: &str, attempts: &[RoutingAttempt]) -> String {
    if let (Some(tid), _) = crate::domain::split_scoped_model_id(requested_model) {
        return tid.to_string();
    }
    if let Some(last) = attempts.last() {
        return last.tool_id.clone();
    }
    "custom_api_key".to_string()
}

/// 记录 best-effort 持久化失败（路由 trace / 统计），避免 `let _` 完全吞错。
pub(super) fn log_db_result<T, E: std::fmt::Display>(ctx: &str, r: Result<T, E>) {
    if let Err(e) = r {
        eprintln!("[qwitch][gateway] {ctx} 写入失败: {e}");
    }
}

/// 将上游报告「暂时不可用/封禁」的账号精确冷却到恢复时间并写入操作日志。
pub(super) async fn cool_unusable_account(
    runtime: &GatewayRuntime,
    db: &Arc<QwitchDatabase>,
    cand: &PoolMember,
    reason: &str,
) {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let until = account_unusable_recovery_ms(reason)
        .filter(|t| *t > now_ms && *t - now_ms <= ACCOUNT_UNUSABLE_COOLDOWN_MAX_MS)
        .unwrap_or(now_ms + ACCOUNT_UNUSABLE_COOLDOWN_MS);
    runtime.set_member_cooldown(&cand.account_id, until);
    let account_id = cand.account_id.clone();
    let tool_id = cand.tool_id.clone();
    let detail = format!(
        "ERR_GATEWAY_ACCOUNT_COOLDOWN|{} / {reason}",
        chrono::DateTime::from_timestamp_millis(until)
            .map(|t| t.format("%Y-%m-%d %H:%M:%S UTC").to_string())
            .unwrap_or_else(|| "unknown".into()),
    );
    db_best_effort(db, "upstream_account_ban", move |db| {
        db.append_action_log_keyed(
            Some(&account_id),
            &tool_id,
            "upstream_account_ban",
            "failed",
            None,
            &detail,
            None,
            None,
        )
    })
    .await;
}

/// 429 的冷却时长。
///
/// 网页侧限流（豆包工作 / 码道这类把网页接口当 API 用的出口）恢复很快，
/// 用号池默认的 60s 会把一次瞬时 429 放大成「整池冷却 → 后续请求秒失败」的黑洞。
pub(super) fn rate_limit_cooldown_secs(
    pool: &AccountPool,
    tool_id: &str,
    is_session_cap: bool,
) -> u64 {
    if is_session_cap {
        return pool.cooldown_seconds.min(15);
    }
    match crate::providers::find(tool_id).and_then(|p| p.cooldown_cap_secs) {
        Some(cap) => pool.cooldown_seconds.min(cap),
        None => pool.cooldown_seconds,
    }
}

/// 全池冷却时的最大等待时长：在此之内宁可不报错、慢一点等账号恢复。
pub(super) const COOLDOWN_GRACE_MS: u64 = 15_000;

/// 记录会话亲和：容量 4096，超限时按插入顺序淘汰最早键，而不是全表清空——
/// 全清会把所有活跃会话的 Prompt Cache 亲和一次打掉，高峰期命中率雪崩。
pub(super) fn record_affinity_inner(g: &mut GatewayInner, key: String, account_id: String) {
    const AFFINITY_CAP: usize = 4096;
    if !g.session_affinity.contains_key(&key) && g.session_affinity.len() >= AFFINITY_CAP {
        while g.session_affinity.len() >= AFFINITY_CAP {
            match g.affinity_order.pop_front() {
                Some(oldest) => {
                    g.session_affinity.remove(&oldest);
                }
                None => break,
            }
        }
    }
    if g.session_affinity.insert(key.clone(), account_id).is_none() {
        g.affinity_order.push_back(key);
    }
}

/// 将会话亲和性键按调用方 Agent 隔离，避免多个 Agent 共享同一方案时
/// 无 session header 的默认会话互相串号。
pub(super) fn scoped_affinity_session_key(
    agent: Option<&str>,
    session_key: Option<&str>,
) -> String {
    let raw = session_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default");
    match agent.map(str::trim).filter(|s| !s.is_empty()) {
        Some(a) => format!("{a}::{raw}"),
        None => raw.to_string(),
    }
}

pub(super) fn record_session_affinity(
    runtime: &GatewayRuntime,
    pool: &AccountPool,
    effective_model: &str,
    session_key: Option<&str>,
    winner_account_id: &str,
) {
    if pool.affinity_mode != crate::domain::AffinityMode::Off {
        let aff_key = format!(
            "{}::{}::{}",
            pool.id,
            effective_model,
            session_key.unwrap_or("default")
        );
        let mut g = runtime.inner.lock().unwrap_or_else(|e| e.into_inner());
        record_affinity_inner(&mut g, aff_key, winner_account_id.to_string());
    }
}

/// 解释「请求的模型没有任何号池能接」的原因，产出可操作提示。
///
/// 默认文案 "No active pool matches requested model" 对用户毫无指导意义。真实场景里
/// 最常见的一种是：账号**已经进了号池**，但成员一个模型都没开放——号池成员的初始
/// `supported_models` 就是空的，等用户在「Agent 绑定 → 工具 → 勾选模型」里按工具
/// 勾选。此时若只说「没有匹配的号池」，用户会误以为是账号没加进池子，反复折腾账号。
pub(super) fn diagnose_unmatched_model(pools: &[AccountPool], raw_model: &str) -> String {
    let trimmed = raw_model.trim();
    // Hermes 的别名键先还原成 wire ID，提示里的工具/模型才对得上。
    let decoded = crate::domain::decode_hermes_model_key(trimmed);
    let trimmed = decoded.as_deref().unwrap_or(trimmed);
    let (tool_id, bare) = crate::domain::split_scoped_model_id(trimmed);
    let Some(tool_id) = tool_id else {
        return format!("ERR_GATEWAY_MODEL_NOT_AVAILABLE|{trimmed}");
    };
    let mut has_member = false;
    let mut has_member_with_models = false;
    for p in pools.iter().filter(|p| p.enabled) {
        for m in p.members.iter().filter(|m| m.tool_id == tool_id) {
            has_member = true;
            if m.enabled && !m.supported_models.is_empty() {
                has_member_with_models = true;
            }
        }
    }
    if has_member && !has_member_with_models {
        return format!("ERR_GATEWAY_MODEL_NOT_ENABLED|{tool_id} / {bare}");
    }
    if has_member {
        return format!("ERR_GATEWAY_MODEL_NOT_OPEN|{tool_id} / {bare}");
    }
    format!("ERR_GATEWAY_POOL_TOOL_NO_ACCOUNT|{tool_id} / {trimmed}")
}

/// 构造「请求的模型没有可用出口」的 404 响应体。
pub(super) fn unmatched_model_body(pools: &[AccountPool], raw_model: &str) -> String {
    let code = diagnose_unmatched_model(pools, raw_model);
    let msg = super::sse_frames::gateway_client_error_message(&code);
    json!({
        "error": {
            "message": msg,
            "type": "model_not_available",
            "error_code": code,
        },
        "message": msg,
        "hint": msg,
        "error_code": code,
    })
    .to_string()
}

/// 对外模型 ID 是否命中「厂商显示名/模型」形式。
///
/// API 厂商对客户端暴露的是显示名前缀（如 `书生/sage-s2.1-flash`），
/// 内部策略仍以 `api_custom_<hash>/<model>` 为键；这里负责把两种形式对齐。
pub(super) fn matches_display_prefixed_model(
    display_prefix: &str,
    bare_model: &str,
    requested: &str,
    pool_slug: &str,
) -> bool {
    requested == format!("{display_prefix}/{bare_model}")
        || requested == format!("{pool_slug}/{display_prefix}/{bare_model}")
}

pub(super) fn resolve_target_pool_and_model(
    pools: &[AccountPool],
    agent_id: Option<&AgentId>,
    raw_model: &str,
) -> Option<(AccountPool, String)> {
    let trimmed_raw = raw_model.trim();
    if let Some(found) = resolve_target_pool_and_model_exact(pools, agent_id, trimmed_raw) {
        return Some(found);
    }
    // Hermes Agent 的模型键把 `/` 编码成了别名分隔符（见 `encode_hermes_model_key`），
    // 精确解析失败时再还原成 wire ID 重试；仅限 Hermes（或调用方未带 Agent 上下文
    // 的兼容路径），避免其它客户端里恰好含 `::` 的字面模型 ID 被改写成别的策略。
    if !matches!(
        agent_id.and_then(AgentId::builtin),
        Some(TargetAgentId::Hermes) | None
    ) {
        return None;
    }
    let decoded = crate::domain::decode_hermes_model_key(trimmed_raw)?;
    resolve_target_pool_and_model_exact(pools, agent_id, &decoded)
}

fn resolve_target_pool_and_model_exact(
    pools: &[AccountPool],
    agent_id: Option<&AgentId>,
    raw_model: &str,
) -> Option<(AccountPool, String)> {
    let trimmed_raw = raw_model.trim();
    // 1. 优先精确匹配 `<tool_id>/<model_id>` 工具作用域策略
    if let (Some(tid), bare) = crate::domain::split_scoped_model_id(trimmed_raw) {
        for p in pools.iter().filter(|p| p.enabled) {
            if p.model_policies
                .iter()
                .any(|pol| pol.enabled && pol.model_id == trimmed_raw)
            {
                return Some((p.clone(), trimmed_raw.to_string()));
            }
            let has_tool_member = p.members.iter().any(|m| {
                m.enabled
                    && m.tool_id == tid
                    && m.supported_models.iter().any(|s| {
                        s == trimmed_raw || crate::domain::split_scoped_model_id(s).1 == bare
                    })
            });
            if has_tool_member
                && p.model_policies
                    .iter()
                    .any(|pol| pol.enabled && (pol.model_id == trimmed_raw || pol.model_id == bare))
            {
                return Some((p.clone(), trimmed_raw.to_string()));
            }
        }
    }
    // 1.5 对外模型 ID 用厂商显示名做前缀（API 厂商），先反查回内部 scoped 策略 id；
    //     必须在按池 slug 解包之前，否则 `书生/xxx` 会被当成池 slug 处理。
    //     放在精确 tool id 匹配之后：显示名由用户可改且不唯一，内部 id 命中必须优先。
    for p in pools.iter().filter(|p| p.enabled) {
        for pol in p.model_policies.iter().filter(|pol| pol.enabled) {
            let (scoped_tid, bare) = crate::domain::split_scoped_model_id(&pol.model_id);
            let Some(tid) = scoped_tid else { continue };
            if !crate::domain::is_api_provider_tool_id(tid) {
                continue;
            }
            if matches_display_prefixed_model(
                &crate::domain::tool_display_name(tid),
                bare,
                trimmed_raw,
                &p.slug,
            ) {
                return Some((p.clone(), pol.model_id.clone()));
            }
        }
    }
    // 2. 尝试解包 `<pool_slug>/<model_or_scoped_id>`
    if let Some((slug, model)) = trimmed_raw.split_once('/') {
        if let Some(p) = pools.iter().find(|p| p.slug == slug && p.enabled) {
            let disabled = p
                .model_policies
                .iter()
                .any(|pol| !pol.enabled && pol.model_id == model);
            if !disabled {
                return Some((p.clone(), model.to_string()));
            }
        }
    }
    // 3. Claude Desktop 伪装 ID `mythos-qwitch-*` 反向映射回池与模型
    if agent_id.and_then(AgentId::builtin) == Some(TargetAgentId::ClaudeDesktop) {
        for p in pools.iter().filter(|p| p.enabled) {
            for pol in &p.model_policies {
                if pol.enabled && pol.claude_alias_id.as_deref() == Some(trimmed_raw) {
                    return Some((p.clone(), pol.model_id.clone()));
                }
            }
        }
    }
    // 4. 按启用池顺序精确匹配 model_id
    for p in pools.iter().filter(|p| p.enabled) {
        if p.model_policies
            .iter()
            .any(|pol| pol.enabled && pol.model_id == trimmed_raw)
        {
            return Some((p.clone(), trimmed_raw.to_string()));
        }
    }
    None
}

#[cfg(test)]
mod hermes_alias_tests {
    use super::*;
    use crate::domain::{AffinityMode, PoolModelPolicy, PoolStrategy};

    fn pool_with_policies(slug: &str, model_ids: &[&str]) -> AccountPool {
        AccountPool {
            id: format!("pool-{slug}"),
            slug: slug.into(),
            name: "Pool".into(),
            description: String::new(),
            scene_tag: String::new(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::AutoCache,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: false,
            fallback_api_key_enabled: false,
            model_policies: model_ids
                .iter()
                .map(|id| PoolModelPolicy {
                    model_id: (*id).to_string(),
                    enabled: true,
                    fallback_model_id: None,
                    claude_alias_id: None,
                    default_thinking: None,
                })
                .collect(),
            members: vec![],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: String::new(),
        }
    }

    #[test]
    fn resolves_hermes_alias_model_keys_back_to_wire_ids() {
        let pools = vec![pool_with_policies(
            "coding-main",
            &[
                "workbuddy/deepseek-v4.1-flash",
                "workbuddy_ai/deepseek-v4.1-flash",
                "workbuddy/foo::bar",
            ],
        )];
        let (pool, model) = resolve_target_pool_and_model(
            &pools,
            Some(&AgentId::from(TargetAgentId::Hermes)),
            "workbuddy::deepseek-v4.1-flash",
        )
        .expect("alias resolves");
        assert_eq!(pool.slug, "coding-main");
        assert_eq!(model, "workbuddy/deepseek-v4.1-flash");

        let (_, other) = resolve_target_pool_and_model(
            &pools,
            Some(&AgentId::from(TargetAgentId::Hermes)),
            "workbuddy_ai::deepseek-v4.1-flash",
        )
        .expect("sibling subscription alias resolves");
        assert_eq!(other, "workbuddy_ai/deepseek-v4.1-flash");

        // 原始 wire ID 与本身含 `::` 的 ID 仍按原语义精确解析
        let (_, wire) = resolve_target_pool_and_model(
            &pools,
            Some(&AgentId::from(TargetAgentId::Hermes)),
            "workbuddy/deepseek-v4.1-flash",
        )
        .expect("wire id resolves");
        assert_eq!(wire, "workbuddy/deepseek-v4.1-flash");
        let (_, literal) = resolve_target_pool_and_model(
            &pools,
            Some(&AgentId::from(TargetAgentId::Hermes)),
            "workbuddy/foo::bar",
        )
        .expect("literal :: id resolves");
        assert_eq!(literal, "workbuddy/foo::bar");
    }

    #[test]
    fn resolves_pool_scoped_hermes_alias_and_decodes_in_diagnostics() {
        let pools = vec![pool_with_policies(
            "coding-main",
            &["workbuddy/deepseek-v4.1-flash"],
        )];
        let (pool, model) = resolve_target_pool_and_model(
            &pools,
            None,
            "coding-main::workbuddy::deepseek-v4.1-flash",
        )
        .expect("pool scoped alias resolves");
        assert_eq!(pool.slug, "coding-main");
        assert_eq!(model, "workbuddy/deepseek-v4.1-flash");

        let msg = diagnose_unmatched_model(&pools, "qoder_cn::deepseek-v4-pro");
        assert!(msg.contains("qoder_cn"), "{msg}");
        assert!(msg.contains("ERR_GATEWAY_POOL_TOOL_NO_ACCOUNT"), "{msg}");
    }

    #[test]
    fn hermes_alias_decode_only_applies_to_hermes_or_context_free_calls() {
        let pools = vec![pool_with_policies(
            "coding-main",
            &["workbuddy/deepseek-v4.1-flash"],
        )];
        assert!(resolve_target_pool_and_model(
            &pools,
            Some(&AgentId::from(TargetAgentId::Hermes)),
            "workbuddy::deepseek-v4.1-flash"
        )
        .is_some());
        assert!(
            resolve_target_pool_and_model(&pools, None, "workbuddy::deepseek-v4.1-flash").is_some()
        );
        // 其它 Agent 里字面含 `::` 的模型 ID 不得被改写成别的策略
        assert!(resolve_target_pool_and_model(
            &pools,
            Some(&AgentId::from(TargetAgentId::Opencode)),
            "workbuddy::deepseek-v4.1-flash"
        )
        .is_none());
    }
}

#[cfg(test)]
mod affinity_scope_tests {
    use super::scoped_affinity_session_key;

    #[test]
    fn shared_plan_isolates_default_sessions_across_agents() {
        let claude_key = scoped_affinity_session_key(Some("claude_desktop"), None);
        let codex_key = scoped_affinity_session_key(Some("codex_desktop"), None);
        assert_ne!(claude_key, codex_key);
        assert_eq!(claude_key, "claude_desktop::default");
        assert_eq!(codex_key, "codex_desktop::default");

        let explicit = scoped_affinity_session_key(Some("dsh"), Some("conv-42"));
        assert_eq!(explicit, "dsh::conv-42");
        assert_eq!(scoped_affinity_session_key(None, None), "default");
    }

    /// 回归（P1-2）：内置入口插件 claude_code / minimax_code 与外部入口同样参与亲和隔离，
    /// 不得退化成无前缀的 `default` 键而与其它入口共享会话亲和。
    #[test]
    fn affinity_key_isolates_builtin_ingress_plugins_and_external_agents() {
        let claude_code = scoped_affinity_session_key(Some("claude_code"), None);
        let minimax_code = scoped_affinity_session_key(Some("minimax_code"), None);
        let external = scoped_affinity_session_key(Some("qoder_ingress"), None);
        assert_eq!(claude_code, "claude_code::default");
        assert_eq!(minimax_code, "minimax_code::default");
        assert_eq!(external, "qoder_ingress::default");
        assert_ne!(claude_code, "default");
        assert_ne!(claude_code, minimax_code);
        assert_ne!(minimax_code, external);
    }
}
