use serde_json::Value;
use std::collections::{HashMap, HashSet};

use crate::domain::{
    apply_live_context_limits, dedup_model_options, normalize_upstream_model, CredentialEnvelope,
    CredentialPayload, UpstreamModelOption,
};
use crate::providers::probe::{
    as_opt_f64, discovery_http_client, extract_live_context_limits, extract_snapshot_file_json,
    extract_snapshot_plain_string, is_noise_variant_id, DECRYPTED_TOKEN_FILE,
};
use crate::providers::ProbeFuture;

/// 各适配器写入 LocalSnapshot 时使用的键名。
/// 必须与 adapter/*.rs 中的常量保持一致，否则本机导入账号一律探测失败。
pub(crate) const WORKBUDDY_AUTH_FILENAME: &str = "workbuddy-desktop.info";

pub(crate) const WORKBUDDY_AI_AUTH_FILENAME: &str = "workbuddy-desktop-ai.info";

pub(crate) const WORKBUDDY_SESSION_FILENAME: &str = "session.json";

/// WorkBuddy 上游版本号（与 gateway 实际发起的请求保持一致）。
/// 网关侧已升级到 5.9.3，探测侧停留在 5.5.6 会被服务端版本门控拒绝。
pub(crate) const WORKBUDDY_USER_AGENT: &str = "WorkBuddy/5.9.3 WorkBuddy/5.9.3 CLI/2.165.0";

/// WorkBuddy 探测所需参数。
#[derive(Debug, Clone)]
pub(crate) struct WorkBuddyProbeParams {
    pub(crate) endpoint: String,
    pub(crate) token: String,
    pub(crate) uid: String,
    pub(crate) domain: Option<String>,
    pub(crate) enterprise_id: Option<String>,
}

/// 解析 WorkBuddy `/v3/config` 真实响应中的可用模型列表。
///
/// 历史实现只要在 `data.agents` 中命中名为 `cli` 的 agent，就**只输出该 agent
/// 的模型**并丢弃 `data.models` 中的其余条目 —— 服务端按 agent 维度下发模型时，
/// `data.models` 往往包含其它 agent/端（web、ide 等）之外的完整目录，于是实时
/// 探测结果天然少于静态兜底。现改为：**合并 `data.models` 全量条目**，并把
/// `cli` agent 声明的模型排到最前（CLI 场景优先），不再丢弃任何条目。
pub fn parse_workbuddy_v3_config(body: &Value) -> Vec<UpstreamModelOption> {
    parse_workbuddy_v3_config_for("workbuddy", body)
}

fn parse_workbuddy_credits_rate(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix('x')
        .or_else(|| trimmed.strip_prefix('X'))
        .unwrap_or(trimmed);
    rest.split_whitespace()
        .next()
        .and_then(|token| token.parse::<f64>().ok())
}

