//! 思考强度的工具级映射。
//!
//! IR 只负责“协议怎么序列化”，这里负责“这个上游到底能怎么表达”。
//! 硬规则：`None`（客户端未指定）永远返回空计划，绝不改变现有默认行为。

use crate::domain::{is_api_provider_tool_id, AccountPool, WireProtocolKind};
use crate::gateway::ir::{IrRequest, ReasoningEffort, ThinkingMode};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ThinkingPlan {
    /// OpenAI Chat 兼容上游的 `reasoning_effort`。
    pub chat_effort: Option<&'static str>,
    /// OpenAI Responses 上游的 `reasoning.effort`。
    pub responses_effort: Option<&'static str>,
    /// Anthropic Messages 上游的 `thinking.budget_tokens`。
    pub anthropic_budget: Option<u64>,
    /// 码道：`Some(false)` 表示显式关闭（省略 thinking 字段），`Some(true)`/`None` 保持开启。
    pub codearts_enabled: Option<bool>,
    /// Qoder：显式控制 `enable_thinking`。
    pub qoder_enabled: Option<bool>,
    /// Qoder 的 `parameters.reasoning_effort`（模型自己的档位名）。
    pub qoder_effort: Option<&'static str>,
    /// 请求了思考但当前上游无法表达，已按默认行为降级。
    /// P1 会把它写进路由 trace；当前先保留字段，避免调用方重复判断。
    #[allow(dead_code)]
    pub degraded: bool,
}

pub fn plan_thinking(
    mode: Option<ThinkingMode>,
    tool_id: &str,
    protocol: WireProtocolKind,
    max_output: Option<u64>,
) -> ThinkingPlan {
    let Some(mode) = mode else {
        return ThinkingPlan::default();
    };

    // 私有协议/未确认字段的工具：只处理有把握的布尔开关，其余保持现状。
    match tool_id {
        "codearts" => {
            return ThinkingPlan {
                codearts_enabled: Some(mode.is_enabled()),
                ..ThinkingPlan::default()
            };
        }
        "qoder_cn" => {
            let effort = match mode {
                ThinkingMode::Effort(effort) => Some(effort.as_openai()),
                ThinkingMode::Budget(budget) => {
                    Some(ReasoningEffort::from_budget(budget).as_openai())
                }
                _ => None,
            };
            return ThinkingPlan {
                qoder_enabled: Some(mode.is_enabled()),
                qoder_effort: effort,
                ..ThinkingPlan::default()
            };
        }
        // WorkBuddy / 龙虾的 chat 接口直接认 OpenAI 风格的 reasoning_effort；
        // 未配置 thinking profile 的模型正是靠这个字段工作（Magpie 实测）。
        "workbuddy" | "workbuddy_ai" | "lobsterai" => {
            let mut plan = ThinkingPlan::default();
            match mode {
                ThinkingMode::Effort(effort) => {
                    plan.chat_effort = Some(effort.as_openai());
                }
                ThinkingMode::Budget(budget) => {
                    plan.chat_effort = Some(ReasoningEffort::from_budget(budget).as_openai());
                }
                ThinkingMode::Auto => {}
                ThinkingMode::Off => plan.degraded = true,
            }
            return plan;
        }
        // Trae 的档位在路由期按模型声明单独注入；豆包的档位由 doubao 构造器
        // 与 trace_note 单独处理。这里保持通用计划为空并标记降级。
        "doubaowork" | "trae_cn" => {
            return ThinkingPlan {
                degraded: mode.is_enabled(),
                ..ThinkingPlan::default()
            };
        }
        _ => {}
    }

    let mut plan = ThinkingPlan::default();
    match mode {
        ThinkingMode::Auto => {
            // 标准协议下不发送 "adaptive"：Auto 交给上游默认，如实反映上游行为，
            // 不置 degraded（`auto -> auto` 是诚实的）。
        }
        ThinkingMode::Off => {
            // 标准协议下不发送 "none"：关闭用省略表达。上游按自身默认执行，
            // 因此必须标记降级，让 trace 写成 `thinking off -> default` 而不是
            // 与事实相反的 `thinking off -> off`。
            plan.degraded = true;
        }
        ThinkingMode::Effort(effort) => {
            apply_effort(&mut plan, effort, protocol, max_output);
        }
        ThinkingMode::Budget(budget) => match protocol {
            WireProtocolKind::AnthropicMessages => {
                plan.anthropic_budget = clamp_budget(budget, max_output);
                plan.degraded = plan.anthropic_budget.is_none();
            }
            _ => {
                apply_effort(
                    &mut plan,
                    ReasoningEffort::from_budget(budget),
                    protocol,
                    max_output,
                );
            }
        },
    }

    // 自定义 API 厂商必须自己声明支持思考，否则不发送未知字段。
    if is_api_provider_tool_id(tool_id)
        && mode.is_enabled()
        && !crate::plugins::registry::global_egress_profile(tool_id)
            .map(|p| p.provides.thinking)
            .unwrap_or(false)
    {
        return ThinkingPlan {
            degraded: true,
            ..ThinkingPlan::default()
        };
    }

    plan
}

