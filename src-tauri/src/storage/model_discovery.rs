use serde_json::Value;

use crate::domain::{
    apply_live_context_limits, dedup_model_options, default_model_options_for_tool,
    normalize_upstream_model, CredentialEnvelope, UpstreamModelOption,
};
use crate::providers::probe::{
    as_opt_f64, extract_live_context_limits, is_noise_variant_id, magpie_provider_cache_paths,
    try_probe_live_models,
};

/// 一次账号模型探测的结果。
///
/// 关键点：必须区分「实时探测成功」与「回退到静态目录」。
/// 历史实现把两者混为一谈，导致回退出来的静态表被当作探测成功写入缓存，
/// 并向前端弹出绿色的「已完成全部上游账号真实模型目录探测」——
/// 用户看到的是一次**并不存在**的成功。
#[derive(Debug, Clone)]
pub struct ProbeOutcome {
    /// 最终可用的模型列表（实时或回退）。
    pub models: Vec<UpstreamModelOption>,
    /// 数据来源："live"（本次实时探测）/ "cache"（本机二级目录缓存）/ "catalog"（静态兜底目录）。
    pub source: &'static str,
    /// 实时探测失败时的原因，用于向用户如实反馈。
    pub error: Option<String>,
}

impl ProbeOutcome {
    fn live(models: Vec<UpstreamModelOption>) -> Self {
        Self {
            models,
            source: "live",
            error: None,
        }
    }

    /// 来自本机客户端的权威目录（例如码道的内核配置）。
    /// 它不是 HTTP 实时探测，但同样是该账号的真实可用模型，允许落库。
    fn from_client(models: Vec<UpstreamModelOption>) -> Self {
        Self {
            models,
            source: "client",
            error: None,
        }
    }

    fn fallback(
        models: Vec<UpstreamModelOption>,
        source: &'static str,
        error: Option<String>,
    ) -> Self {
        Self {
            models,
            source,
            error,
        }
    }

    /// 是否为本次实时探测的真实结果（只有它才允许写入 live 缓存）。
    pub fn is_live(&self) -> bool {
        self.source == "live"
    }

    /// 是否为「可落库的权威目录」：实时探测，或本机客户端自带的真实清单。
    /// 回退的 cache / catalog 永远不算。
    pub fn is_authoritative(&self) -> bool {
        matches!(self.source, "live" | "client")
    }
}

/// 从本地 magpie provider 缓存读取已探测的线上模型目录（二级真实目录缓存）
pub fn load_magpie_provider_models(tool_id: &str) -> Option<Vec<UpstreamModelOption>> {
    let provider = crate::providers::find(tool_id)?;
    // 历史别名（trae/qoder）也要能读到同一份本机缓存；`find` 已覆盖别名。
    if provider.id != crate::providers::canonical_id(tool_id) {
        return None;
    }
    let provider_id = provider.discovery_provider_id?;

    let raw = magpie_provider_cache_paths()
        .into_iter()
        .find_map(|p| std::fs::read_to_string(p).ok())?;
    let root: Value = serde_json::from_str(&raw).ok()?;
    let providers = root.as_array()?;

    let entry = providers
        .iter()
        .find(|item| item.get("id").and_then(|v| v.as_str()) == Some(provider_id))?;
    let models = entry.get("models").and_then(|v| v.as_array())?;

    let mut parsed = Vec::new();
    for m in models {
        let Some(raw_id) = m.get("id").and_then(|v| v.as_str()).map(str::trim) else {
            continue;
        };
        if is_noise_variant_id(raw_id) {
            continue;
        }
        let display = m.get("name").and_then(|v| v.as_str());
        let rate = as_opt_f64(m.get("rate"));
        let is_free = m.get("free").and_then(|v| v.as_bool()).unwrap_or(false)
            || rate.is_some_and(|r| r == 0.0 && raw_id.contains("free"));
        let mut opt = normalize_upstream_model(tool_id, raw_id, display, rate, is_free, "cache");
        let (ctx, max_out, tiers) = extract_live_context_limits(m);
        apply_live_context_limits(&mut opt, ctx, max_out, tiers, "live");
        parsed.push(opt);
    }

    let deduped = dedup_model_options(parsed);
    if deduped.is_empty() {
        None
    } else {
        Some(deduped)
    }
}

/// 按单个账号凭据在线探测其真实的可用模型列表。
///
/// 返回值显式区分实时探测与回退来源，调用方据此决定是否写入 live 缓存、
/// 以及如何向用户反馈真实结果（而不是一律报成功）。
pub async fn probe_models_for_account(cred: &CredentialEnvelope) -> ProbeOutcome {
    // 外部/声明式插件通过注册表注入的 ModelDiscoverer 探测；内置工具未注册时
    // 继续走上游 HTTP 探测，保持既有行为不变。`global_model_discoverer` 已过滤停用插件。
    let discoverer = crate::plugins::global_model_discoverer(&cred.tool_id);
    probe_models_for_account_with(cred, discoverer.as_deref()).await
}

/// 可注入 `ModelDiscoverer` 的探测入口（供单测与后续探针复用）。
pub async fn probe_models_for_account_with(
    cred: &CredentialEnvelope,
    discoverer: Option<&dyn crate::plugins::snapshot::ModelDiscoverer>,
) -> ProbeOutcome {
    if let Some(discoverer) = discoverer {
        match discoverer.discover_models(cred).await {
            Ok(models) if !models.is_empty() => {
                let options: Vec<UpstreamModelOption> = models
                    .into_iter()
                    .map(|model| UpstreamModelOption {
                        id: model.id.clone(),
                        display_name: model.display_name,
                        vendor_wire_id: model.wire_id.unwrap_or_else(|| model.id.clone()),
                        context_window: model.context_window,
                        max_output_tokens: model.max_output_tokens,
                        source: "live".to_string(),
                        ..UpstreamModelOption::default()
                    })
                    .collect();
                crate::domain::register_live_wire_ids(&cred.tool_id, &options);
                return ProbeOutcome::live(options);
            }
            Ok(_) => {
                let (models, source) = fallback_models(cred);
                return ProbeOutcome::fallback(
                    models,
                    source,
                    Some("ERR_MODEL_CATALOG_EMPTY|plugin".to_string()),
                );
            }
            Err(err) => {
                let (models, source) = fallback_models(cred);
                return ProbeOutcome::fallback(models, source, Some(err));
            }
        }
    }

    match try_probe_live_models(cred).await {
        Ok(models) if !models.is_empty() => {
            // 实时结果登记到 wire-id 注册表：静态映射表未收录的模型，
            // 只有这里能拿到上游真实 ID（大小写敏感的 wire id）。
            crate::domain::register_live_wire_ids(&cred.tool_id, &models);
            if models.iter().all(|m| m.source == "client") {
                ProbeOutcome::from_client(models)
            } else {
                ProbeOutcome::live(models)
            }
        }
        Ok(_) => {
            let err = Some("ERR_MODEL_CATALOG_EMPTY|upstream".to_string());
            let (models, source) = fallback_models(cred);
            ProbeOutcome::fallback(models, source, err)
        }
        Err(e) => {
            let (models, source) = fallback_models(cred);
            ProbeOutcome::fallback(models, source, Some(e))
        }
    }
}

