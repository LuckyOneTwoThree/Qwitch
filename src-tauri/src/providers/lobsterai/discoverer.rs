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

/// 有道龙虾服务端（与 adapter/lobsterai.rs 保持一致）
const LOBSTERAI_SERVER_BASE: &str = "https://lobsterai-server.youdao.com";

const LOBSTERAI_USER_AGENT: &str = "LobsterAI/2026.11.20";

const LOBSTERAI_CLIENT_VERSION: &str = "2026.11.20";

const LOBSTERAI_CLIENT_CAPABILITIES: &str =
    "virtual-models-v1,kimi-k3-agentic-v1,thinking-level-control-v1,upstream-error-details-v1,context-window-selection-v1";

/// 有道龙虾：`GET /api/models/available`（桌面端模型选择器用的同一个接口）。
///
/// 返回的是「模型预设」列表，逐项可能带 `modelId` / `id`；不可用的预设
/// （`accessible == false`）要排除——它们在下拉框里也是灰的。
pub(crate) async fn probe_lobsterai_models(
    client: &reqwest::Client,
    cred: &CredentialEnvelope,
) -> Result<Vec<UpstreamModelOption>, String> {
    let (token_opt, base_opt, _) = extract_token_and_extra(cred);
    let token = token_opt.ok_or_else(|| "ERR_MODEL_CATALOG_MISSING_TOKEN|lobsterai".to_string())?;
    let base = base_opt
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| LOBSTERAI_SERVER_BASE.to_string());
    if let Err(err) = crate::gateway::validate_custom_base_url(
        "lobsterai",
        Some(base.clone()),
        LOBSTERAI_SERVER_BASE.to_string(),
    ) {
        return Err(format!("ERR_MODEL_DISCOVERY_BASE_URL_INVALID|{err}"));
    }
    let resp = client
        .get(format!("{base}/api/models/available"))
        .bearer_auth(&token)
        .header("Accept", "application/json")
        .header("User-Agent", LOBSTERAI_USER_AGENT)
        .header(
            "X-LobsterAI-Client-Capabilities",
            LOBSTERAI_CLIENT_CAPABILITIES,
        )
        .header("X-LobsterAI-Client-Version", LOBSTERAI_CLIENT_VERSION)
        .header("Cache-Control", "no-store")
        .send()
        .await
        .map_err(|e| {
            format!(
                "ERR_MODEL_CATALOG_REQUEST_FAILED|lobsterai / {}",
                e.without_url()
            )
        })?;
    if !resp.status().is_success() {
        return Err(format!(
            "ERR_MODEL_CATALOG_HTTP_LOBSTERAI|{}",
            resp.status()
        ));
    }
    let json: Value = resp.json().await.map_err(|e| {
        format!(
            "ERR_MODEL_CATALOG_PARSE_FAILED|lobsterai / {}",
            e.without_url()
        )
    })?;
    let models = parse_lobsterai_models(&json);
    if models.is_empty() {
        Err("ERR_MODEL_CATALOG_EMPTY_LOBSTERAI".into())
    } else {
        Ok(models)
    }
}

/// 解析龙虾 `/api/models/available`：`{ code: 0, data: [ { modelId|id, displayName|name } ] }`。
pub(crate) fn parse_lobsterai_models(json: &Value) -> Vec<UpstreamModelOption> {
    if json.get("code").and_then(Value::as_i64).unwrap_or(0) != 0 {
        return Vec::new();
    }
    let list = json.get("data").and_then(|d| {
        d.as_array()
            .or_else(|| d.get("list").and_then(Value::as_array))
    });
    let Some(items) = list else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if item.get("accessible").and_then(Value::as_bool) == Some(false)
            || item.get("enabled").and_then(Value::as_bool) == Some(false)
            || item.get("enable").and_then(Value::as_bool) == Some(false)
        {
            continue;
        }
        let id = ["modelId", "id", "model_id", "name"]
            .iter()
            .find_map(|k| item.get(*k).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(id) = id else { continue };
        if is_noise_variant_id(id) || !seen.insert(id.to_string()) {
            continue;
        }
        let display = ["displayName", "display_name", "label", "name"]
            .iter()
            .find_map(|k| item.get(*k).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut opt = normalize_upstream_model("lobsterai", id, display, None, false, "live");
        let (ctx, max_out, tiers) = extract_live_context_limits(item);
        apply_live_context_limits(&mut opt, ctx, max_out, tiers, "live");
        out.push(opt);
    }
    dedup_model_options(out)
}

pub fn probe_models(cred: &CredentialEnvelope) -> ProbeFuture<'_> {
    Box::pin(async move {
        let client = discovery_http_client()?;
        probe_lobsterai_models(&client, cred).await
    })
}