/// 客户端没有显式指定时，用池子/模型策略里的默认档补全。
/// 客户端显式指定永远优先。
pub fn with_pool_default(mut ir: IrRequest, pool: &AccountPool, model_id: &str) -> IrRequest {
    if ir.thinking.is_some() {
        return ir;
    }
    let bare = crate::domain::split_scoped_model_id(model_id).1;
    let policy = pool
        .model_policies
        .iter()
        .find(|p| p.model_id == model_id)
        .or_else(|| pool.model_policies.iter().find(|p| p.model_id == bare));
    if let Some(mode) = policy
        .and_then(|p| p.default_thinking.as_deref())
        .and_then(parse_policy_thinking)
    {
        ir.thinking = Some(mode);
    }
    ir
}

/// 生成路由 trace 用的思考说明，例如 `thinking high -> high` / `thinking high -> default`。
/// 未指定思考时返回 `None`，避免污染原有日志。
pub fn trace_note(
    mode: Option<ThinkingMode>,
    tool_id: &str,
    protocol: WireProtocolKind,
    wire_model: &str,
) -> Option<String> {
    let mode = mode?;
    let requested = mode.label();
    let effective = match tool_id {
        "qoder_cn" | "codearts" => {
            if mode.is_enabled() {
                "on".to_string()
            } else {
                "off".to_string()
            }
        }
        "trae_cn" => {
            let levels =
                crate::domain::live_reasoning_levels(tool_id, wire_model).unwrap_or_default();
            match trae_reasoning_effort(mode, &levels) {
                Some(level) => level.to_string(),
                None => "default".to_string(),
            }
        }
        "doubaowork" => {
            let levels =
                crate::domain::live_reasoning_levels(tool_id, wire_model).unwrap_or_default();
            let ids =
                crate::domain::live_reasoning_level_ids(tool_id, wire_model).unwrap_or_default();
            match doubao_effort(mode, &levels, &ids) {
                Some((name, _)) => name,
                None => "default".to_string(),
            }
        }
        _ => {
            let max_output = crate::domain::resolve_model_limits(Some(tool_id), wire_model).1;
            let plan = plan_thinking(Some(mode), tool_id, protocol, max_output);
            if plan.degraded {
                "default".to_string()
            } else {
                requested.clone()
            }
        }
    };
    Some(format!("thinking {requested} -> {effective}"))
}

/// 内部档位对应的 Trae 上游拼写；Trae 没有 `minimal` 档，返回 `None` 表示不发送。
fn trae_level_name(effort: ReasoningEffort) -> Option<&'static str> {
    match effort {
        ReasoningEffort::Minimal => None,
        ReasoningEffort::Low => Some("light"),
        ReasoningEffort::Medium => Some("medium"),
        ReasoningEffort::High => Some("high"),
        ReasoningEffort::XHigh => Some("extra_high"),
        ReasoningEffort::Max => Some("max"),
    }
}

/// 模型的档位是否以 `extra_high` 封顶（没有自己的 `max`）。
fn trae_tops_at_xhigh(levels: &[String]) -> bool {
    levels.iter().any(|level| level == "extra_high") && !levels.iter().any(|level| level == "max")
}

