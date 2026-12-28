//! 网关层回归测试（从 `gateway/mod.rs` 的整体平移）。

use super::*;
use crate::adapter::common::long_running_http_client;
use crate::domain::{
    resolve_trae_route_meta, AffinityMode, CreatePoolInput, CreatePoolMemberInput, MemberTier,
    PoolStrategy, TraeRouteMeta,
};
use crate::gateway::body_rewrite::{
    move_system_to_user_for_workbuddy, sanitize_workbuddy_chat_body, unflag_workbuddy_text,
};
use crate::gateway::codex_signin::{
    forward_codex_own_signin_request, resolve_codex_own_auth, CodexOwnAuth,
};
use crate::gateway::ir::{to_openai_chat_sse, IrRequest};
use crate::gateway::qoder::{qoder_first_error, qoder_sse_to_openai};
use crate::gateway::relay::{
    drain_openai_events_to_anthropic, openai_frame_tool_calls, sse_error_frame_message,
    tool_call_id_or_index, OpenAiToAnthropicState, Utf8SseDecoder,
};
use crate::gateway::routing::{
    diagnose_unmatched_model, matches_display_prefixed_model, resolve_target_pool_and_model,
};
use crate::gateway::sse_frames::{
    frame_has_token_delta, sse_keepalive_frame, stream_interrupt_frame, update_sse_frame_boundary,
    upstream_error_frame_message,
};
use crate::gateway::trae::{
    build_trae_body, build_trae_body_with_route, merge_trae_arguments, merge_trae_native_calls,
    trae_error_response, trae_first_error, trae_request_builder, trae_sse_to_openai,
    TraeNativeCall, TraeRetryCtx,
};
use crate::gateway::upstream_call::{
    call_upstream_member, parse_upstream_response_body, parse_upstream_response_body_raw,
};
use crate::gateway::upstream_classify::error_code_in_success_body;
use crate::gateway::upstream_classify::{
    account_unusable_recovery_ms, auth_expired_reason, is_account_unusable_message,
    is_auth_expired_response, is_concurrency_limit_response, is_doubao_moderation_block,
    is_transient_transport_error, normalize_success_body_error, redact_upstream_body,
};
use crate::gateway::urlguard::validate_custom_base_url_with_lan;
use serde_json::json;
use std::path::Path;
use tokio::io::AsyncReadExt;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[test]
fn trae_sse_to_openai_emits_text_and_done() {
    // output 事件承载增量；extra_info/metadata/timing_cost 等控制事件即使带 content
    // 也不能当正文（extra_info.content 是全量答案 JSON，必须忽略）。
    let raw = "event: output\ndata: {\"response\":\"你好\"}\n\nevent: output\ndata: {\"content\":\"世界\"}\n\nevent: extra_info\ndata: {\"content\":\"{\\\"reasoning_content\\\":\\\"全量答案\\\"}\"}\n\nevent: metadata\ndata: {\"model\":\"\"}\n\nevent: done\ndata: {\"finish_reason\":\"stop\"}\n\n";
    let sse = trae_sse_to_openai(raw, "trae-model", "trae-model", &[]);
    assert!(sse.contains("\"object\":\"chat.completion.chunk\""));
    assert!(sse.contains("你好"));
    assert!(sse.contains("世界"));
    assert!(
        !sse.contains("全量答案"),
        "extra_info.content must be ignored: {sse}"
    );
    assert!(sse.contains("\"finish_reason\":\"stop\""));
    assert!(sse.trim_end().ends_with("data: [DONE]"));
}

#[test]
fn trae_sse_to_openai_reads_text_call_into_tool_calls() {
    // 真实形态：模型把调用写进正文（双全角竖线、标签名前一个空格、闭合漏竖线），
    // 客户端只认 tool_calls，这里必须读成结构并把标记从正文剥净。
    let call = concat!(
        "<｜｜DSML｜｜ calls>\n",
        "<｜｜DSML｜｜ invoke name=\"bash\">\n",
        "<｜｜DSML｜｜ parameter name=\"command\" string=\"true\">pwd</｜｜DSML｜｜ parameter>\n",
        "</｜｜DSML｜｜ invoke>\n",
        "</｜｜DSML｜｜ calls>"
    );
    let raw = format!(
        "event: output\ndata: {}\n\nevent: done\ndata: {{\"finish_reason\":\"stop\"}}\n\n",
        json!({ "response": call })
    );
    let names = vec!["bash".to_string()];
    let sse = trae_sse_to_openai(&raw, "trae-model", "trae-model", &names);
    assert!(!sse.contains("DSML"), "标记必须剥净: {sse}");
    assert!(
        sse.contains("\"finish_reason\":\"tool_calls\""),
        "应结束于工具调用: {sse}"
    );
    assert!(sse.contains("\"name\":\"bash\""), "{sse}");
    assert!(sse.contains("pwd"), "参数要下发: {sse}");
}

/// 真实字节（2026-12-04 抓包，QWITCH_TRACE_TRAE_RAW）：Trae 在 tools 生效时
/// 不回正文，而是把调用放在 `output` 事件的 `tool_calls` 里，参数分片追加、
/// 只有首片带 id/name。漏读这条通道 → 该轮只剩 reasoning，客户端判 EMPTY_RESPONSE。
#[test]
fn trae_sse_to_openai_keeps_native_tool_calls() {
    let raw = concat!(
        "event: output\ndata: {\"response\":\"\",\"reasoning_content\":\"Let me run ls.\",\"tool_calls\":null}\n\n",
        "event: output\ndata: {\"response\":\"\",\"reasoning_content\":null,\"tool_calls\":[{\"index\":0,\"id\":\"call_00_rfq7l7ir6wzq19o5sxd7amai\",\"type\":\"function\",\"function_call\":{\"name\":\"bash\",\"arguments\":\"\"}}]}\n\n",
        "event: output\ndata: {\"response\":\"\",\"reasoning_content\":null,\"tool_calls\":[{\"index\":0,\"id\":\"\",\"type\":\"\",\"function_call\":{\"name\":\"\",\"arguments\":\"{\\\"command\\\": \\\"pwd \\\"\"}}]}\n\n",
        "event: output\ndata: {\"response\":\"\",\"reasoning_content\":null,\"tool_calls\":[{\"index\":0,\"id\":\"\",\"type\":\"\",\"function_call\":{\"name\":\"\",\"arguments\":\"&& ls -la\\\", \\\"description\\\": \\\"列出根目录\\\"}\"}}]}\n\n",
        "event: token_usage\ndata: {\"prompt_tokens\":16877,\"completion_tokens\":195}\n\n",
        "event: done\ndata: {\"finish_reason\":\"stop\"}\n\n"
    );
    let names = vec!["bash".to_string()];
    let sse = trae_sse_to_openai(raw, "trae-model", "trae-model", &names);
    assert!(
        sse.contains("\"finish_reason\":\"tool_calls\""),
        "原生调用必须把收尾改成 tool_calls: {sse}"
    );
    assert!(sse.contains("\"name\":\"bash\""), "{sse}");
    assert!(
        sse.contains("call_00_rfq7l7ir6wzq19o5sxd7amai"),
        "Trae 给的调用 id 要原样下发（客户端按它对 tool 结果）: {sse}"
    );
    assert!(sse.contains("ls -la"), "参数分片必须拼全: {sse}");
    assert!(sse.contains("列出根目录"), "参数分片必须拼全: {sse}");
    assert!(sse.contains("Let me run ls."), "思考不能丢: {sse}");
}

#[test]
fn trae_native_arguments_merge_fragments_and_snapshots() {
    let mut acc: Vec<TraeNativeCall> = Vec::new();
    let piece = |args: &str| json!({ "index": 0, "function_call": { "arguments": args } });
    merge_trae_native_calls(
        &mut acc,
        &[json!({
            "index": 0, "id": "call_1", "function_call": { "name": "bash", "arguments": "" }
        })],
    );
    // 增量片段
    merge_trae_native_calls(&mut acc, &[piece("{\"command\":")]);
    merge_trae_native_calls(&mut acc, &[piece("\"ls\"")]);
    merge_trae_native_calls(&mut acc, &[piece("}")]);
    // 全量快照（到目前为止的完整参数再来一遍，只是多了 description）
    let full = "{\"command\":\"ls\",\"description\":\"列目录\"}";
    merge_trae_native_calls(&mut acc, &[piece(full)]);
    assert_eq!(acc.len(), 1);
    assert_eq!(acc[0].name, "bash");
    assert_eq!(acc[0].id, "call_1");
    let args: Value = serde_json::from_str(&acc[0].arguments).expect("参数必须是完整 JSON");
    assert_eq!(args["command"], "ls");
    assert_eq!(args["description"], "列目录");
}

#[test]
fn trae_sse_to_openai_reads_usage_from_input_output_keys() {
    let raw = "event: output\ndata: {\"response\":\"hi\"}\n\nevent: token_usage\ndata: {\"input_tokens\":9020,\"output_tokens\":199}\n\nevent: done\ndata: {}\n\n";
    let sse = trae_sse_to_openai(raw, "trae-model", "trae-model", &[]);
    assert!(sse.contains("\"prompt_tokens\":9020"), "{sse}");
    assert!(sse.contains("\"completion_tokens\":199"), "{sse}");
    assert!(sse.contains("\"total_tokens\":9219"), "{sse}");
}

#[test]
fn build_trae_body_keeps_tools_and_native_tool_turns() {
    use crate::gateway::ir::{IrMessage, IrPart, IrRole};
    let ir = IrRequest {
        incoming_protocol: WireProtocolKind::OpenaiChat,
        model: "trae_cn/deepseek-v4.1-flash".to_string(),
        stream: true,
        system_prompt: Some("sys".to_string()),
        messages: vec![
            IrMessage {
                role: IrRole::User,
                parts: vec![IrPart::Text("列目录".to_string())],
            },
            IrMessage {
                role: IrRole::Assistant,
                parts: vec![IrPart::ToolCall {
                    id: "call_1".to_string(),
                    name: "bash".to_string(),
                    args_json: "{\"command\":\"pwd\"}".to_string(),
                }],
            },
            IrMessage {
                role: IrRole::Tool,
                parts: vec![IrPart::ToolResult {
                    call_id: "call_1".to_string(),
                    content: "/tmp".to_string(),
                    is_error: false,
                }],
            },
        ],
        tools: vec![json!({
            "type": "function",
            "function": {
                "name": "bash",
                "description": "run a command",
                "parameters": {"type": "object", "properties": {"command": {"type": "string"}}}
            }
        })],
        tool_choice: Some(json!("auto")),
        max_tokens: Some(1024),
        temperature: None,
        thinking: None,
        session: None,
        raw_body: None,
        is_compact: false,
    };
    let body = build_trae_body(&ir, "deepseek-v4.1-flash").expect("应能构造请求体");
    // Trae 只认字符串形态的 parameters，传对象会被判 4001
    assert!(
        body["tools"][0]["function"]["parameters"].is_string(),
        "parameters 必须是 JSON 字符串: {body}"
    );
    assert_eq!(body["tools"][0]["function"]["name"], "bash");
    assert_eq!(body["tool_choice"], "auto");
    let msgs = body["messages"].as_array().expect("messages");
    let assistant = msgs
        .iter()
        .find(|m| m["role"] == "assistant")
        .expect("assistant 回合");
    assert_eq!(assistant["tool_calls"][0]["function_call"]["name"], "bash");
    assert_eq!(assistant["tool_calls"][0]["id"], "call_1");
    let tool = msgs
        .iter()
        .find(|m| m["role"] == "tool")
        .expect("tool 回合");
    assert_eq!(tool["tool_call_id"], "call_1");
    assert!(tool["content"].is_array(), "content 必须是块数组: {body}");
    // 内容块必须是带 type 的规范形态 {type:"text", text:...}
    assert_eq!(
        tool["content"][0]["type"], "text",
        "content 块需带 type: {body}"
    );
}

#[test]
fn build_trae_body_always_sends_max_tokens_default() {
    // 回归：Agent 常不显式给 max_tokens。若不兜底，Trae 会把回复砍在 2000 token
    // （表现为「回复很短、任务没做完」）。这里断言无任何上限时仍下发一个足够大的值。
    use crate::gateway::ir::{IrMessage, IrPart, IrRole};
    let ir = IrRequest {
        incoming_protocol: WireProtocolKind::OpenaiChat,
        model: "trae_cn/deepseek-v4.1-flash".to_string(),
        stream: true,
        system_prompt: None,
        messages: vec![IrMessage {
            role: IrRole::User,
            parts: vec![IrPart::Text("hi".to_string())],
        }],
        tools: vec![],
        tool_choice: None,
        max_tokens: None,
        temperature: None,
        thinking: None,
        session: None,
        raw_body: None,
        is_compact: false,
    };
    let route = TraeRouteMeta {
        config_name: "deepseek-v4.1-flash".to_string(),
        ..Default::default()
    };
    let body = build_trae_body_with_route(&ir, &route).expect("构造请求体");
    let mt = body["max_tokens"].as_u64().expect("必须带 max_tokens");
    assert!(mt > 2000, "max_tokens 必须大于 2000 以免被截断，实际 {mt}");
}