pub fn parse_workbuddy_v3_config_for(tool_id: &str, body: &Value) -> Vec<UpstreamModelOption> {
    let data = body.get("data").unwrap_or(body);
    let mut cli_model_ids: Vec<String> = Vec::new();
    let mut fallback_agent_ids: Vec<String> = Vec::new();
    if let Some(agents) = data.get("agents").and_then(|v| v.as_array()) {
        for ag in agents {
            let name = ag.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let Some(arr) = ag.get("models").and_then(|v| v.as_array()) else {
                continue;
            };
            let ids: Vec<String> = arr
                .iter()
                .filter_map(|v| {
                    v.as_str()
                        .map(ToOwned::to_owned)
                        .or_else(|| v.get("id").and_then(|x| x.as_str()).map(ToOwned::to_owned))
                })
                .collect();
            if ids.is_empty() {
                continue;
            }
            if name.eq_ignore_ascii_case("cli") {
                cli_model_ids.extend(ids);
            } else {
                fallback_agent_ids.extend(ids);
            }
        }
    }

    let mut details_by_id: HashMap<String, &Value> = HashMap::new();
    let mut ordered_models: Vec<(String, Option<&Value>)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // 先收全量 `data.models`（数组或对象两种形态都支持）
    match data.get("models") {
        Some(Value::Array(arr)) => {
            for item in arr {
                if let Some(id) = item
                    .get("id")
                    .or_else(|| item.get("modelId"))
                    .and_then(|v| v.as_str())
                {
                    details_by_id.insert(id.to_string(), item);
                    if seen.insert(id.to_string()) {
                        ordered_models.push((id.to_string(), Some(item)));
                    }
                }
            }
        }
        Some(Value::Object(map)) => {
            for (k, item) in map {
                details_by_id.insert(k.clone(), item);
                if seen.insert(k.clone()) {
                    ordered_models.push((k.clone(), Some(item)));
                }
            }
        }
        _ => {}
    }

    // CLI agent 声明的模型排前（CLI 场景优先），已存在的不重复插入
    let mut ordered: Vec<(String, Option<&Value>)> = Vec::with_capacity(ordered_models.len());
    let mut ordered_seen: HashSet<String> = HashSet::new();
    for id in cli_model_ids.iter().chain(fallback_agent_ids.iter()) {
        if ordered_seen.insert(id.clone()) {
            let detail = details_by_id.get(id).copied();
            ordered.push((id.clone(), detail));
        }
    }
    for (id, detail) in ordered_models {
        if ordered_seen.insert(id.clone()) {
            ordered.push((id, detail));
        }
    }

    let mut out = Vec::new();
    for (raw_id, detail_opt) in ordered {
        let trimmed_id = raw_id.trim();
        if is_noise_variant_id(trimmed_id) {
            continue;
        }
        let enabled = detail_opt
            .and_then(|d| d.get("enabled").or_else(|| d.get("enable")))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        if !enabled {
            continue;
        }
        let kind = detail_opt
            .and_then(|d| d.get("type"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .map(str::to_ascii_lowercase);
        if matches!(
            kind.as_deref(),
            Some("image" | "video" | "audio" | "speech" | "embedding")
        ) {
            continue;
        }
        let display = detail_opt.and_then(|d| {
            d.get("name")
                .or_else(|| d.get("displayName"))
                .or_else(|| d.get("modelName"))
                .and_then(|v| v.as_str())
        });
        let rate = detail_opt.and_then(|d| {
            as_opt_f64(
                d.get("rate")
                    .or_else(|| d.get("creditRate"))
                    .or_else(|| d.get("multiplier"))
                    .or_else(|| d.get("priceFactor")),
            )
            .or_else(|| {
                // 国际版 `/v3/config` 用 `"credits": "x0.15"` / `"x1.33 credits"` 表示倍率。
                (tool_id == "workbuddy_ai")
                    .then(|| {
                        d.get("credits")
                            .and_then(|v| v.as_str())
                            .and_then(parse_workbuddy_credits_rate)
                    })
                    .flatten()
            })
        });
        let is_free = detail_opt
            .and_then(|d| d.get("free").or_else(|| d.get("isFree")))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || rate.is_some_and(|r| r == 0.0 && raw_id.contains("free"));
        let mut opt = normalize_upstream_model(tool_id, &raw_id, display, rate, is_free, "live");
        if let Some(detail) = detail_opt {
            let (ctx, max_out, tiers) = extract_live_context_limits(detail);
            apply_live_context_limits(&mut opt, ctx, max_out, tiers, "live");
        }
        out.push(opt);
    }

    dedup_model_options(out)
}

/// WorkBuddy 探测所需参数：`(endpoint, token, uid, domain, enterprise_id)`。
///
/// 历史实现只认 `session.json`，而适配器实际写入的是 `workbuddy-desktop.info`，
/// 导致**所有本机导入的 WorkBuddy 账号**探测必然返回 `None`。
/// 现按适配器的真实键名读取，并用 `decrypted_token.txt`（适配器解密后落盘）
/// 作为 token 来源（`auth.accessToken` 在磁盘上是 sym-v1 密文对象，不可直读）。
pub(crate) fn extract_workbuddy_probe_params(
    cred: &CredentialEnvelope,
) -> Option<WorkBuddyProbeParams> {
    let tool_id = cred.tool_id.as_str();
    let is_ai = tool_id == "workbuddy_ai";
    let auth_filename = if is_ai {
        WORKBUDDY_AI_AUTH_FILENAME
    } else {
        WORKBUDDY_AUTH_FILENAME
    };
    let default_endpoint = if is_ai {
        "https://www.workbuddy.ai"
    } else {
        "https://copilot.tencent.com"
    };
    match &cred.payload {
        CredentialPayload::Token {
            access_token,
            extra,
            ..
        } => {
            if access_token.trim().is_empty() {
                return None;
            }
            let base = extra
                .get("endpoint")
                .or_else(|| extra.get("base_url"))
                .or_else(|| extra.get("domain"))
                .filter(|s| s.starts_with("http"))
                .cloned()
                .unwrap_or_else(|| default_endpoint.to_string());
            let domain = extra
                .get("domain")
                .cloned()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| is_ai.then(|| "www.workbuddy.ai".to_string()));
            let enterprise_id = extra
                .get("enterprise_id")
                .cloned()
                .filter(|s| !s.trim().is_empty());
            Some(WorkBuddyProbeParams {
                endpoint: base.trim_end_matches('/').to_string(),
                token: access_token.clone(),
                uid: cred.uid.clone(),
                domain,
                enterprise_id,
            })
        }
        CredentialPayload::LocalSnapshot { files } => {
            let sess = extract_snapshot_file_json(files, auth_filename)
                .or_else(|| extract_snapshot_file_json(files, WORKBUDDY_AUTH_FILENAME))
                .or_else(|| extract_snapshot_file_json(files, WORKBUDDY_SESSION_FILENAME));
            let token =
                extract_snapshot_plain_string(files, DECRYPTED_TOKEN_FILE).or_else(|| {
                    sess.as_ref()
                        .and_then(|s| s.pointer("/auth/accessToken"))
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned)
                })?;
            if token.trim().is_empty() {
                return None;
            }
            let base = sess
                .as_ref()
                .and_then(|s| s.pointer("/auth/endpoint"))
                .and_then(|v| v.as_str())
                .filter(|s| s.starts_with("http"))
                .unwrap_or(default_endpoint)
                .trim_end_matches('/')
                .to_string();
            let uid = sess
                .as_ref()
                .and_then(|s| s.pointer("/account/uid"))
                .and_then(|v| v.as_str())
                .unwrap_or(&cred.uid)
                .to_string();
            let domain = sess
                .as_ref()
                .and_then(|s| s.pointer("/auth/domain"))
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned)
                .or_else(|| is_ai.then(|| "www.workbuddy.ai".to_string()));
            let enterprise_id = sess
                .as_ref()
                .and_then(|s| s.pointer("/account/enterpriseId"))
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned)
                .filter(|s| !s.trim().is_empty());
            Some(WorkBuddyProbeParams {
                endpoint: base,
                token,
                uid,
                domain,
                enterprise_id,
            })
        }
        CredentialPayload::Cookies { .. } => None,
    }
}