/// 把客户端请求的思考强度翻译成 Trae 的 `reasoning_effort`。
///
/// 只发送该模型 `reasoning_effort_config.options` 里声明过的档位；未声明或不支持时
/// 返回 `None`（不发送，Trae 用模型默认），避免上游因未知档位直接拒绝。
pub fn trae_reasoning_effort(mode: ThinkingMode, levels: &[String]) -> Option<&'static str> {
    let effort = match mode {
        ThinkingMode::Effort(effort) => effort,
        ThinkingMode::Budget(budget) => ReasoningEffort::from_budget(budget),
        ThinkingMode::Off | ThinkingMode::Auto => return None,
    };
    let wanted = trae_level_name(effort)?;
    // 以 extra_high 封顶的模型，Trae 的 max 档实际按 extra_high 发送（与 magpie 一致）。
    let wanted = if wanted == "max" && trae_tops_at_xhigh(levels) {
        "extra_high"
    } else {
        wanted
    };
    levels.iter().any(|level| level == wanted).then_some(wanted)
}

/// 豆包档位名（统一为 low/medium/high/xhigh/max）对应的强度 rank，最低为 0。
fn doubao_level_rank(name: &str) -> Option<i32> {
    match name.trim().to_ascii_lowercase().as_str() {
        "low" | "light" => Some(0),
        "medium" => Some(1),
        "high" => Some(2),
        "xhigh" | "x_high" | "extra_high" => Some(3),
        "max" => Some(4),
        _ => None,
    }
}

/// 请求强度对应的目标 rank；`Auto` 返回 `None`（保持模型默认），`Off`/`Minimal` 取最低档。
fn doubao_requested_rank(mode: ThinkingMode) -> Option<i32> {
    let effort = match mode {
        ThinkingMode::Auto => return None,
        ThinkingMode::Off => return Some(0),
        ThinkingMode::Effort(effort) => effort,
        ThinkingMode::Budget(budget) => ReasoningEffort::from_budget(budget),
    };
    Some(match effort {
        ReasoningEffort::Minimal | ReasoningEffort::Low => 0,
        ReasoningEffort::Medium => 1,
        ReasoningEffort::High => 2,
        ReasoningEffort::XHigh => 3,
        ReasoningEffort::Max => 4,
    })
}

/// 从模型声明的档位中选出最接近请求强度的一档（并列取更高），
/// 返回（统一档位名, 上游 `level` 值）。
///
/// 仅当模型声明过档位且采集到对应 `level` 值时才返回，否则 `None`，由调用方保持默认。
/// 数字文本的 `level` 产出 `Value::Number`，其余产出 `Value::String`。
pub fn doubao_effort(
    mode: ThinkingMode,
    levels: &[String],
    ids: &[String],
) -> Option<(String, serde_json::Value)> {
    if levels.is_empty() || ids.len() != levels.len() {
        return None;
    }
    let target = doubao_requested_rank(mode)?;
    let mut best: Option<(usize, i32, i32)> = None;
    for (idx, name) in levels.iter().enumerate() {
        let Some(rank) = doubao_level_rank(name) else {
            continue;
        };
        if ids[idx].trim().is_empty() {
            continue;
        }
        let dist = (rank - target).abs();
        match best {
            None => best = Some((idx, rank, dist)),
            Some((_, best_rank, best_dist))
                if dist < best_dist || (dist == best_dist && rank > best_rank) =>
            {
                best = Some((idx, rank, dist));
            }
            _ => {}
        }
    }
    let (idx, _, _) = best?;
    let raw = ids[idx].trim();
    let value = raw
        .parse::<i64>()
        .map(|n| serde_json::json!(n))
        .unwrap_or_else(|_| serde_json::json!(raw));
    Some((levels[idx].clone(), value))
}

fn parse_policy_thinking(raw: &str) -> Option<ThinkingMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "off" => Some(ThinkingMode::Off),
        "auto" => Some(ThinkingMode::Auto),
        other => ReasoningEffort::parse(other).map(ThinkingMode::Effort),
    }
}

fn apply_effort(
    plan: &mut ThinkingPlan,
    effort: ReasoningEffort,
    protocol: WireProtocolKind,
    max_output: Option<u64>,
) {
    match protocol {
        WireProtocolKind::AnthropicMessages => {
            plan.anthropic_budget = clamp_budget(effort.to_budget(), max_output);
            if plan.anthropic_budget.is_none() {
                plan.degraded = true;
            }
        }
        WireProtocolKind::OpenaiResponses => {
            plan.responses_effort = Some(effort.as_openai());
        }
        WireProtocolKind::OpenaiChat => {
            plan.chat_effort = Some(effort.as_openai());
        }
    }
}