#[test]
fn build_trae_body_session_id_stable_per_session() {
    // 回归：同一会话多轮必须得到同一 session_id（否则 Trae 每轮当新对话、丢上下文，
    // 多轮工具任务退化成「回个短句不干活」）；不同会话必须不同。
    fn make(session: Option<&str>) -> Value {
        use crate::gateway::ir::{IrMessage, IrPart, IrRole};
        let ir = IrRequest {
            incoming_protocol: WireProtocolKind::OpenaiChat,
            model: "trae_cn/deepseek-v4.1-flash".to_string(),
            stream: true,
            system_prompt: None,
            messages: vec![IrMessage {
                role: IrRole::User,
                parts: vec![IrPart::Text("hi".to_string())],
            }],
            tools: vec![],
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            thinking: None,
            session: session.map(str::to_string),
            raw_body: None,
            is_compact: false,
        };
        let route = TraeRouteMeta {
            config_name: "deepseek-v4.1-flash".to_string(),
            ..Default::default()
        };
        build_trae_body_with_route(&ir, &route).expect("构造请求体")
    }
    let a1 = make(Some("conv-abc"))["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    let a2 = make(Some("conv-abc"))["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    let b = make(Some("conv-xyz"))["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(a1, a2, "同一会话两轮 session_id 必须一致");
    assert_ne!(a1, b, "不同会话 session_id 必须不同");
}

#[test]
fn build_trae_body_clamps_default_max_tokens_by_context_window() {
    // 回归：模型元数据缺 max_output_tokens 时不能用 8192 硬顶；
    // 小上下文模型必须按窗口收敛，否则上游直接 400。
    use crate::gateway::ir::{IrMessage, IrPart, IrRole};
    fn make(context_window: Option<u64>) -> Value {
        let ir = IrRequest {
            incoming_protocol: WireProtocolKind::OpenaiChat,
            model: "trae_cn/m".to_string(),
            stream: true,
            system_prompt: None,
            messages: vec![IrMessage {
                role: IrRole::User,
                parts: vec![IrPart::Text("hi".to_string())],
            }],
            tools: vec![],
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            thinking: None,
            session: None,
            raw_body: None,
            is_compact: false,
        };
        let route = TraeRouteMeta {
            config_name: "m".to_string(),
            context_window,
            ..Default::default()
        };
        build_trae_body_with_route(&ir, &route).expect("构造请求体")
    }
    assert_eq!(make(Some(4096))["max_tokens"].as_u64(), Some(2048));
    assert_eq!(make(Some(200_000))["max_tokens"].as_u64(), Some(8192));
    assert_eq!(make(None)["max_tokens"].as_u64(), Some(8192));
}

#[test]
fn build_trae_body_keeps_multimodal_placeholder() {
    // 回归：Trae 只吃文本，图片/附件块不能静默消失，至少要留占位符。
    use crate::gateway::ir::{IrMessage, IrPart, IrRole};
    let ir = IrRequest {
        incoming_protocol: WireProtocolKind::OpenaiChat,
        model: "trae_cn/m".to_string(),
        stream: true,
        system_prompt: None,
        messages: vec![IrMessage {
            role: IrRole::User,
            parts: vec![
                IrPart::Text("看这张图".to_string()),
                IrPart::Image {
                    media_type: "image/png".to_string(),
                    data_base64: Some("aGVsbG8=".to_string()),
                    url: None,
                },
            ],
        }],
        tools: vec![],
        tool_choice: None,
        max_tokens: None,
        temperature: None,
        thinking: None,
        session: None,
        raw_body: None,
        is_compact: false,
    };
    let route = TraeRouteMeta {
        config_name: "m".to_string(),
        ..Default::default()
    };
    let body = build_trae_body_with_route(&ir, &route).expect("构造请求体");
    let text = body["messages"][0]["content"][0]["text"]
        .as_str()
        .unwrap_or("");
    assert!(text.contains("看这张图"), "{body}");
    assert!(text.contains("[图片]"), "图片块不能被静默丢弃: {body}");
}

#[test]
fn build_trae_body_merges_consecutive_same_role() {
    // 回归：Trae 不接受两条同角色相邻消息；连续 assistant / 连续 user 必须折叠。
    use crate::gateway::ir::{IrMessage, IrPart, IrRole};
    let ir = IrRequest {
        incoming_protocol: WireProtocolKind::OpenaiChat,
        model: "trae_cn/deepseek-v4.1-flash".to_string(),
        stream: true,
        system_prompt: None,
        messages: vec![
            IrMessage {
                role: IrRole::User,
                parts: vec![IrPart::Text("第一段".to_string())],
            },
            IrMessage {
                role: IrRole::User,
                parts: vec![IrPart::Text("第二段".to_string())],
            },
            IrMessage {
                role: IrRole::Assistant,
                parts: vec![IrPart::Text("a1".to_string())],
            },
            IrMessage {
                role: IrRole::Assistant,
                parts: vec![IrPart::Text("a2".to_string())],
            },
        ],
        tools: vec![],
        tool_choice: None,
        max_tokens: None,
        temperature: None,
        thinking: None,
        session: None,
        raw_body: None,
        is_compact: false,
    };
    let route = TraeRouteMeta {
        config_name: "deepseek-v4.1-flash".to_string(),
        ..Default::default()
    };
    let body = build_trae_body_with_route(&ir, &route).expect("构造请求体");
    let msgs = body["messages"].as_array().expect("messages");
    // 两条 user 应折叠成一条，两条 assistant 折叠成一条 → 共 2 条
    assert_eq!(msgs.len(), 2, "连续同角色消息必须折叠: {body}");
    assert_eq!(msgs[0]["role"], "user");
    let u = msgs[0]["content"][0]["text"].as_str().unwrap();
    assert!(
        u.contains("第一段") && u.contains("第二段"),
        "user 正文需合并: {body}"
    );
    assert_eq!(msgs[1]["role"], "assistant");
    let a = msgs[1]["content"][0]["text"].as_str().unwrap();
    assert!(
        a.contains("a1") && a.contains("a2"),
        "assistant 正文需合并: {body}"
    );
}

#[test]
fn build_trae_body_without_tools_flattens_calls_to_text() {
    use crate::gateway::ir::{IrMessage, IrPart, IrRole};
    let ir = IrRequest {
        incoming_protocol: WireProtocolKind::OpenaiChat,
        model: "trae_cn/m".to_string(),
        stream: true,
        system_prompt: None,
        messages: vec![IrMessage {
            role: IrRole::Assistant,
            parts: vec![IrPart::ToolCall {
                id: "call_9".to_string(),
                name: "bash".to_string(),
                args_json: "{\"command\":\"ls\"}".to_string(),
            }],
        }],
        tools: Vec::new(),
        tool_choice: None,
        max_tokens: None,
        temperature: None,
        thinking: None,
        session: None,
        raw_body: None,
        is_compact: false,
    };
    let body = build_trae_body(&ir, "m").expect("应能构造请求体");
    assert!(body.get("tools").is_none(), "没有声明工具就不发 tools");
    let text = body["messages"][0]["content"][0]["text"]
        .as_str()
        .expect("文本块");
    assert!(text.contains("<tool_call>"), "应降级成文本形态: {text}");
    assert!(text.contains("ls"), "{text}");
}

#[test]
fn build_trae_body_with_route_configures_max_mode() {
    use crate::gateway::ir::{IrMessage, IrPart, IrRole};
    let ir = IrRequest {
        incoming_protocol: WireProtocolKind::OpenaiChat,
        model: "trae_cn/deepseek-v4.1-flash@max".to_string(),
        stream: true,
        system_prompt: None,
        messages: vec![IrMessage {
            role: IrRole::User,
            parts: vec![IrPart::Text("hello".to_string())],
        }],
        tools: Vec::new(),
        tool_choice: None,
        max_tokens: None,
        temperature: None,
        thinking: None,
        session: None,
        raw_body: None,
        is_compact: false,
    };
    let route = TraeRouteMeta {
        config_name: "deepseek-v4.1-flash".to_string(),
        model_name: Some("DeepSeek-V4.1-Flash__max".to_string()),
        is_max: true,
        context_window: Some(1_000_000),
        max_output_tokens: Some(65_536),
        reasoning_levels: Vec::new(),
    };
    let body = build_trae_body_with_route(&ir, &route).expect("应能构造 MAX 请求体");
    assert_eq!(body["config_name"], "deepseek-v4.1-flash");
    assert_eq!(body["model"], "deepseek-v4.1-flash");
    assert_eq!(body["model_name"], "DeepSeek-V4.1-Flash__max");
    assert_eq!(body["max_tokens"], 65_536);
    assert_eq!(
        body["user_message_context"]["model_info"]["prompt_max_tokens"],
        1_000_000 - 65_536
    );
}

#[test]
fn build_trae_body_with_route_sends_only_declared_reasoning_effort() {
    use crate::gateway::ir::{IrMessage, IrPart, IrRole, ReasoningEffort, ThinkingMode};

    let ir = |thinking| IrRequest {
        incoming_protocol: WireProtocolKind::OpenaiChat,
        model: "trae_cn/deepseek-v4.1-flash".to_string(),
        stream: true,
        system_prompt: None,
        messages: vec![IrMessage {
            role: IrRole::User,
            parts: vec![IrPart::Text("hello".to_string())],
        }],
        tools: Vec::new(),
        tool_choice: None,
        max_tokens: None,
        temperature: None,
        thinking,
        session: None,
        raw_body: None,
        is_compact: false,
    };
    let route = TraeRouteMeta {
        config_name: "deepseek-v4.1-flash".to_string(),
        model_name: None,
        is_max: false,
        context_window: None,
        max_output_tokens: None,
        reasoning_levels: vec!["light".into(), "high".into(), "extra_high".into()],
    };

    let high = build_trae_body_with_route(
        &ir(Some(ThinkingMode::Effort(ReasoningEffort::High))),
        &route,
    )
    .expect("应能构造请求体");
    assert_eq!(high["reasoning_effort"], "high");

    let low = build_trae_body_with_route(
        &ir(Some(ThinkingMode::Effort(ReasoningEffort::Low))),
        &route,
    )
    .expect("应能构造请求体");
    assert_eq!(low["reasoning_effort"], "light");

    // 模型未声明的档位不发，交给上游默认
    let medium = build_trae_body_with_route(
        &ir(Some(ThinkingMode::Effort(ReasoningEffort::Medium))),
        &route,
    )
    .expect("应能构造请求体");
    assert!(medium.get("reasoning_effort").is_none());

    // 未指定思考时请求体保持原行为
    let none = build_trae_body_with_route(&ir(None), &route).expect("应能构造请求体");
    assert!(none.get("reasoning_effort").is_none());

    // 模型没有声明任何档位时不发送
    let mut no_levels = route.clone();
    no_levels.reasoning_levels.clear();
    let empty = build_trae_body_with_route(
        &ir(Some(ThinkingMode::Effort(ReasoningEffort::High))),
        &no_levels,
    )
    .expect("应能构造请求体");
    assert!(empty.get("reasoning_effort").is_none());
}

#[test]
fn trae_first_error_detects_error_event() {
    let raw = "event: error\ndata: {\"code\":4001,\"message\":\"param is invalid\"}\n\n";
    let (code, msg) = trae_first_error(200, raw).expect("应识别错误事件");
    assert_eq!(code.as_deref(), Some("4001"));
    assert!(msg.contains("param is invalid"));
    // 正常输出不算错误
    let ok = "event: output\ndata: {\"response\":\"hi\"}\n\nevent: done\ndata: {}\n\n";
    assert!(trae_first_error(200, ok).is_none());
}

#[test]
fn qoder_sse_to_openai_unwraps_envelope() {
    // 贴近真实的 Qoder SSE：文本帧 + finish 帧（delta.content 空）+ 仅 usage 的 choices:[] 帧
    // + [DONE] + 末尾 event:finish 元信息帧。
    let raw = concat!(
        "data: {\"statusCodeValue\":200,\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"content\\\":\\\"你好\\\"},\\\"index\\\":0}]}\"}\n\n",
        "data: {\"statusCodeValue\":200,\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"content\\\":\\\"世界\\\"},\\\"index\\\":0}]}\"}\n\n",
        "data: {\"statusCodeValue\":200,\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"content\\\":\\\"\\\"},\\\"finish_reason\\\":\\\"stop\\\",\\\"index\\\":0}]}\"}\n\n",
        "data: {\"statusCodeValue\":200,\"body\":\"{\\\"choices\\\":[],\\\"usage\\\":{\\\"prompt_tokens\\\":10,\\\"completion_tokens\\\":3,\\\"total_tokens\\\":13}}\"}\n\n",
        "data: {\"statusCodeValue\":200,\"body\":\"[DONE]\",\"statusCode\":\"OK\"}\n\n",
        "event:finish\ndata: {\"firstTokenDuration\":356}\n\n",
    );
    let sse = qoder_sse_to_openai(raw, "qoder-model", &[]);
    assert!(sse.contains("\"object\":\"chat.completion.chunk\""));
    assert!(sse.contains("你好"));
    assert!(sse.contains("世界"));
    assert!(sse.contains("\"finish_reason\":\"stop\""));
    assert!(sse.contains("\"total_tokens\":13"));
    assert!(!sse.contains("\"tool_calls\":null"));
    assert!(sse.trim_end().ends_with("data: [DONE]"));
}

#[test]
fn qoder_first_error_detects_non_200_frame() {
    // HTTP 200 但帧内 statusCodeValue=400
    let raw = "data: {\"statusCodeValue\":400,\"body\":\"bad model\"}\n\n";
    let (code, msg) = qoder_first_error(200, raw).expect("应识别非 200 帧");
    assert_eq!(code.as_deref(), Some("400"));
    assert!(msg.contains("bad model"));
    // 正常帧不算错误
    let ok = "data: {\"statusCodeValue\":200,\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"content\\\":\\\"x\\\"}}]}\"}\n\n";
    assert!(qoder_first_error(200, ok).is_none());
}

#[tokio::test]
async fn gateway_lobsterai_routes_via_api_proxy_and_streams() {
    // 有道龙虾：上游是 {base}/v1/chat/completions（base=.../api/proxy），OpenAI 兼容 SSE
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/proxy/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"龙虾\"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2,\"total_tokens\":7}}\n\n",
                    "data: [DONE]\n\n"
                )),
        )
        .mount(&mock)
        .await;

    let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
        "lobsterai",
        "deepseek-flash",
        format!("{}/api/proxy", mock.uri()),
        "lobster",
    )
    .await;
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-opencode")
        .json(&json!({"model": model_id, "stream": true, "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains("龙虾"), "body: {body}");
    assert!(body.contains("你好"), "body: {body}");

    // 校验请求带上了 LobsterAI 客户端头
    let received = mock.received_requests().await.unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(
        received[0]
            .headers
            .get("user-agent")
            .unwrap()
            .to_str()
            .unwrap(),
        "LobsterAI/2026.11.20"
    );
    assert!(received[0]
        .headers
        .get("x-lobsterai-client-capabilities")
        .is_some());
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn gateway_trae_builds_content_array_and_converts_sse() {
    // Trae CN：POST /api/agent/v3/llm_utils_chat，请求消息 content 必须是数组块，
    // 响应 event:output 承载增量，extra_info 的 content 必须忽略。
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/agent/v3/llm_utils_chat"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(concat!(
                    "event: output\ndata: {\"response\":\"\",\"reasoning_content\":\"思考\"}\n\n",
                    "event: output\ndata: {\"response\":\"豆包\",\"reasoning_content\":\"\"}\n\n",
                    "event: output\ndata: {\"response\":\"你好\",\"reasoning_content\":\"\"}\n\n",
                    "event: extra_info\ndata: {\"content\":\"{\\\"reasoning_content\\\":\\\"应为噪声\\\"}\"}\n\n",
                    "event: token_usage\ndata: {\"prompt_tokens\":9,\"completion_tokens\":4,\"total_tokens\":13}\n\n",
                    "event: done\ndata: {\"finish_reason\":\"stop\"}\n\n",
                )),
        )
        .mount(&mock)
        .await;

    let (_db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("trae_cn", "Doubao-Seed-2.1-Turbo", mock.uri(), "trae")
            .await;
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-opencode")
        .json(&json!({"model": model_id, "stream": true, "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains("豆包"), "body: {body}");
    assert!(body.contains("你好"), "body: {body}");
    assert!(body.contains("思考"), "reasoning should stream: {body}");
    assert!(
        !body.contains("应为噪声"),
        "extra_info must be ignored: {body}"
    );
    assert!(body.contains("\"finish_reason\":\"stop\""), "body: {body}");
    assert!(body.contains("\"total_tokens\":13"), "body: {body}");
    assert!(body.trim_end().ends_with("data: [DONE]"), "body: {body}");

    // 校验上游请求体：messages[].content 是数组块，function/config_name/model 正确
    let received = mock.received_requests().await.unwrap();
    assert_eq!(received.len(), 1);
    let req_json: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert_eq!(req_json["function"], "chat_v3");
    assert_eq!(req_json["config_name"], "Doubao-Seed-2.1-Turbo");
    assert_eq!(req_json["stream"], true);
    assert!(
        req_json["messages"][0]["content"].is_array(),
        "content must be array: {req_json}"
    );
    assert!(received[0].headers.get("authorization").is_some());
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn gateway_trae_passes_tools_and_converts_text_calls() {
    // 端到端复现线上现象：客户端带 tools 请求 → 上游只回「正文里写着 DSML 的调用」。
    // 期望：请求侧把 tools 发出去（parameters 是字符串），响应侧把标记读成 tool_calls。
    let mock = MockServer::start().await;
    let call = concat!(
        "<｜｜DSML｜｜ calls>\n",
        "<｜｜DSML｜｜ invoke name=\"bash\">\n",
        "<｜｜DSML｜｜ parameter name=\"command\" string=\"true\">pwd</｜｜DSML｜｜ parameter>\n",
        "</｜｜DSML｜｜ invoke>\n",
        "</｜｜DSML｜｜ calls>"
    );
    Mock::given(method("POST"))
        .and(path("/api/agent/v3/llm_utils_chat"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(format!(
                    "event: output\ndata: {}\n\nevent: done\ndata: {{\"finish_reason\":\"stop\"}}\n\n",
                    json!({ "response": call })
                )),
        )
        .mount(&mock)
        .await;

    let (_db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("trae_cn", "Doubao-Seed-2.1-Turbo", mock.uri(), "trae")
            .await;
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-opencode")
        .json(&json!({
            "model": model_id,
            "stream": true,
            "messages": [{ "role": "user", "content": "列目录" }],
            "tools": [{
                "type": "function",
                "function": {
                    "name": "bash",
                    "description": "run a command",
                    "parameters": { "type": "object", "properties": { "command": { "type": "string" } } }
                }
            }],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(!body.contains("DSML"), "标记必须剥净: {body}");
    assert!(
        body.contains("\"finish_reason\":\"tool_calls\""),
        "应结束于工具调用: {body}"
    );
    assert!(body.contains("\"name\":\"bash\""), "{body}");
    assert!(body.contains("pwd"), "{body}");

    let received = mock.received_requests().await.unwrap();
    assert_eq!(received.len(), 1);
    let req_json: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert!(
        req_json["tools"][0]["function"]["parameters"].is_string(),
        "parameters 必须是 JSON 字符串: {req_json}"
    );
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn gateway_trae_asks_again_when_first_reply_only_reasons() {
    // 线上真实形态：Trae 只回了 reasoning 就 done，正文与调用都为空。
    // 期望网关自己追问一次（带 THINK_ON），并把第二次的正文交给客户端，
    // 不要把一个空回合丢给客户端去退避重试。
    let mock = MockServer::start().await;
    let reasoning_only = "event: output\ndata: {\"response\":\"\",\"reasoning_content\":\"Let me look.\",\"tool_calls\":null}\n\nevent: done\ndata: {\"finish_reason\":\"stop\"}\n\n";
    Mock::given(method("POST"))
        .and(path("/api/agent/v3/llm_utils_chat"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(reasoning_only),
        )
        .up_to_n_times(1)
        .mount(&mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/agent/v3/llm_utils_chat"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(
                    "event: output\ndata: {\"response\":\"根目录有 src 和 docs。\"}\n\nevent: done\ndata: {\"finish_reason\":\"stop\"}\n\n",
                ),
        )
        .mount(&mock)
        .await;

    let (db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("trae_cn", "Doubao-Seed-2.1-Turbo", mock.uri(), "trae")
            .await;
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-opencode")
        .json(&json!({
            "model": model_id,
            "stream": true,
            "messages": [{ "role": "user", "content": "根目录有什么" }],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(
        body.contains("根目录有 src 和 docs。"),
        "追问得到的正文必须下发: {body}"
    );
    assert!(body.contains("Let me look."), "第一轮的思考不能丢: {body}");

    let received = mock.received_requests().await.unwrap();
    assert_eq!(received.len(), 2, "空回合必须只追问一次");
    let retry: Value = serde_json::from_slice(&received[1].body).unwrap();
    let msgs = retry["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 1, "相邻 user 消息要合并成一条: {retry}");
    assert!(
        msgs[0]["content"][0]["text"]
            .as_str()
            .is_some_and(|t| t.contains("Do not start the reasoning over")),
        "追问要明确告诉模型别再从头推理: {retry}"
    );

    // 追问必须在路由轨迹里体现为独立 attempt，且不能把同账号追问误记成 Failover。
    let mut trace = None;
    for _ in 0..40 {
        if let Some(t) = db.list_routing_traces(1).unwrap().into_iter().next() {
            if t.attempts.len() >= 2 {
                trace = Some(t);
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let trace = trace.expect("追问后应落库包含两条 attempt 的路由轨迹");
    assert_eq!(trace.status, RoutingTraceStatus::Success, "{trace:?}");
    assert_eq!(trace.attempts.len(), 2, "{:?}", trace.attempts);
    assert_eq!(trace.attempts[0].outcome, RoutingAttemptOutcome::Ok);
    assert_eq!(trace.attempts[1].outcome, RoutingAttemptOutcome::FollowUp);
    assert_eq!(
        trace.attempts[1].account_label, trace.attempts[0].account_label,
        "追问应记在同一账号下: {:?}",
        trace.attempts
    );
    assert_eq!(trace.attempts[1].tool_id, "trae_cn");
    assert!(
        trace.attempts[1]
            .detail
            .contains("ERR_GATEWAY_EMPTY_TURN_FOLLOW_UP|ok"),
        "{:?}",
        trace.attempts[1]
    );

    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn trae_buffered_follow_up_records_tracker_attempt() {
    let mock = MockServer::start().await;
    let reasoning_only = "event: output\ndata: {\"response\":\"\",\"reasoning_content\":\"Let me look.\",\"tool_calls\":null}\n\nevent: done\ndata: {\"finish_reason\":\"stop\"}\n\n";
    Mock::given(method("POST"))
        .and(path("/api/agent/v3/llm_utils_chat"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(reasoning_only),
        )
        .up_to_n_times(1)
        .mount(&mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/agent/v3/llm_utils_chat"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(
                    "event: output\ndata: {\"response\":\"根目录有 src 和 docs。\"}\n\nevent: done\ndata: {\"finish_reason\":\"stop\"}\n\n",
                ),
        )
        .mount(&mock)
        .await;

    let member = PoolMember {
        id: "m1".into(),
        account_id: "acc-1".into(),
        tool_id: "trae_cn".into(),
        label: "Trae 账号".into(),
        uid_masked: "uid-***".into(),
        supported_models: vec!["trae_cn/deepseek-v4".into()],
        tier: MemberTier::T1Primary,
        channel: crate::domain::UpstreamChannel::RustNative,
        enabled: true,
        priority: 0,
        quota_percent: 100,
        quota_text: "100%".into(),
        quota_sort_value: 100.0,
        cooldown_until_ms: None,
        is_active_on_client: None,
        account_status: None,
        code_arts_mode: None,
        last_latency_ms: None,
    };
    let mut extra = HashMap::new();
    extra.insert("base_url".into(), mock.uri());
    let cred = CredentialEnvelope {
        tool_id: "trae_cn".into(),
        uid: "uid-1".into(),
        display_name: None,
        display_email: None,
        payload: CredentialPayload::Token {
            access_token: "tok-trae".into(),
            refresh_token: None,
            expires_at: None,
            extra,
        },
    };
    let ir = IrRequest {
        incoming_protocol: WireProtocolKind::OpenaiChat,
        model: "trae_cn/deepseek-v4".into(),
        stream: true,
        system_prompt: None,
        messages: vec![crate::gateway::ir::IrMessage {
            role: crate::gateway::ir::IrRole::User,
            parts: vec![crate::gateway::ir::IrPart::Text("根目录有什么".into())],
        }],
        tools: Vec::new(),
        tool_choice: None,
        max_tokens: None,
        temperature: None,
        thinking: None,
        session: Some("sess-buffered".into()),
        raw_body: None,
        is_compact: false,
    };
    let tracker = FollowUpTracker::new();
    let client = long_running_http_client();
    let resp = crate::gateway::trae::send_trae_stream_buffered(
        client,
        &member,
        &cred,
        &ir,
        "deepseek-v4",
        Some(&tracker),
    )
    .await
    .expect("buffered trae response");
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains("根目录有 src 和 docs。"), "{body}");
    let records = tracker.take();
    assert_eq!(records.len(), 1, "{records:?}");
    assert!(
        records[0]
            .detail
            .contains("ERR_GATEWAY_EMPTY_TURN_FOLLOW_UP|ok"),
        "{records:?}"
    );
}

#[tokio::test]
async fn invalid_tool_arguments_are_traced_and_flagged_to_client() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_string(
                    r#"{"id":"c1","object":"chat.completion","created":1,"model":"deepseek-v4-pro","choices":[{"index":0,"message":{"role":"assistant","content":"","tool_calls":[{"id":"call_1","type":"function","function":{"name":"bash","arguments":"{not-json"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}"#,
                ),
        )
        .mount(&mock)
        .await;
    let (db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("custom_api_key", "deepseek-v4-pro", mock.uri(), "n4")
            .await;
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/messages"))
        .bearer_auth("qwitch-bind-claude-desktop")
        .json(&json!({
            "model": model_id,
            "max_tokens": 64,
            "messages": [{"role": "user", "content": "run"}],
            "tools": [{"name": "bash", "input_schema": {"type": "object", "properties": {}}}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let header = resp
        .headers()
        .get("x-qwitch-tool-args-invalid")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(header.as_deref(), Some("bash"));
    let tool_use = body["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "tool_use")
        .expect("tool_use block");
    assert_eq!(tool_use["input"], json!({}));

    let mut detail = String::new();
    for _ in 0..40 {
        detail = db
            .list_routing_traces(1)
            .unwrap()
            .first()
            .and_then(|t| t.attempts.last().map(|a| a.detail.clone()))
            .unwrap_or_default();
        if detail.contains("ERR_GATEWAY_TOOL_ARGS_INVALID") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(
        detail.contains("ERR_GATEWAY_TOOL_ARGS_INVALID|bash"),
        "{detail}"
    );
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn all_candidates_failed_still_records_trace_after_response() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream boom"))
        .mount(&mock)
        .await;
    let (db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("custom_api_key", "deepseek-v4-pro", mock.uri(), "n2")
            .await;
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-opencode")
        .json(&json!({
            "model": model_id,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 502);
    let body = resp.text().await.unwrap();
    assert!(body.contains("all_candidates_failed"), "{body}");

    let mut trace = None;
    for _ in 0..40 {
        if let Some(t) = db.list_routing_traces(1).unwrap().into_iter().next() {
            trace = Some(t);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let trace = trace.expect("失败路径仍应落库路由轨迹");
    assert_eq!(trace.status, RoutingTraceStatus::Failed, "{trace:?}");
    assert!(
        trace
            .attempts
            .iter()
            .any(|a| a.outcome == RoutingAttemptOutcome::HttpError),
        "{:?}",
        trace.attempts
    );
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn qoder_reads_legacy_function_call_and_top_level_tool_calls() {
    // 旧式 `delta.function_call`：无 index/id，首片带 name，后续片只带参数片段
    let legacy = concat!(
        "data: {\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"function_call\\\":{\\\"name\\\":\\\"bash\\\",\\\"arguments\\\":\\\"\\\"}},\\\"index\\\":0}]}\"}\n\n",
        "data: {\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"function_call\\\":{\\\"arguments\\\":\\\"{\\\\\\\"command\\\\\\\":\\\\\\\"ls\\\\\\\"}\\\"}},\\\"index\\\":0}]}\"}\n\n",
        "data: {\"body\":\"[DONE]\"}\n\n",
    );
    let sse = qoder_sse_to_openai(legacy, "qoder-model", &["bash".to_string()]);
    assert!(sse.contains("\"name\":\"bash\""), "{sse}");
    assert!(sse.contains("\"finish_reason\":\"tool_calls\""), "{sse}");
    assert!(sse.contains("command"), "参数分片要下发: {sse}");
    assert_eq!(
        sse.matches("\"id\":\"call_").count(),
        1,
        "只补一次 id: {sse}"
    );

    // 有些兼容层把 tool_calls 提到 choices[0]（而不是 delta 内）
    let top_level = "data: {\"body\":\"{\\\"choices\\\":[{\\\"tool_calls\\\":[{\\\"index\\\":0,\\\"id\\\":\\\"call_x\\\",\\\"type\\\":\\\"function\\\",\\\"function\\\":{\\\"name\\\":\\\"bash\\\",\\\"arguments\\\":\\\"{}\\\"}}],\\\"index\\\":0}]}\"}\n\ndata: {\"body\":\"[DONE]\"}\n\n";
    let sse = qoder_sse_to_openai(top_level, "qoder-model", &["bash".to_string()]);
    assert!(sse.contains("\"tool_calls\""), "{sse}");
    assert!(sse.contains("call_x"), "调用 id 要透传: {sse}");
    assert!(sse.contains("\"finish_reason\":\"tool_calls\""), "{sse}");
}

#[tokio::test]
async fn gateway_passthrough_reads_text_calls_and_backfills_usage() {
    // 同协议透传 + 带 tools 的请求：上游把调用写成正文（不做 DSML 解析的中转就是这样），
    // 网关要在护栏里读成 tool_calls；顺带把流式用量回填进 trace。
    let root = std::env::temp_dir().join(format!("qwitch-guard-{}", Uuid::new_v4()));
    let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
    let key = [5u8; 32];
    let mock_upstream = MockServer::start().await;
    let call = r#"<｜｜DSML｜｜ calls>
<｜｜DSML｜｜ invoke name="bash">
<｜｜DSML｜｜ parameter name="command" string="true">pwd</｜｜DSML｜｜ parameter>
</｜｜DSML｜｜ invoke>
</｜｜DSML｜｜ calls>"#;
    let sse = format!(
        "data: {}\n\ndata: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"choices":[{"index":0,"delta":{"role":"assistant","content":""}}]}),
        json!({"choices":[{"index":0,"delta":{"content":call},"finish_reason":"stop"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":11,"completion_tokens":7,"total_tokens":18}}),
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse),
        )
        .mount(&mock_upstream)
        .await;

    let mut extra = HashMap::new();
    extra.insert("base_url".into(), mock_upstream.uri());
    let acc = db
        .upsert_account(
            &key,
            Some("透传护栏"),
            &CredentialEnvelope {
                tool_id: "custom_api_key".into(),
                uid: "sk-guard".into(),
                display_name: Some("透传护栏".into()),
                display_email: None,
                payload: CredentialPayload::Token {
                    access_token: "sk-guard".into(),
                    refresh_token: None,
                    expires_at: None,
                    extra,
                },
            },
        )
        .unwrap();
    db.create_pool(
        &key,
        &CreatePoolInput {
            id: None,
            name: "Guard Pool".into(),
            description: "".into(),
            scene_tag: "Coding".into(),
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Off,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: false,
            fallback_api_key_enabled: true,
            members: vec![CreatePoolMemberInput {
                account_id: acc.id,
                supported_models: vec!["deepseek-v4-pro".into()],
                tier: MemberTier::T3Fallback,
            }],
            enabled_model_ids: None,
        },
    )
    .unwrap();
    let rt = Arc::new(GatewayRuntime::new());
    {
        rt.inner.lock().unwrap().port = 0;
    }
    let port = rt
        .start_server(Arc::clone(&db), key, Arc::new(HashMap::new()))
        .await
        .expect("start gateway");

    let body = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-opencode")
        .json(&json!({
            "model": "deepseek-v4-pro",
            "stream": true,
            "messages": [{ "role": "user", "content": "看下目录" }],
            "tools": [{"type":"function","function":{"name":"bash","parameters":{"type":"object","properties":{"command":{"type":"string"}}}}}]
        }))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!body.contains("DSML"), "标记必须剥净: {body}");
    assert!(body.contains("\"name\":\"bash\""), "{body}");
    assert!(body.contains("pwd"), "{body}");
    assert!(body.contains("\"finish_reason\":\"tool_calls\""), "{body}");

    // 用量回填是流结束之后写的，给一拍再读
    let mut total = 0u64;
    for _ in 0..40 {
        total = db
            .list_routing_traces(1)
            .unwrap()
            .first()
            .map(|t| t.total_tokens)
            .unwrap_or(0);
        if total > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(total, 18, "流式用量应回填到 trace");

    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn qoder_sse_to_openai_reads_text_calls() {
    // Qoder 侧同样可能把调用写成文本：转换器也要能反解，而不是塞进正文
    let inner = json!({"choices":[{"delta":{"content":"<｜DSML｜｜invoke name=\"read\"｜><｜DSML｜｜parameter name=\"path\" string=\"true\">a.rs</｜DSML｜｜parameter｜></｜DSML｜｜invoke｜>"},"index":0}],"model":"auto"});
    let raw = format!(
        "data:{}\n\ndata:{}\n\n",
        json!({"body": inner.to_string(), "statusCodeValue": 200, "statusCode": "OK"}),
        json!({"body": "{\"choices\":[],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":3,\"total_tokens\":12}}", "statusCodeValue": 200, "statusCode": "OK"}),
    );
    let names = vec!["read".to_string()];
    let sse = qoder_sse_to_openai(&raw, "qoder-model", &names);
    assert!(!sse.contains("DSML"), "标记必须剥净: {sse}");
    assert!(sse.contains("\"name\":\"read\""), "{sse}");
    assert!(sse.contains("a.rs"), "{sse}");
    assert!(sse.contains("\"finish_reason\":\"tool_calls\""), "{sse}");
    assert!(sse.contains("\"total_tokens\":12"), "{sse}");
}

#[tokio::test]
async fn gateway_qoder_streams_and_converts_real_sse_shape() {
    // 用 wiremock 模拟 Qoder 的 COSY 端点，返回真实信封格式（文本帧 + usage 帧 + [DONE] + event:finish）
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(
            "/algo/api/v2/service/pro/sse/agent_chat_generation",
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(concat!(
                    "data:{\"headers\":{\"Content-Type\":[\"application/json\"]},\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"content\\\":\\\"你好\\\",\\\"role\\\":\\\"assistant\\\"},\\\"index\\\":0}],\\\"model\\\":\\\"auto\\\",\\\"object\\\":\\\"chat.completion.chunk\\\"}\",\"statusCodeValue\":200,\"statusCode\":\"OK\"}\n\n",
                    "data:{\"headers\":{\"Content-Type\":[\"application/json\"]},\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"content\\\":\\\"世界\\\"},\\\"index\\\":0}],\\\"model\\\":\\\"auto\\\",\\\"object\\\":\\\"chat.completion.chunk\\\"}\",\"statusCodeValue\":200,\"statusCode\":\"OK\"}\n\n",
                    "data:{\"headers\":{\"Content-Type\":[\"application/json\"]},\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"content\\\":\\\"\\\"},\\\"finish_reason\\\":\\\"stop\\\",\\\"index\\\":0}],\\\"model\\\":\\\"auto\\\",\\\"object\\\":\\\"chat.completion.chunk\\\"}\",\"statusCodeValue\":200,\"statusCode\":\"OK\"}\n\n",
                    "data:{\"headers\":{\"Content-Type\":[\"application/json\"]},\"body\":\"{\\\"choices\\\":[],\\\"usage\\\":{\\\"prompt_tokens\\\":8,\\\"completion_tokens\\\":2,\\\"total_tokens\\\":10},\\\"model\\\":\\\"auto\\\"}\",\"statusCodeValue\":200,\"statusCode\":\"OK\"}\n\n",
                    "data:{\"headers\":{\"Content-Type\":[\"application/json\"]},\"body\":\"[DONE]\",\"statusCodeValue\":200,\"statusCode\":\"OK\"}\n\n",
                    "event:finish\ndata:{\"firstTokenDuration\":100}\n\n",
                )),
        )
        .mount(&mock)
        .await;

    let (_db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("qoder_cn", "dfmodel", mock.uri(), "qoder").await;
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-opencode")
        .json(&json!({"model": model_id, "stream": true, "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains("chat.completion.chunk"), "body: {body}");
    assert!(body.contains("你好"), "body: {body}");
    assert!(body.contains("世界"), "body: {body}");
    assert!(body.contains("\"finish_reason\":\"stop\""), "body: {body}");
    assert!(body.contains("\"total_tokens\":10"), "body: {body}");
    assert!(body.trim_end().ends_with("data: [DONE]"), "body: {body}");
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

/// WorkBuddy 私有出口的端到端冒烟：HTTP 接入 → 路由 → 调度 → `/v2/chat/completions`
/// 请求构造（整套 WorkBuddy 客户端头 + body 清洗）→ SSE 转换 → 客户端帧。
///
/// 上游样本取自 `tests/fixtures/sse/upstream/workbuddy.txt`（与 golden 同一份录制），
/// 断言客户端拿到的是 OpenAI Chat 形状的增量帧、收尾原因与 usage。
#[tokio::test]
async fn gateway_workbuddy_streams_and_converts_real_sse_shape() {
    let mock = MockServer::start().await;
    let upstream = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sse/upstream/workbuddy.txt"),
    )
    .expect("读 workbuddy 上游样本");
    Mock::given(method("POST"))
        .and(path("/v2/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(upstream),
        )
        .mount(&mock)
        .await;
    let (_db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("workbuddy", "workbuddy-x", mock.uri(), "workbuddy")
            .await;
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-opencode")
        .json(&json!({"model": model_id, "stream": true, "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains("chat.completion.chunk"), "body: {body}");
    assert!(body.contains("你好"), "body: {body}");
    assert!(body.contains("世界"), "body: {body}");
    assert!(body.contains("\"finish_reason\":\"stop\""), "body: {body}");
    assert!(body.contains("\"total_tokens\":18"), "body: {body}");
    assert!(body.trim_end().ends_with("data: [DONE]"), "body: {body}");
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

/// 网关热路径的存储调用必须走阻塞池。
///
/// 备份 / 迁移等长操作持住 `QwitchDatabase` 的连接锁时，等锁的网关请求只能落在
/// 阻塞池；若还在 worker 上同步等锁，单线程运行时会被整段冻住，正在转发的 SSE 流
/// 也跟着停摆。这条用例在 current_thread 运行时上把两种行为区分开：
/// 持锁期间心跳任务必须继续被调度。
#[tokio::test(flavor = "current_thread")]
async fn held_db_lock_does_not_freeze_the_runtime() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let root = std::env::temp_dir().join(format!("qwitch-db-lock-{}", Uuid::new_v4()));
    let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
    let key = [7u8; 32];

    let ticks = Arc::new(AtomicUsize::new(0));
    let ticks_bg = Arc::clone(&ticks);
    let heartbeat = tokio::spawn(async move {
        loop {
            ticks_bg.fetch_add(1, Ordering::Relaxed);
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    });

    let hold = std::time::Duration::from_millis(600);
    let holder_db = Arc::clone(&db);
    let holder = std::thread::spawn(move || holder_db.hold_connection_lock_for_test(hold));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let runtime = GatewayRuntime::new();
    let before = ticks.load(Ordering::Relaxed);
    let started = std::time::Instant::now();
    let snapshot = runtime.routing_snapshot_async(&db, key).await;
    let waited = started.elapsed();
    let during = ticks.load(Ordering::Relaxed) - before;

    holder.join().unwrap();
    heartbeat.abort();
    let _ = std::fs::remove_dir_all(&root);

    assert!(snapshot.is_ok(), "快照应正常返回");
    assert!(
        waited >= std::time::Duration::from_millis(300),
        "用例必须真的等到了锁释放，否则是空测：{waited:?}"
    );
    assert!(
        during >= 20,
        "等锁期间运行时被冻住：心跳只走了 {during} 次（同步等锁会让它停在 0）"
    );
}

struct TestCockpitSink {
    db: Arc<QwitchDatabase>,
    master_key: [u8; 32],
    alerts: Mutex<Vec<crate::gateway::cockpit::CockpitAlertDto>>,
    notifications: Mutex<Vec<(String, String)>>,
}

impl crate::gateway::cockpit::CockpitEventSink for TestCockpitSink {
    fn schedule_snapshot_emit(&self) {}

    fn emit_alert(&self, alert: &crate::gateway::cockpit::CockpitAlertDto) {
        self.alerts.lock().unwrap().push(alert.clone());
    }

    fn send_os_notification(&self, title: &str, body: &str) {
        self.notifications
            .lock()
            .unwrap()
            .push((title.to_string(), body.to_string()));
    }

    fn has_visible_consumer(&self) -> bool {
        false
    }

    fn db(&self) -> Option<Arc<QwitchDatabase>> {
        Some(Arc::clone(&self.db))
    }

    fn master_key(&self) -> Option<[u8; 32]> {
        Some(self.master_key)
    }

    fn scheduler(&self) -> Option<Arc<crate::scheduler::AntiRiskScheduler>> {
        None
    }

    fn backup_rwlock(&self) -> Option<Arc<tokio::sync::RwLock<()>>> {
        None
    }
}

/// 回归（A1）：恢复提醒路径的存储读取必须走阻塞池。
///
/// `mark_override_recovered` 在 `tokio::spawn` 的异步任务里调用恢复提醒；
/// 备份/迁移持住连接锁时，同步读取设置/去重/账号列表会占住 worker。
#[tokio::test(flavor = "current_thread")]
async fn recovery_alert_db_reads_do_not_freeze_the_runtime() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let root = std::env::temp_dir().join(format!("qwitch-recovery-lock-{}", Uuid::new_v4()));
    let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
    let key = [7u8; 32];
    let acc = db
        .upsert_account(
            &key,
            Some("恢复提醒账号"),
            &CredentialEnvelope {
                tool_id: "trae_cn".into(),
                uid: "uid-recovery".into(),
                display_name: None,
                display_email: None,
                payload: CredentialPayload::Token {
                    access_token: "tok".into(),
                    refresh_token: None,
                    expires_at: None,
                    extra: HashMap::new(),
                },
            },
        )
        .unwrap();
    db.set_setting(
        crate::commands::SETTINGS_KEY,
        r#"{"quotaAlertEnabled":true,"quotaRecoveryAlertEnabled":true}"#,
    )
    .unwrap();

    let sink = Arc::new(TestCockpitSink {
        db: Arc::clone(&db),
        master_key: key,
        alerts: Mutex::new(Vec::new()),
        notifications: Mutex::new(Vec::new()),
    });
    let runtime = Arc::new(GatewayRuntime::new());
    runtime.set_cockpit_sink(sink.clone());

    let ticks = Arc::new(AtomicUsize::new(0));
    let ticks_bg = Arc::clone(&ticks);
    let heartbeat = tokio::spawn(async move {
        loop {
            ticks_bg.fetch_add(1, Ordering::Relaxed);
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    });

    let hold = std::time::Duration::from_millis(600);
    let holder_db = Arc::clone(&db);
    let holder = std::thread::spawn(move || holder_db.hold_connection_lock_for_test(hold));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let before = ticks.load(Ordering::Relaxed);
    let started = std::time::Instant::now();
    runtime
        .emit_recovery_alert("pool-1", "trae_cn/model-1", &acc.id, 123, "cooldown_ended")
        .await;
    let waited = started.elapsed();
    let during = ticks.load(Ordering::Relaxed) - before;

    holder.join().unwrap();
    heartbeat.abort();
    let _ = std::fs::remove_dir_all(&root);

    assert!(
        waited >= std::time::Duration::from_millis(300),
        "用例必须真的等到了锁释放，否则是空测：{waited:?}"
    );
    assert!(
        during >= 20,
        "等锁期间运行时被冻住：心跳只走了 {during} 次（同步读库会让它停在 0）"
    );
    assert_eq!(
        sink.alerts.lock().unwrap().len(),
        1,
        "恢复提醒应在锁释放后正常发出"
    );
}

/// 回归（A2）：配置变更后的驾驶舱运行态清理必须走阻塞池。
///
/// `emit_workspace_updated` 在 async 命令上下文里调用该清理；备份/迁移持住
/// 连接锁时，同步 `list_pools` / `get_stored_agent_bindings` 会占住 worker。
#[tokio::test(flavor = "current_thread")]
async fn prune_cockpit_runtime_db_reads_do_not_freeze_the_runtime() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let root = std::env::temp_dir().join(format!("qwitch-prune-lock-{}", Uuid::new_v4()));
    let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
    let key = [7u8; 32];
    let sink = Arc::new(TestCockpitSink {
        db: Arc::clone(&db),
        master_key: key,
        alerts: Mutex::new(Vec::new()),
        notifications: Mutex::new(Vec::new()),
    });
    let runtime = Arc::new(GatewayRuntime::new());
    runtime.set_cockpit_sink(sink);
    runtime
        .inner
        .lock()
        .unwrap()
        .recent_pool_traffic
        .insert("stale-pool".into(), 1);

    let ticks = Arc::new(AtomicUsize::new(0));
    let ticks_bg = Arc::clone(&ticks);
    let heartbeat = tokio::spawn(async move {
        loop {
            ticks_bg.fetch_add(1, Ordering::Relaxed);
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    });

    let hold = std::time::Duration::from_millis(600);
    let holder_db = Arc::clone(&db);
    let holder = std::thread::spawn(move || holder_db.hold_connection_lock_for_test(hold));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let before = ticks.load(Ordering::Relaxed);
    let started = std::time::Instant::now();
    runtime.prune_cockpit_runtime_after_config_change().await;
    let waited = started.elapsed();
    let during = ticks.load(Ordering::Relaxed) - before;

    holder.join().unwrap();
    heartbeat.abort();
    let _ = std::fs::remove_dir_all(&root);

    assert!(
        waited >= std::time::Duration::from_millis(300),
        "用例必须真的等到了锁释放，否则是空测：{waited:?}"
    );
    assert!(
        during >= 20,
        "等锁期间运行时被冻住：心跳只走了 {during} 次（同步读库会让它停在 0）"
    );
    assert!(
        !runtime
            .inner
            .lock()
            .unwrap()
            .recent_pool_traffic
            .contains_key("stale-pool"),
        "失效的运行态记忆应被清理"
    );
}

#[test]
fn classifies_auth_expired_responses() {
    // 华为云 APIG.0301 两条真实文案（signature fail / access key not found）
    assert!(is_auth_expired_response(
        401,
        r#"{"error_msg":"Incorrect IAM authentication information: verify ak sk signature fail","error_code":"APIG.0301"}"#
    ));
    assert!(is_auth_expired_response(
        401,
        r#"{"error_msg":"Incorrect IAM authentication information: the access key HSTXXXX is not found","error_code":"APIG.0301"}"#
    ));
    // 裸 401 无体也算
    assert!(is_auth_expired_response(401, ""));
    // 429/500/普通 4xx 不算
    assert!(!is_auth_expired_response(429, "rate limited"));
    assert!(!is_auth_expired_response(500, "boom"));
    assert!(!is_auth_expired_response(400, "bad request"));
}

#[test]
fn auth_expired_reason_extracts_error_code_and_hint() {
    let r = auth_expired_reason(
        "codearts",
        r#"{"error_msg":"the access key HSTXXXX is not found","error_code":"APIG.0301"}"#,
    );
    assert!(r.contains("APIG.0301"));
    assert!(r.contains("access key"));
    assert!(r.contains("ERR_GATEWAY_CODEARTS_CREDENTIAL_EXPIRED"));
}

#[test]
fn redacts_credentials_in_upstream_error_bodies() {
    // JSON 键值（上游错误体最常见形态）：键名后的闭合引号 + 冒号不能挡住脱敏
    let json_body = r#"{"access_token":"at-1234567890","refresh_token":"rt-abcdef"}"#;
    let redacted = redact_secrets(json_body);
    assert!(!redacted.contains("at-1234567890"), "{redacted}");
    assert!(!redacted.contains("rt-abcdef"), "{redacted}");
    assert!(redacted.contains("***"), "{redacted}");

    // URL query / header / Bearer
    let mixed = "GET /v1?api_key=sk-abcdefghijklmnopqrstuvwxyz&x=1 Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig";
    let redacted = redact_secrets(mixed);
    assert!(!redacted.contains("sk-abcdefghijklmnopqrstuvwxyz"));
    assert!(!redacted.contains("eyJhbGciOiJIUzI1NiJ9.payload.sig"));
    assert!(redacted.contains("***"));
    assert!(redacted.contains("x=1"), "普通参数不能被误删: {redacted}");
    assert!(
        redact_secrets("Bearer abcdefghijklmnop").contains("Bearer ***"),
        "Bearer 前缀应保留形状便于排查"
    );

    // 普通文本与形似敏感键的单词（tokenizer / tokens）不应被误伤
    let plain = "total tokens: 42, tokenizer ready";
    assert_eq!(redact_secrets(plain), plain);

    // error_msg 里回显的凭据也必须脱敏，不能只处理无 JSON 结构的兜底片段
    let r = auth_expired_reason(
        "custom_api_key",
        r#"{"message":"invalid token: Bearer sk-abcdefghijklmnopqrstuvwxyz"}"#,
    );
    assert!(!r.contains("sk-abcdefghijklmnopqrstuvwxyz"), "{r}");
}

/// 回归：`redact_secrets` 曾用 `rest[..7]` 对 `&str` 做字节下标切片，只要第 7 个字节
/// 落在多字节字符中间就 panic（`byte index 7 is not a char boundary`）。
/// 上游中文鉴权错误体（豆包 / Trae CN / 码道 / 智谱等）几乎全是这种形态，一旦命中就是
/// 连接任务直接 unwinding：既不 failover，也不写路由观测。
#[test]
fn redact_secrets_never_panics_on_non_ascii_bodies() {
    // 每个案件都是「字节长度 > 7 且第 7 字节落在字符内部」的形态
    let cases = [
        "认证失败：凭据已过期",
        "额度刷新失败",
        "凭证已失效，请重新登录",
        "鉴权异常 Bearer abcdefghijklmnop",
        "🔒🔑 未授权",
        "错误",
        "",
        "a",
        "Bearer ",
        "Bearer 中文令牌",
        "日本語のエラーメッセージです",
        "Ошибка авторизации",
        "허가되지 않은 요청",
    ];
    for case in cases {
        // 能跑完即通过：旧实现会在其中若干个上 panic
        let out = redact_secrets(case);
        assert!(
            out.chars().count() <= case.chars().count() + 8,
            "脱敏后不应显著变长: {case} -> {out}"
        );
    }

    // Bearer 分支在非 ASCII 前缀下仍要正确工作
    assert!(redact_secrets("Bearer 中文令牌 abc").contains("Bearer ***"));
    assert!(redact_secrets("bearer 中文令牌 abc").contains("Bearer ***"));
    // 大小写不敏感必须保留（原来靠 eq_ignore_ascii_case）
    assert!(redact_secrets("BEARER sk-abcdefghijklmnop").contains("Bearer ***"));
    // 非词边界的伪 Bearer 不应被吃掉
    assert_eq!(redact_secrets("xBearing ok"), "xBearing ok");
}

/// 回归：`Authorization` 命中 SENSITIVE_KEYS 后，值里的空格被当成分隔符，
/// 只脱敏了 `Bearer` 而把真实令牌原样留下；Basic 认证同样完全未处理。
#[test]
fn redact_secrets_redacts_bearer_and_basic_tokens_after_authorization_key() {
    let header = "Authorization: Bearer abc123secret";
    let redacted = redact_secrets(header);
    assert!(!redacted.contains("abc123secret"), "{redacted}");
    assert!(redacted.contains("***"), "{redacted}");

    let json = r#"{"Authorization":"Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig","other":"keep"}"#;
    let redacted = redact_secrets(json);
    assert!(
        !redacted.contains("eyJhbGciOiJIUzI1NiJ9.payload.sig"),
        "{redacted}"
    );
    assert!(redacted.contains("keep"), "{redacted}");

    let basic = "Authorization: Basic dXNlcjpwYXNz";
    let redacted = redact_secrets(basic);
    assert!(!redacted.contains("dXNlcjpwYXNz"), "{redacted}");

    let standalone = "basic dXNlcjpwYXNz";
    let redacted = redact_secrets(standalone);
    assert!(!redacted.contains("dXNlcjpwYXNz"), "{redacted}");
    assert!(redacted.contains("Basic ***"), "{redacted}");

    // 多空格 / 制表符分隔仍应整体脱敏
    let spaced = "Authorization: Bearer\t  tab-token-123";
    let redacted = redact_secrets(spaced);
    assert!(!redacted.contains("tab-token-123"), "{redacted}");
}

/// 回归：通用 HttpError 分支曾把上游错误体原文塞进 detail——既写进
/// `gateway_request_logs.attempts_json`，又被当作失败摘要回给客户端。
#[test]
fn upstream_error_detail_is_redacted_before_storage_and_client() {
    let body = r#"{"error":{"message":"bad request"},"received":{"Authorization":"Bearer sk-abcdefghijklmnop","api_key":"ak-1234567890"}}"#;
    let detail = redact_upstream_body(body, 200);
    assert!(!detail.contains("sk-abcdefghijklmnop"), "{detail}");
    assert!(!detail.contains("ak-1234567890"), "{detail}");
    assert!(detail.contains("***"), "{detail}");
    // 中文错误体不能因为脱敏而 panic（与 P0 同一函数）
    let zh = redact_upstream_body("认证失败：凭据已过期，token 已吊销", 200);
    assert!(zh.contains("认证失败"), "{zh}");
    // 超长正文按字符截断，不会切在字节中间
    let long = "失".repeat(300);
    assert_eq!(redact_upstream_body(&long, 10).chars().count(), 10);
}

#[test]
fn auth_expired_reason_handles_chinese_upstream_error_body() {
    let r = auth_expired_reason(
        "doubaowork",
        r#"{"error_msg":"认证失败：凭据已过期，请重新登录","error_code":"10001"}"#,
    );
    assert!(r.contains("认证失败"), "{r}");
    assert!(r.contains("10001"), "{r}");

    // 完全不带 JSON 结构的中文错误体走兜底片段分支
    let r = auth_expired_reason("trae", "额度刷新失败：登录态已失效");
    assert!(r.contains("额度刷新失败"), "{r}");
}

/// 流式帧与 completed 里的 call_id 必须用同一套兜底，否则客户端配不上调用与结果。
#[test]
fn empty_tool_call_ids_fall_back_to_stable_index() {
    assert_eq!(tool_call_id_or_index("call_abc", 3), "call_abc");
    assert_eq!(tool_call_id_or_index("", 0), "call_0");
    assert_eq!(tool_call_id_or_index("   ", 2), "call_2");
    // 同一次响应里两处（流式帧 / completed）用同一 index 必须得到同一个 id
    let ids: Vec<String> = (0..3).map(|i| tool_call_id_or_index("", i)).collect();
    assert_eq!(ids, vec!["call_0", "call_1", "call_2"]);
}

/// 回归：跨协议 relay 的 drain 只认内容事件，上游 200 + SSE 错误帧会落进
/// `_ => {}` 被静默丢弃，随后照常补 finish_reason + [DONE]，客户端把截断的
/// 本轮当成成功空回复，trace 也停在 Success。
#[test]
fn sse_error_frames_are_detected_in_all_upstream_shapes() {
    // OpenAI Chat 风格
    assert!(sse_error_frame_message(&json!({
        "error": {"message": "rate limit exceeded", "type": "rate_limit_error"}
    }))
    .is_some_and(|m| m.contains("rate limit")));
    // Anthropic 风格
    assert!(sse_error_frame_message(&json!({
        "type": "error",
        "error": {"type": "overloaded_error", "message": "Overloaded"}
    }))
    .is_some_and(|m| m.contains("Overloaded")));
    // Responses 风格
    assert!(sse_error_frame_message(&json!({
        "type": "response.failed",
        "response": {"status": "failed", "error": {"code": "server_error", "message": "boom"}}
    }))
    .is_some_and(|m| m.contains("boom")));
    // 只有 code、没有 message
    assert!(
        sse_error_frame_message(&json!({"error": {"code": "invalid_api_key"}}))
            .is_some_and(|m| m.contains("invalid_api_key"))
    );
    // 字符串形态
    assert!(sse_error_frame_message(&json!({"error": "unauthorized"})).is_some());

    // 正常帧不能被误判
    assert!(sse_error_frame_message(&json!({
        "choices": [{"delta": {"content": "hi"}, "finish_reason": null}]
    }))
    .is_none());
    assert!(sse_error_frame_message(&json!({"error": null})).is_none());
    assert!(sse_error_frame_message(&json!({"error": {}})).is_none());
    assert!(sse_error_frame_message(&json!({"type": "message_delta"})).is_none());

    // 错误文案里的凭据同样要脱敏后才能进 trace / 回客户端
    let msg = sse_error_frame_message(&json!({
        "error": {"message": "bad key Bearer sk-abcdefghijklmnopqrst", "code": "401"}
    }))
    .expect("should detect");
    assert!(!msg.contains("sk-abcdefghijklmnopqrst"), "{msg}");
}

#[test]
fn raw_json_error_body_is_detected_as_upstream_error_frame() {
    let body = br#"{"error":{"message":"upstream overloaded","type":"server_error"}}"#;
    let msg = upstream_error_frame_message(body).expect("raw json error");
    assert!(msg.contains("upstream overloaded"), "{msg}");
    assert!(upstream_error_frame_message(br#"{"choices":[]}"#).is_none());
}

/// drain 命中错误帧必须立刻中止并回传错误，而不是继续按成功收尾。
#[tokio::test]
async fn drain_aborts_on_upstream_error_frame() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let accept = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        // 保持连接存活，避免对端写失败
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        drop(sock);
    });
    let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();

    let mut buf = String::from(
        "data: {\"choices\":[{\"delta\":{\"content\":\"好\"}}]}\n\ndata: {\"error\":{\"message\":\"quota exhausted\",\"type\":\"insufficient_quota\"}}\n\n",
    );
    let mut st = OpenAiToAnthropicState {
        stop_reason: "end_turn".into(),
        ..Default::default()
    };
    let err = drain_openai_events_to_anthropic(&mut buf, &mut client, &mut st)
        .await
        .expect("no io error")
        .expect("必须识别出错误帧");
    assert!(err.contains("quota exhausted"), "{err}");

    // 已处理的块必须从缓冲区消费掉：relay 在中断分支前还会再 drain 一次流尾，
    // 残留的块会把同样的正文重复下发给客户端。
    assert!(buf.trim().is_empty(), "错误帧后的缓冲必须已消费: {buf:?}");
    let again = drain_openai_events_to_anthropic(&mut buf, &mut client, &mut st)
        .await
        .expect("no io error");
    assert!(again.is_none(), "流尾不应再次识别到错误并重复处理");
    accept.abort();
}

#[tokio::test]
async fn gateway_serves_models_blocks_browser_origin_and_downgrades_ws_to_426() {
    let root = std::env::temp_dir().join(format!("qwitch-gw-{}", Uuid::new_v4()));
    let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
    let key = [4u8; 32];

    let mock_upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{ "message": { "content": "pong from mock upstream" } }],
            "usage": { "prompt_tokens": 12, "completion_tokens": 8 }
        })))
        .mount(&mock_upstream)
        .await;

    let mut extra = HashMap::new();
    extra.insert("base_url".into(), mock_upstream.uri());
    let acc = db
        .upsert_account(
            &key,
            Some("API兜底"),
            &CredentialEnvelope {
                tool_id: "custom_api_key".into(),
                uid: "sk-test".into(),
                display_name: Some("API兜底".into()),
                display_email: None,
                payload: CredentialPayload::Token {
                    access_token: "sk-test-token".into(),
                    refresh_token: None,
                    expires_at: None,
                    extra,
                },
            },
        )
        .unwrap();

    let _pool = db
        .create_pool(
            &key,
            &CreatePoolInput {
                id: None,
                name: "Gateway Pool".into(),
                description: "".into(),
                scene_tag: "Coding".into(),
                strategy: PoolStrategy::Order,
                affinity_mode: AffinityMode::AutoCache,
                skip_active_client_account: false,
                cooldown_seconds: 60,
                auto_refresh_on_401: false,
                fallback_api_key_enabled: true,
                members: vec![CreatePoolMemberInput {
                    account_id: acc.id,
                    supported_models: vec!["deepseek-v4-pro".into()],
                    tier: MemberTier::T3Fallback,
                }],
                enabled_model_ids: None,
            },
        )
        .unwrap();

    let rt = Arc::new(GatewayRuntime::new());
    {
        rt.inner.lock().unwrap().port = 0; // ephemeral port for test
    }
    let port = rt
        .start_server(Arc::clone(&db), key, Arc::new(HashMap::new()))
        .await
        .expect("start gateway");

    let client = reqwest::Client::new();

    // 0. /v1/models 返回兼容 Anthropic / OpenAI / DSH 的完整字段并支持 User-Agent 识别 Claude
    let models_resp = client
        .get(format!("http://127.0.0.1:{port}/v1/models"))
        .header("User-Agent", "ClaudeDesktop/2.7")
        .bearer_auth("qwitch-bind-claude-desktop")
        .send()
        .await
        .unwrap();
    assert_eq!(models_resp.status().as_u16(), 200);
    let models_json: Value = models_resp.json().await.unwrap();
    assert_eq!(models_json["has_more"], false);
    assert_eq!(models_json["data"][0]["type"], "model");
    assert_eq!(models_json["data"][0]["name"], "deepseek-v4-pro");
    assert_eq!(models_json["data"][0]["display_name"], "deepseek-v4-pro");
    assert!(models_json["data"][0]["id"]
        .as_str()
        .unwrap()
        .starts_with("mythos-qwitch-"));

    // 1. 浏览器 Origin 请求必须被 403 拦截
    let evil = client
        .get(format!("http://127.0.0.1:{port}/v1/models"))
        .header("Origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(evil.status().as_u16(), 403);

    // 1b. 缺少 / 伪造绑定令牌必须 401（防止任意本机进程白嫖）
    let no_token = client
        .get(format!("http://127.0.0.1:{port}/v1/models"))
        .send()
        .await
        .unwrap();
    assert_eq!(no_token.status().as_u16(), 401);
    let bad_token = client
        .get(format!("http://127.0.0.1:{port}/v1/models"))
        .bearer_auth("qwitch-bind-evil")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_token.status().as_u16(), 401);

    // 2. Codex WebSocket 升级返回 426（鉴权已前置：无令牌的 WS 会先得 401）
    let ws = client
        .post(format!("http://127.0.0.1:{port}/v1/responses"))
        .bearer_auth("qwitch-bind-opencode")
        .header("Upgrade", "websocket")
        .send()
        .await
        .unwrap();
    assert_eq!(ws.status().as_u16(), 426);

    // 3. OpenAI Chat 正常请求打通上游 Mock 并写库 trace
    let chat = client
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-opencode")
        .json(&json!({
            "model": "gateway-pool/deepseek-v4-pro",
            "messages": [{ "role": "user", "content": "ping" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(chat.status().as_u16(), 200);
    let body: Value = chat.json().await.unwrap();
    assert_eq!(
        body["choices"][0]["message"]["content"],
        "pong from mock upstream"
    );

    let traces = db.list_routing_traces(10).unwrap();
    assert_eq!(traces.len(), 1);
    assert_eq!(traces[0].final_model, "deepseek-v4-pro");

    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn gateway_streams_openai_chat_sse_passthrough() {
    let root = std::env::temp_dir().join(format!("qwitch-gw-stream-{}", Uuid::new_v4()));
    let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
    let key = [9u8; 32];

    let mock_upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: [DONE]\n\n",
                    "text/event-stream",
                ),
        )
        .mount(&mock_upstream)
        .await;

    let mut extra = HashMap::new();
    extra.insert("base_url".into(), mock_upstream.uri());
    let acc = db
        .upsert_account(
            &key,
            Some("流式兜底"),
            &CredentialEnvelope {
                tool_id: "custom_api_key".into(),
                uid: "sk-stream".into(),
                display_name: Some("流式兜底".into()),
                display_email: None,
                payload: CredentialPayload::Token {
                    access_token: "sk-stream".into(),
                    refresh_token: None,
                    expires_at: None,
                    extra,
                },
            },
        )
        .unwrap();
    db.create_pool(
        &key,
        &CreatePoolInput {
            id: None,
            name: "Stream Pool".into(),
            description: "".into(),
            scene_tag: "Coding".into(),
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Off,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: false,
            fallback_api_key_enabled: true,
            members: vec![CreatePoolMemberInput {
                account_id: acc.id,
                supported_models: vec!["deepseek-v4-pro".into()],
                tier: MemberTier::T3Fallback,
            }],
            enabled_model_ids: None,
        },
    )
    .unwrap();

    let rt = Arc::new(GatewayRuntime::new());
    {
        rt.inner.lock().unwrap().port = 0;
    }
    let port = rt
        .start_server(Arc::clone(&db), key, Arc::new(HashMap::new()))
        .await
        .expect("start gateway");

    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-opencode")
        .json(&json!({
            "model": "deepseek-v4-pro",
            "stream": true,
            "messages": [{ "role": "user", "content": "ping" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(
        body.contains("data:"),
        "expected SSE passthrough, got: {body}"
    );

    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn accepts_chunked_request_body() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let root = std::env::temp_dir().join(format!("qwitch-gw-chunked-{}", Uuid::new_v4()));
    let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
    let key = [11u8; 32];
    let rt = Arc::new(GatewayRuntime::new());
    {
        rt.inner.lock().unwrap().port = 0;
    }
    let port = rt
        .start_server(Arc::clone(&db), key, Arc::new(HashMap::new()))
        .await
        .expect("start gateway");

    // 用一个足够大的请求体，验证 chunked 解析（若被忽略则估算会退化为最小值 16）
    let body = format!("{{\"model\":\"x\",\"padding\":\"{}\"}}", "a".repeat(300));
    let chunked = format!("{:x}\r\n{}\r\n0\r\n\r\n", body.len(), body);
    let req = format!(
        "POST /v1/messages/count_tokens HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer qwitch-bind-opencode\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{chunked}"
    );
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect");
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).await.unwrap();
    let text = String::from_utf8_lossy(&resp);
    assert!(text.starts_with("HTTP/1.1 200"), "resp: {text}");
    assert!(
        !text.contains("\"input_tokens\":16"),
        "chunked body should be parsed (est > 16), resp: {text}"
    );

    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

async fn spawn_gateway_with_custom_account(
    tool_id: &str,
    model_id: &str,
    base_url: String,
    tag: &str,
) -> (
    Arc<QwitchDatabase>,
    Arc<GatewayRuntime>,
    u16,
    std::path::PathBuf,
    String,
) {
    let root = std::env::temp_dir().join(format!("qwitch-cross-{tag}-{}", Uuid::new_v4()));
    let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
    let key = [21u8; 32];
    let mut extra = HashMap::new();
    extra.insert("base_url".into(), base_url);
    let acc = db
        .upsert_account(
            &key,
            Some("跨协议账号"),
            &CredentialEnvelope {
                tool_id: tool_id.into(),
                uid: format!("uid-{tag}"),
                display_name: Some("跨协议账号".into()),
                display_email: None,
                payload: CredentialPayload::Token {
                    access_token: "tok-cross".into(),
                    refresh_token: None,
                    expires_at: None,
                    extra,
                },
            },
        )
        .unwrap();
    db.create_pool(
        &key,
        &CreatePoolInput {
            id: None,
            name: format!("Cross {tag}"),
            description: String::new(),
            scene_tag: "Coding".into(),
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Off,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: false,
            fallback_api_key_enabled: true,
            members: vec![CreatePoolMemberInput {
                account_id: acc.id,
                supported_models: vec![model_id.into()],
                tier: MemberTier::T1Primary,
            }],
            enabled_model_ids: None,
        },
    )
    .unwrap();
    let rt = Arc::new(GatewayRuntime::new());
    {
        rt.inner.lock().unwrap().port = 0;
    }
    let port = rt
        .start_server(Arc::clone(&db), key, Arc::new(HashMap::new()))
        .await
        .expect("start gateway");
    let actual_model = db
        .list_pools(&key, &HashMap::new())
        .unwrap()
        .into_iter()
        .flat_map(|p| p.model_policies)
        .map(|p| p.model_id)
        .next()
        .unwrap_or_else(|| model_id.to_string());
    (db, rt, port, root, actual_model)
}

#[tokio::test]
async fn gateway_rejects_agent_with_empty_mounted_pools() {
    // 显式解绑后，客户端若仍持有旧 token，不允许回落到全部号池。
    let (db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
        "trae_cn",
        "Doubao-Seed-2.1-Turbo",
        "http://127.0.0.1:1".into(),
        "unbound",
    )
    .await;
    db.upsert_agent_binding(&crate::storage::pools::StoredAgentBinding {
        agent_id: crate::domain::AgentId::new("opencode").expect("agent id"),
        mounted_pool_ids: Vec::new(),
        default_model_key: None,
        options: Default::default(),
        status: crate::domain::AgentBindingStatus::Unbound,
        last_hit_at: None,
    })
    .expect("seed empty binding");
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-opencode")
        .json(&json!({"model": model_id, "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 403);
    let body = resp.text().await.unwrap();
    assert!(body.contains("no mounted pools"), "body: {body}");
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn credential_read_failure_records_routing_attempt() {
    let root = std::env::temp_dir().join(format!("qwitch-cred-read-fail-{}", Uuid::new_v4()));
    let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
    let write_key = [21u8; 32];
    let read_key = [22u8; 32];
    let acc = db
        .upsert_account(
            &write_key,
            Some("Cred Fail"),
            &CredentialEnvelope {
                tool_id: "trae_cn".into(),
                uid: "uid-cred-fail".into(),
                display_name: Some("Cred Fail".into()),
                display_email: None,
                payload: CredentialPayload::Token {
                    access_token: "tok-cred-fail".into(),
                    refresh_token: None,
                    expires_at: None,
                    extra: HashMap::new(),
                },
            },
        )
        .unwrap();
    db.create_pool(
        &write_key,
        &CreatePoolInput {
            id: None,
            name: "Cred Fail Pool".into(),
            description: String::new(),
            scene_tag: "Coding".into(),
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Off,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: false,
            fallback_api_key_enabled: true,
            members: vec![CreatePoolMemberInput {
                account_id: acc.id,
                supported_models: vec!["Doubao-Seed-2.1-Turbo".into()],
                tier: MemberTier::T1Primary,
            }],
            enabled_model_ids: None,
        },
    )
    .unwrap();
    let rt = Arc::new(GatewayRuntime::new());
    {
        rt.inner.lock().unwrap().port = 0;
    }
    let port = rt
        .start_server(Arc::clone(&db), read_key, Arc::new(HashMap::new()))
        .await
        .expect("start gateway");
    let model = db
        .list_pools(&read_key, &HashMap::new())
        .unwrap()
        .into_iter()
        .flat_map(|p| p.model_policies)
        .map(|p| p.model_id)
        .next()
        .unwrap_or_else(|| "Doubao-Seed-2.1-Turbo".to_string());
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-opencode")
        .json(&json!({
            "model": model,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 502);
    let body = resp.text().await.unwrap();
    assert!(body.contains("all_candidates_failed"), "body: {body}");
    let mut trace = None;
    for _ in 0..40 {
        if let Some(t) = db.list_routing_traces(1).unwrap().into_iter().next() {
            trace = Some(t);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let trace = trace.expect("routing trace written");
    assert!(
        trace
            .attempts
            .iter()
            .any(|a| a.detail.contains("ERR_GATEWAY_CREDENTIAL_READ_FAILED")),
        "attempts: {:?}",
        trace.attempts
    );
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn cross_protocol_openai_client_from_anthropic_upstream_streams() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(
                    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5}}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello\"}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
                    "text/event-stream",
                ),
        )
        .mount(&mock)
        .await;
    let (_db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("minimax_code_cn", "MiniMax-M2.5", mock.uri(), "a").await;
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-opencode")
        .json(&json!({"model": model_id, "stream": true, "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains("chat.completion.chunk"), "body: {body}");
    assert!(body.contains("Hello"), "body: {body}");
    assert!(body.contains("[DONE]"), "body: {body}");
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn cross_protocol_anthropic_client_from_openai_upstream_streams() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                    "text/event-stream",
                ),
        )
        .mount(&mock)
        .await;
    let (_db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("custom_api_key", "deepseek-v4-pro", mock.uri(), "b")
            .await;
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/messages"))
        .bearer_auth("qwitch-bind-claude-desktop")
        .json(&json!({"model": model_id, "stream": true, "max_tokens": 64, "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains("content_block_delta"), "body: {body}");
    assert!(body.contains("Hi"), "body: {body}");
    assert!(body.contains("message_stop"), "body: {body}");
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn cross_protocol_tool_calls_openai_client_from_anthropic_upstream() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(
                    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5}}}\n\nevent: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"read_file\"}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}\n\nevent: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":3}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
                    "text/event-stream",
                ),
        )
        .mount(&mock)
        .await;
    let (_db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("minimax_code_cn", "MiniMax-M2.5", mock.uri(), "cta")
            .await;
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-opencode")
        .json(&json!({
            "model": model_id,
            "stream": true,
            "messages": [{"role": "user", "content": "read a.txt"}],
            "tools": [{"type": "function", "function": {"name": "read_file", "parameters": {"type": "object", "properties": {}}}}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains("tool_calls"), "body: {body}");
    assert!(body.contains("read_file"), "body: {body}");
    assert!(body.contains("a.txt"), "body: {body}");
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn openai_dual_channel_tool_arguments_are_not_duplicated() {
    // 回归：同一帧里 `delta.tool_calls` 与 `choices[0].tool_calls` 双通道各给一份参数，
    // 旧实现无差别 push_str → 参数被拼成 `{"path":"a.txt"}{"path":"a.txt"}`，
    // 客户端解析非法 JSON，工具调用整轮失败。
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(
                    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}]},\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}]}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n",
                    "text/event-stream",
                ),
        )
        .mount(&mock)
        .await;
    let (_db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("custom_api_key", "deepseek-v4-pro", mock.uri(), "dc1")
            .await;
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/messages"))
        .bearer_auth("qwitch-bind-claude-desktop")
        .json(&json!({
            "model": model_id,
            "stream": true,
            "max_tokens": 64,
            "messages": [{"role": "user", "content": "read a.txt"}],
            "tools": [{"name": "read_file", "input_schema": {"type": "object", "properties": {}}}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains("tool_use"), "body: {body}");
    assert_eq!(
        body.matches("a.txt").count(),
        1,
        "工具参数被重复下发（双通道拼接）：{body}"
    );
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn openai_repeated_full_snapshot_tool_arguments_replace_instead_of_concatenating() {
    // 回归：上游每帧回**全量快照**而不是分片时，旧实现把完整 JSON 一段段拼起来，
    // 客户端拿到的是非法 JSON。
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(
                    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}]}}]}\n\ndata: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\",\\\"mode\\\":\\\"r\\\"}\"}}]}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n",
                    "text/event-stream",
                ),
        )
        .mount(&mock)
        .await;
    let (_db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("custom_api_key", "deepseek-v4-pro", mock.uri(), "dc2")
            .await;
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/messages"))
        .bearer_auth("qwitch-bind-claude-desktop")
        .json(&json!({
            "model": model_id,
            "stream": true,
            "max_tokens": 64,
            "messages": [{"role": "user", "content": "read a.txt"}],
            "tools": [{"name": "read_file", "input_schema": {"type": "object", "properties": {}}}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains("tool_use"), "body: {body}");
    assert_eq!(
        body.matches("a.txt").count(),
        1,
        "全量快照被当成增量拼接了：{body}"
    );
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn anthropic_tool_input_in_content_block_start_reaches_openai_client() {
    // 回归：Anthropic 上游把完整参数放在 `content_block.input`、不发
    // `input_json_delta` 时，旧实现交出「参数为空」的工具调用 → 客户端拿到空参数
    // 直接失败。
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(
                    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5}}}\n\nevent: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"read_file\",\"input\":{\"path\":\"a.txt\"}}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":3}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
                    "text/event-stream",
                ),
        )
        .mount(&mock)
        .await;
    let (_db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("minimax_code_cn", "MiniMax-M2.5", mock.uri(), "cai")
            .await;
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-opencode")
        .json(&json!({
            "model": model_id,
            "stream": true,
            "messages": [{"role": "user", "content": "read a.txt"}],
            "tools": [{"type": "function", "function": {"name": "read_file", "parameters": {"type": "object", "properties": {}}}}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains("tool_calls"), "body: {body}");
    assert!(body.contains("read_file"), "body: {body}");
    assert!(
        body.contains("a.txt"),
        "content_block.input 里的工具参数被丢掉了：{body}"
    );
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn cross_protocol_tool_calls_anthropic_client_from_openai_upstream() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(
                    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"\"}}]}}]}\n\ndata: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}]}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n",
                    "text/event-stream",
                ),
        )
        .mount(&mock)
        .await;
    let (_db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("custom_api_key", "deepseek-v4-pro", mock.uri(), "ctb")
            .await;
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/messages"))
        .bearer_auth("qwitch-bind-claude-desktop")
        .json(&json!({
            "model": model_id,
            "stream": true,
            "max_tokens": 64,
            "messages": [{"role": "user", "content": "read a.txt"}],
            "tools": [{"name": "read_file", "input_schema": {"type": "object", "properties": {}}}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains("tool_use"), "body: {body}");
    assert!(body.contains("read_file"), "body: {body}");
    assert!(body.contains("a.txt"), "body: {body}");
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn responses_client_streams_from_anthropic_upstream_with_tools() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(
                    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":7}}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\nevent: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_9\",\"name\":\"read_file\"}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"b.txt\\\"}\"}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":4}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
                    "text/event-stream",
                ),
        )
        .mount(&mock)
        .await;
    let (_db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("minimax_code_cn", "MiniMax-M2.5", mock.uri(), "rsa")
            .await;
    rt.set_responses_streaming(true);
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/responses"))
        .bearer_auth("qwitch-bind-codex-desktop")
        .json(&json!({
            "model": model_id,
            "stream": true,
            "input": "read b.txt",
            "tools": [{"type": "function", "name": "read_file", "parameters": {"type": "object", "properties": {}}}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains("response.created"), "body: {body}");
    assert!(body.contains("response.output_text.delta"), "body: {body}");
    assert!(body.contains("Hi"), "body: {body}");
    assert!(body.contains("function_call"), "body: {body}");
    assert!(body.contains("read_file"), "body: {body}");
    assert!(body.contains("response.completed"), "body: {body}");
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn responses_client_streams_from_openai_upstream_with_tools() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Hey\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_7\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"\"}}]}}]}\n\ndata: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\":\\\"c.txt\\\"}\"}}]}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":6,\"completion_tokens\":3}}\n\ndata: [DONE]\n\n",
                    "text/event-stream",
                ),
        )
        .mount(&mock)
        .await;
    let (_db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("custom_api_key", "deepseek-v4-pro", mock.uri(), "rsb")
            .await;
    rt.set_responses_streaming(true);
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/responses"))
        .bearer_auth("qwitch-bind-codex-desktop")
        .json(&json!({
            "model": model_id,
            "stream": true,
            "input": "read c.txt",
            "tools": [{"type": "function", "name": "read_file", "parameters": {"type": "object", "properties": {}}}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains("response.output_text.delta"), "body: {body}");
    assert!(body.contains("Hey"), "body: {body}");
    assert!(body.contains("function_call"), "body: {body}");
    assert!(body.contains("read_file"), "body: {body}");
    assert!(body.contains("response.completed"), "body: {body}");
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

/// 起一个「分两段落」的 OpenAI Chat 上游：先发一段正文增量，停顿 `gap_ms`
/// 之后才发工具调用与收尾帧。
///
/// 用它把「增量下发」与「整段缓冲」区分开：
/// - 增量路径：客户端在停顿结束前就能收到第一帧；
/// - 缓冲路径：客户端要等上游完全结束才一次性收到。
///
/// wiremock 做不到这一点（`set_body_raw` 一次发完，`set_delay` 延迟的是整个响应），
/// 所以这里用裸 TCP 模拟 SSE 上游。
async fn spawn_trickling_chat_upstream(gap_ms: u64) -> String {
    use tokio::io::AsyncWriteExt;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((mut sock, _)) = listener.accept().await else {
            return;
        };
        // 读完请求头即可（不校验内容，也不等待请求体）。
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        loop {
            match sock.read(&mut tmp).await {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = sock
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
            )
            .await;
        // 第一段：正文增量
        let _ = sock
            .write_all(b"data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n")
            .await;
        let _ = sock.flush().await;
        // 停顿：客户端此时是否已经收到东西，正是「增量 vs 缓冲」的判据。
        tokio::time::sleep(std::time::Duration::from_millis(gap_ms)).await;
        // 第二段：工具调用 + 收尾
        let _ = sock
            .write_all(
                b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
            )
            .await;
        let _ = sock.write_all(b"data: [DONE]\n\n").await;
        let _ = sock.flush().await;
    });
    format!("http://{addr}")
}

// 记录本次请求「响应头到达耗时」，供增量/缓冲两条用例断言。
thread_local! {
    static HEAD_AT: std::cell::RefCell<std::time::Duration> =
        const { std::cell::RefCell::new(std::time::Duration::from_millis(0)) };
}

async fn codex_responses_request(
    client: &reqwest::Client,
    port: u16,
    model_id: &str,
) -> reqwest::Response {
    let started = std::time::Instant::now();
    let resp = client
        .post(format!("http://127.0.0.1:{port}/v1/responses"))
        .bearer_auth("qwitch-bind-codex-desktop")
        .json(&json!({
            "model": model_id,
            "stream": true,
            "input": "read a.txt",
            "tools": [{"type": "function", "name": "read_file", "parameters": {"type": "object", "properties": {}}}]
        }))
        .send()
        .await
        .unwrap();
    HEAD_AT.with(|h| *h.borrow_mut() = started.elapsed());
    resp
}

/// Codex（Responses 客户端）带 tools 的请求必须逐帧下发。
///
/// 这条用例专门盯住 v0.9.0 的回退：门禁 `tools.is_empty()` 会把所有带 tools 的
/// 请求（即 Codex 的全部真实请求）挡在增量流式之外，退化成整段缓冲；而当时的
/// 集成测试因为缓冲路径同样会发 `response.output_text.delta`，没能发现。
#[tokio::test]
async fn codex_responses_with_tools_streams_before_upstream_finishes() {
    let gap_ms = 2500u64;
    let base_url = spawn_trickling_chat_upstream(gap_ms).await;
    let (_db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("custom_api_key", "deepseek-v4-pro", base_url, "trickle")
            .await;
    let client = reqwest::Client::new();
    let mut resp = codex_responses_request(&client, port, &model_id).await;
    assert_eq!(resp.status().as_u16(), 200);

    // 上游要停顿 gap_ms；增量路径下客户端必须在此之前就拿到第一帧。
    // 判据是**响应头到达时间**，不是首帧到达时间：
    // 增量路径下网关先写 SSE 响应头再逐帧补正文，客户端因此能提前拿到响应；
    // 缓冲路径下网关一次性写「头 + 整段正文」，响应头必然等到上游全部结束才到。
    let head_at = HEAD_AT.with(|h| *h.borrow());
    assert!(
        head_at < std::time::Duration::from_millis(1200),
        "响应头在上游停顿结束前就下发了，但首个 SSE 帧不是增量形态：{head_at:?}"
    );

    // 首帧应当只是一小段（response.created / 首个 delta），不能是整段正文。
    let first = resp.chunk().await.unwrap().expect("首个 SSE 帧");
    assert!(
        first.len() < 2048,
        "首个 SSE 帧就是完整响应（{} 字节），说明退化成了整段缓冲",
        first.len()
    );
    let mut body = String::from_utf8_lossy(&first).to_string();
    while let Some(chunk) = resp.chunk().await.unwrap() {
        body.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(body.contains("response.output_text.delta"), "body: {body}");
    assert!(body.contains("function_call"), "body: {body}");
    assert!(body.contains("read_file"), "body: {body}");
    assert!(body.contains("response.completed"), "body: {body}");
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

/// 急停开关必须真的把 Codex 退回整段缓冲（而不是悄悄继续增量）。
/// 这条同时锁住兼容判定所依赖的事实：徽标降级必须与真实行为一致。
#[tokio::test]
async fn codex_responses_with_tools_falls_back_to_buffered_when_streaming_disabled() {
    let gap_ms = 2500u64;
    let base_url = spawn_trickling_chat_upstream(gap_ms).await;
    let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
        "custom_api_key",
        "deepseek-v4-pro",
        base_url,
        "trickle-off",
    )
    .await;
    rt.set_responses_streaming(false);
    let client = reqwest::Client::new();
    let mut resp = codex_responses_request(&client, port, &model_id).await;
    assert_eq!(resp.status().as_u16(), 200);

    // 急停开关生效时，响应头必须等到上游整段结束才下发。
    let head_at = HEAD_AT.with(|h| *h.borrow());
    assert!(
        head_at >= std::time::Duration::from_millis(2000),
        "关闭增量流式后响应头仍提前下发，急停开关失效：{head_at:?}"
    );

    let mut body = String::new();
    while let Some(chunk) = resp.chunk().await.unwrap() {
        body.push_str(&String::from_utf8_lossy(&chunk));
    }
    // 缓冲路径仍必须给出完整响应（只是到达得晚）。
    assert!(body.contains("response.completed"), "body: {body}");
    assert!(body.contains("read_file"), "body: {body}");
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

/// 私有上游逐帧开关是**全局**状态：并发测试会互相影响，所以用一把测试锁串行化，
/// 并在退出时把开关恢复成默认（逐帧），避免失败用例把状态留给别的测试。
///
/// 用 tokio 的异步锁：`std::sync::MutexGuard` 不能跨 await 持有（clippy 会拦）。
static PRIV_STREAMING_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct PrivStreamingReset;
impl Drop for PrivStreamingReset {
    fn drop(&mut self) {
        crate::gateway::set_priv_streaming(true);
    }
}

async fn lock_priv_streaming() -> (tokio::sync::MutexGuard<'static, ()>, PrivStreamingReset) {
    let guard = PRIV_STREAMING_TEST_LOCK.lock().await;
    (guard, PrivStreamingReset)
}

/// 起一个「分两段落」的 Trae 私有上游：先发一段正文，停顿 `gap_ms` 之后才发第二段。
///
/// 用它把「增量下发」与「整段缓冲」区分开：
/// - 逐帧路径：客户端在停顿结束前就能收到第一段正文；
/// - 缓冲路径：客户端要等上游完全结束才一次性收到。
///
/// wiremock 做不到这一点（`set_body_raw` 一次发完，`set_delay` 延迟的是整个响应），
/// 所以这里用裸 TCP 模拟 SSE 上游。
async fn spawn_trickling_trae_upstream(gap_ms: u64) -> String {
    use tokio::io::AsyncWriteExt;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((mut sock, _)) = listener.accept().await else {
            return;
        };
        // 读完请求头与请求体（Trae 的请求体带整套 IDE 头，必须读完再回响应，
        // 否则客户端写请求体时可能收到 RST）。
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        let mut content_length = 0usize;
        let head_end = loop {
            match sock.read(&mut tmp).await {
                Ok(0) => return,
                Ok(n) => {
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                }
                Err(_) => return,
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        for line in head.lines() {
            let lower = line.to_ascii_lowercase();
            if let Some(v) = lower.strip_prefix("content-length:") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
        while buf.len() < head_end + content_length {
            match sock.read(&mut tmp).await {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                Err(_) => break,
            }
        }
        let _ = sock
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
            )
            .await;
        // 先发控制事件：真实 Trae 上游第一块永远是 metadata/timing_cost 这类
        // 控制事件，正文（event:output）在后面。若预读只认「队首块」，
        // 就会一路读到流尾把整段吞掉，退化成整段缓冲——这条用例专门守它。
        let _ = sock
            .write_all(b"id:1\nevent:metadata\ndata:{\"model\":\"\",\"session_id\":\"probe\"}\n\n")
            .await;
        let _ = sock
            .write_all(b"id:2\nevent:timing_cost\ndata:{\"name\":\"llm_raw_chat_v2\",\"queue_timing\":19}\n\n")
            .await;
        let _ = sock.flush().await;
        // 第一段：正文增量
        let _ = sock
            .write_all(
                "event: output\ndata: {\"response\":\"\u{7b2c}\u{4e00}\u{6bb5}\"}\n\n".as_bytes(),
            )
            .await;
        let _ = sock.flush().await;
        // 停顿：客户端此时是否已经收到正文，正是「增量 vs 缓冲」的判据。
        tokio::time::sleep(std::time::Duration::from_millis(gap_ms)).await;
        // 第二段：正文 + 收尾
        let _ = sock
            .write_all(
                "event: output\ndata: {\"response\":\"\u{7b2c}\u{4e8c}\u{6bb5}\"}\n\n".as_bytes(),
            )
            .await;
        let _ = sock
            .write_all(b"event: done\ndata: {\"finish_reason\":\"stop\"}\n\n")
            .await;
        let _ = sock.flush().await;
    });
    format!("http://{addr}")
}

/// 起一个「分两段落」的 **OpenAI 形状** SSE 上游：先发一段正文，
/// 停顿 `gap_ms` 之后才发第二段并收尾。
///
/// 用途：验证**跨协议**桥接是否真的逐帧增量。普通上游（码道/龙虾/MiniMax/
/// 豆包工作等）走的是 `relay_openai_chat_to_anthropic` /
/// `relay_openai_chat_to_responses`；这两条路径此前只有「内容存在」断言，
/// 没有「增量到达」断言——整段缓冲同样能通过那些断言，
/// 于是「正文一次性出现」这类问题在这里没有任何防线。
async fn spawn_trickling_openai_upstream(gap_ms: u64) -> String {
    use tokio::io::AsyncWriteExt;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            let mut content_length = 0usize;
            let head_end = loop {
                match sock.read(&mut tmp).await {
                    Ok(0) => return,
                    Ok(n) => {
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break at + 4;
                        }
                    }
                    Err(_) => return,
                }
            };
            let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
            for line in head.lines() {
                let lower = line.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("content-length:") {
                    content_length = v.trim().parse().unwrap_or(0);
                }
            }
            while buf.len() < head_end + content_length {
                match sock.read(&mut tmp).await {
                    Ok(0) => break,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    Err(_) => break,
                }
            }
            let _ = sock
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
                )
                .await;
            let _ = sock
                .write_all(
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"\u{7b2c}\u{4e00}\u{6bb5}\"}}]}\n\n"
                        .as_bytes(),
                )
                .await;
            let _ = sock.flush().await;
            // 停顿：客户端此时是否已经收到正文，正是「增量 vs 缓冲」的判据。
            tokio::time::sleep(std::time::Duration::from_millis(gap_ms)).await;
            let _ = sock
                .write_all(
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"\u{7b2c}\u{4e8c}\u{6bb5}\"}}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                        .as_bytes(),
                )
                .await;
            let _ = sock.flush().await;
        }
    });
    format!("http://{addr}")
}

/// Anthropic 客户端（Claude Desktop / Claude Code）接 OpenAI 形状上游时，
/// 正文必须**逐帧**到达，而不是等上游整段结束才一次性给出。
///
/// 这条用例直接盯住用户反馈的现象（「正文一次性出现」）。
#[tokio::test]
async fn anthropic_client_receives_openai_upstream_text_incrementally() {
    let gap_ms = 2500u64;
    let base_url = spawn_trickling_openai_upstream(gap_ms).await;
    let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
        "custom_api_key",
        "deepseek-v4-pro",
        base_url,
        "trickle-anthropic",
    )
    .await;
    let client = reqwest::Client::new();
    let started = std::time::Instant::now();
    let mut resp = client
        .post(format!("http://127.0.0.1:{port}/v1/messages"))
        .bearer_auth("qwitch-bind-claude-desktop")
        .json(&json!({
            "model": model_id,
            "stream": true,
            "max_tokens": 64,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);

    let mut body = String::new();
    let mut first_at = None;
    while let Some(chunk) = resp.chunk().await.unwrap() {
        body.push_str(&String::from_utf8_lossy(&chunk));
        if first_at.is_none() && body.contains("\u{7b2c}\u{4e00}\u{6bb5}") {
            first_at = Some(started.elapsed());
        }
    }
    let first_at = first_at.expect("应收到第一段正文");
    assert!(
        first_at < std::time::Duration::from_millis(1500),
        "跨协议正文仍是整块到达（第一段直到上游停顿结束才到）：{first_at:?}"
    );
    assert!(body.contains("content_block_delta"), "body: {body}");
    assert!(body.contains("\u{7b2c}\u{4e8c}\u{6bb5}"), "body: {body}");
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

/// Responses 客户端（Codex 桌面端）接 OpenAI 形状上游时，
/// 正文同样必须逐帧到达。
#[tokio::test]
async fn responses_client_receives_openai_upstream_text_incrementally() {
    let gap_ms = 2500u64;
    let base_url = spawn_trickling_openai_upstream(gap_ms).await;
    let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
        "custom_api_key",
        "deepseek-v4-pro",
        base_url,
        "trickle-responses",
    )
    .await;
    rt.set_responses_streaming(true);
    let client = reqwest::Client::new();
    let started = std::time::Instant::now();
    let mut resp = client
        .post(format!("http://127.0.0.1:{port}/v1/responses"))
        .bearer_auth("qwitch-bind-codex-desktop")
        .json(&json!({
            "model": model_id,
            "stream": true,
            "input": "hi"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);

    let mut body = String::new();
    let mut first_at = None;
    while let Some(chunk) = resp.chunk().await.unwrap() {
        body.push_str(&String::from_utf8_lossy(&chunk));
        if first_at.is_none() && body.contains("\u{7b2c}\u{4e00}\u{6bb5}") {
            first_at = Some(started.elapsed());
        }
    }
    let first_at = first_at.expect("应收到第一段正文");
    assert!(
        first_at < std::time::Duration::from_millis(1500),
        "跨协议正文仍是整块到达（第一段直到上游停顿结束才到）：{first_at:?}"
    );
    assert!(body.contains("response.output_text.delta"), "body: {body}");
    assert!(body.contains("response.completed"), "body: {body}");
    assert!(body.contains("\u{7b2c}\u{4e8c}\u{6bb5}"), "body: {body}");
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

/// 起一个「分两段落」的 Qoder 私有上游（外层信封 + 内层 OpenAI chunk）。
async fn spawn_trickling_qoder_upstream(gap_ms: u64) -> String {
    use tokio::io::AsyncWriteExt;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((mut sock, _)) = listener.accept().await else {
            return;
        };
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        let mut content_length = 0usize;
        let head_end = loop {
            match sock.read(&mut tmp).await {
                Ok(0) => return,
                Ok(n) => {
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                }
                Err(_) => return,
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        for line in head.lines() {
            let lower = line.to_ascii_lowercase();
            if let Some(v) = lower.strip_prefix("content-length:") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
        while buf.len() < head_end + content_length {
            match sock.read(&mut tmp).await {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                Err(_) => break,
            }
        }
        let _ = sock
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
            )
            .await;
        let frame = |text: &str| {
            let inner = json!({
                "choices": [{"delta": {"content": text}, "index": 0}],
                "model": "auto",
                "object": "chat.completion.chunk"
            });
            format!(
                "data:{}\n\n",
                json!({
                    "headers": {"Content-Type": ["application/json"]},
                    "body": inner.to_string(),
                    "statusCodeValue": 200,
                    "statusCode": "OK"
                })
            )
        };
        let _ = sock.write_all(frame("第一段").as_bytes()).await;
        let _ = sock.flush().await;
        tokio::time::sleep(std::time::Duration::from_millis(gap_ms)).await;
        let _ = sock.write_all(frame("第二段").as_bytes()).await;
        let _ = sock
            .write_all(
                b"data:{\"headers\":{\"Content-Type\":[\"application/json\"]},\"body\":\"[DONE]\",\"statusCodeValue\":200,\"statusCode\":\"OK\"}\n\n",
            )
            .await;
        let _ = sock.flush().await;
    });
    format!("http://{addr}")
}

/// Qoder 私有上游同样必须逐帧下发（与 Trae 走同一套逐帧转换器）。
#[tokio::test]
async fn qoder_upstream_streams_text_before_upstream_finishes() {
    let (_guard, _reset) = lock_priv_streaming().await;
    let gap_ms = 2500u64;
    let base_url = spawn_trickling_qoder_upstream(gap_ms).await;
    let (_db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("qoder_cn", "dfmodel", base_url, "qoder-trickle").await;
    let client = reqwest::Client::new();
    let started = std::time::Instant::now();
    let mut resp = client
        .post(format!("http://127.0.0.1:{port}/v1/responses"))
        .bearer_auth("qwitch-bind-codex-desktop")
        .json(&json!({
            "model": model_id,
            "stream": true,
            "input": "hi",
            "tools": [{"type": "function", "name": "read_file", "parameters": {"type": "object", "properties": {}}}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);

    let mut body = String::new();
    let mut first_text_at = None;
    while let Some(chunk) = resp.chunk().await.unwrap() {
        body.push_str(&String::from_utf8_lossy(&chunk));
        if first_text_at.is_none() && body.contains("第一段") {
            first_text_at = Some(started.elapsed());
        }
    }
    let first_text_at = first_text_at.expect("应收到第一段正文");
    assert!(
        first_text_at < std::time::Duration::from_millis(1500),
        "第一段正文必须在上游停顿结束前到达，否则说明仍是整段缓冲：{first_text_at:?}"
    );
    assert!(body.contains("第二段"), "body: {body}");
    assert!(body.contains("response.output_text.delta"), "body: {body}");
    assert!(body.contains("response.completed"), "body: {body}");
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

/// Trae 私有上游必须逐帧下发：Codex（Responses 客户端）在上游还在生成时就能拿到
/// 第一段正文，而不是等整轮结束后一次性收到。
///
/// 这条用例直接盯住用户反馈的现象（「接 Trae CN 时正文是一次性出现的」）。
#[tokio::test]
async fn trae_upstream_streams_text_before_upstream_finishes() {
    let (_guard, _reset) = lock_priv_streaming().await;
    let gap_ms = 2500u64;
    let base_url = spawn_trickling_trae_upstream(gap_ms).await;
    let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
        "trae_cn",
        "Doubao-Seed-2.1-Turbo",
        base_url,
        "trae-trickle",
    )
    .await;
    let client = reqwest::Client::new();
    let started = std::time::Instant::now();
    let mut resp = client
        .post(format!("http://127.0.0.1:{port}/v1/responses"))
        .bearer_auth("qwitch-bind-codex-desktop")
        .json(&json!({
            "model": model_id,
            "stream": true,
            "input": "hi",
            "tools": [{"type": "function", "name": "read_file", "parameters": {"type": "object", "properties": {}}}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);

    let mut body = String::new();
    let mut first_text_at = None;
    while let Some(chunk) = resp.chunk().await.unwrap() {
        body.push_str(&String::from_utf8_lossy(&chunk));
        if first_text_at.is_none() && body.contains("第一段") {
            first_text_at = Some(started.elapsed());
        }
    }
    let first_text_at = first_text_at.expect("应收到第一段正文");
    assert!(
        first_text_at < std::time::Duration::from_millis(1500),
        "第一段正文必须在上游停顿结束前到达，否则说明仍是整段缓冲：{first_text_at:?}"
    );
    assert!(body.contains("第二段"), "body: {body}");
    assert!(body.contains("response.output_text.delta"), "body: {body}");
    assert!(body.contains("response.completed"), "body: {body}");
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

/// 急停开关必须真的把 Trae/Qoder 退回整段缓冲（而不是悄悄继续增量）。
/// 兼容徽标依赖这个事实，两者不能脱钩。
#[tokio::test]
async fn trae_private_streaming_kill_switch_falls_back_to_buffered() {
    let (_guard, _reset) = lock_priv_streaming().await;
    let gap_ms = 2500u64;
    let base_url = spawn_trickling_trae_upstream(gap_ms).await;
    let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
        "trae_cn",
        "Doubao-Seed-2.1-Turbo",
        base_url,
        "trae-trickle-off",
    )
    .await;
    rt.set_priv_streaming(false);
    let client = reqwest::Client::new();
    let started = std::time::Instant::now();
    let mut resp = client
        .post(format!("http://127.0.0.1:{port}/v1/responses"))
        .bearer_auth("qwitch-bind-codex-desktop")
        .json(&json!({
            "model": model_id,
            "stream": true,
            "input": "hi",
            "tools": [{"type": "function", "name": "read_file", "parameters": {"type": "object", "properties": {}}}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);

    let mut body = String::new();
    let mut first_text_at = None;
    while let Some(chunk) = resp.chunk().await.unwrap() {
        body.push_str(&String::from_utf8_lossy(&chunk));
        if first_text_at.is_none() && body.contains("第一段") {
            first_text_at = Some(started.elapsed());
        }
    }
    let first_text_at = first_text_at.expect("应收到第一段正文");
    assert!(
        first_text_at >= std::time::Duration::from_millis(2000),
        "关闭逐帧转换后正文仍提前到达，急停开关失效：{first_text_at:?}"
    );
    assert!(body.contains("第二段"), "body: {body}");
    assert!(body.contains("response.completed"), "body: {body}");
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

/// 真机探针（手动执行）：用本机真实 Trae 账号发一次短请求，打印上游每一帧的到达时间。
///
/// 用途：验证「Trae 上游真的逐帧吐字」。如果上游把整段响应一次写完，网关再怎么
/// 逐帧转换也救不了「正文一次性出现」——这决定了本轮改造是否真的解决问题。
///
/// 默认跳过（手动跑：`cargo test --lib probe_real_trae -- --ignored --nocapture`）：
/// 会访问真实上游并消耗一点账号额度。
#[tokio::test]
#[ignore = "真机探针：需本机真实账号与外网，手动执行（见 crate::probe_support）"]
async fn probe_real_trae_upstream_frame_timing() {
    let ctx = crate::probe_support::ProbeContext::open("probe_real_trae_upstream_frame_timing");
    let (account_id, cred) = ctx.credential("trae_cn");
    let member = crate::domain::PoolMember {
        id: "probe".into(),
        account_id: account_id.clone(),
        tool_id: "trae_cn".into(),
        label: "探针账号".into(),
        uid_masked: String::new(),
        supported_models: vec!["trae_cn/deepseek-v4.1-flash".into()],
        tier: crate::domain::MemberTier::T1Primary,
        channel: crate::domain::UpstreamChannel::RustNative,
        enabled: true,
        priority: 1,
        quota_percent: 100,
        quota_text: String::new(),
        quota_sort_value: 0.0,
        cooldown_until_ms: None,
        is_active_on_client: None,
        account_status: None,
        code_arts_mode: None,
        last_latency_ms: None,
    };
    use crate::gateway::ir::{IrMessage, IrPart, IrRole};
    let wire_model = std::env::var("QWITCH_PROBE_WIRE_MODEL")
        .unwrap_or_else(|_| "deepseek-v4.1-flash".to_string());
    let scoped_model = format!("trae_cn/{wire_model}");
    let ir = IrRequest {
        incoming_protocol: WireProtocolKind::OpenaiChat,
        model: scoped_model,
        stream: true,
        system_prompt: None,
        messages: vec![IrMessage {
            role: IrRole::User,
            parts: vec![IrPart::Text(
                std::env::var("QWITCH_PROBE_PROMPT")
                    .unwrap_or_else(|_| "用一句话说明什么是编译器，不要调用任何工具。".to_string()),
            )],
        }],
        tools: Vec::new(),
        tool_choice: None,
        max_tokens: None,
        temperature: None,
        thinking: None,
        session: Some(format!("probe-{}", Uuid::new_v4())),
        raw_body: None,
        is_compact: false,
    };
    let client = long_running_http_client();
    let started = std::time::Instant::now();
    let mut resp = send_trae_stream(client, &member, &cred, &ir, &wire_model)
        .await
        .expect("上游请求失败");
    eprintln!("探针：响应头到达 {:?}", started.elapsed());
    let mut frames = 0usize;
    while let Some(chunk) = resp.chunk().await.unwrap() {
        frames += 1;
        eprintln!(
            "[{:?}] 帧#{frames} {} 字节：{}",
            started.elapsed(),
            chunk.len(),
            String::from_utf8_lossy(&chunk).trim()
        );
    }
    eprintln!("探针：共 {frames} 帧，总耗时 {:?}", started.elapsed());
}

/// 真机探针（手动执行）：Qoder CN 私有上游的逐帧到达时间。
///
/// 与 Trae 探针对照：Qoder 的上游是 OpenAI 形状的 chunk，理论上是真流式。
#[tokio::test]
#[ignore = "真机探针：需本机真实账号与外网，手动执行（见 crate::probe_support）"]
async fn probe_real_qoder_upstream_frame_timing() {
    let ctx = crate::probe_support::ProbeContext::open("probe_real_qoder_upstream_frame_timing");
    let (account_id, cred) = ctx.credential("qoder_cn");
    let member = crate::domain::PoolMember {
        id: "probe".into(),
        account_id: account_id.clone(),
        tool_id: "qoder_cn".into(),
        label: "探针账号".into(),
        uid_masked: String::new(),
        supported_models: vec!["qoder_cn/dfmodel".into()],
        tier: crate::domain::MemberTier::T1Primary,
        channel: crate::domain::UpstreamChannel::OpencodeBridge,
        enabled: true,
        priority: 1,
        quota_percent: 100,
        quota_text: String::new(),
        quota_sort_value: 0.0,
        cooldown_until_ms: None,
        is_active_on_client: None,
        account_status: None,
        code_arts_mode: None,
        last_latency_ms: None,
    };
    use crate::gateway::ir::{IrMessage, IrPart, IrRole};
    let ir = IrRequest {
        incoming_protocol: WireProtocolKind::OpenaiChat,
        model: format!(
            "qoder_cn/{}",
            std::env::var("QWITCH_PROBE_WIRE_MODEL").unwrap_or_else(|_| "dfmodel".to_string())
        ),
        stream: true,
        system_prompt: None,
        messages: vec![IrMessage {
            role: IrRole::User,
            parts: vec![IrPart::Text(
                std::env::var("QWITCH_PROBE_PROMPT").unwrap_or_else(|_| {
                    "请详细写一篇 600 字左右的中文短文，介绍一下编译器的历史，不要调用任何工具。"
                        .to_string()
                }),
            )],
        }],
        tools: Vec::new(),
        tool_choice: None,
        max_tokens: None,
        temperature: None,
        thinking: None,
        session: None,
        raw_body: None,
        is_compact: false,
    };
    let client = long_running_http_client();
    let started = std::time::Instant::now();
    let wire_model =
        std::env::var("QWITCH_PROBE_WIRE_MODEL").unwrap_or_else(|_| "dfmodel".to_string());
    let mut resp = send_qoder_stream(client, &member, &cred, &ir, &wire_model)
        .await
        .expect("上游请求失败");
    eprintln!("探针：响应头到达 {:?}", started.elapsed());
    let mut frames = 0usize;
    while let Some(chunk) = resp.chunk().await.unwrap() {
        frames += 1;
        if frames <= 3 || frames.is_multiple_of(50) {
            eprintln!(
                "[{:?}] 帧#{frames} {} 字节：{}",
                started.elapsed(),
                chunk.len(),
                String::from_utf8_lossy(&chunk).trim()
            );
        }
    }
    eprintln!("探针：共 {frames} 帧，总耗时 {:?}", started.elapsed());
}

/// 真机探针（手动执行）：**绕开网关的转换器**，直接读 Trae 上游的原始字节流，
/// 打印每个网络分块的到达时间与长度。
///
/// 用途：把「上游本来就不流式」与「网关把它压成整块」这两件事彻底分开。
/// - 若原始分块也全部集中在末尾 → 上游（服务端/中间代理）整块投递，网关侧
///   再怎么做逐帧转换也救不了；
/// - 若原始分块是分散的 → 是网关侧的问题。
#[tokio::test]
#[ignore = "真机探针：需本机真实账号与外网，手动执行（见 crate::probe_support）"]
async fn probe_real_trae_raw_upstream_chunk_timing() {
    use futures_util::StreamExt;
    let ctx = crate::probe_support::ProbeContext::open("probe_real_trae_raw_upstream_chunk_timing");
    let (_account_id, cred) = ctx.credential("trae_cn");
    use crate::adapter::trae::TraeAdapter;
    let (token_opt, custom_base, _extra) = extract_bearer_and_base_url(&cred);
    let token = token_opt.expect("token");
    let host = validate_custom_base_url(
        "探针",
        custom_base,
        "https://trae-api-cn.mchost.guru".to_string(),
    )
    .expect("host");
    let host = host.trim_end_matches('/').to_string();
    let identity = TraeAdapter::chat_request_identity(&cred, &token);
    let ctx = TraeRetryCtx {
        client: long_running_http_client().clone(),
        url: format!("{host}/api/agent/v3/llm_utils_chat"),
        token,
        device_id: identity.device_id,
        uid: identity.uid,
        device_type: identity.device_type,
        os_version: identity.os_version,
        device_brand: identity.device_brand,
        region: Some("CN".to_string()),
        body: Value::Null,
    };
    use crate::gateway::ir::{IrMessage, IrPart, IrRole};
    let ir = IrRequest {
        incoming_protocol: WireProtocolKind::OpenaiChat,
        model: "trae_cn/deepseek-v4.1-flash".into(),
        stream: true,
        system_prompt: None,
        messages: vec![IrMessage {
            role: IrRole::User,
            parts: vec![IrPart::Text(
                std::env::var("QWITCH_PROBE_PROMPT").unwrap_or_else(|_| {
                    "请详细写一篇 600 字左右的中文短文，介绍一下编译器的历史，不要调用任何工具。"
                        .to_string()
                }),
            )],
        }],
        tools: Vec::new(),
        tool_choice: None,
        max_tokens: None,
        temperature: None,
        thinking: None,
        session: Some(format!("probe-raw-{}", Uuid::new_v4())),
        raw_body: None,
        is_compact: false,
    };
    let route = resolve_trae_route_meta("trae_cn", "deepseek-v4.1-flash");
    let body = build_trae_body_with_route(&ir, &route).expect("构造请求体");
    let ctx = TraeRetryCtx {
        body: body.clone(),
        ..ctx
    };
    let started = std::time::Instant::now();
    let resp = trae_request_builder(&ctx, &body)
        .send()
        .await
        .expect("上游请求失败");
    eprintln!(
        "探针：响应头到达 {:?}，status={}，content-length={:?}",
        started.elapsed(),
        resp.status(),
        resp.content_length()
    );
    let mut stream = resp.bytes_stream();
    let mut chunks = 0usize;
    let mut total = 0usize;
    let mut dump: Vec<u8> = Vec::new();
    let mut chunk_log: Vec<String> = Vec::new();
    while let Some(item) = stream.next().await {
        let bytes = item.expect("读上游字节");
        chunks += 1;
        total += bytes.len();
        chunk_log.push(format!(
            "[{:?}] #{chunks} {} 字节",
            started.elapsed(),
            bytes.len()
        ));
        if chunks <= 3 {
            eprintln!(
                "--- 上游分块#{chunks} 原文（{} 字节）---\n{}\n--- 结束 ---",
                bytes.len(),
                String::from_utf8_lossy(&bytes)
            );
        }
        dump.extend_from_slice(&bytes);
    }
    let _ = std::fs::write("/tmp/trae_raw_sse.txt", &dump);
    eprintln!(
        "探针：前 12 个分块的到达时刻：\n{}",
        chunk_log
            .iter()
            .take(12)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    eprintln!(
        "探针：上游共 {chunks} 个网络分块 / {total} 字节，总耗时 {:?}",
        started.elapsed()
    );
}

/// 真机探针（手动执行）：起一个**真实网关**（真实库 + 真实账号 + 真实上游），
/// 按出口逐个测量「客户端收到每一帧的时刻」。
///
/// 用途：一次性回答「除 Trae 外，其他出口还有没有『正文一次性出现』的问题」。
/// 判据：首个正文帧的时刻 ≪ 总耗时 ⇒ 逐帧；两者接近 ⇒ 整段缓冲。
#[tokio::test]
#[ignore = "真机探针：需本机真实账号与外网，手动执行（见 crate::probe_support）"]
async fn probe_real_gateway_egress_stream_timing() {
    let ctx = crate::probe_support::ProbeContext::open("probe_real_gateway_egress_stream_timing");
    let key = ctx.master_key;
    let db = Arc::new(ctx.db);
    let rt = Arc::new(GatewayRuntime::new());
    rt.inner.lock().unwrap().port = 0;
    let port = rt
        .start_server(
            Arc::clone(&db),
            key,
            crate::plugins::global_tool_adapters().unwrap_or_default(),
        )
        .await
        .expect("启动网关");
    eprintln!("探针：真实网关已启动，端口 {port}");

    let targets: [(&str, &str); 7] = [
        ("lobsterai", "deepseek-v4.1-flash"),
        ("minimax_code_cn", "minimax-m3.1-flash"),
        ("codearts", "deepseek-v4.1-flash-1017"),
        ("doubaowork", "deepseek-v4.1-flash"),
        ("trae_cn", "deepseek-v4.1-flash"),
        ("workbuddy", "deepseek-v4.1-flash"),
        ("qoder_cn", "dfmodel"),
    ];
    let client = reqwest::Client::new();
    for (tool, model) in targets {
        let model_key = format!("{tool}/{model}");
        let started = std::time::Instant::now();
        let sent = client
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-opencode")
            .json(&json!({
                "model": model_key,
                "stream": true,
                "messages": [{"role": "user", "content": "请写一段 300 字左右的中文短文，介绍编译器历史，不要调用任何工具。"}]
            }))
            .send()
            .await;
        let mut resp = match sent {
            Ok(r) => r,
            Err(e) => {
                eprintln!("{tool}: 请求失败 {e}");
                continue;
            }
        };
        let ok = resp.status().is_success();
        if !ok {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            eprintln!(
                "{tool}: HTTP {status} {}",
                body.chars().take(160).collect::<String>()
            );
            continue;
        }
        let mut head_at = None;
        let mut first_content_at = None;
        let mut frames = 0usize;
        while let Some(chunk) = resp.chunk().await.unwrap() {
            frames += 1;
            let text = String::from_utf8_lossy(&chunk);
            if head_at.is_none() {
                head_at = Some(started.elapsed());
            }
            if first_content_at.is_none()
                && (text.contains("\"content\"") || text.contains("content_block_delta"))
            {
                first_content_at = Some(started.elapsed());
            }
        }
        let total = started.elapsed();
        let detail = db
            .list_routing_traces(1)
            .unwrap()
            .first()
            .and_then(|t| t.attempts.first().map(|a| a.detail.clone()))
            .unwrap_or_default();
        eprintln!(
            "{tool}: 头 {:?} / 首个正文 {:?} / {frames} 帧 / 总 {:?}｜{}",
            head_at.unwrap_or_default(),
            first_content_at.unwrap_or_default(),
            total,
            detail.chars().take(90).collect::<String>()
        );
    }
    rt.stop_server();
}

/// 真机探针（手动执行）：把某个出口的**每一帧**连同到达时刻打印出来。
///
/// 用途：正文「一次性到达」时，要看上游到底发了什么帧、是什么形状。
/// 用法：QWITCH_PROBE_MODEL=minimax_code_cn/minimax-m3.1-flash cargo test --lib probe_real_gateway_frames -- --ignored --nocapture
#[tokio::test]
#[ignore = "真机探针：需本机真实账号与外网，手动执行（见 crate::probe_support）"]
async fn probe_real_gateway_frames() {
    let ctx = crate::probe_support::ProbeContext::open("probe_real_gateway_frames");
    let key = ctx.master_key;
    let db = Arc::new(ctx.db);
    let rt = Arc::new(GatewayRuntime::new());
    rt.inner.lock().unwrap().port = 0;
    let port = rt
        .start_server(
            Arc::clone(&db),
            key,
            crate::plugins::global_tool_adapters().unwrap_or_default(),
        )
        .await
        .expect("启动网关");
    let model_key = std::env::var("QWITCH_PROBE_MODEL")
        .unwrap_or_else(|_| "minimax_code_cn/minimax-m3.1-flash".to_string());
    let client = reqwest::Client::new();
    let started = std::time::Instant::now();
    let mut resp = client
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-opencode")
        .json(&json!({
            "model": model_key,
            "stream": true,
            "messages": [{"role": "user", "content": "请写一段 200 字左右的中文短文，介绍编译器历史，不要调用任何工具。"}]
        }))
        .send()
        .await
        .expect("请求失败");
    let mut frames = 0usize;
    let mut tail: Vec<String> = Vec::new();
    while let Some(chunk) = resp.chunk().await.unwrap() {
        frames += 1;
        let text = String::from_utf8_lossy(&chunk);
        let preview = text
            .chars()
            .take(150)
            .collect::<String>()
            .replace('\n', " ");
        let line = format!("[{:?}] #{frames} {preview}", started.elapsed());
        if frames <= 25 {
            eprintln!("{line}");
        } else {
            tail.push(line);
            if tail.len() > 12 {
                tail.remove(0);
            }
        }
    }
    eprintln!("---- 最后 12 帧 ----");
    for l in tail {
        eprintln!("{l}");
    }
    eprintln!("探针：共 {frames} 帧，总耗时 {:?}", started.elapsed());
    rt.stop_server();
}

/// 真机录制探针（手动执行）：把某个出口的**原始上游响应**写入
/// `QWITCH_PROBE_RECORD_PATH`，供 `scripts/record-protocol-fixtures.sh` 脱敏后
/// 落成协议样本。
///
/// 用法：
/// `QWITCH_PROBE_ACCOUNT=<账号ID> QWITCH_PROBE_TOOL=trae_cn QWITCH_PROBE_RECORD_PATH=/tmp/trae.raw cargo test --lib probe_real_record_upstream_sample -- --ignored --nocapture --test-threads=1`
///
/// `QWITCH_PROBE_RECORD_KIND=sse|json` 选择流式或非流式；豆包工作的
/// `send_stream` 返回的是转换后的流，原始字节请用
/// `probe_real_doubaowork_raw_upstream_chunk_timing`（同样支持
/// `QWITCH_PROBE_RECORD_PATH`）。
#[tokio::test]
#[ignore = "真机探针：需本机真实账号与外网，手动执行（见 crate::probe_support）"]
async fn probe_real_record_upstream_sample() {
    let tool_id = std::env::var("QWITCH_PROBE_TOOL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .expect("缺少 QWITCH_PROBE_TOOL=<tool_id>");
    let record_path = std::env::var("QWITCH_PROBE_RECORD_PATH")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .expect("缺少 QWITCH_PROBE_RECORD_PATH=<输出文件>");
    if tool_id == "doubaowork" {
        panic!(
            "豆包工作的 send_stream 返回转换后的流；请改用 probe_real_doubaowork_raw_upstream_chunk_timing 录制原始字节"
        );
    }
    let provider =
        crate::providers::find(&tool_id).unwrap_or_else(|| panic!("未知厂商 tool_id={tool_id}"));
    let ctx = crate::probe_support::ProbeContext::open("probe_real_record_upstream_sample");
    let (account_id, cred) = ctx.credential(provider.id);
    let wire_model = std::env::var("QWITCH_PROBE_WIRE_MODEL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_probe_wire_model(provider.id).to_string());
    let kind = std::env::var("QWITCH_PROBE_RECORD_KIND")
        .unwrap_or_else(|_| "sse".to_string())
        .to_ascii_lowercase();
    let stream = kind != "json";
    let member = crate::domain::PoolMember {
        id: "probe-record".into(),
        account_id: account_id.clone(),
        tool_id: provider.id.into(),
        label: "探针账号".into(),
        uid_masked: String::new(),
        supported_models: vec![format!("{}/{wire_model}", provider.id)],
        tier: crate::domain::MemberTier::T1Primary,
        channel: provider.channel,
        enabled: true,
        priority: 1,
        quota_percent: 100,
        quota_text: String::new(),
        quota_sort_value: 0.0,
        cooldown_until_ms: None,
        is_active_on_client: None,
        account_status: None,
        code_arts_mode: None,
        last_latency_ms: None,
    };
    let ir = IrRequest {
        incoming_protocol: WireProtocolKind::OpenaiChat,
        model: format!("{}/{wire_model}", provider.id),
        stream,
        system_prompt: None,
        messages: vec![crate::gateway::ir::IrMessage {
            role: crate::gateway::ir::IrRole::User,
            parts: vec![crate::gateway::ir::IrPart::Text(
                std::env::var("QWITCH_PROBE_PROMPT")
                    .unwrap_or_else(|_| "用一句话说明什么是编译器，不要调用任何工具。".to_string()),
            )],
        }],
        tools: Vec::new(),
        tool_choice: None,
        max_tokens: None,
        temperature: None,
        thinking: None,
        session: Some(format!("probe-record-{}", Uuid::new_v4())),
        raw_body: None,
        is_compact: false,
    };
    let egress = (provider.egress)();
    let started = std::time::Instant::now();
    let (status, bytes) = if stream {
        let resp = egress
            .send_stream(&member, &cred, &ir, &wire_model)
            .await
            .expect("上游请求失败");
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.expect("读上游响应体").to_vec();
        (status, bytes)
    } else {
        let (status, body) = egress
            .call_buffered(&member, &cred, &ir, &wire_model)
            .await
            .expect("上游请求失败");
        (status, body.into_bytes())
    };
    std::fs::write(&record_path, &bytes)
        .unwrap_or_else(|e| panic!("写入录制文件 {record_path} 失败: {e}"));
    eprintln!(
        "探针：{} {} 字节已写入 {}（status={status}，耗时 {:?}）",
        provider.id,
        bytes.len(),
        record_path,
        started.elapsed()
    );
}

fn default_probe_wire_model(tool_id: &str) -> &'static str {
    match tool_id {
        "trae_cn" => "deepseek-v4.1-flash",
        "qoder_cn" => "dfmodel",
        "minimax_code_cn" => "MiniMax-M2.5",
        "workbuddy" | "workbuddy_ai" | "lobsterai" => "deepseek-v4.1-flash",
        "codearts" => "codearts-x",
        "codex_sub" => "gpt-5.4",
        "github_copilot" => "gpt-4.1",
        "doubaowork" => "deepseek-v4.1-flash",
        _ => "default",
    }
}

#[tokio::test]
async fn cross_protocol_parses_crlf_sse_frames() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(
                    "event: message_start\r\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":2}}}\r\n\r\nevent: content_block_delta\r\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\r\n\r\nevent: message_delta\r\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\r\n\r\nevent: message_stop\r\ndata: {\"type\":\"message_stop\"}\r\n\r\n",
                    "text/event-stream",
                ),
        )
        .mount(&mock)
        .await;
    let (_db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("minimax_code_cn", "MiniMax-M2.5", mock.uri(), "crlf")
            .await;
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-opencode")
        .json(&json!({"model": model_id, "stream": true, "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(
        body.contains("Hi"),
        "CRLF SSE should be parsed, body: {body}"
    );
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn codex_unmatched_model_resolves_own_signin_and_forwards_upstream() {
    assert!(resolve_target_pool_and_model(
        &[],
        Some(&crate::domain::AgentId::from(
            crate::domain::TargetAgentId::CodexDesktop
        )),
        "gpt-6-luna"
    )
    .is_none());

    let tmp = std::env::temp_dir().join(format!("qwitch-codex-own-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(
        tmp.join("auth.json"),
        serde_json::to_string_pretty(&json!({
            "auth_mode": "chatgpt",
            "OPENAI_API_KEY": null,
            "tokens": {
                "access_token": "oauth-jwt-sample",
                "account_id": "acc-uuid-123"
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let headers = HashMap::new();
    let resolved = resolve_codex_own_auth(
        "/v1/responses",
        &headers,
        "qwitch-bind-codex-desktop",
        Some(&tmp),
    )
    .expect("should resolve ChatGPT OAuth from auth.json");
    assert_eq!(
        resolved.upstream_url,
        "https://chatgpt.com/backend-api/codex/responses"
    );
    assert_eq!(resolved.bearer_token, "oauth-jwt-sample");
    assert_eq!(resolved.account_id.as_deref(), Some("acc-uuid-123"));

    let compact = resolve_codex_own_auth(
        "/v1/responses/compact",
        &headers,
        "qwitch-bind-codex-desktop",
        Some(&tmp),
    )
    .expect("compact endpoint");
    assert_eq!(
        compact.upstream_url,
        "https://chatgpt.com/backend-api/codex/responses/compact"
    );

    let mock_chatgpt = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/backend-api/codex/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(
                    "event: response.completed\ndata: {\"type\":\"response.completed\"}\n\n",
                ),
        )
        .mount(&mock_chatgpt)
        .await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let auth_override = CodexOwnAuth {
        upstream_url: format!("{}/backend-api/codex/responses", mock_chatgpt.uri()),
        bearer_token: resolved.bearer_token.clone(),
        account_id: resolved.account_id.clone(),
    };
    let mut req_headers = HashMap::new();
    req_headers.insert("content-type".into(), "application/json".into());
    req_headers.insert("x-codex-turn-metadata".into(), "turn-1".into());
    req_headers.insert("x-openai-actor-authorization".into(), "qwitch".into());

    let srv = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        // 先读完客户端发来的 HTTP 请求头，避免 Windows (Winsock) 在接收缓冲区仍有未读数据时
        // 关闭连接发送 TCP RST (WSAECONNRESET / 10054) 导致 reqwest 读响应失败。
        let mut req_buf = Vec::new();
        let mut chunk = [0u8; 1024];
        while !req_buf.windows(4).any(|w| w == b"\r\n\r\n") && req_buf.len() < 8192 {
            let n = s.read(&mut chunk).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            req_buf.extend_from_slice(&chunk[..n]);
        }
        let res = forward_codex_own_signin_request(
            &mut s,
            &auth_override,
            &req_headers,
            br#"{"model":"gpt-6-luna","input":[]}"#,
        )
        .await
        .expect("forward");
        assert_eq!(res.0, 200);
        let _ = tokio::io::AsyncWriteExt::shutdown(&mut s).await;
    });

    let client = reqwest::Client::new();
    let resp = client.get(format!("http://{addr}/")).send().await.unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    assert!(resp.text().await.unwrap().contains("response.completed"));
    srv.await.unwrap();

    let received = mock_chatgpt.received_requests().await.unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(
        received[0]
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        "Bearer oauth-jwt-sample"
    );
    assert_eq!(
        received[0]
            .headers
            .get("chatgpt-account-id")
            .unwrap()
            .to_str()
            .unwrap(),
        "acc-uuid-123"
    );
    assert_eq!(
        received[0]
            .headers
            .get("x-codex-turn-metadata")
            .unwrap()
            .to_str()
            .unwrap(),
        "turn-1"
    );
    assert!(received[0]
        .headers
        .get("x-openai-actor-authorization")
        .is_none());
    // G16：content-type 必须转发给上游（客户端带什么就带什么）。
    assert_eq!(
        received[0]
            .headers
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap(),
        "application/json"
    );

    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
fn openai_frame_tool_calls_reads_all_historical_shapes() {
    // 标准流式
    let v = json!({"choices":[{"delta":{"tool_calls":[
        {"index":0,"id":"call_a","function":{"name":"bash","arguments":"{\"c\":"}}]}}]});
    let out = openai_frame_tool_calls(&v);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].1, "call_a");
    assert_eq!(out[0].2, "bash");

    // 调用被提到 choice 级别（部分兼容层）
    let v = json!({"choices":[{"tool_calls":[
        {"index":1,"id":"call_b","function":{"name":"read","arguments":"{}"}}]}]});
    let out = openai_frame_tool_calls(&v);
    assert_eq!(out.len(), 1, "{out:?}");
    assert_eq!(out[0].0, 1);
    assert_eq!(out[0].2, "read");

    // 旧式单调用 `delta.function_call`
    let v = json!({"choices":[{"delta":{"function_call":{"name":"bash","arguments":"{}\""}}}]});
    let out = openai_frame_tool_calls(&v);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].2, "bash");

    // 纯文本帧不应造出调用
    assert!(openai_frame_tool_calls(&json!({"choices":[{"delta":{"content":"hi"}}]})).is_empty());
}

#[test]
fn tool_arguments_accept_object_shape_instead_of_silently_dropping() {
    // 部分兼容层把 `arguments` 直接下发为 JSON 对象而非字符串。
    // 只认 as_str() 会把真实参数整段丢掉、静默替换成空参数。
    assert_eq!(
        tool_arguments_to_string(Some(&json!({"path":"a.txt"})), "{}"),
        "{\"path\":\"a.txt\"}"
    );
    // 字符串形态原样保留（不重复编码）
    assert_eq!(
        tool_arguments_to_string(Some(&json!("{\"path\":\"a.txt\"}")), "{}"),
        "{\"path\":\"a.txt\"}"
    );
    // 缺失/其它类型回落到调用方给的兜底串
    assert_eq!(tool_arguments_to_string(None, "{}"), "{}");
    assert_eq!(tool_arguments_to_string(Some(&json!(null)), "{}"), "{}");

    // 流式帧里的对象形态同样要序列化进 args_delta
    let v = json!({"choices":[{"delta":{"tool_calls":[
        {"index":0,"id":"call_obj","function":{"name":"write_file","arguments":{"path":"a.txt"}}}
    ]}}]});
    let out = openai_frame_tool_calls(&v);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].3, "{\"path\":\"a.txt\"}");
}

#[test]
fn minimax_session_id_is_stable_for_same_session() {
    let a = minimax_session_id(Some("sess-123"));
    let b = minimax_session_id(Some("sess-123"));
    assert_eq!(a, b);
    assert_ne!(a, minimax_session_id(Some("sess-456")));
    // 形状与原来的随机 UUID 一致（UUID v4 格式）
    assert_eq!(a.len(), 36);
    assert_eq!(a.as_bytes()[14], b'4');
    // 无会话标识时仍退回随机 UUID
    assert_ne!(minimax_session_id(None), minimax_session_id(None));
}

#[test]
fn tool_argument_merge_distinguishes_snapshot_from_fragment() {
    // 增量分片：必须拼接
    let mut acc = String::new();
    merge_tool_arguments(&mut acc, "{\"pa");
    merge_tool_arguments(&mut acc, "th\":\"a.txt\"}");
    assert_eq!(acc, "{\"path\":\"a.txt\"}");

    // 全量快照重复下发：必须替换而不是拼接（否则拼出非法 JSON）
    let mut acc = String::new();
    merge_tool_arguments(&mut acc, "{\"path\":\"a.txt\"}");
    merge_tool_arguments(&mut acc, "{\"path\":\"a.txt\"}");
    assert_eq!(acc, "{\"path\":\"a.txt\"}");

    // 全量快照逐帧变长：后一帧是更完整的快照，必须替换而不是拼接
    let mut acc = String::new();
    merge_tool_arguments(&mut acc, "{\"path\":\"a.txt\"}");
    merge_tool_arguments(&mut acc, "{\"path\":\"a.txt\",\"mode\":\"r\"}");
    assert_eq!(acc, "{\"path\":\"a.txt\",\"mode\":\"r\"}");

    // 同一分片重复下发：忽略
    let mut acc = String::new();
    merge_tool_arguments(&mut acc, "{\"pa");
    merge_tool_arguments(&mut acc, "{\"pa");
    assert_eq!(acc, "{\"pa");

    // 空对象占位（Anthropic content_block_start.input = {}）→ 用真实参数替换
    let mut acc = String::new();
    merge_tool_arguments(&mut acc, "{}");
    merge_tool_arguments(&mut acc, "{\"path\":\"a.txt\"}");
    assert_eq!(acc, "{\"path\":\"a.txt\"}");

    // 空分片忽略
    let mut acc = String::new();
    merge_tool_arguments(&mut acc, "{\"path\":\"a.txt\"}");
    merge_tool_arguments(&mut acc, "");
    assert_eq!(acc, "{\"path\":\"a.txt\"}");
}

#[test]
fn tool_argument_merge_keeps_complete_json_when_tail_fragment_arrives() {
    // 回归：累计已是完整 JSON、再来尾片段时，旧实现把参数**整体替换**成那个片段
    // （参数丢失）；现在必须两者都保留。
    let mut acc = String::new();
    merge_tool_arguments(&mut acc, "{\"path\":\"a.txt\"}");
    merge_tool_arguments(&mut acc, ",\"mode\":\"r\"}");
    assert!(
        acc.contains("\"path\":\"a.txt\""),
        "完整 JSON 被尾片段覆盖了: {acc}"
    );
    assert!(acc.contains("\"mode\":\"r\""), "尾片段被丢弃了: {acc}");

    // Trae 原生调用路径走同一个合并函数，语义必须一致
    let mut acc = String::new();
    merge_trae_arguments(&mut acc, "{\"path\":\"a.txt\"}");
    merge_trae_arguments(&mut acc, ",\"mode\":\"r\"}");
    assert!(
        acc.contains("\"path\":\"a.txt\""),
        "Trae 路径下完整 JSON 被尾片段覆盖了: {acc}"
    );
}

#[test]
fn tool_argument_merge_preserves_braces_and_nested_objects() {
    // 后续增量 token 是 `{` 或 `{"` 时，不能被 `accumulated.starts_with(next)` 静默吞掉
    let mut acc = String::new();
    merge_tool_arguments(&mut acc, "{\"code\":\"fn f() ");
    merge_tool_arguments(&mut acc, "{");
    merge_tool_arguments(&mut acc, " return 1; }\"}");
    assert_eq!(acc, "{\"code\":\"fn f() { return 1; }\"}");

    // 嵌套对象内层分片本身是合法 JSON 对象时，外层尚未闭合，不能把外层覆盖掉
    let mut acc = String::new();
    merge_tool_arguments(&mut acc, "{\"config\":");
    merge_tool_arguments(&mut acc, "{\"debug\":true}");
    merge_tool_arguments(&mut acc, "}");
    assert_eq!(acc, "{\"config\":{\"debug\":true}}");
}

#[test]
fn anthropic_tool_input_seed_ignores_empty_placeholder() {
    // 空对象只是「参数走增量帧」的信号，不能当成真实参数
    assert!(anthropic_tool_input_seed(&json!({"content_block":{"input":{}}})).is_none());
    assert!(anthropic_tool_input_seed(&json!({"content_block":{"type":"tool_use"}})).is_none());
    let seed = anthropic_tool_input_seed(&json!({"content_block":{"input":{"path":"a.txt"}}}))
        .expect("seed");
    assert!(seed.contains("\"path\":\"a.txt\""), "{seed}");
}

#[test]
fn buffered_parse_reads_legacy_and_block_shapes() {
    // 旧式 message.function_call
    let ir = parse_upstream_response_body(
        r#"{"choices":[{"message":{"content":"","function_call":{"name":"bash","arguments":"{\"command\":\"ls\"}"}},"finish_reason":"stop"}]}"#,
        "custom/model",
        &["bash".to_string()],
    );
    assert_eq!(ir.tool_calls.len(), 1);
    assert_eq!(ir.tool_calls[0].1, "bash");
    assert_eq!(ir.finish_reason, "tool_calls");

    // 正文是内容块数组
    let ir = parse_upstream_response_body(
        r#"{"choices":[{"message":{"content":[{"type":"text","text":"你好"},{"type":"text","text":"，世界"}]},"finish_reason":"stop"}]}"#,
        "custom/model",
        &[],
    );
    assert_eq!(ir.text, "你好，世界");

    // 正文里写出来的 DSML 调用（缓冲路径没有流式护栏，必须在这里反解）
    let dsml = "<｜DSML｜｜ calls>\n<｜DSML｜｜ invoke name=\"bash\"><｜DSML｜｜ parameter name=\"command\" string=\"true\">pwd</｜DSML｜｜ parameter></｜DSML｜｜ invoke>\n</｜DSML｜｜ calls>";
    let ir = parse_upstream_response_body(
        &json!({"choices":[{"message":{"content":dsml},"finish_reason":"stop"}]}).to_string(),
        "custom/model",
        &["bash".to_string()],
    );
    assert_eq!(ir.tool_calls.len(), 1, "缓冲路径必须反解出调用");
    assert_eq!(ir.text, "", "标记不能留在正文里");
    assert_eq!(ir.finish_reason, "tool_calls");
}

#[tokio::test]
async fn workbuddy_uses_v2_stream_and_parses_sse_and_json_responses() {
    let sse_sample = concat!(
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think-\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"hello \"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"world\",\"tool_calls\":[{\"index\":0,\"id\":\"call_wb_1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":22}}\n\n",
        "data: [DONE]\n\n"
    );
    let sse_ir = parse_upstream_response_body(sse_sample, "workbuddy/hy4flash-free", &[]);
    assert_eq!(sse_ir.text, "hello world");
    assert_eq!(sse_ir.thinking.as_deref(), Some("think-"));
    assert_eq!(sse_ir.finish_reason, "tool_calls");
    assert_eq!(sse_ir.usage.input_tokens, 11);
    assert_eq!(sse_ir.usage.output_tokens, 22);
    assert_eq!(sse_ir.tool_calls.len(), 1);
    assert_eq!(sse_ir.tool_calls[0].0, "call_wb_1");
    assert_eq!(sse_ir.tool_calls[0].1, "read_file");
    assert_eq!(sse_ir.tool_calls[0].2, "{\"path\":\"a.rs\"}");

    let json_ir = parse_upstream_response_body(
        r#"{"choices":[{"message":{"content":"plain ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":4}}"#,
        "custom/model",
        &[],
    );
    assert_eq!(json_ir.text, "plain ok");
    assert_eq!(json_ir.usage.input_tokens, 3);
    assert_eq!(json_ir.usage.output_tokens, 4);

    let root = std::env::temp_dir().join(format!("qwitch-wb-{}", Uuid::new_v4()));
    let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
    let key = [7u8; 32];

    let mock_wb = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(concat!(
                    "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"step1\"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{\"content\":\"wb-pong\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":15,\"completion_tokens\":9}}\n\n",
                    "data: [DONE]\n\n"
                )),
        )
        .mount(&mock_wb)
        .await;

    let mut extra = HashMap::new();
    extra.insert("base_url".into(), mock_wb.uri());
    let acc = db
        .upsert_account(
            &key,
            Some("WB 账号"),
            &CredentialEnvelope {
                tool_id: "workbuddy".into(),
                uid: "wb-uid-1".into(),
                display_name: Some("WB 账号".into()),
                display_email: None,
                payload: CredentialPayload::Token {
                    access_token: "wb-jwt-token".into(),
                    refresh_token: None,
                    expires_at: None,
                    extra,
                },
            },
        )
        .unwrap();

    let _pool = db
        .create_pool(
            &key,
            &CreatePoolInput {
                id: None,
                name: "WB Pool".into(),
                description: "".into(),
                scene_tag: "Coding".into(),
                strategy: PoolStrategy::Order,
                affinity_mode: AffinityMode::AutoCache,
                skip_active_client_account: false,
                cooldown_seconds: 60,
                auto_refresh_on_401: false,
                fallback_api_key_enabled: false,
                members: vec![CreatePoolMemberInput {
                    account_id: acc.id,
                    supported_models: vec!["workbuddy/hy4flash-free".into()],
                    tier: MemberTier::T1Primary,
                }],
                enabled_model_ids: None,
            },
        )
        .unwrap();

    let rt = Arc::new(GatewayRuntime::new());
    rt.inner.lock().unwrap().port = 0;
    let port = rt
        .start_server(Arc::clone(&db), key, Arc::new(HashMap::new()))
        .await
        .expect("start gateway");

    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-dsh")
        .json(&json!({
            "model": "workbuddy/hy4flash-free",
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["choices"][0]["message"]["content"], "wb-pong");

    let received = mock_wb.received_requests().await.unwrap();
    assert_eq!(received.len(), 1);
    let req_json: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert_eq!(req_json["stream"], true);
    assert_eq!(req_json["model"], "hy4flash-free");
    assert_eq!(
        received[0]
            .headers
            .get("user-agent")
            .unwrap()
            .to_str()
            .unwrap(),
        "WorkBuddy/5.9.3 WorkBuddy/5.9.3 CLI/2.165.0"
    );
    assert_eq!(
        received[0]
            .headers
            .get("x-domain")
            .unwrap()
            .to_str()
            .unwrap(),
        "copilot.tencent.com"
    );
    assert_eq!(
        received[0]
            .headers
            .get("x-product")
            .unwrap()
            .to_str()
            .unwrap(),
        "SaaS"
    );
    assert!(received[0].headers.get("x-conversation-id").is_some());

    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

/// 回归：同协议透传必须拦截「上游 HTTP 200 + SSE 错误帧」。
///
/// 真机形态（LobsterAI 账号被上游限流）：上游回 HTTP 200，正文是一个
/// `event: error` 帧（Anthropic 形状 `{"type":"error","error":{...}}`）。
/// 旧实现把它原样透传给 OpenAI 客户端——客户端只认 `data:` 里的 choices，
/// 于是表现为「成功但内容为空」，不重试；网关还把这一轮记成 success，
/// 观测页完全看不到错误。
///
/// 期望：客户端拿到 OpenAI 形状的 error 帧 + 原始错误文案，轨迹记为 failed。
#[tokio::test]
async fn passthrough_converts_upstream_error_frame_into_client_error() {
    let root = std::env::temp_dir().join(format!("qwitch-lob-{}", Uuid::new_v4()));
    let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
    let key = [9u8; 32];

    let mock = MockServer::start().await;
    // 恢复时间必须相对当前时间生成，否则夹具过期后会被当成「已恢复」而走默认冷却。
    let offset = chrono::FixedOffset::east_opt(8 * 3600).unwrap();
    let recovery = chrono::Utc::now().with_timezone(&offset) + chrono::Duration::hours(2);
    let recovery_str = recovery.format("%Y-%m-%d %H:%M:%S").to_string();
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(format!(
                    "event: error\n\
                     data: {{\"type\":\"error\",\"error\":{{\"message\":\"账号暂时无法使用相关服务，预计于 {} (UTC+08:00) 恢复。请通过有道龙虾官方客户端或官网使用服务，勿通过第三方反向代理或插件转接、共享本账号的服务额度。再次出现异常使用可能导致永久停用。\"}}}}\n\n",
                    recovery_str
                )),
        )
        .mount(&mock)
        .await;

    let mut extra = HashMap::new();
    extra.insert("base_url".into(), mock.uri());
    extra.insert("allow_lan_http".into(), "true".into());
    let acc = db
        .upsert_account(
            &key,
            Some("龙虾账号"),
            &CredentialEnvelope {
                tool_id: "lobsterai".into(),
                uid: "lob-uid-1".into(),
                display_name: Some("龙虾账号".into()),
                display_email: None,
                payload: CredentialPayload::Token {
                    access_token: "lob-token".into(),
                    refresh_token: None,
                    expires_at: None,
                    extra,
                },
            },
        )
        .unwrap();

    db.create_pool(
        &key,
        &CreatePoolInput {
            id: None,
            name: "龙虾 Pool".into(),
            description: "".into(),
            scene_tag: "Coding".into(),
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::AutoCache,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: false,
            fallback_api_key_enabled: false,
            members: vec![CreatePoolMemberInput {
                account_id: acc.id.clone(),
                supported_models: vec!["lobsterai/deepseek-v4.1-flash".into()],
                tier: MemberTier::T1Primary,
            }],
            enabled_model_ids: None,
        },
    )
    .unwrap();

    let rt = Arc::new(GatewayRuntime::new());
    rt.inner.lock().unwrap().port = 0;
    let port = rt
        .start_server(Arc::clone(&db), key, Arc::new(HashMap::new()))
        .await
        .expect("start gateway");

    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-dsh")
        .json(&json!({
            "model": "lobsterai/deepseek-v4.1-flash",
            "stream": true,
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    // 客户端要拿到 OpenAI 形状的 error，并保留上游原始文案
    assert!(body.contains("\"error\""), "{body}");
    assert!(body.contains("账号暂时无法使用相关服务"), "{body}");
    // 不能把另一种协议形状的原始错误帧原样透传
    assert!(!body.contains("event: error"), "{body}");
    // 失败的一轮不能记成成功
    let traces = db.list_routing_traces(5).unwrap();
    let last = traces.first().expect("应有路由轨迹");
    assert_eq!(last.status, RoutingTraceStatus::Failed, "{last:?}");
    // attempt 也不能留在「ok」：这一轮既没完成也没正常收尾
    assert!(
        last.attempts
            .iter()
            .all(|a| a.outcome != RoutingAttemptOutcome::Ok),
        "失败的一轮里不该有 ok 的 attempt: {last:?}"
    );
    // 账号级封禁 → 该账号必须被冷却，且冷却到上游给出的恢复时间为止。
    // 不冷却的话，被封的账号仍是第一优先级，之后每个请求都先白打它一次。
    let cooldowns = rt.cooldown_snapshot();
    let until = cooldowns
        .get(&acc.id)
        .copied()
        .unwrap_or_else(|| panic!("被封禁的账号必须进入冷却: {cooldowns:?}"));
    let expected = recovery.timestamp();
    assert_eq!(until, expected * 1000, "冷却应精确到上游给出的恢复时间");

    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

/// 真机探针（手动执行）：对比「客户端配置里写入的模型目录」与「网关 /v1/models
/// 实际暴露的模型」，验证三方一致性。
///
/// 客户端配置（opencode.jsonc / qwitch_models.json）里的模型 ID 必须与网关暴露的
/// wire_model_id 完全一致：不一致时，客户端要么列出用不了的模型（点了就 404），
/// 要么用户选不到真正能用的那个。
///
/// 用法：`cargo test --lib probe_real_gateway_model_catalog -- --ignored --nocapture --test-threads=1`
#[tokio::test]
#[ignore = "真机探针：需本机真实账号与外网，手动执行（见 crate::probe_support）"]
async fn probe_real_gateway_model_catalog_consistency() {
    let ctx =
        crate::probe_support::ProbeContext::open("probe_real_gateway_model_catalog_consistency");
    let key = ctx.master_key;
    let db = Arc::new(ctx.db);
    let rt = Arc::new(GatewayRuntime::new());
    rt.inner.lock().unwrap().port = 0;
    let port = rt
        .start_server(
            Arc::clone(&db),
            key,
            crate::plugins::global_tool_adapters().unwrap_or_default(),
        )
        .await
        .expect("启动网关");

    let client = reqwest::Client::new();
    async fn fetch(client: &reqwest::Client, port: u16, token: &str) -> (u16, Vec<String>) {
        let resp = client
            .get(format!("http://127.0.0.1:{port}/v1/models"))
            .bearer_auth(token)
            .send()
            .await
            .expect("请求 /v1/models");
        let status = resp.status();
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        let ids: Vec<String> = body
            .get("data")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("id").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        (status.as_u16(), ids)
    }

    let (status, oc_ids) = fetch(&client, port, "qwitch-bind-opencode").await;
    eprintln!(
        "探针：/v1/models（opencode 绑定）status={status}，{} 个模型",
        oc_ids.len()
    );
    for id in &oc_ids {
        eprintln!("  · {id}");
    }

    // opencode 配置里写入的模型 key
    let cfg_path = crate::probe_support::home_dir().join(".config/opencode/opencode.jsonc");
    if let Ok(raw) = std::fs::read_to_string(&cfg_path) {
        if let Ok(doc) = crate::plugins::ingress::common::parse_jsonc_lenient(&raw) {
            let configured: Vec<String> = doc
                .get("providers")
                .and_then(|p| p.get("qwitch"))
                .and_then(|q| q.get("models"))
                .and_then(Value::as_object)
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            eprintln!("探针：opencode 配置里写入 {} 个模型", configured.len());
            for id in &configured {
                if !oc_ids.contains(id) {
                    eprintln!("  ✗ 配置里有、网关没暴露：{id}");
                }
            }
            for id in &oc_ids {
                if !configured.contains(id) {
                    eprintln!("  ✗ 网关暴露了、配置里没有：{id}");
                }
            }
        }
    }

    // Codex 的模型目录文件
    let catalog = crate::probe_support::home_dir().join(".codex/qwitch_models.json");
    if let Ok(raw) = std::fs::read_to_string(&catalog) {
        if let Ok(doc) = serde_json::from_str::<Value>(&raw) {
            let slugs: Vec<String> = doc
                .get("models")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| m.get("slug").and_then(Value::as_str))
                        .filter(|s| s.contains('/'))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            eprintln!("探针：Codex 模型目录里 {} 个 Qwitch 模型", slugs.len());
            for id in &slugs {
                if !oc_ids.contains(id) {
                    eprintln!("  ✗ 目录里有、网关没暴露：{id}");
                }
            }
            for id in &oc_ids {
                if !slugs.contains(id) {
                    eprintln!("  ✗ 网关暴露了、Codex 目录里没有：{id}");
                }
            }
        }
    }
    rt.stop_server();
}

/// Anthropic 上游 → OpenAI Chat 客户端：**收尾帧必须带 usage**。
///
/// 缺 usage 会让客户端（opencode / Codex）自己统计的上下文占用恒为 0，
/// 于是永远不触发压缩，直到被上游以「上下文过长」直接拒掉。
/// （另外两条 relay——→ Anthropic、→ Responses——都带 usage，唯独这条丢。）
#[tokio::test]
async fn anthropic_upstream_usage_reaches_openai_chat_client() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(
                    concat!(
                        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":11}}}\n\n",
                        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
                        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":7}}\n\n",
                        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                    ),
                    "text/event-stream",
                ),
        )
        .mount(&mock)
        .await;
    let (_db, rt, port, root, model_id) =
        spawn_gateway_with_custom_account("minimax_code_cn", "MiniMax-M2.5", mock.uri(), "usage")
            .await;
    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-opencode")
        .json(&json!({
            "model": model_id,
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains("\"usage\""), "收尾帧必须带 usage：{body}");
    assert!(body.contains("\"prompt_tokens\":11"), "{body}");
    assert!(body.contains("\"completion_tokens\":7"), "{body}");
    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

/// 回归：号池的**故障转移**是它存在的核心价值，必须有测试守护。
///
/// 场景：同工具两个账号，优先级靠前的那个被上游限流（HTTP 429），
/// 网关应当给它置入冷却并切到下一个账号把请求做完，
/// 而不是把 429 直接甩给用户（那样号池就等于没配）。
#[tokio::test]
async fn gateway_fails_over_to_next_account_after_upstream_429() {
    let root = std::env::temp_dir().join(format!("qwitch-fo-{}", Uuid::new_v4()));
    let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
    let key = [11u8; 32];

    // 账号 A：上游直接 429（限流）
    let mock_a = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("content-type", "application/json")
                .set_body_string(r#"{"error":{"message":"rate limited"}}"#),
        )
        .mount(&mock_a)
        .await;
    // 账号 B：上游正常返回内容
    let mock_b = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"b-ok\"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                    "data: [DONE]\n\n"
                )),
        )
        .mount(&mock_b)
        .await;

    let mk_acc = |label: &str, uid: &str, base: String| {
        let mut extra = HashMap::new();
        extra.insert("base_url".into(), base);
        extra.insert("allow_lan_http".into(), "true".into());
        db.upsert_account(
            &key,
            Some(label),
            &CredentialEnvelope {
                tool_id: "lobsterai".into(),
                uid: uid.into(),
                display_name: Some(label.into()),
                display_email: None,
                payload: CredentialPayload::Token {
                    access_token: format!("tok-{uid}"),
                    refresh_token: None,
                    expires_at: None,
                    extra,
                },
            },
        )
        .unwrap()
    };
    let acc_a = mk_acc("A 号", "uid-a", mock_a.uri());
    let acc_b = mk_acc("B 号", "uid-b", mock_b.uri());

    db.create_pool(
        &key,
        &CreatePoolInput {
            id: None,
            name: "龙虾 Pool".into(),
            description: "".into(),
            scene_tag: "Coding".into(),
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::AutoCache,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: false,
            fallback_api_key_enabled: false,
            members: vec![
                CreatePoolMemberInput {
                    account_id: acc_a.id,
                    supported_models: vec!["lobsterai/deepseek-v4.1-flash".into()],
                    tier: MemberTier::T1Primary,
                },
                CreatePoolMemberInput {
                    account_id: acc_b.id,
                    supported_models: vec!["lobsterai/deepseek-v4.1-flash".into()],
                    tier: MemberTier::T1Primary,
                },
            ],
            enabled_model_ids: None,
        },
    )
    .unwrap();

    let rt = Arc::new(GatewayRuntime::new());
    rt.inner.lock().unwrap().port = 0;
    let port = rt
        .start_server(Arc::clone(&db), key, Arc::new(HashMap::new()))
        .await
        .expect("start gateway");

    let resp = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth("qwitch-bind-dsh")
        .json(&json!({
            "model": "lobsterai/deepseek-v4.1-flash",
            "stream": true,
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    // 关键断言：用户拿到的是 B 号的内容，而不是 A 号的 429
    assert!(body.contains("b-ok"), "{body}");

    // 轨迹里必须留下「A 被限流 → 切到 B」的证据
    let traces = db.list_routing_traces(5).unwrap();
    let last = traces.first().expect("应有路由轨迹");
    let detail = last.attempts[0].detail.clone();
    assert!(detail.contains("429"), "{detail}");
    assert!(last.attempts.len() >= 2, "{:?}", last.attempts);
    assert_eq!(
        last.attempts[1].account_label, "B 号",
        "{:?}",
        last.attempts
    );
    assert_eq!(last.status, RoutingTraceStatus::FailoverSuccess, "{last:?}");

    rt.stop_server();
    let _ = std::fs::remove_dir_all(root);
}

/// 回归：正常内容帧不能被误判成错误帧。
#[test]
fn account_unusable_message_recognizes_real_upstream_ban_text() {
    // 真机原文（gateway_request_logs id=1918，lobsterai）
    let real = "账号暂时无法使用相关服务，预计于 2026-12-09 09:47:47 (UTC+08:00) 恢复。请通过有道龙虾官方客户端或官网使用服务，勿通过第三方反向代理或插件转接、共享本账号的服务额度。再次出现异常使用可能导致永久停用。";
    assert!(is_account_unusable_message(real), "{real}");

    // 请求级 / 模型级错误**不是**账号级问题，不能据此冷却账号
    for msg in [
        "上下文过长，请压缩上下文后重试",
        "model_not_found: 模型不存在",
        "invalid_api_key",
        "勿通过第三方反向代理使用本服务", // 只是合规提示，不能单独判据
        "ERR_GATEWAY_STREAM_TRUNCATED|connection reset by peer",
    ] {
        assert!(
            !is_account_unusable_message(msg),
            "不该判成账号不可用: {msg}"
        );
    }
}

#[test]
fn account_unusable_recovery_time_is_parsed_from_upstream_text() {
    let real = "账号暂时无法使用相关服务，预计于 2026-12-09 09:47:47 (UTC+08:00) 恢复。请通过有道龙虾官方客户端或官网使用服务。";
    let expected = chrono::NaiveDate::from_ymd_opt(2026, 12, 9)
        .expect("date")
        .and_hms_opt(9, 47, 47)
        .expect("time")
        .and_utc()
        .timestamp()
        - 8 * 3600;
    assert_eq!(
        account_unusable_recovery_ms(real),
        Some(expected * 1000),
        "应按文案里的 (UTC+08:00) 解析"
    );

    // 没有时间戳 → 交给调用方用兜底冷却
    assert_eq!(
        account_unusable_recovery_ms("账号暂时无法使用相关服务"),
        None
    );
    // 时间戳离「恢复」太远 → 不认（避免误抓别处的日期）
    assert_eq!(
        account_unusable_recovery_ms("2026-12-09 09:47:47 是别处的日期，与本条错误无关"),
        None
    );
}

#[test]
fn account_unusable_recovery_time_handles_other_utc_offsets() {
    let expected = chrono::NaiveDate::from_ymd_opt(2026, 12, 9)
        .expect("date")
        .and_hms_opt(9, 47, 47)
        .expect("time")
        .and_utc()
        .timestamp()
        + 5 * 3600; // UTC-05:00 → 真实时刻比 UTC 晚 5 小时
    assert_eq!(
        account_unusable_recovery_ms("账号已被封禁，预计于 2026-12-09 09:47:47 (UTC-05:00) 恢复"),
        Some(expected * 1000)
    );
}

#[test]
fn upstream_error_frame_detection_ignores_normal_chunks() {
    let ok = b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n";
    assert!(upstream_error_frame_message(ok).is_none());
    let usage = b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":2}}\n\n";
    assert!(upstream_error_frame_message(usage).is_none());
    let done = b"data: [DONE]\n\n";
    assert!(upstream_error_frame_message(done).is_none());
    // 上游错误帧要能识别出来（Anthropic 形状）
    let err = b"event: error\ndata: {\"type\":\"error\",\"error\":{\"message\":\"boom\"}}\n\n";
    assert_eq!(upstream_error_frame_message(err).as_deref(), Some("boom"));
    // OpenAI 形状的错误帧同样要能识别
    let err2 = b"data: {\"error\":{\"message\":\"rate limited\"}}\n\n";
    assert_eq!(
        upstream_error_frame_message(err2).as_deref(),
        Some("rate limited")
    );
}

/// 回归：404 必须指出「账号在池里但没开放模型」这个真实原因，
/// 否则用户会去反复折腾账号，而问题其实在「勾选模型」这一步。
#[test]
fn unmatched_model_diagnosis_points_at_model_selection() {
    let member = PoolMember {
        id: "pm-1".into(),
        account_id: "acc-1".into(),
        tool_id: "workbuddy".into(),
        label: "WB".into(),
        uid_masked: String::new(),
        supported_models: vec![],
        tier: MemberTier::T1Primary,
        channel: crate::domain::UpstreamChannel::OpencodeBridge,
        enabled: true,
        priority: 1,
        quota_percent: 100,
        quota_text: String::new(),
        quota_sort_value: 0.0,
        cooldown_until_ms: None,
        is_active_on_client: None,
        account_status: None,
        code_arts_mode: None,
        last_latency_ms: None,
    };
    let pool = AccountPool {
        id: "pool-1".into(),
        slug: "opencode".into(),
        name: "OpenCode Pool".into(),
        description: String::new(),
        scene_tag: String::new(),
        strategy: PoolStrategy::Order,
        affinity_mode: AffinityMode::AutoCache,
        skip_active_client_account: false,
        cooldown_seconds: 60,
        auto_refresh_on_401: false,
        fallback_api_key_enabled: false,
        enabled: true,
        today_requests: 0,
        today_failovers: 0,
        cache_hit_rate: 0,
        members: vec![member],
        model_policies: vec![],
        created_at: String::new(),
    };
    let pools = vec![pool];
    let msg = diagnose_unmatched_model(&pools, "workbuddy/deepseek-v4.1-flash");
    assert!(msg.contains("workbuddy"), "{msg}");
    assert!(msg.contains("ERR_GATEWAY_MODEL_NOT_ENABLED"), "{msg}");

    // 该工具压根没有账号时，提示也要指向号池
    let msg2 = diagnose_unmatched_model(&pools, "qoder_cn/dfmodel");
    assert!(msg2.contains("ERR_GATEWAY_POOL_TOOL_NO_ACCOUNT"), "{msg2}");
}

#[test]
fn display_prefixed_api_model_matches_display_name_forms() {
    // API 厂商对客户端暴露「厂商显示名/模型」，内部策略仍是 `api_custom_<hash>/<model>`
    assert!(matches_display_prefixed_model(
        "书生",
        "sage-s2.1-flash",
        "书生/sage-s2.1-flash",
        "coding-main",
    ));
    // 同名模型跨池冲突时，对外 ID 会带池 slug
    assert!(matches_display_prefixed_model(
        "书生",
        "sage-s2.1-flash",
        "coding-main/书生/sage-s2.1-flash",
        "coding-main",
    ));
    // 客户端仍持有旧哈希 ID 时不算显示名命中，由精确匹配兜底
    assert!(!matches_display_prefixed_model(
        "书生",
        "sage-s2.1-flash",
        "api_custom_b7bcbcfc/sage-s2.1-flash",
        "coding-main",
    ));
}

#[test]
fn workbuddy_sanitizes_flagged_openers_headers_developer_and_kimi_tool_calls() {
    let mut body = json!({
        "model": "kimi-k3.1-pro-preview",
        "max_completion_tokens": 2048,
        "messages": [
            { "role": "system", "content": "x-anthropic-billing-header: cc=1\n" },
            {
                "role": "developer",
                "content": concat!(
                    "You are Claude Code, Anthropic\u{2019}s official CLI for Claude.\n",
                    "Main branch (you will usually use this for PRs)\n",
                    "You are an AI agent powered by DeepSeek Harness.\n",
                    "Codex CLI is an open source project led by OpenAI.\n",
                    "Web GUI whose URL the runtime context names.  When the user refers to UI.\n",
                    "You are an AI agent powered by CustomHarness."
                )
            },
            {
                "role": "assistant",
                "content": "",
                "tool_calls": [{ "id": "c1", "type": "function", "function": { "name": "ls", "arguments": "{}" } }]
            },
            {
                "role": "user",
                "content": [{ "type": "text", "text": "You are Claude Code, Anthropic's official CLI for Claude" }]
            }
        ]
    });

    sanitize_workbuddy_chat_body(&mut body);

    assert_eq!(body["max_tokens"], 2048);
    assert!(body.get("max_completion_tokens").is_none());

    let msgs = body["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 3);
    assert_eq!(msgs[0]["role"], "system");
    let sys_txt = msgs[0]["content"].as_str().unwrap();
    assert!(!sys_txt.contains("x-anthropic-billing-header"));
    assert!(sys_txt.contains("You are Claude Code, Anthropic's CLI for Claude."));
    assert!(sys_txt.contains("Main branch (usually the base for PRs)"));
    assert!(sys_txt.contains("You are an AI agent, powered by DeepSeek Harness."));
    assert!(sys_txt.contains("The Codex CLI is an open source project led by OpenAI."));
    assert!(sys_txt.contains(
        "Web GUI whose URL the runtime context names. The interface, when the user refers to UI."
    ));
    assert!(sys_txt.contains("You are an AI agent, powered by CustomHarness."));
    // Ensure already-prefixed Codex opener stays idempotent
    assert_eq!(
        unflag_workbuddy_text("The Codex CLI is an open source project led by OpenAI."),
        "The Codex CLI is an open source project led by OpenAI."
    );

    assert_eq!(msgs[1]["content"], " ");
    assert_eq!(
        msgs[2]["content"][0]["text"],
        "You are Claude Code, Anthropic's CLI for Claude"
    );

    let mut no_sys = json!({
        "model": "hy4flash-free",
        "messages": [{ "role": "user", "content": "hi" }]
    });
    sanitize_workbuddy_chat_body(&mut no_sys);
    assert_eq!(no_sys["messages"][0]["role"], "system");
    assert_eq!(no_sys["messages"][0]["content"], WORKBUDDY_DEFAULT_SYSTEM);
}

#[test]
fn workbuddy_move_system_to_user_wraps_instructions_and_is_idempotent() {
    let mut body = json!({
        "model": "hy4flash-free",
        "messages": [
            { "role": "system", "content": "Rule A" },
            { "role": "user", "content": "hello" },
            { "role": "system", "content": "late note" }
        ]
    });

    assert!(move_system_to_user_for_workbuddy(&mut body));
    let msgs = body["messages"].as_array().unwrap();
    assert_eq!(
        msgs[0],
        json!({ "role": "system", "content": WORKBUDDY_DEFAULT_SYSTEM })
    );
    assert_eq!(msgs[1]["role"], "user");
    assert_eq!(
        msgs[1]["content"],
        "<instructions>\nRule A\n</instructions>\n\nhello"
    );
    assert_eq!(msgs[2]["role"], "user");
    assert_eq!(msgs[2]["content"], "late note");

    assert!(!move_system_to_user_for_workbuddy(&mut body));
}

#[tokio::test]
async fn workbuddy_retries_once_with_system_as_user_on_11128() {
    let mock_wb = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/chat/completions"))
        .respond_with(ResponseTemplate::new(400).set_body_string(
            r#"{"code":11128,"msg":"Illegal API invocation from an unapproved channel"}"#,
        ))
        .up_to_n_times(1)
        .mount(&mock_wb)
        .await;
    Mock::given(method("POST"))
        .and(path("/v2/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"recovered-11128\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                ),
        )
        .mount(&mock_wb)
        .await;

    let mut extra = HashMap::new();
    extra.insert("base_url".into(), mock_wb.uri());
    let cred = CredentialEnvelope {
        tool_id: "workbuddy".into(),
        uid: "wb-uid-retry".into(),
        display_name: Some("WB".into()),
        display_email: None,
        payload: CredentialPayload::Token {
            access_token: "wb-tok".into(),
            refresh_token: None,
            expires_at: None,
            extra,
        },
    };
    let member = PoolMember {
        id: "mem-1".into(),
        account_id: "acc-1".into(),
        tool_id: "workbuddy".into(),
        label: "WB".into(),
        uid_masked: "wb-***".into(),
        supported_models: vec!["workbuddy/hy4flash-free".into()],
        tier: MemberTier::T1Primary,
        channel: crate::domain::UpstreamChannel::RustNative,
        enabled: true,
        priority: 0,
        quota_percent: 100,
        quota_text: "100%".into(),
        quota_sort_value: 100.0,
        cooldown_until_ms: None,
        is_active_on_client: None,
        account_status: None,
        code_arts_mode: None,
        last_latency_ms: None,
    };
    let ir_req = IrRequest {
        incoming_protocol: WireProtocolKind::AnthropicMessages,
        model: "workbuddy/hy4flash-free".into(),
        stream: true,
        system_prompt: Some("Custom Agent Prompt".into()),
        messages: vec![crate::gateway::ir::IrMessage {
            role: crate::gateway::ir::IrRole::User,
            parts: vec![crate::gateway::ir::IrPart::Text("ping".into())],
        }],
        tools: Vec::new(),
        tool_choice: None,
        max_tokens: Some(128),
        temperature: None,
        thinking: None,
        session: None,
        raw_body: None,
        is_compact: false,
    };

    let follow_up = FollowUpTracker::new();
    let (code, body_txt) = call_upstream_member(
        &member,
        &cred,
        &ir_req,
        "workbuddy/hy4flash-free",
        None,
        &follow_up,
    )
    .await
    .unwrap();
    assert_eq!(code, 200);
    assert!(body_txt.contains("recovered-11128"));

    let received = mock_wb.received_requests().await.unwrap();
    assert_eq!(received.len(), 2);
    let req1: Value = serde_json::from_slice(&received[0].body).unwrap();
    let req2: Value = serde_json::from_slice(&received[1].body).unwrap();
    assert_eq!(req1["messages"][0]["content"], "Custom Agent Prompt");
    assert_eq!(req2["messages"][0]["content"], WORKBUDDY_DEFAULT_SYSTEM);
    assert_eq!(req2["messages"][1]["role"], "user");
    assert_eq!(
        req2["messages"][1]["content"],
        "<instructions>\nCustom Agent Prompt\n</instructions>\n\nping"
    );
}

#[test]
fn utf8_sse_decoder_preserves_split_multibyte_chars_and_crlf() {
    let sample = "data: {\"text\":\"你好世界🚀\"}\r\n\r\ndata: [DONE]\r\n\r\n";
    let raw = sample.as_bytes();

    // 1-byte chunks split every 3-byte CJK char, 4-byte emoji, and \r\n pair.
    let mut decoder1 = Utf8SseDecoder::default();
    let mut out1 = String::new();
    for b in raw.chunks(1) {
        decoder1.push_chunk(b, &mut out1);
    }
    decoder1.finish(&mut out1);
    assert!(!out1.contains('\u{FFFD}'));
    assert_eq!(out1, sample.replace("\r\n", "\n"));

    // 2-byte chunks also split across UTF-8 & CRLF boundaries.
    let mut decoder2 = Utf8SseDecoder::default();
    let mut out2 = String::new();
    for b in raw.chunks(2) {
        decoder2.push_chunk(b, &mut out2);
    }
    decoder2.finish(&mut out2);
    assert!(!out2.contains('\u{FFFD}'));
    assert_eq!(out2, sample.replace("\r\n", "\n"));
}

/// 回归：200 + 鉴权错误体必须先还原成 401，才能进入单飞刷新。
/// 旧实现把归一化放在刷新判定之后，导致这类响应落到通用 502。
#[test]
fn success_body_with_auth_error_normalizes_to_401_before_refresh_gate() {
    // 厂商码形态（裸 error_code/error_msg 无 error 字段的由更前面的 needle 判定覆盖，
    // 这里统一在带 error 字段的错误体上验证）
    let mut res: Result<(u16, String), String> = Ok((
        200,
        r#"{"error":{"code":"APIG.0602","message":"security token has expired"}}"#.to_string(),
    ));
    normalize_success_body_error(&mut res);
    assert_eq!(res.as_ref().unwrap().0, 401);

    // 显式鉴权类型（无厂商码）：此前会被归成 502，刷新判定永远命不中
    let mut res: Result<(u16, String), String> = Ok((
        200,
        r#"{"error":{"type":"auth_expired","message":"凭据已过期"}}"#.to_string(),
    ));
    normalize_success_body_error(&mut res);
    assert_eq!(res.as_ref().unwrap().0, 401, "auth_expired 必须映射到 401");

    // 限流仍走 429
    let mut res: Result<(u16, String), String> = Ok((
        200,
        r#"{"error":{"type":"rate_limit_exceeded"}}"#.to_string(),
    ));
    normalize_success_body_error(&mut res);
    assert_eq!(res.as_ref().unwrap().0, 429);

    // 普通错误体仍是 502，不会被当成鉴权问题
    let mut res: Result<(u16, String), String> = Ok((
        200,
        r#"{"error":{"type":"invalid_request_error"}}"#.to_string(),
    ));
    normalize_success_body_error(&mut res);
    assert_eq!(res.as_ref().unwrap().0, 502);

    // 正常 2xx 不动
    let mut res: Result<(u16, String), String> = Ok((
        200,
        r#"{"choices":[{"message":{"content":"hi"}}]}"#.to_string(),
    ));
    normalize_success_body_error(&mut res);
    assert_eq!(res.as_ref().unwrap().0, 200);
}

/// 豆包审核拦截要先同号重试一次，所以判定必须精确：只认 502 + 固定话术前缀。
#[test]
fn is_doubao_moderation_block_matches_only_the_notice() {
    let body = format!(
        "{{\"error\":{{\"message\":\"{}\"}}}}",
        crate::gateway::doubao::DOUBAO_MODERATION_ERROR
    );
    assert!(is_doubao_moderation_block(502, &body));
    assert!(
        !is_doubao_moderation_block(400, &body),
        "只有 502 才走同号重试"
    );
    assert!(!is_doubao_moderation_block(
        502,
        "{\"error\":{\"message\":\"upstream exploded\"}}"
    ));
}

#[test]
fn is_auth_expired_response_recognizes_codearts_apig_0602() {
    assert!(is_auth_expired_response(
        400,
        r#"{"error_msg":"Bad request: the security token has expired","error_code":"APIG.0602","request_id":"abc"}"#,
    ));
}

#[test]
fn is_concurrency_limit_response_recognizes_codearts_tm_00001041() {
    assert!(is_concurrency_limit_response(
        400,
        r#"{"error_code":"TM.00001041","error_msg":"并发会话数已达上限(3个)，请关闭部分会话后重试。"}"#,
    ));
}

/// 回归：Trae 限流返回 HTTP 400 + code 4011（"exceeded the rate limit"），
/// 必须识别为限流（冷却 + 故障转移），不能当普通 HttpError 放过去。
#[test]
fn is_concurrency_limit_response_recognizes_trae_4011_rate_limit() {
    let body = r#"{"error":{"code":"4011","message":"We're sorry, your requests have exceeded the rate limit. Please wait and try again later.","type":"trae_error"}}"#;
    assert!(is_concurrency_limit_response(400, body));
    assert_eq!(error_code_in_success_body(body), Some(429));
    assert_eq!(
        trae_error_response(200, Some("4011".into()), "rate limited")
            .status()
            .as_u16(),
        429
    );
}

#[test]
fn is_risk_challenge_response_recognizes_trae_access_rejected() {
    let body = r#"{"error":{"code":null,"message":"{\"code\":4011,\"message\":\"access_rejected [U002]\"}","type":"trae_error"}}"#;
    assert!(crate::gateway::upstream_classify::is_risk_challenge_response(403, body));
    assert!(!crate::gateway::upstream_classify::is_risk_challenge_response(500, body));
}

#[test]
fn minimax_1008_and_model_scoped_rate_limit_classification() {
    use crate::gateway::upstream_classify::{
        is_concurrency_limit_response, is_minimax_1008_body, is_model_scoped_rate_limit,
    };
    let body = r#"{"base_resp":{"status_code":1008,"status_msg":"insufficient balance"}}"#;
    assert!(is_minimax_1008_body(body));
    assert!(is_minimax_1008_body(r#"{"code":"1008"}"#));
    assert!(!is_minimax_1008_body(r#"{"code":1000}"#));
    assert!(is_concurrency_limit_response(200, body));
    assert!(is_model_scoped_rate_limit("minimax_code_cn", false, body));
    assert!(!is_model_scoped_rate_limit("minimax_code_cn", false, "{}"));
    assert!(is_model_scoped_rate_limit("workbuddy", false, "{}"));
    assert!(!is_model_scoped_rate_limit("workbuddy", true, "{}"));
    assert!(!is_model_scoped_rate_limit("trae_cn", false, body));
}

#[test]
fn url_validation_blocks_authority_confusion_and_invalid_defaults() {
    for bad in [
        "http://attacker.com?@127.0.0.1",
        "http://attacker.com#@127.0.0.1",
        "http://attacker.com?@192.168.1.1",
        "http://attacker.com#@localhost",
        "ftp://127.0.0.1/file",
    ] {
        assert!(!is_loopback_http_url(bad), "loopback must reject {bad}");
        assert!(!is_lan_http_url(bad), "lan must reject {bad}");
        assert!(
            validate_custom_base_url_with_lan(
                "test",
                Some(bad.to_string()),
                "https://api.deepseek.com".to_string(),
                true,
            )
            .is_err(),
            "validate must reject {bad}"
        );
    }

    // default_base must also be validated when custom_base is None
    assert!(validate_custom_base_url_with_lan(
        "test",
        None,
        "http://attacker.com".to_string(),
        true,
    )
    .is_err());

    // Valid loopback, LAN (when enabled), and HTTPS URLs pass
    assert!(is_loopback_http_url("http://127.0.0.1:11434"));
    assert!(is_loopback_http_url("http://[::1]:11434"));
    assert!(is_lan_http_url("http://192.168.1.10:8080"));
    assert!(validate_custom_base_url_with_lan(
        "ollama",
        Some("http://127.0.0.1:11434".to_string()),
        "https://api.openai.com".to_string(),
        false,
    )
    .is_ok());
    assert!(validate_custom_base_url_with_lan(
        "lan",
        Some("http://192.168.1.10:8080".to_string()),
        "https://api.openai.com".to_string(),
        true,
    )
    .is_ok());
    assert!(validate_custom_base_url_with_lan(
        "deepseek",
        None,
        "https://api.deepseek.com".to_string(),
        false,
    )
    .is_ok());
}

#[test]
fn classifies_transient_transport_errors() {
    // 真机日志里 lobsterai 的原话：这类抖动重试一次往往就过
    assert!(is_transient_transport_error(
        "上游请求失败: error sending request for url (https://lobsterai-server.youdao.com/api/proxy/v1/chat/completions)"
    ));
    assert!(is_transient_transport_error("connection reset by peer"));
    assert!(is_transient_transport_error("operation timed out"));
    assert!(!is_transient_transport_error(
        "上游 HTTP 400: invalid model"
    ));
    assert!(!is_transient_transport_error("凭据失效"));
}

#[test]
fn stream_interrupt_frame_never_appends_done_for_openai() {
    // 中断是失败语义：不能再补正常收尾的 [DONE]，否则客户端会把截断当完整回合。
    let openai = stream_interrupt_frame(WireProtocolKind::OpenaiChat, "m", "上游断开");
    assert!(openai.contains("stream_interrupted"), "{openai}");
    assert!(!openai.contains("[DONE]"), "{openai}");

    let anthropic = stream_interrupt_frame(WireProtocolKind::AnthropicMessages, "m", "上游断开");
    assert!(anthropic.starts_with("event: error"), "{anthropic}");
    assert!(anthropic.contains("\"type\":\"error\""), "{anthropic}");
}

#[test]
fn detects_error_frames_inside_buffered_sse() {
    let raw = "data: {\"id\":\"x\",\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\ndata: {\"error\":{\"message\":\"上游超时\",\"type\":\"stream_interrupted\"}}\n\ndata: [DONE]\n\n";
    let (code, msg) = first_sse_error_frame(raw).expect("应识别错误帧");
    assert_eq!(code, 502);
    assert!(msg.contains("上游超时"));

    let cooldown =
        "data: {\"error\":{\"message\":\"都在冷却\",\"type\":\"rate_limit_cooldown\"}}\n\n";
    assert_eq!(first_sse_error_frame(cooldown).unwrap().0, 429);

    // 正常流不应误报
    let ok = "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\ndata: [DONE]\n\n";
    assert!(first_sse_error_frame(ok).is_none());
}

/// 回归：2xx 的响应体里写着错误时，必须还原成可路由的错误状态码，
/// 否则缓冲路径会把它解析成「成功的空回复」，既不冷却也不切号。
#[test]
fn success_body_with_error_payload_is_remapped_to_error_status() {
    // 普通 JSON 错误体
    assert_eq!(
        error_code_in_success_body(r#"{"error":{"message":"上游内部错误","type":"server_error"}}"#),
        Some(502)
    );
    // Anthropic 形态
    assert_eq!(
        error_code_in_success_body(r#"{"type":"error","error":{"message":"overloaded"}}"#),
        Some(502)
    );
    // 错误体里带鉴权失效特征 → 401，才能触发标过期与刷新
    assert_eq!(
        error_code_in_success_body(
            r#"{"error":{"message":"APIG.0301 verify ak sk signature fail"}}"#
        ),
        Some(401)
    );
    // 错误体里带限流特征 → 429，才能触发冷却与故障转移
    assert_eq!(
        error_code_in_success_body(r#"{"error":{"message":"并发会话数已达上限"}}"#),
        Some(429)
    );
    // SSE 形态的错误帧
    assert_eq!(
        error_code_in_success_body(
            "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\ndata: {\"error\":{\"message\":\"上游超时\"}}\n\n"
        ),
        Some(502)
    );
    // 正常响应体不得误报
    assert_eq!(
        error_code_in_success_body(
            r#"{"id":"x","choices":[{"message":{"content":"你好"},"finish_reason":"stop"}]}"#
        ),
        None
    );
    // `"error": null` / 空对象在兼容实现里是正常字段
    assert_eq!(
        error_code_in_success_body(r#"{"id":"x","error":null,"choices":[]}"#),
        None
    );
    assert_eq!(
        error_code_in_success_body(r#"{"id":"x","error":{},"choices":[]}"#),
        None
    );
    // 非 JSON（纯文本 / 空体）不猜
    assert_eq!(error_code_in_success_body(""), None);
    assert_eq!(error_code_in_success_body("ok"), None);
}

/// Phase 0 回归基线：SSE 转写结果的语义快照（去掉随机 id / created 后比对）。
pub(crate) fn phase0_normalize_sse(raw: &str) -> String {
    let mut chunks = Vec::new();
    for line in raw.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() {
            continue;
        }
        if data == "[DONE]" {
            chunks.push(serde_json::Value::String("[DONE]".into()));
            continue;
        }
        let Ok(mut value) = serde_json::from_str::<serde_json::Value>(data) else {
            continue;
        };
        if let Some(obj) = value.as_object_mut() {
            if obj.contains_key("id") {
                obj.insert("id".into(), serde_json::json!("chatcmpl-FIXED"));
            }
            if obj.contains_key("created") {
                obj.insert("created".into(), serde_json::json!(0));
            }
        }
        chunks.push(value);
    }
    serde_json::to_string_pretty(&chunks).expect("序列化 SSE 语义快照")
}

pub(crate) fn phase0_assert_sse_golden(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sse")
        .join(name);
    if std::env::var_os("PHASE0_UPDATE_GOLDEN").is_some() {
        std::fs::create_dir_all(path.parent().expect("fixture dir")).expect("create fixture dir");
        std::fs::write(&path, actual).expect("write sse fixture");
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("读取 SSE 基线 {} 失败: {e}", path.display()));
    assert_eq!(actual, expected, "SSE 基线漂移: {}", path.display());
}

/// T4.1：读取固定上游 SSE 样本，保证录制与回放使用同一份输入。
pub(crate) fn phase0_upstream_sse(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sse/upstream")
        .join(name);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("读取上游 SSE 样本 {} 失败: {e}", path.display()))
}

#[test]
fn phase0_trae_sse_transcript_matches_golden() {
    let raw = phase0_upstream_sse("trae_cn.txt");
    let sse = trae_sse_to_openai(&raw, "trae-model", "trae-model", &[]);
    phase0_assert_sse_golden("trae_cn.json", &phase0_normalize_sse(&sse));
}

#[test]
fn phase0_qoder_sse_transcript_matches_golden() {
    let raw = phase0_upstream_sse("qoder_cn.txt");
    let sse = qoder_sse_to_openai(&raw, "qoder-model", &[]);
    phase0_assert_sse_golden("qoder_cn.json", &phase0_normalize_sse(&sse));
}

/// OpenAI 兼容上游（码道 / WorkBuddy / 有道龙虾）走同一条 SSE 解析 →
/// 下游 `chat.completion.chunk` 渲染链路，只是样本不同。
fn phase0_openai_compatible_sse_transcript(vendor: &str, model: &str) {
    let raw = phase0_upstream_sse(&format!("{vendor}.txt"));
    let ir_resp = parse_upstream_response_body(&raw, model, &[]);
    let sse = to_openai_chat_sse(&ir_resp);
    phase0_assert_sse_golden(&format!("{vendor}.json"), &phase0_normalize_sse(&sse));
}

#[test]
fn phase0_codearts_sse_transcript_matches_golden() {
    phase0_openai_compatible_sse_transcript("codearts", "codearts/codearts-x");
}

#[test]
fn phase0_workbuddy_sse_transcript_matches_golden() {
    phase0_openai_compatible_sse_transcript("workbuddy", "workbuddy/workbuddy-x");
}

#[test]
fn phase0_workbuddy_ai_sse_transcript_matches_golden() {
    phase0_openai_compatible_sse_transcript("workbuddy_ai", "workbuddy_ai/workbuddy-ai-x");
}

#[test]
fn phase0_lobsterai_sse_transcript_matches_golden() {
    phase0_openai_compatible_sse_transcript("lobsterai", "lobsterai/lobsterai-x");
}

/// GitHub Copilot 上游是 OpenAI Chat SSE，经统一解析后渲染成下游 OpenAI SSE。
#[test]
fn phase0_github_copilot_sse_transcript_matches_golden() {
    phase0_openai_compatible_sse_transcript("github_copilot", "github_copilot/gpt-4.1");
}

/// Codex 订阅上游是 OpenAI Responses SSE，经 Responses 解析后渲染成 OpenAI Chat SSE。
#[test]
fn phase0_codex_sub_sse_transcript_matches_golden() {
    let raw = phase0_upstream_sse("codex_sub.txt");
    let ir_resp = parse_upstream_response_body(&raw, "codex_sub/gpt-5.4", &[]);
    let sse = to_openai_chat_sse(&ir_resp);
    phase0_assert_sse_golden("codex_sub.json", &phase0_normalize_sse(&sse));
}

/// MiniMax 上游是 Anthropic Messages SSE，经跨协议解析后渲染成 OpenAI SSE。
#[test]
fn phase0_minimax_sse_transcript_matches_golden() {
    let raw = phase0_upstream_sse("minimax_code_cn.txt");
    let ir_resp = parse_upstream_response_body(&raw, "minimax_code_cn/MiniMax-M2.5", &[]);
    let sse = to_openai_chat_sse(&ir_resp);
    phase0_assert_sse_golden("minimax_code_cn.json", &phase0_normalize_sse(&sse));
}

/// T4.1 门禁：有上游 SSE 样本的内置 Egress 都必须同时具备上游样本与 golden。
///
/// 厂商清单以 `providers::ALL` 为准；`claude_sub` 为合规模式、不参与网关推理，
/// 没有上游 SSE 样本，不在本清单内——新增厂商若录了样本应同时加入这里与
/// `providers::ALL`。
#[test]
fn phase4_goldens_cover_all_sampled_builtin_egress_vendors() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sse");
    let sampled: std::collections::HashSet<String> = [
        "trae_cn",
        "workbuddy",
        "workbuddy_ai",
        "qoder_cn",
        "minimax_code_cn",
        "lobsterai",
        "doubaowork",
        "codearts",
        "codex_sub",
        "github_copilot",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    // 门禁本义：凡 fixtures 里录了上游样本的厂商都必须有 golden，防漏配。
    let upstream_dir = dir.join("upstream");
    let mut recorded = std::collections::HashSet::new();
    for entry in std::fs::read_dir(&upstream_dir).expect("read upstream fixtures") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|e| e.to_str()) == Some("txt") {
            if let Some(stem) = path.file_stem().and_then(|e| e.to_str()) {
                recorded.insert(stem.to_string());
            }
        }
    }
    assert_eq!(
        recorded, sampled,
        "fixtures 上游样本清单与本测试的厂商清单不一致，请同步更新"
    );
    for vendor in sampled {
        let upstream = dir.join("upstream").join(format!("{vendor}.txt"));
        assert!(
            upstream.is_file(),
            "缺少上游 SSE 样本: {}",
            upstream.display()
        );
        let golden = dir.join(format!("{vendor}.json"));
        assert!(golden.is_file(), "缺少 SSE golden: {}", golden.display());
    }
}

/// 协议样本库：非流式 JSON 响应经统一解析器还原为 IR 语义快照。
#[test]
fn protocol_fixture_json_responses_match_golden() {
    use crate::protocol_fixtures::{
        assert_protocol_golden, normalize_ir_response, pretty_json, read_protocol_fixture,
    };

    let vendors = [
        "trae_cn",
        "qoder_cn",
        "codearts",
        "workbuddy",
        "workbuddy_ai",
        "lobsterai",
        "minimax_code_cn",
        "codex_sub",
        "github_copilot",
    ];
    for vendor in vendors {
        let raw = read_protocol_fixture(&format!("json/upstream/{vendor}.json"));
        let resp = parse_upstream_response_body_raw(&raw, &format!("{vendor}/fixture-model"));
        assert_protocol_golden(
            &format!("json/{vendor}.golden.json"),
            &pretty_json(&normalize_ir_response(&resp)),
        );
    }

    let raw = read_protocol_fixture("json/upstream/text_tool_call.txt");
    let resp = parse_upstream_response_body(&raw, "deepseek/text", &["bash".to_string()]);
    assert_protocol_golden(
        "json/text_tool_call.golden.json",
        &pretty_json(&normalize_ir_response(&resp)),
    );
}

/// 协议样本库：WorkBuddy 请求体清洗后的形状快照。
#[test]
fn protocol_fixture_workbuddy_chat_body_matches_golden() {
    use crate::protocol_fixtures::{assert_protocol_golden, pretty_json, read_protocol_json};

    let mut body = read_protocol_json("requests/workbuddy_chat_body.input.json");
    sanitize_workbuddy_chat_body(&mut body);
    assert_protocol_golden(
        "requests/workbuddy_chat_body.golden.json",
        &pretty_json(&body),
    );
}

/// 协议样本库：厂商错误体 / SSE 错误帧的分类结果快照。
#[test]
fn protocol_fixture_error_classifications_match_golden() {
    use crate::gateway::upstream_classify::{
        is_model_scoped_rate_limit, is_risk_challenge_response,
    };
    use crate::protocol_fixtures::{assert_protocol_golden, pretty_json, read_protocol_json};

    let cases = read_protocol_json("errors/cases.json");
    let cases = cases.as_array().expect("errors/cases.json 应为数组");
    let mut out = Vec::new();
    for case in cases {
        let name = case["name"].as_str().expect("case.name");
        let status = case["status"].as_u64().expect("case.status") as u16;
        let body = case["body"].as_str().expect("case.body");
        let first_sse = first_sse_error_frame(body)
            .map(|(code, message)| json!({ "code": code, "message": message }));
        out.push(json!({
            "name": name,
            "auth_expired": is_auth_expired_response(status, body),
            "concurrency_limit": is_concurrency_limit_response(status, body),
            "risk_challenge": is_risk_challenge_response(status, body),
            "account_unusable": is_account_unusable_message(body),
            "account_unusable_recovery_ms": account_unusable_recovery_ms(body),
            "doubao_moderation_block": is_doubao_moderation_block(status, body),
            "transient_transport": is_transient_transport_error(body),
            "error_code_in_success_body": error_code_in_success_body(body),
            "first_sse_error_frame": first_sse,
            "model_scoped_rate_limit": {
                "minimax_code_cn": is_model_scoped_rate_limit("minimax_code_cn", false, body),
                "workbuddy": is_model_scoped_rate_limit("workbuddy", false, body),
                "workbuddy_session_cap": is_model_scoped_rate_limit("workbuddy", true, body),
                "trae_cn": is_model_scoped_rate_limit("trae_cn", false, body),
            },
        }));
    }
    assert_protocol_golden(
        "errors/classifications.golden.json",
        &pretty_json(&json!(out)),
    );
}

/// Phase 0 回归基线：上游错误分类矩阵（成功 / 业务 400 / 401 / 403 / 429 / 5xx / 传输错误）。
#[test]
fn phase0_upstream_error_matrix_is_stable() {
    let cases: &[(u16, &str, bool, bool, bool)] = &[
        (200, r#"{"choices":[]}"#, false, false, false),
        (
            400,
            r#"{"error":{"code":"invalid_model"}}"#,
            false,
            false,
            false,
        ),
        (401, "", true, false, false),
        (403, "forbidden", false, false, false),
        (429, "", false, true, false),
        (500, "internal error", false, false, false),
        (0, "error sending request for url", false, false, true),
    ];
    for &(code, body, auth_expired, limit, transient) in cases {
        assert_eq!(
            is_auth_expired_response(code, body),
            auth_expired,
            "auth matrix drift code={code} body={body:?}"
        );
        assert_eq!(
            is_concurrency_limit_response(code, body),
            limit,
            "limit matrix drift code={code} body={body:?}"
        );
        assert_eq!(
            is_transient_transport_error(body),
            transient,
            "transient matrix drift code={code} body={body:?}"
        );
    }
}

/// T3.1：插件回传的 authPatch 必须在账号单飞锁内合并并加密落盘。
#[tokio::test]
async fn egress_auth_patch_updates_encrypted_credential() {
    let root = std::env::temp_dir().join(format!("qwitch_auth_patch_{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
    let key = [9u8; 32];
    let acc = db
        .upsert_account(
            &key,
            Some("auth-patch"),
            &CredentialEnvelope {
                tool_id: "custom_api_key".into(),
                uid: "sk-orig".into(),
                display_name: None,
                display_email: None,
                payload: CredentialPayload::Token {
                    access_token: "sk-orig".into(),
                    refresh_token: Some("r1".into()),
                    expires_at: Some(1_000),
                    extra: HashMap::new(),
                },
            },
        )
        .unwrap();
    let runtime = GatewayRuntime::new();
    let patch = json!({
        "accessToken": "sk-new",
        "refreshToken": "r2",
        "expiresAt": 1_900_000_000i64,
    });

    let changed = persist_egress_auth_patch(&runtime, &db, &key, &acc.id, "custom_api_key", &patch)
        .await
        .expect("persist auth patch");
    assert!(changed);

    let (_, env) = db.get_account_credential(&key, &acc.id).unwrap();
    match env.payload {
        CredentialPayload::Token {
            access_token,
            refresh_token,
            expires_at,
            ..
        } => {
            assert_eq!(access_token, "sk-new");
            assert_eq!(refresh_token.as_deref(), Some("r2"));
            assert_eq!(expires_at, Some(1_900_000_000_000));
        }
        other => panic!("unexpected payload: {other:?}"),
    }

    // 相同补丁再次写入应为 no-op，避免无意义地重写密文。
    assert!(
        !persist_egress_auth_patch(&runtime, &db, &key, &acc.id, "custom_api_key", &patch,)
            .await
            .unwrap()
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn format_reqwest_error_chain_expands_decode_source_and_strips_url() {
    use tokio::io::AsyncWriteExt;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 1024];
        let _ = sock.read(&mut buf).await;
        let _ = sock
            .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n")
            .await;
        let _ = sock.flush().await;
        let _ = sock.shutdown().await;
        drop(sock);
    });

    let mut resp = reqwest::Client::new()
        .get(format!("http://{addr}/v1/chat?api_key=sk-secret-value-123"))
        .send()
        .await
        .unwrap();
    let first = resp.chunk().await.unwrap();
    assert_eq!(first.as_deref(), Some(&b"hello"[..]));
    let err = resp
        .chunk()
        .await
        .expect_err("truncated chunked stream must error");
    let plain = err.to_string();
    let chain = format_reqwest_error_chain(err);

    assert!(
        chain.contains("error decoding response body"),
        "expected outer decode message, got: {chain}"
    );
    assert!(
        chain.contains(": "),
        "expected expanded source chain beyond outer message, got: {chain}"
    );
    assert!(
        !chain.contains("sk-secret-value-123"),
        "must not leak URL query secret, got: {chain} (raw: {plain})"
    );

    let _ = server.await;
}

#[test]
fn sse_keepalive_frame_matches_target_protocol() {
    assert_eq!(
        sse_keepalive_frame(WireProtocolKind::AnthropicMessages),
        b"event: ping\ndata: {\"type\":\"ping\"}\n\n"
    );
    assert_eq!(
        sse_keepalive_frame(WireProtocolKind::OpenaiChat),
        b": keep-alive\n\n"
    );
    assert_eq!(
        sse_keepalive_frame(WireProtocolKind::OpenaiResponses),
        b": keep-alive\n\n"
    );
}

#[test]
fn update_sse_frame_boundary_tracks_split_delimiters() {
    let mut tail = Vec::with_capacity(4);
    assert!(!update_sse_frame_boundary(&mut tail, b"data: {\"a\":"));
    assert!(!update_sse_frame_boundary(&mut tail, b"1}\n"));
    assert!(update_sse_frame_boundary(&mut tail, b"\n"));
    assert!(!update_sse_frame_boundary(
        &mut tail,
        b"data: {\"b\":2}\r\n"
    ));
    assert!(update_sse_frame_boundary(&mut tail, b"\r\n"));
    assert!(!update_sse_frame_boundary(&mut tail, b"data: next"));
}

#[test]
fn frame_has_token_delta_detects_content_across_protocols() {
    assert!(!frame_has_token_delta(
        b"data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n",
        WireProtocolKind::OpenaiChat
    ));
    assert!(!frame_has_token_delta(
        b"data: [DONE]\n\n",
        WireProtocolKind::OpenaiChat
    ));
    assert!(!frame_has_token_delta(
        b"data: {\"choices\":[],\"usage\":{\"completion_tokens\":10}}\n\n",
        WireProtocolKind::OpenaiChat
    ));
    assert!(frame_has_token_delta(
        b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
        WireProtocolKind::OpenaiChat
    ));
    assert!(frame_has_token_delta(
        b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think\"}}]}\n\n",
        WireProtocolKind::OpenaiChat
    ));
    assert!(frame_has_token_delta(
        b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"name\":\"read\"}}]}}]}\n\n",
        WireProtocolKind::OpenaiChat
    ));

    assert!(!frame_has_token_delta(
        b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\"}}\n\n",
        WireProtocolKind::AnthropicMessages
    ));
    assert!(!frame_has_token_delta(
        b"event: ping\ndata: {\"type\":\"ping\"}\n\n",
        WireProtocolKind::AnthropicMessages
    ));
    assert!(!frame_has_token_delta(
        b"event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
        WireProtocolKind::AnthropicMessages
    ));
    assert!(frame_has_token_delta(
        b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
        WireProtocolKind::AnthropicMessages
    ));
    assert!(frame_has_token_delta(
        b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"...\"}}\n\n",
        WireProtocolKind::AnthropicMessages
    ));
    assert!(frame_has_token_delta(
        b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"a\\\":1}\"}}\n\n",
        WireProtocolKind::AnthropicMessages
    ));

    assert!(!frame_has_token_delta(
        b"event: response.created\ndata: {\"type\":\"response.created\",\"response\":{}}\n\n",
        WireProtocolKind::OpenaiResponses
    ));
    assert!(frame_has_token_delta(
        b"event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n",
        WireProtocolKind::OpenaiResponses
    ));
}

#[tokio::test]
async fn http_ingress_rejects_duplicate_host_and_te_cl_conflict_with_400() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let dir = std::env::temp_dir().join(format!("qwitch-gw-hdr-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Arc::new(QwitchDatabase::open(&dir.join("qwitch.db")).unwrap());
    let runtime = Arc::new(GatewayRuntime::new());
    let adapters = Arc::new(HashMap::new());
    let token = crate::agent_wiring::agent_token(crate::domain::TargetAgentId::Opencode);

    for raw_req in [
        format!(
            "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:8187\r\nHost: 127.0.0.1:8187\r\nAuthorization: Bearer {token}\r\nContent-Length: 2\r\n\r\n{{}}"
        ),
        format!(
            "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:8187\r\nAuthorization: Bearer {token}\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n0\r\n\r\n"
        ),
        format!(
            "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:8187\r\nAuthorization: Bearer {token}\r\nTransfer-Encoding: chunked\r\n\r\nZZZZ\r\n\r\n"
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let rt_c = Arc::clone(&runtime);
        let db_c = Arc::clone(&db);
        let ad_c = Arc::clone(&adapters);
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let _ = super::http_ingress::handle_http_connection(
                stream,
                rt_c,
                db_c,
                [0u8; 32],
                ad_c,
                None,
                None,
            )
            .await;
        });

        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        client.write_all(raw_req.as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        let _ = client.read_to_end(&mut resp).await;
        let resp_str = String::from_utf8_lossy(&resp);
        assert!(
            resp_str.starts_with("HTTP/1.1 400 Bad Request"),
            "expected 400 Bad Request, got: {resp_str}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn upstream_model_protocol_resolves_codex_sub_to_responses() {
    assert_eq!(
        crate::domain::upstream_model_protocol("codex_sub", "gpt-5.4"),
        WireProtocolKind::OpenaiResponses
    );
    assert_eq!(
        crate::domain::upstream_model_protocol("minimax_code_cn", "minimax-m2"),
        WireProtocolKind::AnthropicMessages
    );
    assert_eq!(
        crate::domain::upstream_model_protocol("custom_api_key", "claude-3-7-sonnet"),
        WireProtocolKind::AnthropicMessages
    );
    assert_eq!(
        crate::domain::upstream_model_protocol("custom_api_key", "gpt-4.1"),
        WireProtocolKind::OpenaiChat
    );
    assert_eq!(
        crate::domain::upstream_model_protocol("workbuddy", "gpt-5"),
        WireProtocolKind::OpenaiChat
    );
}

#[test]
fn extract_session_key_covers_headers_and_body_fallbacks() {
    use super::http_ingress::extract_session_key;

    let mut hdrs = HashMap::new();
    hdrs.insert("x-conversation-id".into(), "conv-hdr".into());
    hdrs.insert("x-session-id".into(), "sess-hdr".into());
    let body = json!({
        "prompt_cache_key": "pck-1",
        "conversation": "conv-body",
        "metadata": { "user_id": "user_abc_session_xyz" }
    });
    assert_eq!(
        extract_session_key(&hdrs, &body).as_deref(),
        Some("conv-hdr")
    );

    hdrs.remove("x-conversation-id");
    assert_eq!(
        extract_session_key(&hdrs, &body).as_deref(),
        Some("sess-hdr")
    );

    hdrs.clear();
    assert_eq!(extract_session_key(&hdrs, &body).as_deref(), Some("pck-1"));

    assert_eq!(
        extract_session_key(&hdrs, &json!({ "conversation": "conv-str" })).as_deref(),
        Some("conv-str")
    );
    assert_eq!(
        extract_session_key(&hdrs, &json!({ "conversation": { "id": "conv-obj-1" } })).as_deref(),
        Some("conv-obj-1")
    );
    assert_eq!(
        extract_session_key(
            &hdrs,
            &json!({ "metadata": { "user_id": "user_123_account_456_session_uuid-789" } })
        )
        .as_deref(),
        Some("session_uuid-789")
    );
    assert_eq!(
        extract_session_key(&hdrs, &json!({ "metadata": { "user_id": "plain-user" } })).as_deref(),
        Some("plain-user")
    );
    assert_eq!(extract_session_key(&hdrs, &json!({})), None);
}

#[test]
fn derive_conversation_fingerprint_is_stable_and_guards_short_greetings() {
    use super::http_ingress::derive_conversation_fingerprint;
    use super::ir::{IrMessage, IrPart, IrRequest, IrRole};

    let base_req = |messages: Vec<IrMessage>| IrRequest {
        incoming_protocol: WireProtocolKind::OpenaiChat,
        model: "trae_cn/deepseek-v4".into(),
        stream: true,
        system_prompt: Some("You are a coding assistant.".into()),
        messages,
        tools: vec![],
        tool_choice: None,
        max_tokens: None,
        temperature: None,
        thinking: None,
        session: None,
        raw_body: None,
        is_compact: false,
    };

    // Single-turn trivial greeting returns None to avoid cross-user collision.
    let greeting = base_req(vec![IrMessage {
        role: IrRole::User,
        parts: vec![IrPart::Text("你好".into())],
    }]);
    assert_eq!(derive_conversation_fingerprint("zcode", &greeting), None);

    // Substantive single-turn prompt yields a stable fp_<16hex> fingerprint.
    let turn1 = base_req(vec![IrMessage {
        role: IrRole::User,
        parts: vec![IrPart::Text(
            "Please refactor the router module to support fallback retries.".into(),
        )],
    }]);
    let fp1 = derive_conversation_fingerprint("zcode", &turn1).expect("fp1");
    assert!(fp1.starts_with("fp_") && fp1.len() == 19, "got {fp1}");

    // Multi-turn expansion with assistant + tool messages preserves the same fingerprint.
    let turn2 = base_req(vec![
        IrMessage {
            role: IrRole::User,
            parts: vec![IrPart::Text(
                "Please refactor the router module to support fallback retries.".into(),
            )],
        },
        IrMessage {
            role: IrRole::Assistant,
            parts: vec![IrPart::ToolCall {
                id: "call_1".into(),
                name: "read_file".into(),
                args_json: "{}".into(),
            }],
        },
        IrMessage {
            role: IrRole::Tool,
            parts: vec![IrPart::ToolResult {
                call_id: "call_1".into(),
                content: "fn route() {}".into(),
                is_error: false,
            }],
        },
    ]);
    assert_eq!(
        derive_conversation_fingerprint("zcode", &turn2).as_deref(),
        Some(fp1.as_str())
    );

    // Changing dynamic system_prompt between turns does not drift the fingerprint.
    let mut turn2_dyn_sys = turn2.clone();
    turn2_dyn_sys.system_prompt = Some("You are a coding assistant. Time: 12:00:00.".into());
    assert_eq!(
        derive_conversation_fingerprint("zcode", &turn2_dyn_sys).as_deref(),
        Some(fp1.as_str())
    );

    // Image-only first user message is skipped for text selection, but its image
    // still participates in the session fingerprint so sessions with different
    // screenshots do not collide.
    let img_then_text = base_req(vec![
        IrMessage {
            role: IrRole::User,
            parts: vec![IrPart::Image {
                media_type: "image/png".into(),
                data_base64: Some("AAAA".into()),
                url: None,
            }],
        },
        IrMessage {
            role: IrRole::User,
            parts: vec![IrPart::Text(
                "Please refactor the router module to support fallback retries.".into(),
            )],
        },
    ]);
    let img_fp = derive_conversation_fingerprint("zcode", &img_then_text).expect("img fp");
    assert!(
        img_fp.starts_with("fp_") && img_fp.len() == 19,
        "got {img_fp}"
    );
    assert_ne!(img_fp.as_str(), fp1.as_str());

    // Short first user text returns None consistently across Turn 1 and Turn 2.
    let short_turn2 = base_req(vec![
        IrMessage {
            role: IrRole::User,
            parts: vec![IrPart::Text("修复这个bug".into())],
        },
        IrMessage {
            role: IrRole::Assistant,
            parts: vec![IrPart::Text("好的".into())],
        },
    ]);
    assert_eq!(derive_conversation_fingerprint("zcode", &short_turn2), None);

    // Different agent or different first user message yields a different fingerprint.
    assert_ne!(
        derive_conversation_fingerprint("opencode", &turn1).as_deref(),
        Some(fp1.as_str())
    );
    let other_conv = base_req(vec![IrMessage {
        role: IrRole::User,
        parts: vec![IrPart::Text(
            "Write a unit test for the billing quota calculator.".into(),
        )],
    }]);
    assert_ne!(
        derive_conversation_fingerprint("zcode", &other_conv).as_deref(),
        Some(fp1.as_str())
    );
}

#[test]
fn extract_session_key_reads_codex_and_opencode_session_headers() {
    use super::http_ingress::extract_session_key;

    let mut hdrs = HashMap::new();
    hdrs.insert("session_id".into(), "codex-sess".into());
    assert_eq!(
        extract_session_key(&hdrs, &json!({})).as_deref(),
        Some("codex-sess")
    );
    hdrs.clear();
    hdrs.insert("conversation_id".into(), "codex-conv".into());
    assert_eq!(
        extract_session_key(&hdrs, &json!({})).as_deref(),
        Some("codex-conv")
    );
    hdrs.clear();
    hdrs.insert("x-opencode-session".into(), "oc-sess".into());
    assert_eq!(
        extract_session_key(&hdrs, &json!({})).as_deref(),
        Some("oc-sess")
    );
    hdrs.clear();
    hdrs.insert("x-session-affinity".into(), "aff-sess".into());
    assert_eq!(
        extract_session_key(&hdrs, &json!({})).as_deref(),
        Some("aff-sess")
    );
    hdrs.clear();
    assert_eq!(
        extract_session_key(&hdrs, &json!({"metadata": {"session_id": "meta-sess"}})).as_deref(),
        Some("meta-sess")
    );
    assert_eq!(
        extract_session_key(&hdrs, &json!({"metadata": {"conversationId": "meta-conv"}}))
            .as_deref(),
        Some("meta-conv")
    );
}

#[test]
fn derive_conversation_fingerprint_includes_stable_session_dimensions() {
    use super::http_ingress::derive_conversation_fingerprint;
    use super::ir::{IrMessage, IrPart, IrRequest, IrRole};

    let req = |raw_body: Option<Value>, parts: Vec<IrPart>| IrRequest {
        incoming_protocol: WireProtocolKind::OpenaiChat,
        model: "trae_cn/deepseek-v4".into(),
        stream: true,
        system_prompt: Some("You are a coding assistant.".into()),
        messages: vec![IrMessage {
            role: IrRole::User,
            parts,
        }],
        tools: vec![],
        tool_choice: None,
        max_tokens: None,
        temperature: None,
        thinking: None,
        session: None,
        raw_body,
        is_compact: false,
    };
    let text = "Please refactor the router module to support fallback retries.";
    let base = req(None, vec![IrPart::Text(text.into())]);
    let fp_base = derive_conversation_fingerprint("zcode", &base).expect("base fp");

    // 同首句、不同 user / metadata / 图片输入必须得到不同指纹。
    let with_user = req(
        Some(json!({"user": "user-a"})),
        vec![IrPart::Text(text.into())],
    );
    let with_user_b = req(
        Some(json!({"user": "user-b"})),
        vec![IrPart::Text(text.into())],
    );
    assert_ne!(
        derive_conversation_fingerprint("zcode", &with_user),
        derive_conversation_fingerprint("zcode", &with_user_b)
    );
    let with_meta = req(
        Some(json!({"metadata": {"session_id": "s1"}})),
        vec![IrPart::Text(text.into())],
    );
    let with_meta_b = req(
        Some(json!({"metadata": {"session_id": "s2"}})),
        vec![IrPart::Text(text.into())],
    );
    assert_ne!(
        derive_conversation_fingerprint("zcode", &with_meta),
        derive_conversation_fingerprint("zcode", &with_meta_b)
    );
    let with_img = req(
        None,
        vec![
            IrPart::Text(text.into()),
            IrPart::Image {
                media_type: "image/png".into(),
                data_base64: Some("AAAA".into()),
                url: None,
            },
        ],
    );
    let with_img_b = req(
        None,
        vec![
            IrPart::Text(text.into()),
            IrPart::Image {
                media_type: "image/png".into(),
                data_base64: Some("BBBB".into()),
                url: None,
            },
        ],
    );
    assert_ne!(
        derive_conversation_fingerprint("zcode", &with_img),
        derive_conversation_fingerprint("zcode", &with_img_b)
    );

    // 同一会话多轮：messages 增长但稳定会话特征不变 → 指纹不变。
    let mut multi = with_user.clone();
    multi.messages.push(IrMessage {
        role: IrRole::Assistant,
        parts: vec![IrPart::Text("ok".into())],
    });
    multi.messages.push(IrMessage {
        role: IrRole::User,
        parts: vec![IrPart::Text("next turn".into())],
    });
    assert_eq!(
        derive_conversation_fingerprint("zcode", &multi),
        derive_conversation_fingerprint("zcode", &with_user)
    );
    // 稳定 metadata 键顺序不影响指纹。
    let meta_ab = req(
        Some(json!({"metadata": {"session_id": "s1", "thread_id": "t1"}})),
        vec![IrPart::Text(text.into())],
    );
    let meta_ba = req(
        Some(json!({"metadata": {"thread_id": "t1", "session_id": "s1"}})),
        vec![IrPart::Text(text.into())],
    );
    assert_eq!(
        derive_conversation_fingerprint("zcode", &meta_ab),
        derive_conversation_fingerprint("zcode", &meta_ba)
    );
    // 逐请求变化的 metadata（request_id / timestamp）不得让同一会话指纹漂移。
    let meta_req_1 = req(
        Some(json!({"metadata": {"request_id": "r1", "timestamp": 100}})),
        vec![IrPart::Text(text.into())],
    );
    let meta_req_2 = req(
        Some(json!({"metadata": {"request_id": "r2", "timestamp": 200}})),
        vec![IrPart::Text(text.into())],
    );
    assert_eq!(
        derive_conversation_fingerprint("zcode", &meta_req_1),
        derive_conversation_fingerprint("zcode", &meta_req_2)
    );
    assert_eq!(
        derive_conversation_fingerprint("zcode", &meta_req_1),
        Some(fp_base.clone())
    );
    assert_ne!(
        derive_conversation_fingerprint("zcode", &with_user),
        Some(fp_base)
    );
}

#[test]
fn workbuddy_conversation_id_is_deterministic_32_hex_when_session_present() {
    use super::upstream_call::workbuddy_conversation_id;

    let a1 = workbuddy_conversation_id(Some("fp_0123456789abcdef"));
    let a2 = workbuddy_conversation_id(Some("fp_0123456789abcdef"));
    let b = workbuddy_conversation_id(Some("fp_fedcba9876543210"));
    assert_eq!(a1, a2);
    assert_ne!(a1, b);
    assert_eq!(a1.len(), 32);
    assert!(a1
        .chars()
        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));

    let fallback = workbuddy_conversation_id(None);
    assert_eq!(fallback.len(), 32);
    assert!(fallback
        .chars()
        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
}

#[test]
fn cross_protocol_thinking_and_reasoning_content_are_preserved() {
    use super::ir::{
        parse_anthropic_messages_request, parse_openai_chat_request, to_upstream_openai_chat_body,
        IrPart,
    };

    // OpenAI Chat assistant reasoning_content is parsed into IrPart::Thinking.
    let chat_req = json!({
        "model": "deepseek-reasoner",
        "messages": [
            { "role": "user", "content": "Solve this." },
            {
                "role": "assistant",
                "reasoning_content": "Step 1: check invariants.",
                "content": null,
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": "read", "arguments": "{}" }
                }]
            }
        ]
    });
    let ir_chat = parse_openai_chat_request(&chat_req).unwrap();
    let has_thinking = ir_chat.messages[1].parts.iter().any(|p| {
        matches!(
            p,
            IrPart::Thinking { text, sealed_by: Some(WireProtocolKind::OpenaiChat), .. }
            if text == "Step 1: check invariants."
        )
    });
    assert!(
        has_thinking,
        "expected IrPart::Thinking in parsed chat assistant message"
    );

    // Round-trip back to OpenAI Chat preserves reasoning_content.
    let out_chat = to_upstream_openai_chat_body(&ir_chat, "deepseek-reasoner", false, None);
    assert_eq!(
        out_chat["messages"][1]["reasoning_content"],
        "Step 1: check invariants."
    );

    // Anthropic thinking block translated to OpenAI Chat preserves reasoning_content for DeepSeek/Kimi,
    // and omits it for strict OpenAI Chat models to avoid HTTP 400.
    let anth_req = json!({
        "model": "claude-sonnet-4",
        "max_tokens": 1024,
        "messages": [
            { "role": "user", "content": "Inspect code." },
            {
                "role": "assistant",
                "content": [
                    { "type": "thinking", "thinking": "Need to inspect main.rs first.", "signature": "sig_1" },
                    { "type": "tool_use", "id": "toolu_1", "name": "read_file", "input": { "path": "src/main.rs" } }
                ]
            }
        ]
    });
    let ir_anth = parse_anthropic_messages_request(&anth_req).unwrap();
    let out_from_anth = to_upstream_openai_chat_body(&ir_anth, "deepseek-v4", false, None);
    assert_eq!(
        out_from_anth["messages"][1]["reasoning_content"],
        "Need to inspect main.rs first."
    );
    let out_strict_openai = to_upstream_openai_chat_body(&ir_anth, "gpt-4o", false, None);
    assert!(
        out_strict_openai["messages"][1]
            .get("reasoning_content")
            .is_none(),
        "strict OpenAI Chat must not receive reasoning_content"
    );
}

#[test]
fn passthrough_enforces_compact_openai_max_anthropic_budget_and_usage_options() {
    use super::ir::{build_passthrough_upstream_body, ReasoningEffort};
    use super::reasoning::ThinkingPlan;
    use crate::plugins::manifest::EgressConstraints;

    // ReasoningEffort::Max clamps to "xhigh" for OpenAI wire APIs.
    assert_eq!(ReasoningEffort::Max.as_openai(), "xhigh");

    // Compact Responses passthrough strips stream, store, reasoning even with disallow_store + default thinking.
    let constraints = EgressConstraints {
        disallow_store: true,
        requires_instructions: true,
        ..Default::default()
    };
    let thinking_plan = ThinkingPlan {
        responses_effort: Some("high"),
        chat_effort: Some("high"),
        anthropic_budget: Some(16384),
        ..Default::default()
    };
    let compact_raw = json!({
        "model": "codex_sub/gpt-5",
        "stream": true,
        "store": true,
        "reasoning": { "effort": "low" },
        "input": [{ "role": "user", "content": "hi" }]
    });
    let compact_out = build_passthrough_upstream_body(
        &compact_raw,
        WireProtocolKind::OpenaiResponses,
        "gpt-5",
        true,
        true,
        Some(&constraints),
        &thinking_plan,
    );
    assert!(compact_out.get("stream").is_none());
    assert!(compact_out.get("store").is_none());
    assert!(compact_out.get("reasoning").is_none());

    // Normal Responses passthrough clamps raw "max" -> "xhigh" and strips previous_response_id when store: false.
    let resp_raw = json!({
        "model": "codex_sub/gpt-5",
        "reasoning": { "effort": "max" },
        "previous_response_id": "resp_prev",
        "input": [{ "role": "user", "content": "hello" }]
    });
    let resp_out = build_passthrough_upstream_body(
        &resp_raw,
        WireProtocolKind::OpenaiResponses,
        "gpt-5",
        true,
        false,
        Some(&constraints),
        &ThinkingPlan::default(),
    );
    assert_eq!(resp_out["reasoning"]["effort"], "xhigh");
    assert_eq!(resp_out["store"], false);
    assert!(resp_out.get("previous_response_id").is_none());

    // OpenAI Chat streaming passthrough injects stream_options.include_usage: true.
    let chat_raw = json!({
        "model": "api_openai/gpt-4o",
        "messages": [{ "role": "user", "content": "hi" }],
        "temperature": 0.7
    });
    let chat_out = build_passthrough_upstream_body(
        &chat_raw,
        WireProtocolKind::OpenaiChat,
        "gpt-4o",
        true,
        false,
        None,
        &thinking_plan,
    );
    assert_eq!(chat_out["stream_options"]["include_usage"], true);
    assert_eq!(chat_out["reasoning_effort"], "high");
    assert!(chat_out.get("temperature").is_none());

    // Anthropic thinking injection bumps max_tokens above budget_tokens and removes temperature / top_k / invalid top_p.
    let anth_raw = json!({
        "model": "minimax_code_cn/minimax-m2",
        "max_tokens": 4096,
        "temperature": 0.5,
        "top_k": 40,
        "top_p": 0.9,
        "messages": [{ "role": "user", "content": "hi" }]
    });
    let anth_out = build_passthrough_upstream_body(
        &anth_raw,
        WireProtocolKind::AnthropicMessages,
        "minimax-m2",
        true,
        false,
        None,
        &thinking_plan,
    );
    assert_eq!(anth_out["thinking"]["budget_tokens"], 16384);
    assert!(anth_out["max_tokens"].as_u64().unwrap() > 16384);
    assert!(anth_out.get("temperature").is_none());
    assert!(anth_out.get("top_k").is_none());
    assert!(anth_out.get("top_p").is_none());

    // Valid top_p >= 0.95 is preserved when Anthropic thinking is enabled.
    let anth_valid_top_p = build_passthrough_upstream_body(
        &json!({
            "model": "minimax_code_cn/minimax-m2",
            "max_tokens": 32768,
            "top_p": 0.98,
            "thinking": { "type": "enabled", "budget_tokens": 2048 },
            "messages": [{ "role": "user", "content": "hi" }]
        }),
        WireProtocolKind::AnthropicMessages,
        "minimax-m2",
        true,
        false,
        None,
        &ThinkingPlan::default(),
    );
    assert_eq!(anth_valid_top_p["top_p"], 0.98);
}

#[tokio::test]
async fn codex_sub_responses_stream_uses_passthrough_preserving_events_and_usage() {
    let root = std::env::temp_dir().join(format!("qwitch-codex-sub-rt-{}", Uuid::new_v4()));
    let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
    let key = [17u8; 32];

    let sse = concat!(
        "event: response.output_text.delta\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\n\n",
        "event: response.function_call_arguments.delta\n",
        "data: {\"type\":\"response.function_call_arguments.delta\",\"delta\":\"{\\\"x\\\":1}\"}\n\n",
        "event: response.completed\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"usage\":{\"input_tokens\":12,\"output_tokens\":5,\"input_tokens_details\":{\"cached_tokens\":4}}}}\n\n",
    );
    let mock_upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(sse, "text/event-stream"),
        )
        .mount(&mock_upstream)
        .await;

    let mut extra = HashMap::new();
    extra.insert("base_url".into(), mock_upstream.uri());
    let acc = db
        .upsert_account(
            &key,
            Some("Codex Sub Test"),
            &CredentialEnvelope {
                tool_id: "codex_sub".into(),
                uid: "u-codex-sub-test".into(),
                display_name: Some("Codex Sub Test".into()),
                display_email: None,
                payload: CredentialPayload::Token {
                    access_token: "tok-codex-sub".into(),
                    refresh_token: None,
                    expires_at: None,
                    extra,
                },
            },
        )
        .unwrap();
    let pool = db
        .create_pool(
            &key,
            &CreatePoolInput {
                id: None,
                name: "Codex Sub Pool".into(),
                description: "".into(),
                scene_tag: "Coding".into(),
                strategy: PoolStrategy::Order,
                affinity_mode: AffinityMode::Off,
                skip_active_client_account: false,
                cooldown_seconds: 60,
                auto_refresh_on_401: false,
                fallback_api_key_enabled: true,
                members: vec![CreatePoolMemberInput {
                    account_id: acc.id,
                    supported_models: vec!["gpt-5.4".into()],
                    tier: MemberTier::T1Primary,
                }],
                enabled_model_ids: None,
            },
        )
        .unwrap();
    db.upsert_agent_binding(&crate::storage::pools::StoredAgentBinding {
        agent_id: crate::domain::AgentId::from(crate::domain::TargetAgentId::CodexDesktop),
        mounted_pool_ids: vec![pool.id.clone()],
        default_model_key: None,
        options: Default::default(),
        status: crate::domain::AgentBindingStatus::Bound,
        last_hit_at: None,
    })
    .unwrap();

    // 确保全局注册表包含内置插件；若已注册也不受影响
    let rt = Arc::new(GatewayRuntime::new());
    {
        rt.inner.lock().unwrap().port = 0;
    }
    let port = rt
        .start_server(Arc::clone(&db), key, Arc::new(HashMap::new()))
        .await
        .expect("start gateway");

    let client = reqwest::Client::new();
    let token = crate::agent_wiring::agent_token(crate::domain::TargetAgentId::CodexDesktop);
    let resp = client
        .post(format!("http://127.0.0.1:{port}/v1/responses"))
        .bearer_auth(&token)
        .json(&json!({
            "model": "gpt-5.4",
            "stream": true,
            "input": [{ "role": "user", "content": "hi" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(
        body.contains("response.output_text.delta"),
        "expected output_text delta passthrough, got: {body}"
    );
    assert!(
        body.contains("response.function_call_arguments.delta"),
        "expected function_call delta passthrough, got: {body}"
    );
    assert!(
        body.contains("response.completed"),
        "expected completed event passthrough, got: {body}"
    );

    // 验证未匹配模型在无自有登录态时不再静默回退到首个启用池，而是返回 404
    let unmatched = client
        .post(format!("http://127.0.0.1:{port}/v1/responses"))
        .bearer_auth(&token)
        .json(&json!({
            "model": "nonexistent-model-xyz",
            "stream": false,
            "input": [{ "role": "user", "content": "hi" }]
        }))
        .send()
        .await
        .unwrap();
    // 若本机存在 ~/.codex/auth.json，仅跳过直通断言；否则必须严格 404
    let has_local_codex_auth = crate::gateway::codex_signin::resolve_codex_own_auth(
        "/v1/responses",
        &HashMap::new(),
        &token,
        None,
    )
    .is_some();
    if !has_local_codex_auth {
        assert_eq!(unmatched.status().as_u16(), 404);
    }

    rt.stop_server();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn build_passthrough_upstream_body_preserves_advanced_fields_and_applies_constraints() {
    use crate::gateway::ir::build_passthrough_upstream_body;
    use crate::gateway::reasoning::ThinkingPlan;
    use crate::plugins::manifest::EgressConstraints;

    let constraints = EgressConstraints {
        must_stream: true,
        requires_instructions: true,
        disallow_store: true,
        strip_temperature_on_reasoning: true,
        ..Default::default()
    };
    let thinking = ThinkingPlan {
        responses_effort: Some("high"),
        chat_effort: Some("high"),
        anthropic_budget: Some(16_384),
        ..Default::default()
    };

    // Responses: 保留 previous_response_id / prompt_cache_key / text.format / freeform apply_patch / web_search
    let raw_resp = json!({
        "model": "codex_sub/gpt-5.4",
        "stream": false,
        "store": true,
        "temperature": 0.5,
        "previous_response_id": "resp_prev_1",
        "prompt_cache_key": "pck_abc",
        "text": { "format": { "type": "json_schema", "name": "out" } },
        "tools": [
            { "type": "custom", "name": "apply_patch" },
            { "type": "web_search" }
        ],
        "input": []
    });
    let out_resp = build_passthrough_upstream_body(
        &raw_resp,
        WireProtocolKind::OpenaiResponses,
        "gpt-5.4",
        false,
        false,
        Some(&constraints),
        &thinking,
    );
    assert_eq!(out_resp["model"], "gpt-5.4");
    assert_eq!(out_resp["stream"], true);
    assert_eq!(out_resp["store"], false);
    assert_eq!(out_resp["instructions"], "You are a helpful assistant.");
    assert_eq!(out_resp["reasoning"]["effort"], "high");
    assert!(out_resp.get("temperature").is_none());
    assert_eq!(out_resp["previous_response_id"], "resp_prev_1");
    assert_eq!(out_resp["prompt_cache_key"], "pck_abc");
    assert_eq!(out_resp["text"]["format"]["type"], "json_schema");
    assert_eq!(out_resp["tools"][0]["type"], "custom");
    assert_eq!(out_resp["tools"][1]["type"], "web_search");

    // compact 请求不强加 stream 字段
    let out_compact = build_passthrough_upstream_body(
        &json!({ "model": "codex_sub/gpt-5.4", "input": [] }),
        WireProtocolKind::OpenaiResponses,
        "gpt-5.4",
        false,
        true,
        Some(&constraints),
        &ThinkingPlan::default(),
    );
    assert!(out_compact.get("stream").is_none());

    // Anthropic: 保留 cache_control 与 server tool
    let raw_anth = json!({
        "model": "claude-sonnet",
        "messages": [{
            "role": "user",
            "content": [{ "type": "text", "text": "hi", "cache_control": { "type": "ephemeral" } }]
        }],
        "tools": [{ "type": "web_search_20250305", "name": "web_search" }]
    });
    let out_anth = build_passthrough_upstream_body(
        &raw_anth,
        WireProtocolKind::AnthropicMessages,
        "claude-sonnet-4",
        true,
        false,
        None,
        &thinking,
    );
    assert_eq!(
        out_anth["messages"][0]["content"][0]["cache_control"]["type"],
        "ephemeral"
    );
    assert_eq!(out_anth["tools"][0]["type"], "web_search_20250305");
    assert_eq!(out_anth["thinking"]["budget_tokens"], 16_384);

    // Chat: 保留 response_format 与 tool.function.strict
    let raw_chat = json!({
        "model": "deepseek-chat",
        "response_format": { "type": "json_object" },
        "tools": [{ "type": "function", "function": { "name": "f", "strict": true } }],
        "messages": []
    });
    let out_chat = build_passthrough_upstream_body(
        &raw_chat,
        WireProtocolKind::OpenaiChat,
        "deepseek-chat",
        true,
        false,
        None,
        &thinking,
    );
    assert_eq!(out_chat["response_format"]["type"], "json_object");
    assert_eq!(out_chat["tools"][0]["function"]["strict"], true);
    assert_eq!(out_chat["reasoning_effort"], "high");
}

#[tokio::test]
async fn responses_compact_returns_501_for_non_responses_egress() {
    let root = std::env::temp_dir().join(format!("qwitch-compact-501-{}", Uuid::new_v4()));
    let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
    let key = [19u8; 32];

    let mut extra = HashMap::new();
    extra.insert("base_url".into(), "http://127.0.0.1:1".into());
    let acc = db
        .upsert_account(
            &key,
            Some("Chat Only"),
            &CredentialEnvelope {
                tool_id: "custom_api_key".into(),
                uid: "sk-chat-only".into(),
                display_name: Some("Chat Only".into()),
                display_email: None,
                payload: CredentialPayload::Token {
                    access_token: "sk-chat-only".into(),
                    refresh_token: None,
                    expires_at: None,
                    extra,
                },
            },
        )
        .unwrap();
    let pool = db
        .create_pool(
            &key,
            &CreatePoolInput {
                id: None,
                name: "Chat Pool".into(),
                description: "".into(),
                scene_tag: "Coding".into(),
                strategy: PoolStrategy::Order,
                affinity_mode: AffinityMode::Off,
                skip_active_client_account: false,
                cooldown_seconds: 60,
                auto_refresh_on_401: false,
                fallback_api_key_enabled: true,
                members: vec![CreatePoolMemberInput {
                    account_id: acc.id,
                    supported_models: vec!["gpt-chat-only".into()],
                    tier: MemberTier::T1Primary,
                }],
                enabled_model_ids: None,
            },
        )
        .unwrap();
    db.upsert_agent_binding(&crate::storage::pools::StoredAgentBinding {
        agent_id: crate::domain::AgentId::from(crate::domain::TargetAgentId::Opencode),
        mounted_pool_ids: vec![pool.id],
        default_model_key: None,
        options: Default::default(),
        status: crate::domain::AgentBindingStatus::Bound,
        last_hit_at: None,
    })
    .unwrap();

    let rt = Arc::new(GatewayRuntime::new());
    {
        rt.inner.lock().unwrap().port = 0;
    }
    let port = rt
        .start_server(Arc::clone(&db), key, Arc::new(HashMap::new()))
        .await
        .expect("start gateway");

    let client = reqwest::Client::new();
    let token = crate::agent_wiring::agent_token(crate::domain::TargetAgentId::Opencode);
    let resp = client
        .post(format!("http://127.0.0.1:{port}/v1/responses/compact"))
        .bearer_auth(&token)
        .json(&json!({
            "model": "gpt-chat-only",
            "input": [{ "role": "user", "content": "compact me" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 501);

    rt.stop_server();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn trae_4011_refusal_requires_code_boundary() {
    assert!(super::trae::is_trae_4011_refusal(Some("4011"), "anything"));
    assert!(super::trae::is_trae_4011_refusal(None, r#"{"code":4011}"#));
    assert!(super::trae::is_trae_4011_refusal(None, "4011"));
    assert!(!super::trae::is_trae_4011_refusal(
        None,
        "request 14011 failed"
    ));
    assert!(!super::trae::is_trae_4011_refusal(
        None,
        "request 40110 failed"
    ));
    assert!(!super::trae::is_trae_4011_refusal(None, "req_4011_abc"));
    assert!(super::trae::is_trae_4011_refusal(
        None,
        "access_rejected [U002]"
    ));
}

#[test]
fn forget_account_clears_session_affinity_and_recent_agent_activity() {
    let rt = GatewayRuntime::new();
    let activity = |account_id: &str| cockpit::AgentActivityRecord {
        pool_id: "p1".into(),
        model_id: "m1".into(),
        account_id: account_id.into(),
        account_label: account_id.into(),
        tool_id: "trae_cn".into(),
        last_active_ms: 1,
        last_output_tps: None,
        last_ttft_ms: None,
        last_speed_ms: None,
    };
    {
        let mut g = rt.inner.lock().unwrap();
        g.session_affinity
            .insert("p1::m1::s1".into(), "acc-1".into());
        g.session_affinity
            .insert("p1::m1::s2".into(), "acc-2".into());
        g.affinity_order.push_back("p1::m1::s1".into());
        g.affinity_order.push_back("p1::m1::s2".into());
        g.recent_agent_activity
            .insert("opencode".into(), activity("acc-1"));
        g.recent_agent_activity
            .insert("claude_code".into(), activity("acc-2"));
    }
    rt.forget_account("acc-1");
    let g = rt.inner.lock().unwrap();
    assert!(!g.session_affinity.contains_key("p1::m1::s1"));
    assert!(g.session_affinity.contains_key("p1::m1::s2"));
    assert_eq!(
        g.affinity_order.iter().cloned().collect::<Vec<_>>(),
        vec!["p1::m1::s2".to_string()]
    );
    assert!(!g.recent_agent_activity.contains_key("opencode"));
    assert!(g.recent_agent_activity.contains_key("claude_code"));
}

#[test]
fn auth_expired_summary_requires_majority_of_failures() {
    use super::http_ingress::auth_expired_dominates_failures;
    let attempt = |outcome| RoutingAttempt {
        account_label: "a".into(),
        tool_id: "trae_cn".into(),
        model: "m".into(),
        tier: None,
        outcome,
        latency_ms: None,
        detail: String::new(),
    };
    assert!(!auth_expired_dominates_failures(&[]));
    assert!(auth_expired_dominates_failures(&[attempt(
        RoutingAttemptOutcome::AuthExpired
    )]));
    assert!(auth_expired_dominates_failures(&[
        attempt(RoutingAttemptOutcome::AuthExpired),
        attempt(RoutingAttemptOutcome::AuthExpired),
        attempt(RoutingAttemptOutcome::HttpError),
    ]));
    assert!(!auth_expired_dominates_failures(&[
        attempt(RoutingAttemptOutcome::AuthExpired),
        attempt(RoutingAttemptOutcome::HttpError),
    ]));
    assert!(!auth_expired_dominates_failures(&[
        attempt(RoutingAttemptOutcome::AuthExpired),
        attempt(RoutingAttemptOutcome::HttpError),
        attempt(RoutingAttemptOutcome::HttpError),
    ]));
    assert!(auth_expired_dominates_failures(&[
        attempt(RoutingAttemptOutcome::AuthExpired),
        attempt(RoutingAttemptOutcome::SkippedActive),
        attempt(RoutingAttemptOutcome::FollowUp),
    ]));
}

#[test]
fn risk_challenge_message_matches_without_http_status() {
    assert!(super::upstream_classify::is_risk_challenge_message(
        "access_rejected [U002]"
    ));
    assert!(super::upstream_classify::is_risk_challenge_message(
        "风控验证"
    ));
    assert!(!super::upstream_classify::is_risk_challenge_message(
        "ordinary upstream error"
    ));
}

#[test]
fn stream_risk_challenge_uses_strict_terms() {
    use super::upstream_classify::is_risk_challenge_stream_message;
    assert!(is_risk_challenge_stream_message("access_rejected [U002]"));
    assert!(is_risk_challenge_stream_message("风控验证"));
    assert!(is_risk_challenge_stream_message("人机验证 required"));
    assert!(!is_risk_challenge_stream_message(
        "invalid challenge parameter"
    ));
    assert!(!is_risk_challenge_stream_message("ordinary upstream error"));
}

#[test]
fn minimax_1008_success_body_normalizes_to_429() {
    let mut res = Ok((
        200u16,
        r#"{"base_resp":{"status_code":1008,"status_msg":"insufficient balance"}}"#.to_string(),
    ));
    normalize_success_body_error(&mut res);
    assert_eq!(res.unwrap().0, 429);
}

#[test]
fn utf8_sse_decoder_normalizes_cr_and_crlf_frames() {
    let mut decoder = Utf8SseDecoder::default();
    let mut out = String::new();
    decoder.push_chunk(
        b"event: output\r\ndata: {\"content\":\"a\"}\r\n\r\n",
        &mut out,
    );
    assert!(out.contains("\n\n"));
    assert!(!out.contains('\r'));

    let mut decoder = Utf8SseDecoder::default();
    let mut out = String::new();
    decoder.push_chunk(
        b"event: output\r\r\ndata: {\"content\":\"b\"}\r\r\n",
        &mut out,
    );
    assert!(out.contains("\n\n"));
    assert!(!out.contains('\r'));
}

#[test]
fn content_filter_finish_reason_survives_outbound_protocols() {
    let resp = crate::gateway::ir::IrResponse {
        id: "r1".into(),
        model: "m".into(),
        text: "blocked".into(),
        thinking: None,
        tool_calls: Vec::new(),
        finish_reason: "content_filter".into(),
        usage: crate::gateway::ir::IrUsage {
            input_tokens: 1,
            output_tokens: 1,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            measured: true,
            cache_reported: false,
            cache_unknown: false,
        },
    };
    let anthropic = crate::gateway::ir::to_anthropic_messages_response(&resp);
    assert_eq!(anthropic["stop_reason"], "refusal");
    let chat = crate::gateway::ir::to_openai_chat_response(&resp);
    assert_eq!(chat["choices"][0]["finish_reason"], "content_filter");
    let responses = crate::gateway::ir::to_openai_responses_response(&resp);
    assert_eq!(responses["status"], "incomplete");
    assert_eq!(responses["incomplete_details"]["reason"], "content_filter");
}

#[test]
fn trae_retry_merges_first_round_usage() {
    let mut writer = crate::gateway::privstream::TraeStreamWriter::new("m", Vec::new());
    writer.on_block("event: token_usage\ndata: {\"prompt_tokens\":10,\"completion_tokens\":2}\n\n");
    writer.reset_for_retry();
    writer.on_block("event: token_usage\ndata: {\"prompt_tokens\":20,\"completion_tokens\":3}\n\n");
    let out = String::from_utf8(writer.settle()).unwrap();
    assert!(out.contains("\"prompt_tokens\":30"));
    assert!(out.contains("\"completion_tokens\":5"));
}

#[test]
fn truncated_tool_call_turns_keep_length_finish_reason() {
    let raw = "event: output\ndata: {\"response\":\"\",\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function_call\":{\"name\":\"bash\",\"arguments\":\"{\\\"command\\\":\\\"pwd\\\"}\"}}]}\n\n";
    let mut writer = crate::gateway::privstream::TraeStreamWriter::new("m", vec!["bash".into()]);
    writer.on_block(raw);
    let streamed = String::from_utf8(writer.settle()).unwrap();
    assert!(
        streamed.contains("\"finish_reason\":\"length\""),
        "{streamed}"
    );
    assert!(
        !streamed.contains("\"finish_reason\":\"tool_calls\""),
        "{streamed}"
    );

    let raw_with_length = format!(
        "{}event: done\ndata: {{\"finish_reason\":\"length\"}}\n\n",
        raw
    );
    let buffered =
        crate::gateway::trae::trae_sse_to_openai(&raw_with_length, "m", "m", &["bash".into()]);
    assert!(
        buffered.contains("\"finish_reason\":\"length\""),
        "{buffered}"
    );
    assert!(
        !buffered.contains("\"finish_reason\":\"tool_calls\""),
        "{buffered}"
    );
}

#[test]
fn truncated_responses_with_tool_calls_is_incomplete() {
    let resp = crate::gateway::ir::IrResponse {
        id: "r1".into(),
        model: "m".into(),
        text: String::new(),
        thinking: None,
        tool_calls: vec![(
            "call_1".into(),
            "bash".into(),
            "{\"command\":\"pwd\"}".into(),
        )],
        finish_reason: "length".into(),
        usage: crate::gateway::ir::IrUsage::default(),
    };
    let out = crate::gateway::ir::to_openai_responses_response(&resp);
    assert_eq!(out["status"], "incomplete");
    assert_eq!(out["incomplete_details"]["reason"], "max_output_tokens");

    let parsed = crate::gateway::ir::parse_openai_responses_json(
        &serde_json::json!({
            "object": "response",
            "status": "incomplete",
            "incomplete_details": { "reason": "max_output_tokens" },
            "output": [{
                "type": "function_call",
                "call_id": "call_1",
                "name": "bash",
                "arguments": "{\"command\":\"pwd\"}"
            }]
        }),
        "m",
    )
    .expect("responses json");
    assert_eq!(parsed.finish_reason, "max_tokens");

    let filtered = crate::gateway::ir::parse_openai_responses_json(
        &serde_json::json!({
            "object": "response",
            "status": "incomplete",
            "incomplete_details": { "reason": "content_filter" },
            "output": [{
                "type": "function_call",
                "call_id": "call_1",
                "name": "bash",
                "arguments": "{}"
            }]
        }),
        "m",
    )
    .expect("responses json");
    assert_eq!(filtered.finish_reason, "content_filter");
}

#[test]
fn textguard_aligns_native_tool_calls_with_stop_finish_reason() {
    let mut guard = crate::gateway::textguard::TextCallGuard::new(vec!["bash".into()], "m");
    let tool_frame = b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"bash\",\"arguments\":\"{}\"}}]}}]}\n\n";
    let _ = guard.on_frame(tool_frame);
    let finish_frame = b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n";
    let out = String::from_utf8(guard.on_frame(finish_frame)).unwrap();
    assert!(out.contains("\"finish_reason\":\"tool_calls\""), "{out}");
    assert!(!out.contains("\"finish_reason\":\"stop\""), "{out}");
}

#[test]
fn qoder_truncated_tool_call_keeps_length_finish_reason() {
    let raw = "data: {\"statusCodeValue\":200,\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"tool_calls\\\":[{\\\"index\\\":0,\\\"id\\\":\\\"call_x\\\",\\\"type\\\":\\\"function\\\",\\\"function\\\":{\\\"name\\\":\\\"bash\\\",\\\"arguments\\\":\\\"{}\\\"}}]},\\\"finish_reason\\\":\\\"length\\\"}]}\"}\n\n";
    let out = qoder_sse_to_openai(raw, "m", &["bash".into()]);
    assert!(out.contains("\"finish_reason\":\"length\""), "{out}");
    assert!(!out.contains("\"finish_reason\":\"tool_calls\""), "{out}");
}

#[test]
fn unmatched_model_body_translates_message_and_keeps_error_code() {
    let pools = vec![];
    let body = crate::gateway::routing::unmatched_model_body(&pools, "workbuddy/deepseek-v4");
    let v: serde_json::Value = serde_json::from_str(&body).expect("valid json");
    let msg = v["error"]["message"].as_str().expect("message");
    assert!(!msg.contains("ERR_"), "message leaked raw ERR code: {msg}");
    assert_eq!(
        v["error"]["error_code"].as_str(),
        Some("ERR_GATEWAY_POOL_TOOL_NO_ACCOUNT|workbuddy / workbuddy/deepseek-v4")
    );
    assert_eq!(v["hint"].as_str(), Some(msg));
}

#[test]
fn clear_member_cooldown_removes_model_scoped_keys() {
    let runtime = GatewayRuntime::new();
    let future = chrono::Utc::now().timestamp_millis() + 60_000;
    runtime.set_member_cooldown("acc-1", future);
    runtime.set_member_model_cooldown("acc-1", "minimax-m2.5", future);
    runtime.set_member_model_cooldown("acc-2", "minimax-m2.5", future);

    runtime.clear_member_cooldown("acc-1");
    let snap = runtime.cooldown_snapshot();
    assert!(!snap.contains_key("acc-1"));
    assert!(
        !snap.keys().any(|k| k.starts_with("acc-1::model::")),
        "model-scoped cooldown key was not cleared: {snap:?}"
    );
    assert!(
        snap.keys().any(|k| k.starts_with("acc-2::model::")),
        "unrelated account cooldown should remain"
    );
}

#[test]
fn sse_error_frame_message_detects_minimax_base_resp_1008() {
    let v = serde_json::json!({
        "base_resp": {
            "status_code": 1008,
            "status_msg": "insufficient balance"
        }
    });
    let msg =
        crate::gateway::relay::sse_error_frame_message(&v).expect("should detect base_resp 1008");
    assert!(msg.contains("1008"), "{msg}");
    assert!(msg.contains("insufficient balance"), "{msg}");

    let ok_v = serde_json::json!({
        "base_resp": { "status_code": 0, "status_msg": "success" }
    });
    assert!(crate::gateway::relay::sse_error_frame_message(&ok_v).is_none());
}

#[tokio::test]
async fn send_minimax_stream_converts_http_200_1008_json_to_429() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/v1/messages"))
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_string(
                    r#"{"base_resp":{"status_code":1008,"status_msg":"insufficient balance"}}"#,
                ),
        )
        .mount(&server)
        .await;

    let member = PoolMember {
        id: "mm-1".into(),
        account_id: "mm-acc".into(),
        tool_id: "minimax_code_cn".into(),
        label: "MiniMax Acc".into(),
        uid_masked: "uid-***".into(),
        supported_models: vec!["minimax_code_cn/MiniMax-M2.5".into()],
        tier: MemberTier::T1Primary,
        channel: crate::domain::UpstreamChannel::RustNative,
        enabled: true,
        priority: 0,
        quota_percent: 100,
        quota_text: "100%".into(),
        quota_sort_value: 100.0,
        cooldown_until_ms: None,
        is_active_on_client: None,
        account_status: None,
        code_arts_mode: None,
        last_latency_ms: None,
    };
    let mut extra = HashMap::new();
    extra.insert("base_url".into(), server.uri());
    let cred = CredentialEnvelope {
        tool_id: "minimax_code_cn".into(),
        uid: "uid-mm".into(),
        display_name: None,
        display_email: None,
        payload: CredentialPayload::Token {
            access_token: "test-token".into(),
            refresh_token: None,
            expires_at: None,
            extra,
        },
    };
    let ir_req = IrRequest {
        incoming_protocol: WireProtocolKind::AnthropicMessages,
        model: "minimax_code_cn/MiniMax-M2.5".into(),
        stream: true,
        system_prompt: None,
        messages: vec![],
        tools: vec![],
        tool_choice: None,
        max_tokens: Some(64),
        temperature: None,
        thinking: None,
        session: Some("sess-1".into()),
        raw_body: None,
        is_compact: false,
    };

    let resp = crate::gateway::upstream_send::send_minimax_stream(
        &member,
        &cred,
        &ir_req,
        "minimax_code_cn/MiniMax-M2.5",
    )
    .await
    .expect("should return synthetic response");
    assert_eq!(resp.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    let body = resp.text().await.expect("body");
    assert!(body.contains("1008"), "{body}");
}

#[test]
fn run_simulation_reports_unknown_member_latency_as_none() {
    let root = std::env::temp_dir().join(format!("qwitch-sim-latency-{}", Uuid::new_v4()));
    let db = QwitchDatabase::open(&root.join("qwitch.db")).unwrap();
    let key = [19u8; 32];
    let acc = db
        .upsert_account(
            &key,
            Some("WB"),
            &CredentialEnvelope {
                tool_id: "workbuddy".into(),
                uid: "u-sim-latency".into(),
                display_name: Some("WB".into()),
                display_email: None,
                payload: CredentialPayload::Token {
                    access_token: "tok".into(),
                    refresh_token: None,
                    expires_at: None,
                    extra: HashMap::new(),
                },
            },
        )
        .unwrap();
    let pool = db
        .create_pool(
            &key,
            &CreatePoolInput {
                id: None,
                name: "Sim Latency Pool".into(),
                description: String::new(),
                scene_tag: "Coding".into(),
                strategy: PoolStrategy::Order,
                affinity_mode: AffinityMode::Off,
                skip_active_client_account: false,
                cooldown_seconds: 60,
                auto_refresh_on_401: false,
                fallback_api_key_enabled: false,
                members: vec![CreatePoolMemberInput {
                    account_id: acc.id,
                    supported_models: vec!["deepseek-v4-pro".into()],
                    tier: MemberTier::T1Primary,
                }],
                enabled_model_ids: None,
            },
        )
        .unwrap();
    assert!(pool.members[0].last_latency_ms.is_none());

    let rt = GatewayRuntime::new();
    let input = crate::domain::RunPoolSimulationInput {
        agent_id: crate::domain::TargetAgentId::Opencode.into(),
        pool_id: pool.id.clone(),
        model_id: "deepseek-v4-pro".into(),
        prompt: "hi".into(),
        failure_mode: crate::domain::SimulationFailureMode::None,
        session_key: None,
    };
    let res = rt.run_simulation(&db, &key, &input).expect("simulation");
    let ok = res
        .trace
        .attempts
        .iter()
        .find(|a| a.outcome == crate::domain::RoutingAttemptOutcome::Ok)
        .expect("ok attempt");
    assert_eq!(ok.latency_ms, None);

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn passive_quota_refresh_respects_enabled_flag_and_nonblocking_lock_order() {
    struct TestSink {
        db: Arc<QwitchDatabase>,
        master_key: [u8; 32],
        scheduler: Arc<crate::scheduler::AntiRiskScheduler>,
        backup_rwlock: Arc<tokio::sync::RwLock<()>>,
    }
    impl cockpit::CockpitEventSink for TestSink {
        fn schedule_snapshot_emit(&self) {}
        fn emit_alert(&self, _alert: &cockpit::CockpitAlertDto) {}
        fn send_os_notification(&self, _title: &str, _body: &str) {}
        fn has_visible_consumer(&self) -> bool {
            true
        }
        fn db(&self) -> Option<Arc<QwitchDatabase>> {
            Some(Arc::clone(&self.db))
        }
        fn master_key(&self) -> Option<[u8; 32]> {
            Some(self.master_key)
        }
        fn scheduler(&self) -> Option<Arc<crate::scheduler::AntiRiskScheduler>> {
            Some(Arc::clone(&self.scheduler))
        }
        fn backup_rwlock(&self) -> Option<Arc<tokio::sync::RwLock<()>>> {
            Some(Arc::clone(&self.backup_rwlock))
        }
    }

    let root = std::env::temp_dir().join(format!("qwitch-passive-lock-{}", uuid::Uuid::new_v4()));
    let _ = std::fs::create_dir_all(&root);
    let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
    let key = [7u8; 32];
    let settings = crate::domain::AppSettingsDto {
        quota_alert_enabled: true,
        capsule_enabled: false,
        ..crate::domain::AppSettingsDto::default()
    };
    db.set_setting(
        crate::commands::SETTINGS_KEY,
        &serde_json::to_string(&settings).unwrap(),
    )
    .unwrap();
    let scheduler = Arc::new(crate::scheduler::AntiRiskScheduler::new());
    let backup_rwlock = Arc::new(tokio::sync::RwLock::new(()));
    let rt = Arc::new(GatewayRuntime::new());
    rt.set_cockpit_sink(Arc::new(TestSink {
        db: Arc::clone(&db),
        master_key: key,
        scheduler: Arc::clone(&scheduler),
        backup_rwlock: Arc::clone(&backup_rwlock),
    }));

    // 默认关闭时直接跳过 spawn
    rt.maybe_spawn_passive_quota_refresh("acc-1".into(), "trae_cn".into());
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(rt.inner.lock().unwrap().passive_refresh_last_ms.is_empty());

    // 开启但 tool_guard 已被占用时必须非阻塞跳过，不得反序持有 backup_rwlock 或 refresh_lock
    rt.set_passive_refresh_enabled(true);
    let _held_tool = scheduler.acquire_tool_guard("trae_cn").await;
    rt.maybe_spawn_passive_quota_refresh("acc-1".into(), "trae_cn".into());
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(rt.inner.lock().unwrap().passive_refresh_last_ms.is_empty());
    assert!(backup_rwlock.try_write().is_ok());

    drop(_held_tool);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn first_sse_error_frame_detects_responses_failed_and_prioritizes_err_code() {
    let mod_code = ["ERR", "DOUBAO", "MODERATION"].join("_");
    let raw = format!(
        "event: response.failed\n\
data: {{\"type\":\"response.failed\",\"response\":{{\"status\":\"failed\",\"error\":{{\"type\":\"rate_limit_error\",\"code\":\"{mod_code}\",\"message\":\"blocked\"}}}}}}\n\n"
    );
    let (status, msg) =
        crate::gateway::upstream_classify::first_sse_error_frame(&raw).expect("error frame");
    assert_eq!(status, 429);
    assert_eq!(msg, mod_code);

    let custom_code = ["ERR", "CUSTOM"].join("_");
    let v: Value = serde_json::from_str(&format!(
        r#"{{"type":"response.failed","response":{{"error":{{"code":"{custom_code}","message":"human text"}}}}}}"#
    ))
    .unwrap();
    assert_eq!(
        crate::gateway::relay::sse_error_frame_message(&v).as_deref(),
        Some(custom_code.as_str())
    );
}

#[test]
fn account_unusable_recovery_ms_skips_invalid_leading_date() {
    let msg = "时间 9999-99-99 99:99:99 恢复，预计于 2026-12-09 09:47:47 (UTC+08:00) 恢复";
    let ms = crate::gateway::upstream_classify::account_unusable_recovery_ms(msg)
        .expect("should parse valid second timestamp");
    let expected = chrono::DateTime::parse_from_rfc3339("2026-12-09T09:47:47+08:00")
        .unwrap()
        .timestamp_millis();
    assert_eq!(ms, expected);
}
