use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

use crate::domain::WireProtocolKind;
use crate::plugins::manifest::{EgressProfile, IngressProfile, ModelIdPolicy, SystemPromptPolicy};

/// `WireProtocolKind` 的 wire slug：与 serde 的 snake_case 序列化、
/// 以及前端 `WIRE_PROTOCOL_META` 的键保持同一套字面量。
fn wire_protocol_slug(kind: WireProtocolKind) -> &'static str {
    match kind {
        WireProtocolKind::OpenaiChat => "openai_chat",
        WireProtocolKind::AnthropicMessages => "anthropic_messages",
        WireProtocolKind::OpenaiResponses => "openai_responses",
    }
}

/// 用逗号拼接一组协议 slug，交给前端按当前语种渲染成展示名。
fn wire_protocol_slugs(kinds: &[WireProtocolKind]) -> String {
    kinds
        .iter()
        .map(|kind| wire_protocol_slug(*kind))
        .collect::<Vec<_>>()
        .join(",")
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CompatibilityLevel {
    Compatible,
    Degraded,
    Incompatible,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransportMode {
    Passthrough,
    IncrementalTranslate,
    BufferedTranslate,
    Unsupported,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProbeStatus {
    Unverified,
    Verified,
    ProbeFailed,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum IssueSeverity {
    Blocker,
    Warning,
    AutoShaped,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CompatibilityIssue {
    pub severity: IssueSeverity,
    pub code: String,
    pub title: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
    /// 语言无关的渲染参数（如入口/出口协议 slug）：
    /// `title` / `detail` / `suggestion` 只作为词典未命中时的回落原文。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatibilityReport {
    pub level: CompatibilityLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_ingress_protocol: Option<WireProtocolKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_egress_protocol: Option<WireProtocolKind>,
    pub transport_mode: TransportMode,
    pub auto_shapers: Vec<String>,
    pub issues: Vec<CompatibilityIssue>,
    pub probe_status: ProbeStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProbeCapabilities {
    #[serde(default)]
    pub streaming: Option<bool>,
    #[serde(default)]
    pub tools: Option<bool>,
    #[serde(default)]
    pub system_prompt_ok: Option<bool>,
    #[serde(default)]
    pub vision: Option<bool>,
}

#[derive(Debug, Clone, Copy)]
pub struct BridgeSupport {
    pub mode: TransportMode,
    pub cross_protocol_tools_buffered: bool,
    pub strips_reasoning_signature: bool,
}

pub struct BridgeMatrix {
    routes: HashMap<(WireProtocolKind, WireProtocolKind), BridgeSupport>,
}

fn proto_key(p: WireProtocolKind) -> u8 {
    match p {
        WireProtocolKind::OpenaiChat => 0,
        WireProtocolKind::AnthropicMessages => 1,
        WireProtocolKind::OpenaiResponses => 2,
    }
}

/// 包装 HashMap<(u8, u8)> 以便无需为 WireProtocolKind 强加 Hash trait。
impl BridgeMatrix {
    pub fn empty() -> Self {
        Self {
            routes: HashMap::new(),
        }
    }

    pub fn insert(&mut self, from: WireProtocolKind, to: WireProtocolKind, support: BridgeSupport) {
        self.routes.insert((from, to), support);
    }

    pub fn remove(&mut self, from: WireProtocolKind, to: WireProtocolKind) {
        self.routes.remove(&(from, to));
    }

    pub fn get(&self, from: WireProtocolKind, to: WireProtocolKind) -> Option<&BridgeSupport> {
        let _ = proto_key(from);
        self.routes.get(&(from, to))
    }

    /// 内核补齐三协议全双向 IR 后的默认桥接矩阵。
    pub fn default_kernel() -> Self {
        let mut m = Self::empty();
        let all = [
            WireProtocolKind::OpenaiChat,
            WireProtocolKind::AnthropicMessages,
            WireProtocolKind::OpenaiResponses,
        ];
        for from in all {
            for to in all {
                if from == to {
                    m.insert(
                        from,
                        to,
                        BridgeSupport {
                            mode: TransportMode::Passthrough,
                            cross_protocol_tools_buffered: false,
                            strips_reasoning_signature: false,
                        },
                    );
                } else {
                    // 跨协议：工具调用一律末尾整块给出（所有协议族一致），
                    // 文本能否逐块下发由网关运行时能力决定，不在此处判定。
                    m.insert(
                        from,
                        to,
                        BridgeSupport {
                            mode: TransportMode::IncrementalTranslate,
                            cross_protocol_tools_buffered: true,
                            strips_reasoning_signature: true,
                        },
                    );
                }
            }
        }
        m
    }
}

/// 网关运行时流式能力快照。
///
/// 兼容判定必须区分「内核语义」与「运行时开关」两件不同的事：
///
/// 1. **文本能否逐块下发** —— 决定客户端体感（是不是要干等一整轮）。
///    - 同协议：原生透传，始终增量；
///    - Chat ↔ Anthropic：内核自带逐帧中继，始终增量；
///    - Responses 客户端：取决于网关的 Responses 跨协议增量流式开关；
///    - Responses 上游 + 非 Responses 客户端：内核暂无逐帧中继，恒为整段缓冲。
/// 2. **工具调用以什么形态给出** —— 跨协议一律「末尾整块」，所有协议族一致。
///
/// 早期实现把两者混为一谈：只要一侧是 Responses 且入口带 tools，就记一条
/// Warning（判为「降级可用」）。而同样「工具末尾整块」的 Chat ↔ Anthropic 组合
/// 却判「兼容」。结果是 Codex 对**所有**订阅出口都显示「降级可用」，其它 Agent
/// 全部正常——徽标反映的是协议族的偶然差异，不是真实的体验差距。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeStreamingProfile {
    /// 网关是否启用了 OpenAI Responses 跨协议增量流式（文本逐块下发）。
    pub responses_incremental: bool,
    /// 网关是否启用了私有上游逐帧转换（Trae / Qoder 的原生 SSE 边收边转成标准 chunk）。
    ///
    /// 关闭时这些出口只能读全量再转换，正文成块到达；徽标必须如实反映。
    pub private_upstream_incremental: bool,
}

pub struct CompatibilityEngine;

impl CompatibilityEngine {
    pub fn evaluate(
        ingress: &IngressProfile,
        egress: &EgressProfile,
        probe: Option<&ProbeCapabilities>,
        matrix: &BridgeMatrix,
        runtime: RuntimeStreamingProfile,
    ) -> CompatibilityReport {
        let mut issues = Vec::new();
        let mut auto_shapers = Vec::new();

        // Step 0: 运行时探针覆写静态声明（仅在实测为 false 时降权，实测为 true 保留状态）
        let mut effective_provides = egress.provides.clone();
        let probe_status = match probe {
            None => ProbeStatus::Unverified,
            Some(p) => {
                // 全空的探针结果表示「实测未能得出结论」（例如探针请求失败，
                // 调用方回退到静态声明）。此时必须保持 Unverified，不能因为
                // 没有 false 就误判为 Verified。
                let inconclusive = p.streaming.is_none()
                    && p.tools.is_none()
                    && p.system_prompt_ok.is_none()
                    && p.vision.is_none();
                if inconclusive {
                    ProbeStatus::Unverified
                } else {
                    let mut any_failed = false;
                    if p.streaming == Some(false) {
                        effective_provides.streaming = false;
                        any_failed = true;
                    }
                    if p.tools == Some(false) {
                        effective_provides.tools = false;
                        any_failed = true;
                    }
                    if p.vision == Some(false) {
                        effective_provides.vision = false;
                    }
                    if p.system_prompt_ok == Some(false) {
                        any_failed = true;
                    }
                    if any_failed {
                        ProbeStatus::ProbeFailed
                    } else {
                        ProbeStatus::Verified
                    }
                }
            }
        };

        // Step 1: 协议桥接寻路
        if !ingress.quirks.supports_custom_base_url {
            issues.push(CompatibilityIssue {
                severity: IssueSeverity::Blocker,
                code: "CLIENT_NO_CUSTOM_ENDPOINT".into(),
                params: None,
                title: "Ingress client does not support a custom gateway endpoint".into(),
                detail: "This ingress plugin cannot override the Base URL, so requests cannot be routed to the local Qwitch gateway."
                    .into(),
                suggestion: Some(
                    "Check whether the ingress client has a third-party API toggle, or switch to a supported agent.".into(),
                ),
            });
            return CompatibilityReport {
                level: CompatibilityLevel::Incompatible,
                selected_ingress_protocol: None,
                selected_egress_protocol: None,
                transport_mode: TransportMode::Unsupported,
                auto_shapers,
                issues,
                probe_status,
            };
        }

        let mut best_route: Option<(WireProtocolKind, WireProtocolKind, &BridgeSupport)> = None;
        let rank = |mode: TransportMode| -> u8 {
            match mode {
                TransportMode::Passthrough => 3,
                TransportMode::IncrementalTranslate => 2,
                TransportMode::BufferedTranslate => 1,
                TransportMode::Unsupported => 0,
            }
        };
        for &in_p in &ingress.wire_protocols {
            for &out_p in &egress.wire_protocols {
                if let Some(sup) = matrix.get(in_p, out_p) {
                    if sup.mode == TransportMode::Unsupported {
                        continue;
                    }
                    let replace = best_route
                        .as_ref()
                        .is_none_or(|(_, _, cur)| rank(sup.mode) > rank(cur.mode));
                    if replace {
                        best_route = Some((in_p, out_p, sup));
                    }
                }
            }
        }

        let Some((in_proto, out_proto, bridge)) = best_route else {
            issues.push(CompatibilityIssue {
                severity: IssueSeverity::Blocker,
                code: "NO_PROTOCOL_BRIDGE".into(),
                title: "No protocol bridge available".into(),
                detail: "No kernel IR conversion path is available between the ingress and egress protocols.".into(),
                suggestion: Some("Upgrade the Qwitch kernel or choose egress/ingress plugins that support a compatible protocol.".into()),
                params: Some(BTreeMap::from([
                    (
                        "ingress".into(),
                        wire_protocol_slugs(&ingress.wire_protocols),
                    ),
                    ("egress".into(), wire_protocol_slugs(&egress.wire_protocols)),
                ])),
            });
            return CompatibilityReport {
                level: CompatibilityLevel::Incompatible,
                selected_ingress_protocol: None,
                selected_egress_protocol: None,
                transport_mode: TransportMode::Unsupported,
                auto_shapers,
                issues,
                probe_status,
            };
        };

        let mut transport_mode = bridge.mode;

        // Step 2: 硬性能力求交
        if ingress.requires.tools && !effective_provides.tools {
            issues.push(CompatibilityIssue {
                severity: IssueSeverity::Blocker,
                code: "MISSING_TOOLS".into(),
                params: None,
                title: "Egress does not support Function Calling (tools)".into(),
                detail: "This ingress agent relies on tool calls for its coding workflow, but the target egress does not provide tools."
                    .into(),
                suggestion: Some("Choose a subscription egress that supports tools, or use an API key as a fallback.".into()),
            });
        }
        if ingress.requires.vision && !effective_provides.vision {
            issues.push(CompatibilityIssue {
                severity: IssueSeverity::Blocker,
                code: "MISSING_VISION".into(),
                params: None,
                title: "Egress does not support multimodal image input".into(),
                detail: "This ingress requires image understanding, but the target egress does not provide vision.".into(),
                suggestion: Some("Choose a model or egress that supports vision input.".into()),
            });
        }
        if ingress.requires.thinking && !effective_provides.thinking {
            issues.push(CompatibilityIssue {
                severity: IssueSeverity::Blocker,
                code: "MISSING_THINKING".into(),
                params: None,
                title: "Egress does not support reasoning output".into(),
                detail: "This ingress requires chain-of-thought output, but the target egress does not support thinking.".into(),
                suggestion: None,
            });
        }
        if ingress.requires.streaming && !effective_provides.streaming {
            if egress.constraints.must_stream {
                issues.push(CompatibilityIssue {
                    severity: IssueSeverity::Blocker,
                    code: "CONTRADICTORY_STREAMING".into(),
                    title: "Conflicting egress streaming capability declarations".into(),
                    detail:
                        "Egress declares that streaming is required, but streaming is unavailable."
                            .into(),
                    suggestion: None,
                    params: None,
                });
            } else {
                issues.push(CompatibilityIssue {
                    severity: IssueSeverity::Warning,
                    code: "SYNTHESIZED_STREAMING".into(),
                    title: "Kernel synthesizes an SSE streaming response".into(),
                    detail: "The target egress only supports non-streaming responses; the gateway will wait for the full response and synthesize an SSE stream."
                        .into(),
                    suggestion: None,
                    params: None,
                });
            }
        }

        // Step 3: 软降级与自动整形
        //
        // 这里把「文本是否逐块下发」与「工具调用形态」拆成两件事：
        //
        // - 文本缓冲与否由**运行时事实**决定（网关是否开了 Responses 增量流式、
        //   以及该方向的桥接是否真的存在逐帧中继），这才是客户端体感的来源；
        // - 工具调用形态是**内核语义**：跨协议一律末尾整块，所有协议族一致，
        //   因此只记为自动整形，不改变兼容级别。
        //
        // 早先把「一侧是 Responses 且带 tools」直接判成 Warning（降级），
        // 等于让 Codex 单独吃一个协议族的偏袒惩罚：同一台机器上的 Claude 桌面版
        // 走同样的「工具末尾整块」却是「协议兼容」。
        let cross_protocol = in_proto != out_proto;
        let text_incremental = if !cross_protocol {
            // 同协议：原生透传。
            true
        } else if matches!(in_proto, WireProtocolKind::OpenaiResponses) {
            // Responses 客户端 → Chat/Anthropic 上游：内核有逐帧中继，
            // 是否真的启用取决于网关开关。
            runtime.responses_incremental
        } else if matches!(out_proto, WireProtocolKind::OpenaiResponses) {
            // Chat/Anthropic 客户端 → Responses 上游：内核暂无逐帧中继，恒为整段缓冲。
            false
        } else {
            // Chat ↔ Anthropic：内核自带逐帧中继。
            true
        };

        if cross_protocol && !text_incremental {
            transport_mode = TransportMode::BufferedTranslate;
            issues.push(CompatibilityIssue {
                severity: IssueSeverity::Warning,
                code: "BUFFERED_TEXT_STREAM".into(),
                params: None,
                title: "Cross-protocol text is not streamed incrementally".into(),
                detail: "This combination currently uses full buffering: the gateway waits for the complete upstream response before converting and sending it, so the client receives no incremental chunks and time-to-first-token equals the full generation time.".into(),
                suggestion: Some(
                    "Enable the gateway's OpenAI Responses cross-protocol incremental streaming to restore chunked delivery (enabled by default; set QWITCH_GATEWAY_RESPONSES_STREAMING=0 to disable temporarily).".into(),
                ),
            });
        }
        if bridge.cross_protocol_tools_buffered && ingress.requires.tools {
            issues.push(CompatibilityIssue {
                severity: IssueSeverity::AutoShaped,
                code: "CROSS_PROTOCOL_TOOL_BLOCKED".into(),
                params: None,
                title: "Cross-protocol tool calls are delivered as a block at the end".into(),
                detail: "Ingress and egress protocols differ, so tool calls cannot be mapped frame by frame and will be sent as a block of function_call after the text. Text still streams chunk by chunk, so normal use is unaffected.".into(),
                suggestion: None,
            });
        }
        if egress.constraints.upstream_buffers_response && !runtime.private_upstream_incremental {
            // 出口自身的上游是「读全量再转换」的私有 SSE：正文必然成块到达，
            // 与协议组合无关，因此只作为事实说明，不改变兼容级别。
            //
            // 逐帧转换开启时（默认）不再出这条：网关已经能把原生 SSE 边收边转成
            // 标准 chunk，正文是增量下发的，徽标不能继续沿用旧结论。
            issues.push(CompatibilityIssue {
                severity: IssueSeverity::AutoShaped,
                code: "UPSTREAM_BUFFERS_RESPONSE".into(),
                params: None,
                title: "This egress upstream buffers the full response before converting".into(),
                detail: "This egress upstream uses a private SSE format, so the gateway must read the entire upstream response before converting it into standard chunks. Text arrives in blocks rather than streaming chunk by chunk. This is a limitation of the egress itself, independent of the ingress protocol.".into(),
                suggestion: Some(
                    "Enable the gateway's private-upstream frame-by-frame conversion to restore chunked delivery (enabled by default; set QWITCH_GATEWAY_PRIV_STREAMING=0 to disable temporarily).".into(),
                ),
            });
        }
        if in_proto != out_proto
            && bridge.strips_reasoning_signature
            && (ingress.requires.thinking || ingress.optional.thinking)
        {
            issues.push(CompatibilityIssue {
                severity: IssueSeverity::AutoShaped,
                code: "REASONING_SIGNATURE_STRIPPED".into(),
                params: None,
                title: "Reasoning signatures cannot be passed through across protocols".into(),
                detail: "During cross-protocol routing, encrypted reasoning signatures are safely stripped and reasoning is downgraded to plain text.".into(),
                suggestion: None,
            });
        }
        if ingress.optional.vision && !effective_provides.vision {
            issues.push(CompatibilityIssue {
                severity: IssueSeverity::AutoShaped,
                code: "OPTIONAL_VISION_UNSUPPORTED".into(),
                params: None,
                title: "Image input is not supported (optional enhancement)".into(),
                detail: "The target egress does not yet offer multimodal vision; text and tool calls are unaffected.".into(),
                suggestion: None,
            });
        }
        if ingress.optional.thinking && !effective_provides.thinking {
            issues.push(CompatibilityIssue {
                severity: IssueSeverity::AutoShaped,
                code: "OPTIONAL_THINKING_UNSUPPORTED".into(),
                params: None,
                title: "Chain-of-thought output is not supported (optional enhancement)".into(),
                detail: "The target egress does not return a separate reasoning process; it only outputs text and tool calls.".into(),
                suggestion: None,
            });
        }
        if ingress.optional.compact && !effective_provides.compact {
            issues.push(CompatibilityIssue {
                severity: IssueSeverity::AutoShaped,
                code: "OPTIONAL_COMPACT_UNSUPPORTED".into(),
                params: None,
                title: "Remote context compaction endpoint is not supported (optional enhancement)".into(),
                detail: "The target egress does not provide /responses/compact; long-context compaction will rely on the client's local policy."
                    .into(),
                suggestion: None,
            });
        }
        if probe.is_some_and(|p| p.system_prompt_ok == Some(false)) {
            issues.push(CompatibilityIssue {
                severity: IssueSeverity::Warning,
                code: "SYSTEM_PROMPT_BLOCKED_BY_UPSTREAM".into(),
                params: None,
                title: "Probe detected that the system prompt may trigger upstream risk control".into(),
                detail: "Testing shows the upstream may block system prompts with this agent's characteristics; the gateway will attempt to sanitize them automatically."
                    .into(),
                suggestion: None,
            });
        }

        // 记录内核自动应用的整形器
        let mut push_shaper = |key: &str, title: &str, detail: &str| {
            auto_shapers.push(key.to_string());
            issues.push(CompatibilityIssue {
                severity: IssueSeverity::AutoShaped,
                code: format!("AUTO_SHAPE_{}", key.to_ascii_uppercase()),
                title: title.to_string(),
                detail: detail.to_string(),
                suggestion: None,
                params: None,
            });
        };

        if egress.constraints.must_stream {
            push_shaper(
                "must_stream",
                "Automatically enable upstream streaming requests",
                "Egress requires streaming; if the ingress request is non-streaming, the kernel will enable streaming and aggregate the response.",
            );
        }
        if egress.constraints.requires_instructions
            && out_proto == WireProtocolKind::OpenaiResponses
        {
            push_shaper(
                "requires_instructions",
                "Automatically map and fill in instructions",
                "The kernel automatically maps system/developer prompts to the Responses instructions field.",
            );
        }
        if egress.constraints.disallow_store && out_proto == WireProtocolKind::OpenaiResponses {
            push_shaper(
                "disallow_store",
                "Automatically inject store: false",
                "Server-side conversation storage is automatically disabled per the egress constraint.",
            );
        }
        if egress.constraints.strip_temperature_on_reasoning {
            push_shaper(
                "strip_temperature",
                "Automatically strip incompatible temperature parameter",
                "Reasoning upstreams do not support sampling temperature; the kernel removes it on egress.",
            );
        }
        if egress.constraints.system_prompt_policy == SystemPromptPolicy::SanitizeAgentOpeners {
            push_shaper(
                "sanitize_agent_openers",
                "Automatically sanitize sensitive agent openers",
                "Before egress, automatically rewrite agent self-description prefixes that may trigger channel blocking.",
            );
        }
        if ingress.quirks.model_id_policy == ModelIdPolicy::AnthropicWhitelistAlias {
            push_shaper(
                "anthropic_whitelist_alias",
                "Automatically enable Claude client model-name aliasing",
                "Non-Anthropic model names are automatically mapped to whitelisted aliases while preserving their real display names.",
            );
        }

        let has_blocker = issues.iter().any(|i| i.severity == IssueSeverity::Blocker);
        let has_warning = issues.iter().any(|i| i.severity == IssueSeverity::Warning);
        let level = if has_blocker {
            CompatibilityLevel::Incompatible
        } else if has_warning {
            CompatibilityLevel::Degraded
        } else {
            CompatibilityLevel::Compatible
        };

        CompatibilityReport {
            level,
            selected_ingress_protocol: Some(in_proto),
            selected_egress_protocol: Some(out_proto),
            transport_mode,
            auto_shapers,
            issues,
            probe_status,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::manifest::{
        EgressConstraints, EgressProvides, IngressOptional, IngressQuirks, IngressRequires,
    };

    fn qoder_ingress() -> IngressProfile {
        IngressProfile {
            wire_protocols: vec![WireProtocolKind::OpenaiChat],
            requires: IngressRequires {
                streaming: true,
                tools: true,
                vision: false,
                thinking: false,
            },
            optional: IngressOptional {
                vision: true,
                thinking: true,
                tool_choice: true,
                count_tokens: false,
                compact: false,
            },
            quirks: IngressQuirks::default(),
            declarative_wiring: None,
        }
    }

    fn codex_sub_egress() -> EgressProfile {
        EgressProfile {
            wire_protocols: vec![WireProtocolKind::OpenaiResponses],
            provides: EgressProvides {
                streaming: true,
                tools: true,
                tool_choice: true,
                vision: true,
                thinking: true,
                encrypted_reasoning: true,
                json_schema: true,
                count_tokens: false,
                compact: true,
            },
            constraints: EgressConstraints {
                must_stream: true,
                requires_instructions: true,
                disallow_store: true,
                strip_temperature_on_reasoning: true,
                system_prompt_policy: SystemPromptPolicy::Standard,
                upstream_buffers_response: false,
            },
            ..Default::default()
        }
    }

    #[test]
    fn codex_egress_supports_qoder_ingress_with_auto_shapers() {
        let report = CompatibilityEngine::evaluate(
            &qoder_ingress(),
            &codex_sub_egress(),
            None,
            &BridgeMatrix::default_kernel(),
            runtime_responses_incremental(),
        );
        assert_eq!(report.level, CompatibilityLevel::Degraded);
        assert_eq!(report.transport_mode, TransportMode::BufferedTranslate);
        assert_eq!(
            report.selected_ingress_protocol,
            Some(WireProtocolKind::OpenaiChat)
        );
        assert_eq!(
            report.selected_egress_protocol,
            Some(WireProtocolKind::OpenaiResponses)
        );
        assert!(report.auto_shapers.contains(&"must_stream".to_string()));
        assert!(report
            .auto_shapers
            .contains(&"requires_instructions".to_string()));
        assert!(report.auto_shapers.contains(&"disallow_store".to_string()));
        assert!(!report
            .issues
            .iter()
            .any(|i| i.severity == IssueSeverity::Blocker));
    }

    #[test]
    fn reports_no_protocol_bridge_when_matrix_lacks_route() {
        let mut matrix = BridgeMatrix::default_kernel();
        matrix.remove(
            WireProtocolKind::OpenaiChat,
            WireProtocolKind::OpenaiResponses,
        );
        let report = CompatibilityEngine::evaluate(
            &qoder_ingress(),
            &codex_sub_egress(),
            None,
            &matrix,
            runtime_responses_incremental(),
        );
        assert_eq!(report.level, CompatibilityLevel::Incompatible);
        let issue = report
            .issues
            .iter()
            .find(|i| i.code == "NO_PROTOCOL_BRIDGE")
            .expect("blocker issue");
        // 协议名不进中文 detail，而是走语言无关的 params，交给前端词典渲染。
        let params = issue.params.as_ref().expect("params");
        assert_eq!(
            params.get("ingress").map(String::as_str),
            Some("openai_chat")
        );
        assert_eq!(
            params.get("egress").map(String::as_str),
            Some("openai_responses")
        );
        assert!(!issue.detail.contains("OpenaiChat"));
    }

    #[test]
    fn every_issue_param_is_non_empty_and_lowercase_slug() {
        // 所有构造点默认 params: None；只有需要语言无关参数的 code 才带 params。
        let report = CompatibilityEngine::evaluate(
            &qoder_ingress(),
            &codex_sub_egress(),
            None,
            &BridgeMatrix::default_kernel(),
            runtime_responses_incremental(),
        );
        for issue in &report.issues {
            for (name, value) in issue.params.iter().flatten() {
                assert!(!value.is_empty(), "{} 参数 {} 为空", issue.code, name);
                assert!(
                    value
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || ",_".contains(c)),
                    "{} 参数 {} 必须是 wire slug，实际 {}",
                    issue.code,
                    name,
                    value
                );
            }
        }
    }

    #[test]
    fn blocks_when_egress_lacks_tools_required_by_coding_agent() {
        let mut web_egress = codex_sub_egress();
        web_egress.provides.tools = false;
        let report = CompatibilityEngine::evaluate(
            &qoder_ingress(),
            &web_egress,
            None,
            &BridgeMatrix::default_kernel(),
            runtime_responses_incremental(),
        );
        assert_eq!(report.level, CompatibilityLevel::Incompatible);
        assert!(report.issues.iter().any(|i| i.code == "MISSING_TOOLS"));
    }

    #[test]
    fn blocks_when_client_cannot_override_base_url() {
        let mut ingress = qoder_ingress();
        ingress.quirks.supports_custom_base_url = false;
        let report = CompatibilityEngine::evaluate(
            &ingress,
            &codex_sub_egress(),
            None,
            &BridgeMatrix::default_kernel(),
            runtime_responses_incremental(),
        );
        assert_eq!(report.level, CompatibilityLevel::Incompatible);
        assert!(report
            .issues
            .iter()
            .any(|i| i.code == "CLIENT_NO_CUSTOM_ENDPOINT"));
    }

    #[test]
    fn probe_override_downgrades_false_static_declaration() {
        let probe = ProbeCapabilities {
            streaming: Some(true),
            tools: Some(false),
            system_prompt_ok: Some(true),
            vision: Some(true),
        };
        let report = CompatibilityEngine::evaluate(
            &qoder_ingress(),
            &codex_sub_egress(),
            Some(&probe),
            &BridgeMatrix::default_kernel(),
            runtime_responses_incremental(),
        );
        assert_eq!(report.level, CompatibilityLevel::Incompatible);
        assert_eq!(report.probe_status, ProbeStatus::ProbeFailed);
        assert!(report.issues.iter().any(|i| i.code == "MISSING_TOOLS"));
    }

    #[test]
    fn inconclusive_probe_stays_unverified_and_keeps_static_provides() {
        // 探针请求失败时调用方返回全空能力；此时不得把静态声明误判为已验证。
        let report = CompatibilityEngine::evaluate(
            &qoder_ingress(),
            &codex_sub_egress(),
            Some(&ProbeCapabilities::default()),
            &BridgeMatrix::default_kernel(),
            runtime_responses_incremental(),
        );
        assert_eq!(report.probe_status, ProbeStatus::Unverified);
        assert!(!report.issues.iter().any(|i| i.code == "MISSING_TOOLS"));
    }

    #[test]
    fn claude_desktop_same_protocol_is_compatible_with_alias_shaper() {
        let claude = IngressProfile {
            wire_protocols: vec![WireProtocolKind::AnthropicMessages],
            requires: IngressRequires {
                streaming: true,
                tools: true,
                vision: false,
                thinking: false,
            },
            optional: IngressOptional::default(),
            quirks: IngressQuirks {
                supports_custom_base_url: true,
                model_id_policy: ModelIdPolicy::AnthropicWhitelistAlias,
                ..Default::default()
            },
            declarative_wiring: None,
        };
        let anthropic_egress = EgressProfile {
            wire_protocols: vec![WireProtocolKind::AnthropicMessages],
            provides: standard_egress(),
            ..Default::default()
        };
        let report = CompatibilityEngine::evaluate(
            &claude,
            &anthropic_egress,
            None,
            &BridgeMatrix::default_kernel(),
            runtime_responses_incremental(),
        );
        assert_eq!(report.level, CompatibilityLevel::Compatible);
        assert_eq!(report.transport_mode, TransportMode::Passthrough);
        assert!(report
            .auto_shapers
            .contains(&"anthropic_whitelist_alias".to_string()));
    }

    #[test]
    fn same_protocol_coding_agent_is_compatible_despite_optional_vision_missing() {
        let mut egress = codex_sub_egress();
        egress.wire_protocols = vec![WireProtocolKind::OpenaiChat];
        egress.provides.vision = false;
        egress.constraints = EgressConstraints::default();

        let report = CompatibilityEngine::evaluate(
            &qoder_ingress(),
            &egress,
            None,
            &BridgeMatrix::default_kernel(),
            runtime_responses_incremental(),
        );
        assert_eq!(report.level, CompatibilityLevel::Compatible);
        assert_eq!(report.transport_mode, TransportMode::Passthrough);
        assert!(report
            .issues
            .iter()
            .any(|i| i.code == "OPTIONAL_VISION_UNSUPPORTED"));
    }

    #[test]
    fn opencode_to_minimax_is_compatible_with_incremental_translate() {
        let mut minimax = codex_sub_egress();
        minimax.wire_protocols = vec![WireProtocolKind::AnthropicMessages];
        minimax.provides.vision = false;
        minimax.provides.encrypted_reasoning = false;
        minimax.constraints = EgressConstraints::default();

        let report = CompatibilityEngine::evaluate(
            &qoder_ingress(),
            &minimax,
            None,
            &BridgeMatrix::default_kernel(),
            runtime_responses_incremental(),
        );
        assert_eq!(report.level, CompatibilityLevel::Compatible);
        assert_eq!(report.transport_mode, TransportMode::IncrementalTranslate);
        assert!(report
            .issues
            .iter()
            .any(|i| i.code == "REASONING_SIGNATURE_STRIPPED"
                && i.severity == IssueSeverity::AutoShaped));
    }

    /// 网关默认开启 Responses 跨协议增量流式时的运行时快照。
    fn runtime_responses_incremental() -> RuntimeStreamingProfile {
        RuntimeStreamingProfile {
            responses_incremental: true,
            private_upstream_incremental: true,
        }
    }

    /// Codex 桌面版的入口画像（与 registry 内置注册表保持一致）。
    fn codex_desktop_ingress() -> IngressProfile {
        IngressProfile {
            wire_protocols: vec![WireProtocolKind::OpenaiResponses],
            requires: IngressRequires {
                streaming: true,
                tools: true,
                vision: false,
                thinking: false,
            },
            optional: IngressOptional {
                vision: true,
                thinking: true,
                tool_choice: true,
                count_tokens: false,
                compact: true,
            },
            quirks: IngressQuirks {
                supports_custom_base_url: true,
                model_id_policy: ModelIdPolicy::Scoped,
                requires_ws_426_fallback: true,
                supports_own_auth_passthrough: true,
            },
            declarative_wiring: None,
        }
    }

    /// 订阅账号出口画像（与内置 provider 的 standard_egress_provides 对齐）。
    fn subscription_chat_egress() -> EgressProfile {
        EgressProfile {
            wire_protocols: vec![WireProtocolKind::OpenaiChat],
            provides: EgressProvides {
                streaming: true,
                tools: true,
                tool_choice: true,
                vision: false,
                thinking: true,
                encrypted_reasoning: false,
                json_schema: true,
                count_tokens: false,
                compact: false,
            },
            constraints: EgressConstraints::default(),
            declarative_http: None,
            default_models: Vec::new(),
            ..Default::default()
        }
    }

    /// 网关开启 Responses 增量流式后，Codex 对订阅出口应当判为「协议兼容」：
    /// 正文逐块下发，工具末尾整块只是形态差异，不该再吃协议族的偏袒惩罚。
    #[test]
    fn codex_ingress_to_subscription_egress_is_compatible_when_responses_streaming_on() {
        let report = CompatibilityEngine::evaluate(
            &codex_desktop_ingress(),
            &subscription_chat_egress(),
            None,
            &BridgeMatrix::default_kernel(),
            runtime_responses_incremental(),
        );
        assert_eq!(report.level, CompatibilityLevel::Compatible);
        assert_eq!(report.transport_mode, TransportMode::IncrementalTranslate);
        assert!(!report
            .issues
            .iter()
            .any(|i| i.code == "BUFFERED_TEXT_STREAM"));
        assert!(report
            .issues
            .iter()
            .any(|i| i.code == "CROSS_PROTOCOL_TOOL_BLOCKED"
                && i.severity == IssueSeverity::AutoShaped));
    }

    /// 关掉增量流式时必须如实降级——整段缓冲是真实的体验差距，不能粉饰。
    #[test]
    fn codex_ingress_degrades_when_responses_streaming_is_off() {
        let report = CompatibilityEngine::evaluate(
            &codex_desktop_ingress(),
            &subscription_chat_egress(),
            None,
            &BridgeMatrix::default_kernel(),
            RuntimeStreamingProfile::default(),
        );
        assert_eq!(report.level, CompatibilityLevel::Degraded);
        assert_eq!(report.transport_mode, TransportMode::BufferedTranslate);
        assert!(report
            .issues
            .iter()
            .any(|i| i.code == "BUFFERED_TEXT_STREAM" && i.severity == IssueSeverity::Warning));
    }

    /// Claude 桌面版跨到订阅出口同样是「工具末尾整块」，级别必须与 Codex 一致：
    /// 不能一个判兼容、另一个判降级。
    #[test]
    fn claude_ingress_to_subscription_egress_matches_codex_bridge_semantics() {
        let claude = IngressProfile {
            wire_protocols: vec![WireProtocolKind::AnthropicMessages],
            requires: IngressRequires {
                streaming: true,
                tools: true,
                vision: false,
                thinking: false,
            },
            optional: IngressOptional {
                vision: true,
                thinking: true,
                tool_choice: true,
                count_tokens: true,
                compact: false,
            },
            quirks: IngressQuirks {
                supports_custom_base_url: true,
                model_id_policy: ModelIdPolicy::AnthropicWhitelistAlias,
                requires_ws_426_fallback: false,
                supports_own_auth_passthrough: false,
            },
            declarative_wiring: None,
        };
        let report = CompatibilityEngine::evaluate(
            &claude,
            &subscription_chat_egress(),
            None,
            &BridgeMatrix::default_kernel(),
            runtime_responses_incremental(),
        );
        assert_eq!(report.level, CompatibilityLevel::Compatible);
        assert_eq!(report.transport_mode, TransportMode::IncrementalTranslate);
        assert!(report
            .issues
            .iter()
            .any(|i| i.code == "CROSS_PROTOCOL_TOOL_BLOCKED"
                && i.severity == IssueSeverity::AutoShaped));
        assert!(!report
            .issues
            .iter()
            .any(|i| i.code == "BUFFERED_TEXT_STREAM"));
    }

    /// Responses 上游 + 非 Responses 客户端：内核暂无逐帧中继，必须如实判为降级。
    #[test]
    fn chat_ingress_to_responses_egress_stays_degraded_without_frame_relay() {
        let report = CompatibilityEngine::evaluate(
            &qoder_ingress(),
            &codex_sub_egress(),
            None,
            &BridgeMatrix::default_kernel(),
            runtime_responses_incremental(),
        );
        assert_eq!(report.level, CompatibilityLevel::Degraded);
        assert_eq!(report.transport_mode, TransportMode::BufferedTranslate);
        assert!(report
            .issues
            .iter()
            .any(|i| i.code == "BUFFERED_TEXT_STREAM"));
    }

    /// 出口上游自身是私有 SSE 时，兼容级别不变（那是出口的能力边界，与入口协议
    /// 无关），但「正文是否成块到达」必须跟着**运行时**如实披露：
    /// - 逐帧转换开启（默认）：网关边收边转，正文增量下发，不能再沿用旧结论；
    /// - 逐帧转换被关掉（急停回滚）：必须披露「正文成块到达」。
    #[test]
    fn buffering_upstream_egress_is_disclosed_only_when_private_streaming_is_off() {
        let mut egress = subscription_chat_egress();
        egress.constraints.upstream_buffers_response = true;
        let report = CompatibilityEngine::evaluate(
            &codex_desktop_ingress(),
            &egress,
            None,
            &BridgeMatrix::default_kernel(),
            runtime_responses_incremental(),
        );
        assert_eq!(report.level, CompatibilityLevel::Compatible);
        assert!(
            !report
                .issues
                .iter()
                .any(|i| i.code == "UPSTREAM_BUFFERS_RESPONSE"),
            "逐帧转换开启时不该再宣称「读全量再转换」"
        );

        let report = CompatibilityEngine::evaluate(
            &codex_desktop_ingress(),
            &egress,
            None,
            &BridgeMatrix::default_kernel(),
            RuntimeStreamingProfile {
                responses_incremental: true,
                private_upstream_incremental: false,
            },
        );
        assert_eq!(report.level, CompatibilityLevel::Compatible);
        assert!(report
            .issues
            .iter()
            .any(|i| i.code == "UPSTREAM_BUFFERS_RESPONSE"
                && i.severity == IssueSeverity::AutoShaped));
    }

    fn standard_egress() -> EgressProvides {
        EgressProvides {
            streaming: true,
            tools: true,
            tool_choice: true,
            vision: true,
            thinking: true,
            encrypted_reasoning: true,
            json_schema: true,
            count_tokens: true,
            compact: false,
        }
    }
}
