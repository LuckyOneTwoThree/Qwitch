use std::collections::{HashMap, HashSet};

use crate::domain::{
    AccountPool, AffinityMode, MemberTier, PoolMember, PoolStrategy, RoutingAttempt,
    RoutingAttemptOutcome, WireProtocolKind,
};

#[derive(Debug, Clone)]
pub struct RequestFeatures {
    pub has_tools: bool,
    pub has_images: bool,
    pub stream: bool,
    pub incoming_protocol: WireProtocolKind,
}

impl Default for RequestFeatures {
    fn default() -> Self {
        Self {
            has_tools: false,
            has_images: false,
            stream: false,
            incoming_protocol: WireProtocolKind::OpenaiChat,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SchedulePlan {
    pub effective_model: String,
    pub used_explicit_fallback: bool,
    pub cache_affinity_hit: bool,
    pub candidates: Vec<PoolMember>,
    pub skipped_attempts: Vec<RoutingAttempt>,
    pub diagnostic_reason: Option<String>,
}

fn sort_members_in_tier(
    mut tier_members: Vec<PoolMember>,
    strategy: PoolStrategy,
    today_requests: u64,
) -> Vec<PoolMember> {
    tier_members.sort_by_key(|m| m.priority);
    if tier_members.len() <= 1 {
        return tier_members;
    }

    match strategy {
        PoolStrategy::QuotaFirst => {
            // 跨工具严守编排顺位（不盲比异构百分比），仅同工具内按剩余水位降序择优
            let mut first_prio_by_tool: HashMap<String, usize> = HashMap::new();
            for m in &tier_members {
                first_prio_by_tool
                    .entry(m.tool_id.clone())
                    .or_insert(m.priority);
            }
            tier_members.sort_by(|a, b| {
                if a.tool_id == b.tool_id {
                    b.quota_sort_value
                        .total_cmp(&a.quota_sort_value)
                        .then_with(|| b.quota_percent.cmp(&a.quota_percent))
                        .then_with(|| a.priority.cmp(&b.priority))
                } else {
                    let pa = first_prio_by_tool
                        .get(&a.tool_id)
                        .copied()
                        .unwrap_or(a.priority);
                    let pb = first_prio_by_tool
                        .get(&b.tool_id)
                        .copied()
                        .unwrap_or(b.priority);
                    pa.cmp(&pb).then_with(|| a.tool_id.cmp(&b.tool_id))
                }
            });
            tier_members
        }
        PoolStrategy::RoundRobin => {
            let offset = (today_requests as usize) % tier_members.len();
            tier_members.rotate_left(offset);
            tier_members
        }
        PoolStrategy::Drain | PoolStrategy::Order => tier_members,
    }
}

/// 「兜底 API Key」成员判定。
///
/// 路由（`collect_for_model`）与可用性估算（`next_available_at`）必须共用同一口径：
/// 历史实现两侧各写一份，`next_available_at` 曾把**所有** T3Fallback 成员都排除，
/// 而路由只排除 `custom_api_key` 与 API 厂商的 T3 —— 用户手动把订阅账号设为 T3 时，
/// 会出现「路由实际会用它，可用性却报告池子不可用」的分裂。
fn is_fallback_api_key_member(m: &PoolMember) -> bool {
    // 与 `domain::api_providers::is_fallback_api_key_member` 保持同一口径：
    // 旧迁移的 custom_api_key 永远算兜底；api_* 厂商账号默认是 T1 平权的常规上游
    // （用户主动添加的上游），只有用户主动把它降到 T3 时才算兜底 Key。
    crate::domain::is_fallback_api_key_member(&m.tool_id, m.tier)
}

/// 运行期「账号 × 模型」冷却键：某账号的某个模型触发限流（如每日模型额度用尽）时，
/// 只冷却该模型，不连带同账号下仍有额度的其它模型。
pub(crate) fn model_cooldown_key(account_id: &str, model_id: &str) -> String {
    let (_, bare) = crate::domain::split_scoped_model_id(model_id);
    format!("{account_id}::model::{}", bare.trim().to_ascii_lowercase())
}

/// 成员对目标模型的有效冷却截止时间：整号冷却、模型级冷却与成员自带冷却取最大值。
pub(crate) fn effective_member_cooldown(
    cooldowns: &HashMap<String, i64>,
    account_id: &str,
    model_id: &str,
    member_cool: Option<i64>,
) -> Option<i64> {
    [
        cooldowns.get(account_id).copied(),
        cooldowns
            .get(&model_cooldown_key(account_id, model_id))
            .copied(),
        member_cool,
    ]
    .into_iter()
    .flatten()
    .max()
}

/// 判断两个模型 ID 是否指向同一模型（兼容 `tool_id/model` 与裸 `model` 写法，不跨不同厂商作用域匹配）。
pub(crate) fn model_ids_equivalent(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let (sa, ba) = crate::domain::split_scoped_model_id(a);
    let (sb, bb) = crate::domain::split_scoped_model_id(b);
    ba == bb && (sa.is_none() || sb.is_none() || sa == sb)
}

/// 判断号池成员是否匹配目标模型（兼容 `tool_id/model` 作用域前缀）。
pub fn member_matches_model(m: &PoolMember, target_model: &str) -> bool {
    let (scoped_tid, bare_target) = crate::domain::split_scoped_model_id(target_model);
    if let Some(tid) = scoped_tid {
        if m.tool_id != tid {
            return false;
        }
    }
    m.supported_models
        .iter()
        .any(|id| id == target_model || crate::domain::split_scoped_model_id(id).1 == bare_target)
}

fn collect_for_model(
    pool: &AccountPool,
    target_model: &str,
    cooldowns: &HashMap<String, i64>,
    now_ms: i64,
    features: Option<&RequestFeatures>,
    running_clients: Option<&HashSet<String>>,
    skipped_attempts: &mut Vec<RoutingAttempt>,
) -> Vec<PoolMember> {
    let mut t1 = Vec::new();
    let mut t2 = Vec::new();
    let mut t3 = Vec::new();

    for m in &pool.members {
        if !member_matches_model(m, target_model) {
            continue;
        }
        if !m.enabled {
            continue;
        }
        if !crate::plugins::registry::global_is_plugin_enabled(&m.tool_id) {
            continue;
        }
        if is_fallback_api_key_member(m) && !pool.fallback_api_key_enabled {
            continue;
        }
        if matches!(
            m.account_status.as_deref(),
            Some("risk_paused") | Some("expired") | Some("disabled")
        ) {
            continue;
        }
        // 码道有专用签名上游，只读凭据同样可被调度（不再跳过）
        let runtime_cool =
            effective_member_cooldown(cooldowns, &m.account_id, target_model, m.cooldown_until_ms);
        if runtime_cool.is_some_and(|until| until > now_ms) {
            continue;
        }
        // 「跳过桌面端活跃账号」是为切号流程准备的：仅当对应桌面端进程正在运行时，
        // 才避让当前挂载账号，避免客户端未启动时把唯一可用账号误判跳过。
        // 具备 `concurrent_with_desktop_client` 能力的出口支持与桌面端并行请求而不互踢。
        let desktop_client_running = running_clients
            .map(|set| set.contains(&m.tool_id))
            .unwrap_or(true);
        if pool.skip_active_client_account
            && m.is_active_on_client.unwrap_or(false)
            && desktop_client_running
            && !crate::plugins::registry::global_egress_concurrent_with_desktop_client(&m.tool_id)
        {
            skipped_attempts.push(RoutingAttempt {
                account_label: m.label.clone(),
                tool_id: m.tool_id.clone(),
                model: target_model.to_string(),
                tier: Some(m.tier),
                outcome: RoutingAttemptOutcome::SkippedActive,
                latency_ms: Some(1),
                detail: "ERR_GATEWAY_DESKTOP_ACTIVE_SKIP".into(),
            });
            continue;
        }
        if let Some(req_feat) = features {
            if req_feat.has_tools {
                if let Some(profile) = crate::plugins::registry::global_egress_profile(&m.tool_id) {
                    if !profile.provides.tools {
                        skipped_attempts.push(RoutingAttempt {
                            account_label: m.label.clone(),
                            tool_id: m.tool_id.clone(),
                            model: target_model.to_string(),
                            tier: Some(m.tier),
                            outcome: RoutingAttemptOutcome::SkippedIncompatible,
                            latency_ms: Some(0),
                            detail: format!("ERR_GATEWAY_TOOLS_UNSUPPORTED|{}", m.tool_id),
                        });
                        continue;
                    }
                }
            }
            if req_feat.has_images && !member_supports_vision(&m.tool_id) {
                skipped_attempts.push(RoutingAttempt {
                    account_label: m.label.clone(),
                    tool_id: m.tool_id.clone(),
                    model: target_model.to_string(),
                    tier: Some(m.tier),
                    outcome: RoutingAttemptOutcome::SkippedIncompatible,
                    latency_ms: Some(0),
                    detail: format!("ERR_GATEWAY_VISION_UNSUPPORTED|{}", m.tool_id),
                });
                continue;
            }
        }
        match m.tier {
            MemberTier::T1Primary => t1.push(m.clone()),
            MemberTier::T2Backup => t2.push(m.clone()),
            MemberTier::T3Fallback => t3.push(m.clone()),
        }
    }

    let mut out = sort_members_in_tier(t1, pool.strategy, pool.today_requests);
    out.extend(sort_members_in_tier(t2, pool.strategy, pool.today_requests));
    out.extend(sort_members_in_tier(t3, pool.strategy, pool.today_requests));
    out
}

pub fn select_candidates_for_request(
    pool: &AccountPool,
    requested_model: &str,
    session_key: Option<&str>,
    cooldowns: &HashMap<String, i64>,
    affinity_map: &HashMap<String, String>,
    now_ms: i64,
) -> SchedulePlan {
    select_candidates_for_request_with_features(
        pool,
        requested_model,
        session_key,
        cooldowns,
        affinity_map,
        now_ms,
        None,
    )
}

pub fn select_candidates_for_request_with_features(
    pool: &AccountPool,
    requested_model: &str,
    session_key: Option<&str>,
    cooldowns: &HashMap<String, i64>,
    affinity_map: &HashMap<String, String>,
    now_ms: i64,
    features: Option<&RequestFeatures>,
) -> SchedulePlan {
    select_candidates_for_request_with_context(
        pool,
        requested_model,
        session_key,
        cooldowns,
        affinity_map,
        now_ms,
        features,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
/// 按精确模型 ID 或无作用域裸模型名查找模型策略（兼容 `tool_id/model` 与无前缀 `model` 两种写法）。
///
/// 回退时**只**匹配未带厂商前缀的策略，禁止把 `other_tool/bare` 的禁用或 fallback
/// 策略泄露到当前厂商同名模型上。
pub fn find_model_policy<'a>(
    pool: &'a AccountPool,
    model_id: &str,
) -> Option<&'a crate::domain::PoolModelPolicy> {
    if let Some(exact) = pool.model_policies.iter().find(|p| p.model_id == model_id) {
        return Some(exact);
    }
    let (_, bare) = crate::domain::split_scoped_model_id(model_id);
    pool.model_policies.iter().find(|p| p.model_id == bare)
}

#[allow(clippy::too_many_arguments)]
pub fn select_candidates_for_request_with_context(
    pool: &AccountPool,
    requested_model: &str,
    session_key: Option<&str>,
    cooldowns: &HashMap<String, i64>,
    affinity_map: &HashMap<String, String>,
    now_ms: i64,
    features: Option<&RequestFeatures>,
    running_clients: Option<&HashSet<String>>,
) -> SchedulePlan {
    select_candidates_for_request_with_override(
        pool,
        requested_model,
        session_key,
        cooldowns,
        affinity_map,
        now_ms,
        features,
        running_clients,
        None,
    )
}

/// 复用 `collect_for_model` 的完整硬过滤，返回同模型当前可用候选（排除指定账号）。
/// 保证驾驶舱快捷切换列表与网关实际调度口径 100% 一致。
pub fn collect_same_model_alternatives(
    pool: &AccountPool,
    model_id: &str,
    exclude_account_id: &str,
    cooldowns: &HashMap<String, i64>,
    now_ms: i64,
    running_clients: Option<&HashSet<String>>,
) -> Vec<PoolMember> {
    let mut skipped = Vec::new();
    collect_for_model(
        pool,
        model_id,
        cooldowns,
        now_ms,
        None,
        running_clients,
        &mut skipped,
    )
    .into_iter()
    .filter(|m| m.account_id != exclude_account_id)
    .collect()
}

#[allow(clippy::too_many_arguments)]
pub fn select_candidates_for_request_with_override(
    pool: &AccountPool,
    requested_model: &str,
    session_key: Option<&str>,
    cooldowns: &HashMap<String, i64>,
    affinity_map: &HashMap<String, String>,
    now_ms: i64,
    features: Option<&RequestFeatures>,
    running_clients: Option<&HashSet<String>>,
    manual_override_account_id: Option<&str>,
) -> SchedulePlan {
    let mut skipped_attempts = Vec::new();
    let policy = find_model_policy(pool, requested_model);
    if policy.is_some_and(|p| !p.enabled) {
        return SchedulePlan {
            effective_model: requested_model.to_string(),
            used_explicit_fallback: false,
            cache_affinity_hit: false,
            candidates: Vec::new(),
            skipped_attempts,
            diagnostic_reason: Some(format!("ERR_GATEWAY_MODEL_DISABLED|{requested_model}")),
        };
    }
    let mut effective_model = requested_model.to_string();
    let mut candidates = collect_for_model(
        pool,
        &effective_model,
        cooldowns,
        now_ms,
        features,
        running_clients,
        &mut skipped_attempts,
    );
    let mut used_explicit_fallback = false;

    // 降级模型本身被用户在模型策略里禁用时，不能再拿它兜底。
    //
    // 主模型的 `enabled=0` 是在上面判掉的，但降级模型走的是另一条路径：
    // 旧实现直接 `collect_for_model(fb)`，完全不看 fb 自己有没有被禁用 →
    // 用户明明在「模型策略」里关掉了这个模型，请求还是照样落到它身上
    // （与「已禁用模型被静默复活」是同一类缺陷）。
    let fallback_model_disabled =
        |fb: &str| find_model_policy(pool, fb).is_some_and(|p| !p.enabled);

    if candidates.is_empty() {
        if let Some(fb) = policy.and_then(|p| p.fallback_model_id.as_deref()) {
            if !fallback_model_disabled(fb) {
                let mut fb_skipped = Vec::new();
                let fb_candidates = collect_for_model(
                    pool,
                    fb,
                    cooldowns,
                    now_ms,
                    features,
                    running_clients,
                    &mut fb_skipped,
                );
                if !fb_candidates.is_empty() {
                    used_explicit_fallback = true;
                    effective_model = fb.to_string();
                    candidates = fb_candidates;
                    skipped_attempts.extend(fb_skipped);
                }
            }
        }
    }

    let mut cache_affinity_hit = false;
    if pool.affinity_mode != AffinityMode::Off && !candidates.is_empty() {
        let aff_key = format!(
            "{}::{}::{}",
            pool.id,
            effective_model,
            session_key.unwrap_or("default")
        );
        if let Some(sticky_id) = affinity_map.get(&aff_key) {
            if let Some(idx) = candidates.iter().position(|c| &c.account_id == sticky_id) {
                cache_affinity_hit = true;
                if idx > 0 {
                    let chosen = candidates.remove(idx);
                    candidates.insert(0, chosen);
                }
            }
        }
    }

    // 运行期手动 Override 仅在全部硬过滤完成后置顶，优先级高于 session_affinity 与 PoolStrategy；
    // 若锁定账号自身已失效，自动回退常规排序而不绕过硬过滤或跨模型降级。
    // 显式降级到 fallback 模型时不沿用原模型的 override（调用方按 effective_model 另行匹配）。
    if !used_explicit_fallback {
        if let Some(pinned_id) = manual_override_account_id {
            if let Some(idx) = candidates.iter().position(|c| c.account_id == pinned_id) {
                if idx > 0 {
                    let chosen = candidates.remove(idx);
                    candidates.insert(0, chosen);
                }
                cache_affinity_hit = false;
            }
        }
    }

    let diagnostic_reason = if candidates.is_empty() {
        Some(match policy.and_then(|p| p.fallback_model_id.as_deref()) {
            Some(fb) if fallback_model_disabled(fb) => {
                format!("ERR_GATEWAY_FALLBACK_DISABLED|{requested_model} -> {fb}")
            }
            Some(fb) => {
                format!("ERR_GATEWAY_BOTH_NO_ACCOUNT|{requested_model} / {fb}")
            }
            None => {
                if !skipped_attempts.is_empty()
                    && skipped_attempts
                        .iter()
                        .all(|a| a.outcome == RoutingAttemptOutcome::SkippedActive)
                {
                    format!("ERR_GATEWAY_STRICT_ACTIVE_SKIP|{requested_model}")
                } else if !skipped_attempts.is_empty()
                    && skipped_attempts
                        .iter()
                        .all(|a| a.outcome == RoutingAttemptOutcome::SkippedIncompatible)
                {
                    format!("ERR_GATEWAY_STRICT_CAPABILITY|{requested_model}")
                } else {
                    format!("ERR_GATEWAY_STRICT_NO_CANDIDATE|{requested_model}")
                }
            }
        })
    } else {
        None
    };

    SchedulePlan {
        effective_model,
        used_explicit_fallback,
        cache_affinity_hit,
        candidates,
        skipped_attempts,
        diagnostic_reason,
    }
}

/// 本次请求（含显式降级模型）候选账号里「最早恢复可用」的时间戳。
///
/// 只用于判冷却：当池内账号全都还在冷却时，调用方可以等一小段时间而不是
/// 直接把请求判死——Agent 客户端把 5xx/503 当致命错误，会把「再等 8 秒就好」
/// 变成一次可见的报错。这里刻意只做宽松匹配（不看活跃客户端避让 / 能力护栏），
/// 因为那些是配置问题，等多久都不会自愈。
pub fn next_available_at(
    pool: &AccountPool,
    requested_model: &str,
    cooldowns: &HashMap<String, i64>,
    now_ms: i64,
) -> Option<i64> {
    next_available_at_with_context(pool, requested_model, cooldowns, now_ms, false, false, None)
}

/// 判断出口成员是否支持图像输入（与入口插件 `exposed_model_supports_vision` 口径一致）。
pub(crate) fn member_supports_vision(tool_id: &str) -> bool {
    let canonical = crate::providers::canonical_id(tool_id);
    if matches!(canonical, "trae_cn" | "qoder_cn" | "doubaowork") {
        return false;
    }
    let is_builtin_or_api =
        tool_id.starts_with("api_") || crate::providers::all().iter().any(|p| p.id == canonical);
    if !is_builtin_or_api {
        if let Some(profile) = crate::plugins::registry::global_egress_profile(tool_id) {
            return profile.provides.vision;
        }
    }
    true
}

/// 同 [`next_available_at`]，但过滤掉因客户端在线而被防冲突跳过的账号以及不兼容当前
/// 工具调用/视觉能力的账号，避免混合池在其余可用账号均处于冷却时放弃等待/退避。
pub fn next_available_at_with_context(
    pool: &AccountPool,
    requested_model: &str,
    cooldowns: &HashMap<String, i64>,
    now_ms: i64,
    requires_tools: bool,
    requires_images: bool,
    running_clients: Option<&std::collections::HashSet<String>>,
) -> Option<i64> {
    let policy = find_model_policy(pool, requested_model);
    if policy.is_some_and(|p| !p.enabled) {
        return None;
    }
    let mut targets: Vec<String> = vec![requested_model.to_string()];
    if let Some(fb) = policy.and_then(|p| p.fallback_model_id.as_deref()) {
        if !find_model_policy(pool, fb).is_some_and(|p| !p.enabled) {
            targets.push(fb.to_string());
        }
    }

    let mut earliest: Option<i64> = None;
    for m in &pool.members {
        if matches!(
            m.account_status.as_deref(),
            Some("risk_paused") | Some("expired") | Some("disabled")
        ) {
            continue;
        }
        if !crate::plugins::registry::global_is_plugin_enabled(&m.tool_id) {
            continue;
        }
        if !pool.fallback_api_key_enabled && is_fallback_api_key_member(m) {
            continue;
        }
        let desktop_client_running = running_clients
            .map(|set| set.contains(&m.tool_id))
            .unwrap_or(true);
        if pool.skip_active_client_account
            && m.is_active_on_client.unwrap_or(false)
            && desktop_client_running
            && !crate::plugins::registry::global_egress_concurrent_with_desktop_client(&m.tool_id)
        {
            continue;
        }
        if requires_tools
            && crate::plugins::registry::global_egress_profile(&m.tool_id)
                .is_some_and(|p| !p.provides.tools)
        {
            continue;
        }
        if requires_images && !member_supports_vision(&m.tool_id) {
            continue;
        }
        let matched_target = targets.iter().find(|t| {
            let (scoped, bare_t) = crate::domain::split_scoped_model_id(t);
            let scoped_ok = scoped.is_none_or(|tid| tid == m.tool_id);
            scoped_ok
                && m.supported_models
                    .iter()
                    .any(|s| s == *t || crate::domain::split_scoped_model_id(s).1 == bare_t)
        });
        // `enabled == false` 是用户显式关掉的，不算「等一会儿就好」；
        // 但 `enabled == true` 且只在冷却的成员才是我们要等的那一个。
        let Some(matched_target) = matched_target.filter(|_| m.enabled) else {
            continue;
        };
        let until = effective_member_cooldown(
            cooldowns,
            &m.account_id,
            matched_target,
            m.cooldown_until_ms,
        );
        match until {
            // 还有成员是热的：说明请求被别的原因挡住（配置护栏等），等冷却没用
            Some(u) if u <= now_ms => return None,
            None => return None,
            Some(u) => earliest = Some(earliest.map_or(u, |cur: i64| cur.min(u))),
        }
    }
    earliest
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{PoolModelPolicy, UpstreamChannel};

    #[test]
    fn model_scoped_cooldown_only_blocks_that_model_on_the_account() {
        let mut cooldowns: HashMap<String, i64> = HashMap::new();
        cooldowns.insert(model_cooldown_key("acc-1", "workbuddy/deepseek-v4"), 9_000);
        assert_eq!(
            effective_member_cooldown(&cooldowns, "acc-1", "deepseek-v4", None),
            Some(9_000)
        );
        assert_eq!(
            effective_member_cooldown(&cooldowns, "acc-1", "glm-5", None),
            None
        );
        assert_eq!(
            effective_member_cooldown(&cooldowns, "acc-2", "deepseek-v4", None),
            None
        );
        cooldowns.insert("acc-1".into(), 12_000);
        assert_eq!(
            effective_member_cooldown(&cooldowns, "acc-1", "glm-5", Some(5_000)),
            Some(12_000)
        );
    }

    fn make_member(
        id: &str,
        tool_id: &str,
        tier: MemberTier,
        priority: usize,
        quota_percent: u8,
        models: &[&str],
    ) -> PoolMember {
        PoolMember {
            id: id.into(),
            account_id: id.into(),
            tool_id: tool_id.into(),
            label: id.into(),
            uid_masked: "u***1".into(),
            supported_models: models.iter().map(|s| (*s).into()).collect(),
            tier,
            channel: UpstreamChannel::OpencodeBridge,
            enabled: true,
            priority,
            quota_percent,
            quota_text: "".into(),
            quota_sort_value: quota_percent as f64,
            cooldown_until_ms: None,
            is_active_on_client: Some(false),
            account_status: Some("active".into()),
            code_arts_mode: None,
            last_latency_ms: Some(400),
        }
    }

    #[test]
    fn respects_tier_order_and_compares_quota_only_within_same_tool() {
        let pool = AccountPool {
            id: "p1".into(),
            slug: "p1".into(),
            name: "测试池".into(),
            description: "".into(),
            scene_tag: "Coding".into(),
            enabled: true,
            strategy: PoolStrategy::QuotaFirst,
            affinity_mode: AffinityMode::AutoCache,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: true,
            model_policies: vec![PoolModelPolicy {
                model_id: "claude-sonnet-4.6".into(),
                enabled: true,
                fallback_model_id: None,
                claude_alias_id: None,
                default_thinking: None,
            }],
            members: vec![
                // T1 WorkBuddy low quota comes first in priority, Trae high quota in T1, WorkBuddy higher quota #3
                make_member(
                    "wb-low",
                    "workbuddy",
                    MemberTier::T1Primary,
                    1,
                    30,
                    &["claude-sonnet-4.6"],
                ),
                make_member(
                    "trae-high",
                    "trae_cn",
                    MemberTier::T1Primary,
                    2,
                    99,
                    &["claude-sonnet-4.6"],
                ),
                make_member(
                    "wb-high",
                    "workbuddy",
                    MemberTier::T1Primary,
                    3,
                    85,
                    &["claude-sonnet-4.6"],
                ),
                make_member(
                    "api-key",
                    "custom_api_key",
                    MemberTier::T3Fallback,
                    4,
                    100,
                    &["claude-sonnet-4.6"],
                ),
            ],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "".into(),
        };

        let plan = select_candidates_for_request(
            &pool,
            "claude-sonnet-4.6",
            None,
            &HashMap::new(),
            &HashMap::new(),
            1000,
        );
        let order: Vec<&str> = plan
            .candidates
            .iter()
            .map(|c| c.account_id.as_str())
            .collect();
        // WorkBuddy stays ahead of Trae per tool priority (#1), while inside WorkBuddy wb-high (85%) beats wb-low (30%)!
        // API Key stays strictly at T3!
        assert_eq!(order, vec!["wb-high", "wb-low", "trae-high", "api-key"]);
    }

    #[test]
    fn enforces_strict_model_lock_unless_explicit_fallback_exists() {
        let mut pool = AccountPool {
            id: "p1".into(),
            slug: "p1".into(),
            name: "锁模测试".into(),
            description: "".into(),
            scene_tag: "Coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Off,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: vec![
                PoolModelPolicy {
                    model_id: "claude-opus-4.6".into(),
                    enabled: true,
                    fallback_model_id: None,
                    claude_alias_id: None,
                    default_thinking: None,
                },
                PoolModelPolicy {
                    model_id: "claude-sonnet-4.6".into(),
                    enabled: true,
                    fallback_model_id: None,
                    claude_alias_id: None,
                    default_thinking: None,
                },
            ],
            members: vec![
                make_member(
                    "opus-acc",
                    "workbuddy",
                    MemberTier::T1Primary,
                    1,
                    50,
                    &["claude-opus-4.6"],
                ),
                make_member(
                    "sonnet-acc",
                    "workbuddy",
                    MemberTier::T1Primary,
                    2,
                    90,
                    &["claude-sonnet-4.6"],
                ),
            ],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "".into(),
        };

        let mut cooldowns = HashMap::new();
        cooldowns.insert("opus-acc".into(), 999_999);

        let strict_plan = select_candidates_for_request(
            &pool,
            "claude-opus-4.6",
            None,
            &cooldowns,
            &HashMap::new(),
            1000,
        );
        assert!(strict_plan.candidates.is_empty());
        assert!(strict_plan
            .diagnostic_reason
            .unwrap()
            .starts_with("ERR_GATEWAY_STRICT_NO_CANDIDATE"));

        // 配置显式降级后才允许fallback
        pool.model_policies[0].fallback_model_id = Some("claude-sonnet-4.6".into());
        let fb_plan = select_candidates_for_request(
            &pool,
            "claude-opus-4.6",
            None,
            &cooldowns,
            &HashMap::new(),
            1000,
        );
        assert!(fb_plan.used_explicit_fallback);
        assert_eq!(fb_plan.effective_model, "claude-sonnet-4.6");
        assert_eq!(fb_plan.candidates[0].account_id, "sonnet-acc");
    }

    /// 降级模型本身被用户在「模型策略」里禁用时，不能再拿它兜底。
    ///
    /// 回归：主模型的 `enabled=0` 一直是判掉的，但降级模型走的是另一条路径，
    /// 旧实现直接 `collect_for_model(fb)`、完全不看 fb 自己有没有被禁用 →
    /// 用户明明关掉了这个模型，请求还是照样落到它身上。
    #[test]
    fn disabled_fallback_model_is_not_used_as_fallback() {
        let mut pool = AccountPool {
            id: "p1".into(),
            slug: "p1".into(),
            name: "降级禁用测试".into(),
            description: "".into(),
            scene_tag: "Coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Off,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: vec![
                PoolModelPolicy {
                    model_id: "claude-opus-4.6".into(),
                    enabled: true,
                    fallback_model_id: None,
                    claude_alias_id: None,
                    default_thinking: None,
                },
                PoolModelPolicy {
                    model_id: "claude-sonnet-4.6".into(),
                    enabled: true,
                    fallback_model_id: None,
                    claude_alias_id: None,
                    default_thinking: None,
                },
            ],
            members: vec![
                make_member(
                    "opus-acc",
                    "workbuddy",
                    MemberTier::T1Primary,
                    1,
                    50,
                    &["claude-opus-4.6"],
                ),
                make_member(
                    "sonnet-acc",
                    "workbuddy",
                    MemberTier::T1Primary,
                    2,
                    90,
                    &["claude-sonnet-4.6"],
                ),
            ],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "".into(),
        };

        let mut cooldowns = HashMap::new();
        cooldowns.insert("opus-acc".into(), 999_999);

        // 配置显式降级
        pool.model_policies[0].fallback_model_id = Some("claude-sonnet-4.6".into());
        // 但降级模型本身已被用户禁用
        pool.model_policies[1].enabled = false;

        let plan = select_candidates_for_request(
            &pool,
            "claude-opus-4.6",
            None,
            &cooldowns,
            &HashMap::new(),
            1000,
        );
        assert!(
            plan.candidates.is_empty(),
            "被禁用的降级模型不能被拿来兜底: {:?}",
            plan.candidates
                .iter()
                .map(|c| c.account_id.clone())
                .collect::<Vec<_>>()
        );
        assert!(!plan.used_explicit_fallback);
        assert!(
            plan.diagnostic_reason
                .unwrap()
                .contains("ERR_GATEWAY_FALLBACK_DISABLED"),
            "诊断要指出降级模型被禁用"
        );

        // 把降级模型重新启用 → 兜底恢复可用
        pool.model_policies[1].enabled = true;
        let ok_plan = select_candidates_for_request(
            &pool,
            "claude-opus-4.6",
            None,
            &cooldowns,
            &HashMap::new(),
            1000,
        );
        assert!(ok_plan.used_explicit_fallback);
        assert_eq!(ok_plan.candidates[0].account_id, "sonnet-acc");
    }

    #[test]
    fn scoped_request_filters_strictly_within_target_tool_accounts() {
        let pool = AccountPool {
            id: "pool-agent-codex_desktop".into(),
            slug: "codex_desktop".into(),
            name: "Codex 专属".into(),
            description: "".into(),
            scene_tag: "Agent".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::AutoCache,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: vec![PoolModelPolicy {
                model_id: "qoder_cn/deepseek-v4-pro".into(),
                enabled: true,
                fallback_model_id: None,
                claude_alias_id: None,
                default_thinking: None,
            }],
            members: vec![
                make_member(
                    "wb-1",
                    "workbuddy",
                    MemberTier::T1Primary,
                    1,
                    95,
                    &["deepseek-v4-pro"],
                ),
                make_member(
                    "qd-1",
                    "qoder_cn",
                    MemberTier::T1Primary,
                    2,
                    40,
                    &["deepseek-v4-pro"],
                ),
                make_member(
                    "qd-2",
                    "qoder_cn",
                    MemberTier::T1Primary,
                    3,
                    75,
                    &["deepseek-v4-pro"],
                ),
            ],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "".into(),
        };

        let plan = select_candidates_for_request(
            &pool,
            "qoder_cn/deepseek-v4-pro",
            None,
            &HashMap::new(),
            &HashMap::new(),
            1000,
        );
        let ids: Vec<&str> = plan
            .candidates
            .iter()
            .map(|c| c.account_id.as_str())
            .collect();
        assert_eq!(ids, vec!["qd-1", "qd-2"]);
    }

    /// 回归：码道只读凭据 + 桌面端活跃，两个历史护栏都不能把它排掉，
    /// 否则请求会直接 503「所属账号当前均处于冷却、禁用」。
    #[test]
    fn codearts_readonly_active_on_client_is_still_schedulable() {
        let mut member = make_member(
            "ca-1",
            "codearts",
            MemberTier::T1Primary,
            1,
            80,
            &["codearts/deepseek-v4.1-flash-1017"],
        );
        member.is_active_on_client = Some(true);
        member.code_arts_mode = Some(crate::domain::CodeArtsAuthMode::ClientReadonly);

        let pool = AccountPool {
            id: "p-codearts".into(),
            slug: "p-codearts".into(),
            name: "码道池".into(),
            description: String::new(),
            scene_tag: "Coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Off,
            skip_active_client_account: true,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: Vec::new(),
            members: vec![member],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: String::new(),
        };

        let plan = select_candidates_for_request(
            &pool,
            "codearts/deepseek-v4.1-flash-1017",
            None,
            &HashMap::new(),
            &HashMap::new(),
            1_000,
        );
        assert_eq!(
            plan.candidates.len(),
            1,
            "码道必须可被调度：{:?}",
            plan.diagnostic_reason
        );
        assert_eq!(plan.candidates[0].account_id, "ca-1");
    }

    /// 对照：非码道工具仍然遵守「跳过桌面端活跃账号」护栏。
    #[test]
    fn active_on_client_still_skips_other_tools() {
        let mut member = make_member(
            "wb-1",
            "workbuddy",
            MemberTier::T1Primary,
            1,
            80,
            &["claude-sonnet-4.6"],
        );
        member.is_active_on_client = Some(true);
        let pool = AccountPool {
            id: "p-wb".into(),
            slug: "p-wb".into(),
            name: "WB".into(),
            description: String::new(),
            scene_tag: "Coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Off,
            skip_active_client_account: true,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: Vec::new(),
            members: vec![member],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: String::new(),
        };
        let plan = select_candidates_for_request(
            &pool,
            "claude-sonnet-4.6",
            None,
            &HashMap::new(),
            &HashMap::new(),
            1_000,
        );
        assert!(plan.candidates.is_empty(), "桌面端活跃的普通账号仍应被跳过");
        assert!(
            plan.diagnostic_reason
                .as_deref()
                .unwrap_or("")
                .contains("ERR_GATEWAY_STRICT_ACTIVE_SKIP"),
            "被活跃护栏跳过时应给出准确诊断：{:?}",
            plan.diagnostic_reason
        );
    }

    #[test]
    fn active_on_client_not_skipped_when_desktop_client_not_running() {
        let mut member = make_member(
            "wb-1",
            "workbuddy",
            MemberTier::T1Primary,
            1,
            80,
            &["claude-sonnet-4.6"],
        );
        member.is_active_on_client = Some(true);
        let pool = AccountPool {
            id: "p-wb".into(),
            slug: "p-wb".into(),
            name: "WB".into(),
            description: String::new(),
            scene_tag: "Coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Off,
            skip_active_client_account: true,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: Vec::new(),
            members: vec![member],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: String::new(),
        };
        let empty_running = HashSet::new();
        let plan = select_candidates_for_request_with_context(
            &pool,
            "claude-sonnet-4.6",
            None,
            &HashMap::new(),
            &HashMap::new(),
            1_000,
            None,
            Some(&empty_running),
        );
        assert_eq!(plan.candidates.len(), 1, "桌面端未运行时活跃账号应可被调度");
    }

    #[test]
    fn active_on_client_skipped_when_desktop_client_is_running() {
        let mut member = make_member(
            "wb-1",
            "workbuddy",
            MemberTier::T1Primary,
            1,
            80,
            &["claude-sonnet-4.6"],
        );
        member.is_active_on_client = Some(true);
        let pool = AccountPool {
            id: "p-wb".into(),
            slug: "p-wb".into(),
            name: "WB".into(),
            description: String::new(),
            scene_tag: "Coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Off,
            skip_active_client_account: true,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: Vec::new(),
            members: vec![member],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: String::new(),
        };
        let running = HashSet::from(["workbuddy".to_string()]);
        let plan = select_candidates_for_request_with_context(
            &pool,
            "claude-sonnet-4.6",
            None,
            &HashMap::new(),
            &HashMap::new(),
            1_000,
            None,
            Some(&running),
        );
        assert!(
            plan.candidates.is_empty(),
            "桌面端正在运行时活跃账号应被跳过"
        );
        assert!(
            plan.diagnostic_reason
                .as_deref()
                .unwrap_or("")
                .contains("ERR_GATEWAY_STRICT_ACTIVE_SKIP"),
            "被运行中桌面端跳过时应给出准确诊断：{:?}",
            plan.diagnostic_reason
        );
    }

    #[test]
    fn active_on_client_does_not_skip_lobsterai_or_qoder_cn() {
        for (tool_id, model_id) in [
            ("lobsterai", "lobsterai/deepseek-v4.1-flash"),
            ("qoder_cn", "qoder_cn/deepseek-v4.1-flash"),
        ] {
            let mut member =
                make_member("acc-1", tool_id, MemberTier::T1Primary, 1, 90, &[model_id]);
            member.is_active_on_client = Some(true);
            let pool = AccountPool {
                id: "p-exempt".into(),
                slug: "p-exempt".into(),
                name: "Exempt".into(),
                description: String::new(),
                scene_tag: "Coding".into(),
                enabled: true,
                strategy: PoolStrategy::Order,
                affinity_mode: AffinityMode::Off,
                skip_active_client_account: true,
                cooldown_seconds: 60,
                auto_refresh_on_401: true,
                fallback_api_key_enabled: false,
                model_policies: Vec::new(),
                members: vec![member],
                today_requests: 0,
                today_failovers: 0,
                cache_hit_rate: 0,
                created_at: String::new(),
            };
            let plan = select_candidates_for_request(
                &pool,
                model_id,
                None,
                &HashMap::new(),
                &HashMap::new(),
                1_000,
            );
            assert_eq!(
                plan.candidates.len(),
                1,
                "{tool_id} 唯一的活跃账号不应被跳过：{:?}",
                plan.diagnostic_reason
            );
        }
    }

    #[test]
    fn quota_first_with_duplicate_cross_tool_priorities_is_total_order() {
        let pool = AccountPool {
            id: "pool-qf".into(),
            slug: "qf".into(),
            name: "QF".into(),
            description: String::new(),
            scene_tag: "Coding".into(),
            enabled: true,
            strategy: PoolStrategy::QuotaFirst,
            affinity_mode: AffinityMode::Off,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: Vec::new(),
            members: vec![
                make_member("t1", "trae_cn", MemberTier::T1Primary, 0, 20, &["m1"]),
                make_member("q1", "qoder_cn", MemberTier::T1Primary, 0, 50, &["m1"]),
                make_member("t2", "trae_cn", MemberTier::T1Primary, 1, 90, &["m1"]),
            ],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: String::new(),
        };
        let plan = select_candidates_for_request(
            &pool,
            "m1",
            None,
            &HashMap::new(),
            &HashMap::new(),
            1_000,
        );
        let ids: Vec<&str> = plan
            .candidates
            .iter()
            .map(|c| c.account_id.as_str())
            .collect();
        assert_eq!(ids, vec!["q1", "t2", "t1"]);
    }

    #[test]
    fn skips_incompatible_member_when_request_requires_tools() {
        let pool = AccountPool {
            id: "pool-compat".into(),
            slug: "compat".into(),
            name: "Compat".into(),
            description: String::new(),
            scene_tag: "Coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Off,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: true,
            model_policies: Vec::new(),
            members: vec![
                // 测试用无 tools 出口
                make_member(
                    "db-1",
                    "no_tools_test_egress",
                    MemberTier::T1Primary,
                    0,
                    90,
                    &["deepseek-v4-pro"],
                ),
                // workbuddy 支持 tools
                make_member(
                    "wb-2",
                    "workbuddy",
                    MemberTier::T2Backup,
                    1,
                    80,
                    &["deepseek-v4-pro"],
                ),
            ],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: String::new(),
        };

        let feat = RequestFeatures {
            has_tools: true,
            has_images: false,
            stream: true,
            incoming_protocol: WireProtocolKind::OpenaiChat,
        };
        let plan = select_candidates_for_request_with_features(
            &pool,
            "deepseek-v4-pro",
            None,
            &HashMap::new(),
            &HashMap::new(),
            1_000,
            Some(&feat),
        );
        assert_eq!(plan.candidates.len(), 1);
        assert_eq!(plan.candidates[0].account_id, "wb-2");
        assert_eq!(plan.skipped_attempts.len(), 1);
        assert_eq!(
            plan.skipped_attempts[0].outcome,
            RoutingAttemptOutcome::SkippedIncompatible
        );
    }

    fn pool_with_members(members: Vec<PoolMember>) -> AccountPool {
        AccountPool {
            id: "p-cool".into(),
            slug: "p-cool".into(),
            name: "冷却池".into(),
            description: "".into(),
            scene_tag: "Coding".into(),
            enabled: true,
            strategy: PoolStrategy::QuotaFirst,
            affinity_mode: AffinityMode::AutoCache,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: true,
            model_policies: vec![PoolModelPolicy {
                model_id: "claude-sonnet-4.6".into(),
                enabled: true,
                fallback_model_id: None,
                claude_alias_id: None,
                default_thinking: None,
            }],
            members,
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "2026-01-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn next_available_at_picks_earliest_cooldown() {
        let now = 1_700_000_000_000i64;
        let mut a = make_member(
            "a",
            "workbuddy",
            MemberTier::T1Primary,
            1,
            50,
            &["claude-sonnet-4.6"],
        );
        let mut b = make_member(
            "b",
            "workbuddy",
            MemberTier::T1Primary,
            2,
            50,
            &["claude-sonnet-4.6"],
        );
        a.cooldown_until_ms = Some(now + 8_000);
        b.cooldown_until_ms = Some(now + 3_000);
        let mut cooldowns = HashMap::new();
        cooldowns.insert("a".to_string(), now + 8_000);
        cooldowns.insert("b".to_string(), now + 3_000);

        let pool = pool_with_members(vec![a.clone(), b.clone()]);
        assert_eq!(
            next_available_at(&pool, "claude-sonnet-4.6", &cooldowns, now),
            Some(now + 3_000),
            "应等到最早恢复的那个账号，而不是最晚的"
        );

        // 只要还有一个健康成员，就不该让调用方去等
        let mut hot = make_member(
            "hot",
            "workbuddy",
            MemberTier::T1Primary,
            3,
            50,
            &["claude-sonnet-4.6"],
        );
        hot.cooldown_until_ms = None;
        let pool_hot = pool_with_members(vec![a.clone(), b.clone(), hot]);
        assert_eq!(
            next_available_at(&pool_hot, "claude-sonnet-4.6", &cooldowns, now),
            None
        );

        // T3 兜底开关关闭时，冷却中的 T1 仍应返回等待时间戳而非被未冷却 T3 误判为有热成员
        let mut t3 = make_member(
            "t3",
            "api_custom",
            MemberTier::T3Fallback,
            1,
            10,
            &["claude-sonnet-4.6"],
        );
        t3.cooldown_until_ms = None;
        let mut pool_t3_disabled = pool_with_members(vec![a, b, t3]);
        pool_t3_disabled.fallback_api_key_enabled = false;
        assert_eq!(
            next_available_at(&pool_t3_disabled, "claude-sonnet-4.6", &cooldowns, now),
            Some(now + 3_000)
        );
    }

    /// 回归：`next_available_at` 曾把**所有** T3Fallback 成员都排除，而路由
    /// （`collect_for_model`）只排除 `custom_api_key` 与 API 厂商的 T3。
    /// 用户手动把订阅账号设为 T3 时，会出现「路由实际会用它，可用性却报告池子
    /// 只能等冷却」的分裂。两侧现在共用 `is_fallback_api_key_member`。
    #[test]
    fn next_available_at_keeps_t3_subscription_members_when_fallback_disabled() {
        let now = 1_700_000_000_000i64;
        let mut cooled = make_member(
            "cooled",
            "workbuddy",
            MemberTier::T1Primary,
            1,
            50,
            &["claude-sonnet-4.6"],
        );
        cooled.cooldown_until_ms = Some(now + 3_000);
        let mut cooldowns = HashMap::new();
        cooldowns.insert("cooled".to_string(), now + 3_000);

        // 订阅型（非 api_ 前缀）账号被用户手动设为 T3：路由仍会调度它
        let t3_subscription = make_member(
            "t3sub",
            "workbuddy",
            MemberTier::T3Fallback,
            2,
            50,
            &["claude-sonnet-4.6"],
        );

        let mut pool = pool_with_members(vec![cooled, t3_subscription]);
        pool.fallback_api_key_enabled = false;
        assert_eq!(
            next_available_at(&pool, "claude-sonnet-4.6", &cooldowns, now),
            None,
            "T3 订阅成员在兜底开关关闭时仍应计为可用（与路由口径一致）"
        );
    }

    /// `custom_api_key` 与 API 厂商的 T3 在兜底开关关闭时必须被两侧一致排除。
    #[test]
    fn next_available_at_still_excludes_fallback_api_key_members() {
        let now = 1_700_000_000_000i64;
        let mut cooled = make_member(
            "cooled",
            "workbuddy",
            MemberTier::T1Primary,
            1,
            50,
            &["claude-sonnet-4.6"],
        );
        cooled.cooldown_until_ms = Some(now + 3_000);
        let mut cooldowns = HashMap::new();
        cooldowns.insert("cooled".to_string(), now + 3_000);

        for (id, tool_id) in [("ck", "custom_api_key"), ("ap", "api_custom")] {
            let mut member = make_member(
                id,
                tool_id,
                MemberTier::T3Fallback,
                2,
                50,
                &["claude-sonnet-4.6"],
            );
            member.cooldown_until_ms = None;
            let mut pool = pool_with_members(vec![cooled.clone(), member]);
            pool.fallback_api_key_enabled = false;
            assert_eq!(
                next_available_at(&pool, "claude-sonnet-4.6", &cooldowns, now),
                Some(now + 3_000),
                "{tool_id} 在兜底开关关闭时必须被排除"
            );
        }
    }

    #[test]
    fn next_available_at_ignores_disabled_fallback_model() {
        let now = 1_700_000_000_000i64;
        let mut primary = make_member(
            "p1",
            "workbuddy",
            MemberTier::T1Primary,
            1,
            50,
            &["claude-opus-4.6"],
        );
        primary.cooldown_until_ms = Some(now + 5_000);
        let fallback_member = make_member(
            "f1",
            "workbuddy",
            MemberTier::T2Backup,
            2,
            50,
            &["claude-sonnet-4.6"],
        );
        let mut pool = pool_with_members(vec![primary, fallback_member]);
        pool.model_policies = vec![
            PoolModelPolicy {
                model_id: "claude-opus-4.6".into(),
                enabled: true,
                fallback_model_id: Some("claude-sonnet-4.6".into()),
                claude_alias_id: None,
                default_thinking: None,
            },
            PoolModelPolicy {
                model_id: "claude-sonnet-4.6".into(),
                enabled: false,
                fallback_model_id: None,
                claude_alias_id: None,
                default_thinking: None,
            },
        ];
        let mut cooldowns = HashMap::new();
        cooldowns.insert("p1".to_string(), now + 5_000);
        assert_eq!(
            next_available_at(&pool, "claude-opus-4.6", &cooldowns, now),
            Some(now + 5_000)
        );
    }

    #[test]
    fn model_policy_disable_matches_scoped_and_bare_ids() {
        let now = 1_700_000_000_000i64;
        let member = make_member(
            "m1",
            "workbuddy",
            MemberTier::T1Primary,
            1,
            50,
            &["claude-sonnet-4.6"],
        );
        let mut pool = pool_with_members(vec![member]);
        pool.model_policies = vec![PoolModelPolicy {
            model_id: "claude-sonnet-4.6".into(),
            enabled: false,
            fallback_model_id: None,
            claude_alias_id: None,
            default_thinking: None,
        }];
        let plan = select_candidates_for_request_with_context(
            &pool,
            "workbuddy/claude-sonnet-4.6",
            None,
            &HashMap::new(),
            &HashMap::new(),
            now,
            None,
            None,
        );
        assert!(plan.candidates.is_empty());
    }

    #[test]
    fn quota_first_prefers_quota_sort_value_over_equal_percent() {
        let mut m_low = make_member(
            "m_low",
            "lobsterai",
            MemberTier::T1Primary,
            1,
            100,
            &["gpt-5.4"],
        );
        m_low.quota_sort_value = 5.0;

        let mut m_high = make_member(
            "m_high",
            "lobsterai",
            MemberTier::T1Primary,
            2,
            100,
            &["gpt-5.4"],
        );
        m_high.quota_sort_value = 42.5;

        let sorted = sort_members_in_tier(vec![m_low, m_high], PoolStrategy::QuotaFirst, 0);
        assert_eq!(sorted[0].account_id, "m_high");
        assert_eq!(sorted[1].account_id, "m_low");
    }

    #[test]
    fn quota_first_prefers_higher_remaining_credits_over_higher_percentage() {
        let mut small_full = make_member(
            "small_full",
            "qoder_cn",
            MemberTier::T1Primary,
            1,
            100,
            &["qwen4-max"],
        );
        small_full.quota_sort_value = 50.0;

        let mut large_20pct = make_member(
            "large_20pct",
            "qoder_cn",
            MemberTier::T1Primary,
            2,
            20,
            &["qwen4-max"],
        );
        large_20pct.quota_sort_value = 200.0;

        let sorted =
            sort_members_in_tier(vec![small_full, large_20pct], PoolStrategy::QuotaFirst, 0);
        assert_eq!(sorted[0].account_id, "large_20pct");
        assert_eq!(sorted[1].account_id, "small_full");
    }

    #[test]
    fn image_requests_skip_text_only_private_protocol_members() {
        let mut pool = pool_with_members(vec![
            make_member(
                "trae_1",
                "trae_cn",
                MemberTier::T1Primary,
                1,
                100,
                &["deepseek-v4"],
            ),
            make_member(
                "wb_1",
                "workbuddy",
                MemberTier::T2Backup,
                2,
                100,
                &["deepseek-v4"],
            ),
        ]);
        pool.strategy = PoolStrategy::Order;
        pool.model_policies = vec![PoolModelPolicy {
            model_id: "deepseek-v4".into(),
            enabled: true,
            fallback_model_id: None,
            claude_alias_id: None,
            default_thinking: None,
        }];
        let features = RequestFeatures {
            has_images: true,
            ..Default::default()
        };
        let plan = select_candidates_for_request_with_override(
            &pool,
            "deepseek-v4",
            None,
            &HashMap::new(),
            &HashMap::new(),
            0,
            Some(&features),
            None,
            None,
        );
        assert_eq!(plan.candidates.len(), 1);
        assert_eq!(plan.candidates[0].account_id, "wb_1");
        assert!(plan
            .skipped_attempts
            .iter()
            .any(|a| a.detail == "ERR_GATEWAY_VISION_UNSUPPORTED|trae_cn"));
    }
}
