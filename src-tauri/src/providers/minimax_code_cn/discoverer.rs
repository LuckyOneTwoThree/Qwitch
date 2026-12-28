use serde_json::Value;
use std::collections::HashSet;

use crate::domain::{
    apply_live_context_limits, dedup_model_options, normalize_upstream_model, CredentialEnvelope,
    UpstreamModelOption,
};
use crate::providers::probe::{
    discovery_http_client, extract_live_context_limits, extract_token_and_extra,
    is_noise_variant_id,
};
use crate::providers::ProbeFuture;

/// 解析 MiniMax Code CN `/mavis/api/v1/models` 响应。
///
/// 实际线上接口返回 `providers[].config.models` 为 JSON Object（以模型 id 为 key，
/// 配合可选 `model_order` 排序数组）；同时兼容历史/测试的 JSON Array 与扁平 `data.models`。
pub fn parse_minimax_models(body: &Value) -> Vec<UpstreamModelOption> {
    let root = body.get("data").unwrap_or(body);
    let mut out = Vec::new();

    let push_entry = |raw_id: &str, m: &Value, out: &mut Vec<UpstreamModelOption>| {
        let raw_id = raw_id.trim();
        if is_noise_variant_id(raw_id) {
            return;
        }
        let enabled = m
            .get("enabled")
            .or_else(|| m.get("enable"))
            .or_else(|| m.get("available"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        if !enabled {
            return;
        }
        let kind = m
            .get("type")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .map(str::to_ascii_lowercase);
        if matches!(
            kind.as_deref(),
            Some("image" | "video" | "speech" | "audio" | "embedding")
        ) {
            return;
        }
        let display = m.get("name").and_then(|v| v.as_str());
        let mut opt =
            normalize_upstream_model("minimax_code_cn", raw_id, display, Some(0.0), false, "live");
        let (ctx, max_out, tiers) = extract_live_context_limits(m);
        apply_live_context_limits(&mut opt, ctx, max_out, tiers, "live");
        out.push(opt);
    };

    let push_models =
        |models: &Value, order_val: Option<&Value>, out: &mut Vec<UpstreamModelOption>| {
            if let Some(obj) = models.as_object() {
                let mut ordered_keys: Vec<String> = Vec::new();
                let mut seen = HashSet::new();
                if let Some(order_arr) = order_val.and_then(|v| v.as_array()) {
                    for k in order_arr.iter().filter_map(|v| v.as_str()) {
                        if obj.contains_key(k) && seen.insert(k.to_string()) {
                            ordered_keys.push(k.to_string());
                        }
                    }
                }
                for k in obj.keys() {
                    if seen.insert(k.clone()) {
                        ordered_keys.push(k.clone());
                    }
                }
                for k in ordered_keys {
                    if let Some(m) = obj.get(&k) {
                        push_entry(&k, m, out);
                    }
                }
                return;
            }
            if let Some(arr) = models.as_array() {
                for m in arr {
                    let Some(raw_id) = m.get("id").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    push_entry(raw_id, m, out);
                }
            }
        };

    if let Some(providers) = root.get("providers").and_then(|v| v.as_array()) {
        // 若存在 providerId == "minimax" 的主条目则优先解析它，否则回退遍历全部 provider
        let minimax_providers: Vec<&Value> = providers
            .iter()
            .filter(|p| {
                p.get("providerId").and_then(|v| v.as_str()) == Some("minimax")
                    || p.get("name").and_then(|v| v.as_str()) == Some("minimax")
            })
            .collect();
        let target_providers: Vec<&Value> = if minimax_providers.is_empty() {
            providers.iter().collect()
        } else {
            minimax_providers
        };
        for prov in target_providers {
            if let Some(models) = prov.pointer("/config/models") {
                push_models(models, prov.pointer("/config/model_order"), &mut out);
            }
        }
    }
    // 扁平结构：`data.models` / 根级 `models`
    for key in ["models", "model_list"] {
        if let Some(models) = root.get(key) {
            push_models(models, root.get("model_order"), &mut out);
        }
    }

    dedup_model_options(out)
}

pub(crate) async fn probe_minimax_code_cn_models(
    cred: &CredentialEnvelope,
) -> Result<Vec<UpstreamModelOption>, String> {
    let client = discovery_http_client()?;
    let (token_opt, _, _) = extract_token_and_extra(cred);
    let url = "https://agent.minimax.cn/mavis/api/v1/models?region=cn&buildEnv=prod";
    let send_minimax = |token: Option<&str>| {
        let mut req = client
            .get(url)
            .header("Accept", "application/json")
            .header("User-Agent", "MiniMaxAgent")
            .header("X-Mavis-Agent-Id", "main")
            .header("X-Mavis-Timezone-Offset", "28800");
        if let Some(t) = token.filter(|s| !s.trim().is_empty()) {
            req = req.bearer_auth(t);
        }
        req.send()
    };
    let mut resp = send_minimax(token_opt.as_deref()).await.map_err(|e| {
        format!(
            "ERR_MODEL_CATALOG_REQUEST_FAILED|minimax / {}",
            e.without_url()
        )
    })?;
    if matches!(resp.status().as_u16(), 401 | 403)
        && token_opt.as_deref().is_some_and(|s| !s.trim().is_empty())
    {
        resp = send_minimax(None).await.map_err(|e| {
            format!(
                "ERR_MODEL_CATALOG_REQUEST_FAILED|minimax-anonymous / {}",
                e.without_url()
            )
        })?;
    }
    if !resp.status().is_success() {
        return Err(format!("ERR_MODEL_CATALOG_HTTP_MINIMAX|{}", resp.status()));
    }
    let json: Value = resp.json().await.map_err(|e| {
        format!(
            "ERR_MODEL_CATALOG_PARSE_FAILED|minimax / {}",
            e.without_url()
        )
    })?;
    let parsed = parse_minimax_models(&json);
    if parsed.is_empty() {
        Err("ERR_MODEL_CATALOG_EMPTY_MINIMAX".into())
    } else {
        Ok(parsed)
    }
}

pub fn probe_models(cred: &CredentialEnvelope) -> ProbeFuture<'_> {
    Box::pin(probe_minimax_code_cn_models(cred))
}