/// Anthropic 要求 `budget_tokens >= 1024` 且小于 `max_tokens`。
fn clamp_budget(budget: u64, max_output: Option<u64>) -> Option<u64> {
    let budget = budget.max(1024);
    match max_output {
        // 模型输出上限连 2K 都不到时，思考没有可用空间
        Some(limit) if limit <= 2048 => None,
        Some(limit) => Some(budget.min(limit.saturating_sub(1024))),
        None => Some(budget),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unspecified_thinking_keeps_upstream_default() {
        for tool in ["codearts", "qoder_cn", "custom", "minimax_code_cn"] {
            let plan = plan_thinking(None, tool, WireProtocolKind::OpenaiChat, None);
            assert_eq!(plan, ThinkingPlan::default(), "tool={tool}");
        }
    }

    #[test]
    fn effort_maps_to_protocol_specific_fields() {
        let chat = plan_thinking(
            Some(ThinkingMode::Effort(ReasoningEffort::High)),
            "custom",
            WireProtocolKind::OpenaiChat,
            None,
        );
        assert_eq!(chat.chat_effort, Some("high"));

        let responses = plan_thinking(
            Some(ThinkingMode::Effort(ReasoningEffort::Low)),
            "custom",
            WireProtocolKind::OpenaiResponses,
            None,
        );
        assert_eq!(responses.responses_effort, Some("low"));

        let anthropic = plan_thinking(
            Some(ThinkingMode::Effort(ReasoningEffort::Medium)),
            "minimax_code_cn",
            WireProtocolKind::AnthropicMessages,
            Some(32_000),
        );
        assert_eq!(anthropic.anthropic_budget, Some(8192));
    }

    #[test]
    fn qoder_and_codearts_use_toggle_only() {
        let qoder = plan_thinking(
            Some(ThinkingMode::Effort(ReasoningEffort::High)),
            "qoder_cn",
            WireProtocolKind::OpenaiChat,
            None,
        );
        assert_eq!(qoder.qoder_enabled, Some(true));
        assert_eq!(qoder.qoder_effort, Some("high"));
        assert!(qoder.chat_effort.is_none());

        let codearts = plan_thinking(
            Some(ThinkingMode::Off),
            "codearts",
            WireProtocolKind::OpenaiChat,
            None,
        );
        assert_eq!(codearts.codearts_enabled, Some(false));
    }

    #[test]
    fn workbuddy_and_lobster_send_reasoning_effort() {
        for tool in ["workbuddy", "workbuddy_ai", "lobsterai"] {
            let plan = plan_thinking(
                Some(ThinkingMode::Effort(ReasoningEffort::High)),
                tool,
                WireProtocolKind::OpenaiChat,
                None,
            );
            assert_eq!(plan.chat_effort, Some("high"), "tool={tool}");
            assert!(!plan.degraded, "tool={tool}");
        }
    }

    #[test]
    fn doubao_and_trae_degrade_instead_of_guessing() {
        for tool in ["doubaowork", "trae_cn"] {
            let plan = plan_thinking(
                Some(ThinkingMode::Effort(ReasoningEffort::High)),
                tool,
                WireProtocolKind::OpenaiChat,
                None,
            );
            assert!(plan.degraded, "tool={tool}");
            assert!(plan.chat_effort.is_none(), "tool={tool}");
        }
    }

    #[test]
    fn trace_note_reflects_effective_level() {
        assert_eq!(
            trace_note(
                Some(ThinkingMode::Effort(ReasoningEffort::High)),
                "custom",
                WireProtocolKind::OpenaiChat,
                "gpt-5"
            )
            .as_deref(),
            Some("thinking high -> high")
        );
        assert_eq!(
            trace_note(
                Some(ThinkingMode::Effort(ReasoningEffort::High)),
                "doubaowork",
                WireProtocolKind::OpenaiChat,
                "doubao-pro"
            )
            .as_deref(),
            Some("thinking high -> default")
        );
        assert_eq!(
            trace_note(
                Some(ThinkingMode::Effort(ReasoningEffort::High)),
                "qoder_cn",
                WireProtocolKind::OpenaiChat,
                "qwen4-max"
            )
            .as_deref(),
            Some("thinking high -> on")
        );
        assert!(trace_note(None, "custom", WireProtocolKind::OpenaiChat, "gpt-5").is_none());
    }

    #[test]
    fn trace_note_does_not_lie_when_standard_protocol_omits_thinking() {
        // 标准协议下 Off 不发送 "none"，上游按自身默认执行 → trace 必须写 default 而非 off。
        assert_eq!(
            trace_note(
                Some(ThinkingMode::Off),
                "custom",
                WireProtocolKind::OpenaiChat,
                "gpt-5"
            )
            .as_deref(),
            Some("thinking off -> default")
        );
        // Auto 的语义就是「交给上游决定」，`auto -> auto` 是诚实的，不标记降级。
        assert_eq!(
            trace_note(
                Some(ThinkingMode::Auto),
                "custom",
                WireProtocolKind::OpenaiChat,
                "gpt-5"
            )
            .as_deref(),
            Some("thinking auto -> auto")
        );
        // 显式关闭在支持原生开关的厂商仍如实写 off。
        assert_eq!(
            trace_note(
                Some(ThinkingMode::Off),
                "qoder_cn",
                WireProtocolKind::OpenaiChat,
                "qwen4-max"
            )
            .as_deref(),
            Some("thinking off -> off")
        );
    }

    #[test]
    fn trae_effort_only_sends_declared_levels() {
        let levels = vec![
            "light".to_string(),
            "high".to_string(),
            "extra_high".to_string(),
        ];
        assert_eq!(
            trae_reasoning_effort(ThinkingMode::Effort(ReasoningEffort::Low), &levels),
            Some("light")
        );
        assert_eq!(
            trae_reasoning_effort(ThinkingMode::Effort(ReasoningEffort::High), &levels),
            Some("high")
        );
        assert_eq!(
            trae_reasoning_effort(ThinkingMode::Effort(ReasoningEffort::XHigh), &levels),
            Some("extra_high")
        );
        assert_eq!(
            trae_reasoning_effort(ThinkingMode::Budget(16_384), &levels),
            Some("high")
        );
        // 模型未声明该档位、minimal、空档位、关闭/自动 → 一律不发送
        assert_eq!(
            trae_reasoning_effort(ThinkingMode::Effort(ReasoningEffort::Medium), &levels),
            None
        );
        assert_eq!(
            trae_reasoning_effort(ThinkingMode::Effort(ReasoningEffort::Minimal), &levels),
            None
        );
        assert_eq!(
            trae_reasoning_effort(ThinkingMode::Effort(ReasoningEffort::High), &[]),
            None
        );
        assert_eq!(trae_reasoning_effort(ThinkingMode::Off, &levels), None);
        assert_eq!(trae_reasoning_effort(ThinkingMode::Auto, &levels), None);
    }

    #[test]
    fn trace_note_reports_trae_effective_level() {
        let model = crate::domain::UpstreamModelOption {
            id: "trace-reason-levels".into(),
            vendor_wire_id: "Trace-Reason-Levels".into(),
            reasoning_levels: vec!["light".into(), "high".into(), "extra_high".into()],
            source: "live".into(),
            ..Default::default()
        };
        crate::domain::register_live_wire_ids("trae_cn", std::slice::from_ref(&model));

        assert_eq!(
            trace_note(
                Some(ThinkingMode::Effort(ReasoningEffort::High)),
                "trae_cn",
                WireProtocolKind::OpenaiChat,
                "trace-reason-levels",
            )
            .as_deref(),
            Some("thinking high -> high")
        );
        assert_eq!(
            trace_note(
                Some(ThinkingMode::Effort(ReasoningEffort::Medium)),
                "trae_cn",
                WireProtocolKind::OpenaiChat,
                "trace-reason-levels",
            )
            .as_deref(),
            Some("thinking medium -> default")
        );
    }

    #[test]
    fn pool_default_parser_accepts_known_levels_only() {
        assert_eq!(
            parse_policy_thinking(" high "),
            Some(ThinkingMode::Effort(ReasoningEffort::High))
        );
        assert_eq!(parse_policy_thinking("off"), Some(ThinkingMode::Off));
        assert_eq!(parse_policy_thinking("auto"), Some(ThinkingMode::Auto));
        assert_eq!(parse_policy_thinking("bogus"), None);
    }

    #[test]
    fn tiny_output_limit_disables_budget() {
        let plan = plan_thinking(
            Some(ThinkingMode::Effort(ReasoningEffort::High)),
            "minimax_code_cn",
            WireProtocolKind::AnthropicMessages,
            Some(2048),
        );
        assert!(plan.anthropic_budget.is_none());
        assert!(plan.degraded);
    }

    #[test]
    fn doubao_effort_picks_nearest_declared_level() {
        let levels = vec!["low".to_string(), "medium".to_string(), "high".to_string()];
        let ids = vec!["1".to_string(), "2".to_string(), "3".to_string()];
        // 精确命中
        assert_eq!(
            doubao_effort(ThinkingMode::Effort(ReasoningEffort::High), &levels, &ids),
            Some(("high".to_string(), serde_json::json!(3)))
        );
        // 未声明的档位取最近：minimal / off 都落到最低档
        assert_eq!(
            doubao_effort(
                ThinkingMode::Effort(ReasoningEffort::Minimal),
                &levels,
                &ids
            ),
            Some(("low".to_string(), serde_json::json!(1)))
        );
        assert_eq!(
            doubao_effort(ThinkingMode::Off, &levels, &ids),
            Some(("low".to_string(), serde_json::json!(1)))
        );
        // Budget 先按预算换成档位
        assert_eq!(
            doubao_effort(ThinkingMode::Budget(16_384), &levels, &ids),
            Some(("high".to_string(), serde_json::json!(3)))
        );
        // 并列时取更高档：low(0)/high(2) 请求 medium(1)
        let sparse = vec!["low".to_string(), "high".to_string()];
        let sparse_ids = vec!["1".to_string(), "3".to_string()];
        assert_eq!(
            doubao_effort(
                ThinkingMode::Effort(ReasoningEffort::Medium),
                &sparse,
                &sparse_ids
            ),
            Some(("high".to_string(), serde_json::json!(3)))
        );
        // 非数字 level 保留为字符串
        assert_eq!(
            doubao_effort(
                ThinkingMode::Effort(ReasoningEffort::High),
                &["high".to_string()],
                &["max_id".to_string()]
            ),
            Some(("high".to_string(), serde_json::json!("max_id")))
        );
        // Auto / 空档位 / 长度不等 → 不发送
        assert_eq!(doubao_effort(ThinkingMode::Auto, &levels, &ids), None);
        assert_eq!(
            doubao_effort(ThinkingMode::Effort(ReasoningEffort::High), &[], &[]),
            None
        );
        assert_eq!(
            doubao_effort(
                ThinkingMode::Effort(ReasoningEffort::High),
                &levels,
                &ids[..2]
            ),
            None
        );
    }

    #[test]
    fn trace_note_reports_doubao_effective_level() {
        let model = crate::domain::UpstreamModelOption {
            id: "doubao-trace-levels".into(),
            vendor_wire_id: "doubao-trace-wire".into(),
            reasoning_levels: vec!["low".into(), "medium".into(), "high".into()],
            reasoning_level_ids: vec!["1".into(), "2".into(), "3".into()],
            source: "live".into(),
            ..Default::default()
        };
        crate::domain::register_live_wire_ids("doubaowork", std::slice::from_ref(&model));

        assert_eq!(
            trace_note(
                Some(ThinkingMode::Effort(ReasoningEffort::High)),
                "doubaowork",
                WireProtocolKind::OpenaiChat,
                "doubao-trace-levels",
            )
            .as_deref(),
            Some("thinking high -> high")
        );
        // vendor wire id 同样可查
        assert_eq!(
            trace_note(
                Some(ThinkingMode::Effort(ReasoningEffort::Medium)),
                "doubaowork",
                WireProtocolKind::OpenaiChat,
                "doubao-trace-wire",
            )
            .as_deref(),
            Some("thinking medium -> medium")
        );
        // 未登记档位的模型保持默认
        assert_eq!(
            trace_note(
                Some(ThinkingMode::Effort(ReasoningEffort::High)),
                "doubaowork",
                WireProtocolKind::OpenaiChat,
                "doubao-no-levels",
            )
            .as_deref(),
            Some("thinking high -> default")
        );
    }
}