/// 实时探测失败时的回退顺序：本机二级目录缓存 → 静态兜底目录。
///
/// 返回值同时携带来源标记：`cache` 表示来自本机二级目录，`catalog` 表示静态兜底。
/// 二者都**不是**实时探测结果，因此都不允许写入 live 缓存。
fn fallback_models(cred: &CredentialEnvelope) -> (Vec<UpstreamModelOption>, &'static str) {
    if let Some(cached) = load_magpie_provider_models(&cred.tool_id) {
        return (cached, "cache");
    }
    (default_model_options_for_tool(&cred.tool_id), "catalog")
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
    use serde_json::json;
    use std::collections::HashMap;

    use crate::domain::CredentialPayload;
    use crate::providers::codearts::discoverer::codearts_models_from_kernel_log;
    use crate::providers::doubaowork::discoverer::{
        doubao_models_from_cache, parse_doubao_brief_list,
    };
    use crate::providers::lobsterai::discoverer::parse_lobsterai_models;
    use crate::providers::minimax_code_cn::discoverer::parse_minimax_models;
    use crate::providers::probe::{
        build_models_endpoint, build_models_url_with_override, candidate_probe_models,
        extract_token_and_extra, is_noise_variant_id, parse_openai_models_list,
        test_api_provider_connection, DECRYPTED_TOKEN_FILE, QODER_MACHINE_ID_FILE,
        TRAE_AUTH_ENTRIES_KEY,
    };
    use crate::providers::qoder_cn::discoverer::parse_qoder_model_list;
    use crate::providers::trae_cn::discoverer::parse_trae_detail_param;
    use crate::providers::workbuddy::discoverer::{
        extract_workbuddy_probe_params, parse_workbuddy_v3_config, parse_workbuddy_v3_config_for,
        WORKBUDDY_AI_AUTH_FILENAME, WORKBUDDY_AUTH_FILENAME,
    };

    #[test]
    fn models_url_override_always_stays_under_base_host() {
        assert_eq!(
            build_models_url_with_override("https://api.example.com/v1", Some("/custom/models")),
            "https://api.example.com/v1/custom/models"
        );
        assert_eq!(
            build_models_url_with_override("https://api.example.com/v1/", Some("custom/models")),
            "https://api.example.com/v1/custom/models"
        );
        // 绝对 URL 也只会作为 base 下的路径，不会绕过 base_url 白名单
        assert_eq!(
            build_models_url_with_override(
                "https://api.example.com/v1",
                Some("https://evil.example.net/models")
            ),
            "https://api.example.com/v1/https://evil.example.net/models"
        );
        assert_eq!(
            build_models_url_with_override("https://api.example.com/v1", None),
            "https://api.example.com/v1/models"
        );
        assert_eq!(
            build_models_url_with_override("https://api.example.com/v1", Some("  ")),
            "https://api.example.com/v1/models"
        );
    }

    #[test]
    fn doubao_work_models_parsed_from_magpie_cache() {
        // 结构取自 magpie 插件真实缓存（magpie-doubao-work/<app>/models.json）
        let raw = r#"{"v":2,"at":1795590825420,"models":{
            "auto":{"label":"自动","name":"自动","key":"9","efforts":["低","中","高"]},
            "doubao-2.1-pro":{"label":"豆包 2.1 Pro","key":"5"},
            "deepseek-v4.1-flash":{"label":"DeepSeek V4.1 Flash","key":"person-deepseek-v4-1-flash-261017"},
            "glm-5.4":{"label":"GLM 5.4","key":"person-glm-5-4"},
            "qwen-4-max":{"label":"Qwen 4 Max","key":"person-qwen4-max"}
        }}"#;
        let models = doubao_models_from_cache(raw).expect("models");
        let mut ids: Vec<_> = models.iter().map(|m| m.id.as_str()).collect();
        ids.sort();
        assert_eq!(
            ids,
            vec![
                "auto",
                "deepseek-v4.1-flash",
                "doubao-2.1-pro",
                "glm-5.4",
                "qwen4-max"
            ]
        );
        assert!(models.iter().all(|m| m.source == "client"));
        assert_eq!(
            models
                .iter()
                .find(|m| m.id == "auto")
                .unwrap()
                .vendor_wire_id,
            "9"
        );
        let doubao_pro = models.iter().find(|m| m.id == "doubao-2.1-pro").unwrap();
        assert_eq!(doubao_pro.display_name, "豆包 2.1 Pro");
        assert_eq!(doubao_pro.vendor_wire_id, "5");
        assert_eq!(
            models
                .iter()
                .find(|m| m.id == "glm-5.4")
                .unwrap()
                .vendor_wire_id,
            "person-glm-5-4"
        );
        assert_eq!(
            models
                .iter()
                .find(|m| m.id == "qwen4-max")
                .unwrap()
                .vendor_wire_id,
            "person-qwen4-max"
        );
        // 上下文来自 models.dev 快照（如果有）
        let ds = models
            .iter()
            .find(|m| m.id == "deepseek-v4.1-flash")
            .unwrap();
        assert_eq!(ds.vendor_wire_id, "person-deepseek-v4-1-flash-261017");
        assert!(
            ds.context_window.is_some(),
            "DeepSeek V4.1 Flash 应有上下文窗口"
        );

        // 空 / 坏结构 → None，交给上层回退预设
        assert!(doubao_models_from_cache("{}").is_none());
        assert!(doubao_models_from_cache("not json").is_none());
    }

    #[test]
    fn lobsterai_models_parsed_from_available_endpoint() {
        let json = json!({
            "code": 0,
            "data": [
                { "presetId": "p1", "modelId": "glm-5.3", "displayName": "GLM-5.3" },
                { "presetId": "p2", "modelId": "kimi-k3.1-pro", "accessible": false },
                { "modelId": "deepseek-v4-pro" },
                { "modelId": "glm-5.3" },
                { "modelId": "auto" }
            ]
        });
        let models = parse_lobsterai_models(&json);
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["glm-5.3", "deepseek-v4-pro"],
            "不可用预设与噪声变体都要剔除，重复项去重"
        );
        assert!(models.iter().all(|m| m.source == "live"));
        assert_eq!(models[0].display_name, "GLM-5.3");

        // 业务错误码 / 空数据 → 空结果，交给上层回退
        assert!(parse_lobsterai_models(&json!({"code": 401, "data": []})).is_empty());
        assert!(parse_lobsterai_models(&json!({})).is_empty());
    }

    #[test]
    fn codearts_models_parsed_from_kernel_init_config() {
        // 码道没有模型接口，只能从内核启动配置里取真实清单
        let log = concat!(
            "2026-11-25 13:34:26 [INFO] [MainServe]: [init_post] config: ",
            r#"{"userName":"u","multimodalModels":["deepseek-v4.1-flash","glm-5.3-flash","kimi-k3"],"agent":{}}"#,
            "\n2026-11-25 13:34:27 [INFO] something else\n"
        );
        let models = codearts_models_from_kernel_log(log).expect("models");
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["deepseek-v4.1-flash", "glm-5.3-flash", "kimi-k3"]
        );
        assert!(models.iter().all(|m| m.source == "client"));
        // vendor wire id 必须原样保留（大小写敏感）
        assert_eq!(models[0].vendor_wire_id, "deepseek-v4.1-flash");

        // 没有 marker / JSON 损坏 → None，绝不返回猜测值
        assert!(codearts_models_from_kernel_log("no config here").is_none());
        assert!(codearts_models_from_kernel_log("[init_post] config: {not json}\n").is_none());
    }

    #[test]
    fn noise_filter_keeps_legitimate_max_models() {
        // 回归：`-max` 后缀是正常主力模型（Qwen-Max / DeepSeek-Max 等），
        // 历史实现把它们当作噪声滤掉，导致实时结果反而少于静态目录。
        for keep in [
            "qwen4-max",
            "qwen3.8-max",
            "Qwen3-Max",
            "deepseek-v4-max",
            "glm-5.3-max",
            "gpt-4-max",
        ] {
            assert!(
                !is_noise_variant_id(keep),
                "{keep} 是正常模型，不应被噪声过滤"
            );
        }
        for drop in [
            "auto",
            "default",
            "doubao-for-auto",
            "minimax-image",
            "search_agent_v2",
            "sub_agent",
        ] {
            assert!(is_noise_variant_id(drop), "{drop} 应被噪声过滤");
        }
    }

    #[test]
    fn parses_workbuddy_qoder_minimax_and_openai_model_payloads() {
        let wb_json = json!({
            "data": {
                "agents": [{ "name": "cli", "models": ["deepseek-v4-pro", "hy4flash-free", "glm-5.3"] }],
                "models": [
                    { "id": "deepseek-v4-pro", "name": "DeepSeek-V4-Pro", "rate": 0.51, "free": false },
                    { "id": "hy4flash-free", "name": "Hy4 flash", "rate": 0, "free": true },
                    { "id": "glm-5.3", "name": "GLM-5.3", "rate": 0.69, "free": false },
                    { "id": "qwen4-max", "name": "Qwen4 Max", "rate": 0.4, "free": false },
                    { "id": "unused-web-only", "name": "Unused", "rate": 1.0 }
                ]
            }
        });
        let wb = parse_workbuddy_v3_config(&wb_json);
        // 回归：命中 cli agent 后仍必须保留 data.models 中的**全部**模型
        // （含未被任何 agent 声明的 qwen4-max），不得再丢弃其余条目。
        assert_eq!(wb.len(), 5);
        assert_eq!(wb[0].id, "deepseek-v4-pro");
        assert_eq!(wb[0].credit_multiplier, Some(0.51));
        assert!(wb[1].is_free);
        assert_eq!(wb[1].id, "hy4flash-free");
        assert!(wb.iter().any(|m| m.id == "qwen4-max"));

        let qoder_json = json!({
            "data": {
                "chat": [
                    { "key": "dmodel", "display_name": "DeepSeek-V4-Pro", "enable": true, "price_factor": 0.5 },
                    { "key": "gmodel", "display_name": "GLM-5.3", "enable": true, "price_factor": 0.8 },
                    { "key": "kmodel_latest", "display_name": "Kimi-K3.1-Pro", "enable": false, "price_factor": 1.0 },
                    { "key": "auto", "display_name": "Auto", "enable": true, "price_factor": 0 }
                ],
                "code": [
                    { "key": "kmodel", "display_name": "Kimi-K2.8", "enable": true, "price_factor": 0.8 }
                ],
                "agent": [
                    { "key": "qmodel_38max", "display_name": "Qwen3.8 Max", "enable": true, "price_factor": 0.5 }
                ]
            }
        });
        let qd = parse_qoder_model_list(&qoder_json);
        // 回归：必须遍历全部场景桶（chat / code / agent），而非写死的 app+chat。
        assert_eq!(qd.len(), 4);
        assert_eq!(qd[0].id, "deepseek-v4-pro");
        assert_eq!(qd[0].vendor_wire_id, "dmodel");
        assert_eq!(qd[0].credit_multiplier, Some(0.5));
        assert_eq!(qd[1].id, "glm-5.3");
        assert_eq!(qd[1].vendor_wire_id, "gmodel");
        assert!(qd.iter().any(|m| m.vendor_wire_id == "kmodel"));
        assert!(qd.iter().any(|m| m.vendor_wire_id == "qmodel_38max"));

        let mm_json = json!({
            "providers": [{
                "name": "minimax",
                "config": {
                    "models": [
                        { "id": "MiniMax-M3.1-Flash-Preview", "name": "M3.1-Flash-Preview", "type": "chat" },
                        { "id": "MiniMax-Image", "name": "MiniMax Image", "type": "image" }
                    ]
                }
            }]
        });
        let mm = parse_minimax_models(&mm_json);
        assert_eq!(mm.len(), 1);
        assert_eq!(mm[0].id, "minimax-m3.1-flash");
        assert_eq!(mm[0].vendor_wire_id, "MiniMax-M3.1-Flash-Preview");

        // 回归：非 minimax provider 名与扁平 data.models 也必须被接受。
        let mm_flat = json!({
            "data": { "models": [
                { "id": "MiniMax-M3", "name": "M3", "type": "chat" },
                { "id": "MiniMax-Video", "name": "Video", "type": "video" }
            ] }
        });
        let mmf = parse_minimax_models(&mm_flat);
        assert_eq!(mmf.len(), 1);
        assert_eq!(mmf[0].id, "minimax-m3");
    }

    #[test]
    fn openai_parser_accepts_multiple_payload_shapes() {
        let data_shape = json!({ "data": [{ "id": "gpt-4o" }] });
        assert_eq!(
            parse_openai_models_list("custom_api_key", &data_shape).len(),
            1
        );

        let models_shape = json!({ "models": [{ "model": "glm-4" }] });
        assert_eq!(
            parse_openai_models_list("custom_api_key", &models_shape).len(),
            1
        );

        let items_shape = json!({ "items": [{ "name": "kimi-k2" }] });
        assert_eq!(
            parse_openai_models_list("custom_api_key", &items_shape).len(),
            1
        );

        let root_array = json!([{ "id": "deepseek-v3" }]);
        assert_eq!(
            parse_openai_models_list("custom_api_key", &root_array).len(),
            1
        );
    }

    #[test]
    fn models_endpoint_respects_versioned_base_urls() {
        assert_eq!(
            build_models_endpoint("https://api.openai.com"),
            "https://api.openai.com/v1/models"
        );
        assert_eq!(
            build_models_endpoint("https://api.openai.com/v1"),
            "https://api.openai.com/v1/models"
        );
        // 回归：智谱 / 火山 / Gemini 的版本化路径不得被拼成 `/v4/v1/models`。
        assert_eq!(
            build_models_endpoint("https://open.bigmodel.cn/api/paas/v4"),
            "https://open.bigmodel.cn/api/paas/v4/models"
        );
        assert_eq!(
            build_models_endpoint("https://ark.cn-beijing.volces.com/api/v3"),
            "https://ark.cn-beijing.volces.com/api/v3/models"
        );
        assert_eq!(
            build_models_endpoint("https://generativelanguage.googleapis.com/v1beta/openai"),
            "https://generativelanguage.googleapis.com/v1beta/openai/models"
        );
    }

    #[test]
    fn qoder_snapshot_reads_real_machine_id_key() {
        // 回归：适配器写入的键名是 `auth.machine-id`，历史实现读 `machine_id`。
        let mut files = HashMap::new();
        files.insert(
            DECRYPTED_TOKEN_FILE.to_string(),
            BASE64.encode("qk-token".as_bytes()),
        );
        files.insert(
            QODER_MACHINE_ID_FILE.to_string(),
            BASE64.encode("machine-123".as_bytes()),
        );
        let cred = CredentialEnvelope {
            tool_id: "qoder_cn".into(),
            uid: "u1".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };
        let (token, _, machine_id) = extract_token_and_extra(&cred);
        assert_eq!(token.as_deref(), Some("qk-token"));
        assert_eq!(machine_id.as_deref(), Some("machine-123"));
    }

    #[test]
    fn workbuddy_snapshot_reads_real_auth_filename_and_enterprise_id() {
        // 回归：适配器写入 `workbuddy-desktop.info`，历史实现只认 `session.json`。
        let sess = json!({
            "auth": { "accessToken": "wb-token", "endpoint": "https://copilot.tencent.com", "domain": "copilot.tencent.com" },
            "account": { "uid": "42", "enterpriseId": "ent-99" }
        });
        let mut files = HashMap::new();
        files.insert(
            WORKBUDDY_AUTH_FILENAME.to_string(),
            BASE64.encode(serde_json::to_vec(&sess).unwrap()),
        );
        files.insert(
            DECRYPTED_TOKEN_FILE.to_string(),
            BASE64.encode("wb-plain-token".as_bytes()),
        );
        let cred = CredentialEnvelope {
            tool_id: "workbuddy".into(),
            uid: "42".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };
        let params = extract_workbuddy_probe_params(&cred).unwrap();
        let base = params.endpoint;
        let token = params.token;
        let uid = params.uid;
        let domain = params.domain;
        let enterprise_id = params.enterprise_id;
        assert_eq!(base, "https://copilot.tencent.com");
        assert_eq!(token, "wb-plain-token");
        assert_eq!(uid, "42");
        assert_eq!(domain.as_deref(), Some("copilot.tencent.com"));
        assert_eq!(enterprise_id.as_deref(), Some("ent-99"));
    }

    #[test]
    fn workbuddy_ai_snapshot_uses_international_auth_file_and_default_domain() {
        let sess = json!({
            "auth": { "accessToken": "wb-ai-token", "endpoint": "https://www.workbuddy.ai" },
            "account": { "uid": "77" }
        });
        let mut files = HashMap::new();
        files.insert(
            WORKBUDDY_AI_AUTH_FILENAME.to_string(),
            BASE64.encode(serde_json::to_vec(&sess).unwrap()),
        );
        let cred = CredentialEnvelope {
            tool_id: "workbuddy_ai".into(),
            uid: "77".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };
        let params = extract_workbuddy_probe_params(&cred).unwrap();
        assert_eq!(params.endpoint, "https://www.workbuddy.ai");
        assert_eq!(params.token, "wb-ai-token");
        assert_eq!(params.uid, "77");
        assert_eq!(params.domain.as_deref(), Some("www.workbuddy.ai"));
    }

    #[test]
    fn workbuddy_ai_config_parses_credits_multiplier() {
        let body = json!({
            "data": {
                "agents": [{
                    "name": "cli",
                    "models": [
                        "deepseek-v4.1-flash-sg",
                        "hy4flash-free",
                        "gpt-6.3-astra"
                    ]
                }],
                "models": [{
                    "id": "deepseek-v4.1-flash-sg",
                    "credits": "x0.11"
                }, {
                    "id": "hy4flash-free",
                    "credits": "x0.00 credits"
                }, {
                    "id": "gpt-6.3-astra",
                    "credits": "x4.34 credits"
                }]
            }
        });
        let models = parse_workbuddy_v3_config_for("workbuddy_ai", &body);
        let sg = models
            .iter()
            .find(|m| m.id == "deepseek-v4.1-flash-sg")
            .unwrap();
        assert_eq!(sg.credit_multiplier, Some(0.11));
        assert_eq!(sg.vendor_wire_id, "deepseek-v4.1-flash-sg");
        let free = models.iter().find(|m| m.id == "hy4flash-free").unwrap();
        assert_eq!(free.credit_multiplier, Some(0.0));
        assert!(free.is_free);
        let gpt = models.iter().find(|m| m.id == "gpt-6.3-astra").unwrap();
        assert_eq!(gpt.credit_multiplier, Some(4.34));
        assert_eq!(gpt.family, "GPT");
    }

    #[test]
    fn trae_snapshot_reads_auth_entries_token() {
        let entries = json!({
            "iCubeAuthInfo://icube.cloudide": "{\"token\":\"trae-jwt\",\"userId\":\"7\"}"
        });
        let mut files = HashMap::new();
        files.insert(
            TRAE_AUTH_ENTRIES_KEY.to_string(),
            BASE64.encode(serde_json::to_vec(&entries).unwrap()),
        );
        let cred = CredentialEnvelope {
            tool_id: "trae_cn".into(),
            uid: "7".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };
        let (token, _, _) = extract_token_and_extra(&cred);
        assert_eq!(token.as_deref(), Some("trae-jwt"));
    }

    #[test]
    fn parse_trae_detail_param_reads_config_name_and_skips_custom_models() {
        let body = json!({
            "function_configs": [
                {
                    "function": "solo_agent",
                    "config_info_list": [
                        {
                            "config_name": "DeepSeek-V4.1-Flash",
                            "display_name": "DeepSeek V4.1 Flash",
                            "is_custom_model": false,
                            "enabled": true
                        },
                        {
                            "config_name": "my-custom-slot",
                            "display_name": "Custom",
                            "is_custom_model": true,
                            "enabled": true
                        }
                    ]
                }
            ]
        });
        let parsed = parse_trae_detail_param(&body);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "deepseek-v4.1-flash");
        assert_eq!(parsed[0].vendor_wire_id, "DeepSeek-V4.1-Flash");
        assert_eq!(parsed[0].source, "live");
    }

    #[test]
    fn parse_minimax_models_reads_object_map_and_model_order() {
        let body = json!({
            "providers": [
                {
                    "providerId": "minimax",
                    "config": {
                        "model_order": ["MiniMax-M3.1-Flash", "MiniMax-M3"],
                        "models": {
                            "MiniMax-M3": {
                                "name": "MiniMax M3",
                                "limit": { "context": 512000, "output": 64000 }
                            },
                            "MiniMax-M3.1-Flash": {
                                "name": "MiniMax M3.1 Flash",
                                "limit": { "context": 256000, "output": 32000 }
                            },
                            "hailuo-video-01": {
                                "name": "Video",
                                "type": "video"
                            }
                        }
                    }
                }
            ]
        });
        let parsed = parse_minimax_models(&body);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, "minimax-m3.1-flash");
        assert_eq!(parsed[0].vendor_wire_id, "MiniMax-M3.1-Flash");
        assert_eq!(parsed[0].context_window, Some(256000));
        assert_eq!(parsed[0].max_output_tokens, Some(32000));
        assert_eq!(parsed[1].id, "minimax-m3");
        assert_eq!(parsed[1].context_window, Some(512000));
    }

    #[test]
    fn trae_noise_variants_are_filtered_while_real_models_remain() {
        let body = json!({
            "function_configs": [
                {
                    "function": "chat_v3",
                    "config_info_list": [
                        { "config_name": "DeepSeek-V4.1-Flash", "enabled": true },
                        { "config_name": "Qwen4-Max", "enabled": true },
                        { "config_name": "glm-5.3__dev", "enabled": true },
                        { "config_name": "glm-5.3__max", "enabled": true },
                        { "config_name": "custom_model_123", "enabled": true },
                        { "config_name": "file-search-v1", "enabled": true },
                        { "config_name": "solo-explore-agent", "enabled": true }
                    ]
                }
            ]
        });
        let parsed = parse_trae_detail_param(&body);
        let ids: Vec<&str> = parsed.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["deepseek-v4.1-flash", "qwen4-max"]);
    }

    #[test]
    fn workbuddy_filters_noise_and_non_chat_models() {
        let wb_json = json!({
            "data": {
                "models": [
                    { "id": "deepseek-v4-pro", "name": "DeepSeek-V4-Pro", "type": "chat" },
                    { "id": "hy4flash-free", "name": "Hy4 Flash", "free": true },
                    { "id": "codewise-nes-a4", "name": "Codewise" },
                    { "id": "hunyuan-video-v2", "name": "Video" },
                    { "id": "hunyuan-image-v1", "name": "Image" },
                    { "id": "fast-model", "name": "Fast" },
                    { "id": "custom-art", "name": "Art", "type": "image" }
                ]
            }
        });
        let parsed = parse_workbuddy_v3_config(&wb_json);
        let ids: Vec<&str> = parsed.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["deepseek-v4-pro", "hy4flash-free"]);
    }

    #[test]
    fn lobsterai_dedups_post_normalization_and_filters_disabled() {
        let json = json!({
            "code": 0,
            "data": [
                { "modelId": "DeepSeek-V4.1-Flash", "displayName": "DeepSeek V4.1 Flash" },
                { "modelId": "deepseek-v4.1-flash", "displayName": "DeepSeek V4.1 Flash" },
                { "modelId": "glm-5.3", "enabled": false }
            ]
        });
        let parsed = parse_lobsterai_models(&json);
        let ids: Vec<&str> = parsed.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["deepseek-v4.1-flash"]);
    }

    #[test]
    fn qoder_respects_error_codes_and_noise_filter() {
        assert!(parse_qoder_model_list(&json!({
            "code": 401,
            "data": { "chat": [{ "key": "dmodel", "enable": true }] }
        }))
        .is_empty());
        assert!(parse_qoder_model_list(&json!({
            "success": false,
            "data": { "chat": [{ "key": "dmodel", "enable": true }] }
        }))
        .is_empty());
    }

    #[test]
    fn parse_doubao_brief_list_extracts_work_task_models_including_mimo() {
        let body = json!({
            "code": 0,
            "data": {
                "entry_list": [
                    {
                        "action_bar_key": "coco_deep_thinking",
                        "active_switch_conf": {
                            "menu_conf_v2": {
                                "mode_list": {
                                    "item_list": [
                                        {
                                            "mode_id": "3",
                                            "agent_mode": 1,
                                            "model_list": {
                                                "item_list": [
                                                    { "name": "自动", "model_item_key": "9" },
                                                    { "name": "豆包 2.1 Pro", "model_item_key": "5" },
                                                    { "name": "MiMo V2.6 Pro", "model_item_key": "person-mimo-v2-6-pro" },
                                                    { "name": "MiMo V2.6 Flash", "model_item_key": "person-mimo-v2-6-flash" }
                                                ]
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }
                ]
            }
        });
        let parsed = parse_doubao_brief_list(&body);
        let ids: Vec<&str> = parsed.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["auto", "doubao-2.1-pro", "mimo-v2.6-pro", "mimo-v2.6-flash"]
        );
        assert!(parsed.iter().all(|m| m.source == "live"));
        assert_eq!(parsed[0].vendor_wire_id, "9");
        assert_eq!(parsed[1].vendor_wire_id, "5");
        assert_eq!(parsed[2].vendor_wire_id, "person-mimo-v2-6-pro");
        assert_eq!(parsed[3].vendor_wire_id, "person-mimo-v2-6-flash");

        assert!(parse_doubao_brief_list(&json!({ "code": 710010702 })).is_empty());
    }

    #[test]
    fn parse_doubao_brief_list_collects_reasoning_levels_and_ids() {
        let body = json!({
            "code": 0,
            "data": {
                "entry_list": [{
                    "action_bar_key": "coco_deep_thinking",
                    "active_switch_conf": {
                        "menu_conf_v2": {
                            "mode_list": {
                                "item_list": [{
                                    "mode_id": "3",
                                    "agent_mode": 1,
                                    "model_list": {
                                        "item_list": [
                                            {
                                                "name": "豆包 2.1 Pro",
                                                "model_item_key": "5",
                                                "reasoning_effort_config": {
                                                    "default_level": 2,
                                                    "option_list": [
                                                        { "name": "低", "level": 1 },
                                                        { "name": "中", "level": 2 },
                                                        { "name": "高", "level": 3 },
                                                        { "name": "最高", "level": "max_id" },
                                                        { "name": "未知", "level": 9 }
                                                    ]
                                                }
                                            },
                                            { "name": "自动", "model_item_key": "9" }
                                        ]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        });
        let parsed = parse_doubao_brief_list(&body);
        let pro = parsed
            .iter()
            .find(|m| m.id == "doubao-2.1-pro")
            .expect("应解析出豆包 2.1 Pro");
        assert_eq!(pro.reasoning_levels, vec!["low", "medium", "high", "max"]);
        // 数字 level 转文本，字符串 level 原样保留；未知名称被跳过。
        assert_eq!(pro.reasoning_level_ids, vec!["1", "2", "3", "max_id"]);
        let auto = parsed
            .iter()
            .find(|m| m.id == "auto")
            .expect("应解析出自动");
        assert!(auto.reasoning_levels.is_empty());
        assert!(auto.reasoning_level_ids.is_empty());
    }

    #[test]
    fn parse_trae_detail_param_matches_ide_picker_visibility_and_ignores_model_detail_list() {
        let body = json!({
            "function_configs": [
                {
                    "function": "solo_agent",
                    "config_info_list": [
                        {
                            "config_name": "DeepSeek-V4.1-Flash",
                            "display_name": "DeepSeek V4.1 Flash",
                            "usage": "chat_completion",
                            "config_switch": true,
                            "status": true,
                            "is_invisible_to_user": false,
                            "is_custom_model": false,
                            "context_window_tokens": { "dev": 256000, "max": 1000000 },
                            "reasoning_effort_config": {
                                "options": ["light", "high", "extra_high", "turbo"]
                            },
                            "display_contact_config": r#"{"consumption_rate":{"enable":true,"data":{"rate":0.12}}}"#,
                            "model_detail_list": [
                                { "model_name": "DeepSeek-V4.1-Flash__dev", "max_tokens": 32768 },
                                { "model_name": "DeepSeek-V4.1-Flash__max", "max_tokens": 65536 }
                            ]
                        },
                        {
                            "config_name": "glm-5",
                            "display_name": "GLM-5",
                            "usage": "chat_completion",
                            "config_switch": true,
                            "status": true,
                            "context_window_tokens": { "dev": 200000, "max": 200000 },
                            "model_detail_list": [
                                { "model_name": "glm-5__dev", "max_tokens": 16384 },
                                { "model_name": "glm-5__max" }
                            ]
                        },
                        {
                            "config_name": "enterprise-qwen-max",
                            "display_name": "Enterprise Qwen Max",
                            "usage": "chat_completion",
                            "config_source": 2,
                            "is_custom_model": true,
                            "status": true
                        },
                        {
                            "config_name": "doubao-for-auto",
                            "usage": "chat_completion",
                            "is_invisible_to_user": true
                        },
                        {
                            "config_name": "hidden-channel",
                            "usage": "chat_completion",
                            "is_invisible_to_user": true
                        },
                        {
                            "config_name": "helper-summary",
                            "usage": "summary",
                            "status": true
                        },
                        {
                            "config_name": "switched-off-model",
                            "usage": "chat_completion",
                            "config_switch": false
                        },
                        {
                            "config_name": "personal-custom-slot",
                            "usage": "chat_completion",
                            "display_config": { "is_custom_model": true }
                        }
                    ]
                }
            ]
        });
        let parsed = parse_trae_detail_param(&body);
        let ids: Vec<&str> = parsed.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "deepseek-v4.1-flash",
                "deepseek-v4.1-flash@max",
                "glm-5",
                "enterprise-qwen-max"
            ]
        );
        assert_eq!(parsed[0].credit_multiplier, Some(0.12));
        assert_eq!(parsed[0].context_window, Some(256000));
        assert_eq!(parsed[0].context_source.as_deref(), Some("live"));
        assert_eq!(parsed[0].max_output_tokens, Some(32768));
        assert_eq!(
            parsed[0]
                .reasoning_levels
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["light", "high", "extra_high"]
        );
        assert_eq!(
            parsed[0].upstream_model_name.as_deref(),
            Some("DeepSeek-V4.1-Flash__dev")
        );
        assert!(parsed[0].context_window_tiers.is_empty());

        // MAX 档作为独立 @max 模型暴露，带真实 1M 上下文与 __max 上游明细名
        assert_eq!(parsed[1].vendor_wire_id, "DeepSeek-V4.1-Flash");
        assert_eq!(
            parsed[1].upstream_model_name.as_deref(),
            Some("DeepSeek-V4.1-Flash__max")
        );
        assert_eq!(parsed[1].context_window, Some(1_000_000));
        assert_eq!(parsed[1].max_output_tokens, Some(65536));
        assert_eq!(parsed[1].credit_multiplier, Some(0.12));
        // @max 克隆继承基础模型声明的思考档位
        assert_eq!(parsed[1].reasoning_levels, parsed[0].reasoning_levels);

        // dev == max 同值不拆分、不误标多档；且 __dev 实测 max_tokens 应覆盖 models.dev 静态值
        assert_eq!(parsed[2].context_window, Some(200000));
        assert_eq!(parsed[2].max_output_tokens, Some(16384));
        assert!(parsed[2].context_window_tiers.is_empty());
        // 未声明 reasoning_effort_config 的模型不发档位
        assert!(parsed[2].reasoning_levels.is_empty());
        assert!(parsed[3].reasoning_levels.is_empty());
    }

    #[tokio::test]
    async fn api_provider_probe_rejects_public_models_with_failing_inference() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{ "id": "deepseek-chat" }]
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(401).set_body_string("invalid api key"))
            .mount(&server)
            .await;

        let input = crate::domain::ApiProviderTestInput {
            provider_id: Some("api_deepseek".into()),
            account_id: Some("acc-bad".into()),
            base_url: server.uri(),
            wire_protocol: crate::domain::WireProtocolKind::OpenaiChat,
            auth_scheme: crate::domain::ApiAuthScheme::Bearer,
            auth_header_name: None,
            extra_headers: HashMap::new(),
            models_path: None,
            allow_lan_http: false,
            api_key: Some("sk-bad-key".into()),
            probe_model: None,
        };
        let res = test_api_provider_connection(&input, None, &[]).await;
        assert!(!res.ok, "/models 200 但推理 401 时必须判失败");
        assert!(!res.inference_verified);
        assert_eq!(res.http_status, Some(401));
        assert!(
            res.credential_rejected,
            "推理端点 401 属于凭据被拒，应允许命令层降级账号状态"
        );
        assert_eq!(res.account_id.as_deref(), Some("acc-bad"));
    }

    #[tokio::test]
    async fn api_provider_probe_retries_next_model_on_model_level_error() {
        use wiremock::matchers::{body_string_contains, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        // 第一个候选模型（聚合商列出来了但该 Key 无权使用）→ 404
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{ "id": "gpt-4-legacy" }, { "id": "deepseek-chat" }]
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_string_contains("gpt-4-legacy"))
            .respond_with(ResponseTemplate::new(404).set_body_string("model not found"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_string_contains("deepseek-chat"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "x",
                "choices": [{ "message": { "role": "assistant", "content": "hi" } }]
            })))
            .mount(&server)
            .await;

        let input = crate::domain::ApiProviderTestInput {
            provider_id: Some("api_agg".into()),
            account_id: Some("acc-ok".into()),
            base_url: server.uri(),
            wire_protocol: crate::domain::WireProtocolKind::OpenaiChat,
            auth_scheme: crate::domain::ApiAuthScheme::Bearer,
            auth_header_name: None,
            extra_headers: HashMap::new(),
            models_path: None,
            allow_lan_http: false,
            api_key: Some("sk-good-key".into()),
            probe_model: None,
        };
        let res = test_api_provider_connection(&input, None, &[]).await;
        assert!(
            res.ok,
            "首个候选模型 404 时应换下一个候选重试，而不是判整把 Key 失败：{:?}",
            res.error
        );
        assert!(res.inference_verified);
        assert!(!res.credential_rejected);
        assert_eq!(res.model_count, 2);
    }

    #[tokio::test]
    async fn api_provider_probe_rejects_cross_host_redirect() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("location", "https://attacker.invalid/v1/models"),
            )
            .mount(&server)
            .await;

        let input = crate::domain::ApiProviderTestInput {
            provider_id: Some("api_relay".into()),
            account_id: Some("acc-relay".into()),
            base_url: server.uri(),
            wire_protocol: crate::domain::WireProtocolKind::OpenaiChat,
            auth_scheme: crate::domain::ApiAuthScheme::Bearer,
            auth_header_name: None,
            extra_headers: HashMap::new(),
            models_path: None,
            allow_lan_http: false,
            api_key: Some("sk-relay-key".into()),
            probe_model: None,
        };
        let res = test_api_provider_connection(&input, None, &[]).await;
        assert!(!res.ok, "跨主机重定向必须判失败");
        assert!(!res.credential_rejected, "重定向被拒不是凭据问题");
        let err = res.error.unwrap_or_default();
        assert!(
            err.contains("ERR_ADAPTER_UNSAFE_REDIRECT"),
            "错误信息应说明是重定向被拒，实际：{err}"
        );
    }

    #[test]
    fn candidate_probe_models_dedupes_and_caps_candidates() {
        let discovered = vec![
            crate::domain::UpstreamModelOption {
                id: "api_x/a".into(),
                vendor_wire_id: "a".into(),
                ..Default::default()
            },
            crate::domain::UpstreamModelOption {
                id: "api_x/b".into(),
                vendor_wire_id: "b".into(),
                ..Default::default()
            },
        ];
        let manual = vec![
            crate::domain::ApiManualModelEntry {
                id: "a".into(),
                display_name: None,
                vendor_wire_id: None,
                context_window: None,
                max_output_tokens: None,
            },
            crate::domain::ApiManualModelEntry {
                id: "api_x/c".into(),
                display_name: None,
                vendor_wire_id: Some("c".into()),
                context_window: None,
                max_output_tokens: None,
            },
        ];

        // 显式指定时只探测该模型，不拿别的模型顶替
        assert_eq!(
            candidate_probe_models(Some("b"), &manual, &discovered),
            vec!["b".to_string()]
        );
        // 未指定时按「Key 自己列出的模型 → 厂商预设」排序并去重
        assert_eq!(
            candidate_probe_models(None, &manual, &discovered),
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        );
        // 最多 3 个候选，避免给测试连接拖出十几秒
        let many: Vec<_> = (0..5)
            .map(|i| crate::domain::UpstreamModelOption {
                id: format!("api_x/m{i}"),
                vendor_wire_id: format!("m{i}"),
                ..Default::default()
            })
            .collect();
        assert_eq!(candidate_probe_models(None, &[], &many).len(), 3);
        assert!(candidate_probe_models(None, &[], &[]).is_empty());
    }

    /// T3.3：外部插件注入的 `ModelDiscoverer` 结果按 `live` 落库，并登记 wire ID。
    struct StubDiscoverer {
        models: Vec<crate::plugins::snapshot::DiscoveredModel>,
    }

    #[async_trait::async_trait]
    impl crate::plugins::snapshot::ModelDiscoverer for StubDiscoverer {
        fn id(&self) -> &str {
            "stub"
        }

        async fn discover_models(
            &self,
            _cred: &CredentialEnvelope,
        ) -> Result<Vec<crate::plugins::snapshot::DiscoveredModel>, String> {
            Ok(self.models.clone())
        }
    }

    fn stub_cred(tool_id: &str) -> CredentialEnvelope {
        CredentialEnvelope {
            tool_id: tool_id.into(),
            uid: "u1".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "tok".into(),
                refresh_token: None,
                expires_at: None,
                extra: HashMap::new(),
            },
        }
    }

    #[tokio::test]
    async fn plugin_discoverer_models_are_live_and_register_wire_ids() {
        let tool_id = "t33_plugin_live";
        let cred = stub_cred(tool_id);
        let discoverer = StubDiscoverer {
            models: vec![crate::plugins::snapshot::DiscoveredModel {
                id: "gpt-5.4".into(),
                wire_id: Some("GPT-5.4-raw".into()),
                display_name: "GPT-5.4".into(),
                context_window: Some(400_000),
                max_output_tokens: Some(128_000),
            }],
        };

        let outcome = probe_models_for_account_with(&cred, Some(&discoverer)).await;
        assert!(outcome.is_live());
        assert!(outcome.is_authoritative());
        assert!(outcome.error.is_none());
        assert_eq!(outcome.models.len(), 1);
        assert_eq!(outcome.models[0].source, "live");
        assert_eq!(outcome.models[0].vendor_wire_id, "GPT-5.4-raw");
        // 探测结果需登记到进程内注册表，网关解析 wire ID 才能命中。
        assert_eq!(
            crate::domain::live_wire_model_id(tool_id, "gpt-5.4").as_deref(),
            Some("GPT-5.4-raw")
        );
        assert_eq!(
            crate::domain::resolve_model_limits(Some(tool_id), "gpt-5.4"),
            (Some(400_000), Some(128_000))
        );
    }

    #[tokio::test]
    async fn empty_plugin_discovery_falls_back_as_non_authoritative() {
        let tool_id = "t33_plugin_empty";
        let cred = stub_cred(tool_id);
        let discoverer = StubDiscoverer { models: Vec::new() };

        let outcome = probe_models_for_account_with(&cred, Some(&discoverer)).await;
        assert!(!outcome.is_authoritative());
        assert_eq!(outcome.source, "catalog");
        assert!(outcome
            .error
            .as_deref()
            .is_some_and(|e| e.contains("ERR_MODEL_CATALOG_EMPTY")));
    }

    /// 验收「入库测试」：插件探测结果只有 `live` 才允许写 `account_discovered_models`。
    #[tokio::test]
    async fn plugin_discovered_models_are_persisted_to_account_cache() {
        let tool_id = "t33_plugin_persist";
        let dir = std::env::temp_dir().join(format!("qwitch-models-{}", uuid::Uuid::new_v4()));
        let db =
            crate::storage::QwitchDatabase::open(&dir.join("qwitch.db")).expect("open temp db");
        let cred = stub_cred(tool_id);
        let account_id = db
            .upsert_account(&[7u8; 32], Some("T3.3"), &cred)
            .expect("seed account")
            .id;

        let discoverer = StubDiscoverer {
            models: vec![crate::plugins::snapshot::DiscoveredModel {
                id: "gpt-5.4".into(),
                wire_id: Some("GPT-5.4-raw".into()),
                display_name: "GPT-5.4".into(),
                context_window: None,
                max_output_tokens: None,
            }],
        };
        let outcome = probe_models_for_account_with(&cred, Some(&discoverer)).await;
        assert!(outcome.is_authoritative());
        db.save_cached_account_models(&account_id, tool_id, &outcome.models)
            .expect("persist live models");

        let map = db.load_cached_models_map().expect("load cache");
        let cached = map.get(&account_id).expect("models persisted");
        assert_eq!(cached.len(), 1);
        assert_eq!(cached[0].id, "gpt-5.4");
        assert_eq!(cached[0].vendor_wire_id, "GPT-5.4-raw");
        assert_eq!(cached[0].source, "live");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