pub(crate) async fn probe_workbuddy_models(
    cred: &CredentialEnvelope,
) -> Result<Vec<UpstreamModelOption>, String> {
    let client = discovery_http_client()?;
    let tool_id = if cred.tool_id == "workbuddy_ai" {
        "workbuddy_ai"
    } else {
        "workbuddy"
    };
    let params = extract_workbuddy_probe_params(cred)
        .ok_or_else(|| format!("ERR_MODEL_CATALOG_MISSING_TOKEN|{tool_id}"))?;
    let base = params.endpoint;
    let token = params.token;
    let uid = params.uid;
    let domain = params.domain;
    let enterprise_id = params.enterprise_id;
    let url = format!("{base}/v3/config");
    let mut req = client
        .get(&url)
        .bearer_auth(&token)
        .header("Accept", "application/json")
        .header("X-Product", "SaaS")
        .header("X-IDE-Type", "WorkBuddy")
        .header("X-IDE-Name", "WorkBuddy")
        .header("X-IDE-Version", "5.9.3")
        .header("User-Agent", WORKBUDDY_USER_AGENT)
        .header("X-Requested-With", "XMLHttpRequest");
    if !uid.trim().is_empty() && !CredentialEnvelope::is_fallback_uid(&uid) {
        req = req.header("X-User-Id", uid);
    }
    if let Some(dom) = domain.filter(|s| !s.trim().is_empty()) {
        req = req.header("X-Domain", dom);
    }
    // 企业版账号必须携带企业/租户标识，否则拿不到企业模型或直接被拒
    if let Some(eid) = enterprise_id.filter(|s| !s.trim().is_empty()) {
        req = req.header("X-Enterprise-Id", eid.clone());
        req = req.header("X-Tenant-Id", eid);
    }
    let resp = req.send().await.map_err(|e| {
        format!(
            "ERR_MODEL_CATALOG_REQUEST_FAILED|{tool_id} / {}",
            e.without_url()
        )
    })?;
    if !resp.status().is_success() {
        return Err(format!(
            "ERR_MODEL_CATALOG_HTTP_WORKBUDDY|{}",
            resp.status()
        ));
    }
    let json: Value = resp.json().await.map_err(|e| {
        format!(
            "ERR_MODEL_CATALOG_PARSE_FAILED|{tool_id} / {}",
            e.without_url()
        )
    })?;
    let parsed = parse_workbuddy_v3_config_for(tool_id, &json);
    if parsed.is_empty() {
        Err("ERR_MODEL_CATALOG_EMPTY_WORKBUDDY".into())
    } else {
        Ok(parsed)
    }
}

pub fn probe_models(cred: &CredentialEnvelope) -> ProbeFuture<'_> {
    Box::pin(probe_workbuddy_models(cred))
}
