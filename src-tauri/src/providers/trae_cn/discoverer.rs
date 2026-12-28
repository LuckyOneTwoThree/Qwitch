use serde_json::{json, Map, Value};
use std::collections::HashMap;

use crate::domain::{
    apply_live_context_limits, dedup_model_options, normalize_upstream_model, CredentialEnvelope,
    CredentialPayload, UpstreamModelOption,
};
use crate::providers::probe::{
    as_opt_f64, discovery_http_client, extract_live_context_limits, extract_snapshot_file_json,
    extract_token_and_extra, has_distinct_tiers, is_noise_variant_id,
};
use crate::providers::ProbeFuture;

const TRAE_DEVICE_KEY: &str = "trae_device.json";

/// Trae CN 客户端版本号（与 adapter 中的 DEFAULT_TRAE_APP_VERSION 对齐）。
const TRAE_APP_VERSION: &str = "3.4.22";

const TRAE_SOLO_CLIENT_VERSION: &str = "0.1.69";

const TRAE_SOLO_CLIENT_VERSION_CODE: &str = "20260917";

const TRAE_APP_ID: &str = "6eefa01c-1036-4c7e-9ca5-d891f63bfcd8";

const TRAE_CHAT_FUNCTIONS: &[&str] = &[
    "chat_v3",
    "solo_work_lite",
    "solo_agent",
    "solo_agent_lite",
    "solo_coder",
];

/// 解析 Trae `reasoning_effort_config.options` 中本网关认识的档位（上游拼写）。
/// 条目没有该配置或全部是未知档位时返回空，表示「不发 reasoning_effort，用上游默认」。
fn extract_trae_reasoning_levels(obj: &Map<String, Value>) -> Vec<String> {
    let Some(options) = obj
        .get("reasoning_effort_config")
        .and_then(|cfg| cfg.get("options"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut levels: Vec<String> = Vec::new();
    for option in options {
        let Some(name) = option.as_str().map(str::trim) else {
            continue;
        };
        let understood = matches!(name, "light" | "medium" | "high" | "extra_high" | "max");
        if understood && !levels.iter().any(|existing| existing == name) {
            levels.push(name.to_string());
        }
    }
    levels
}

/// 从 Trae `model_detail_list` 中提取指定后缀（`__dev` / `__max`）的 `(model_name, max_tokens)`。
fn extract_trae_detail_limit(
    obj: &Map<String, Value>,
    suffix: &str,
) -> Option<(String, Option<u64>)> {
    let list = obj.get("model_detail_list")?.as_array()?;
    for item in list {
        let Some(name) = item
            .get("model_name")
            .or_else(|| item.get("config_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if name.to_ascii_lowercase().ends_with(suffix) {
            let max_out = [
                item.get("max_tokens"),
                item.get("max_output_tokens"),
                item.get("maxTokens"),
            ]
            .into_iter()
            .flatten()
            .find_map(|v| v.as_u64().filter(|&n| n > 0));
            return Some((name.to_string(), max_out));
        }
    }
    None
}

fn parse_trae_consumption_rate(obj: &Map<String, Value>) -> Option<f64> {
    if let Some(raw_cfg) = obj.get("display_contact_config") {
        let owned_cfg: Option<Value> = match raw_cfg {
            Value::String(s) => serde_json::from_str::<Value>(s.trim()).ok(),
            Value::Object(_) => Some(raw_cfg.clone()),
            _ => None,
        };
        if let Some(cfg) = owned_cfg.as_ref().filter(|v| v.is_object()) {
            if cfg
                .pointer("/discount/enable")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                if let Some(rate) = as_opt_f64(cfg.pointer("/discount/data/consumption_rate")) {
                    return Some(rate);
                }
            }
            if cfg
                .pointer("/consumption_rate/enable")
                .and_then(Value::as_bool)
                != Some(false)
            {
                if let Some(rate) = as_opt_f64(cfg.pointer("/consumption_rate/data/rate")) {
                    return Some(rate);
                }
            }
        }
    }
    as_opt_f64(
        obj.get("rate")
            .or_else(|| obj.get("price_factor"))
            .or_else(|| obj.get("credit_cost")),
    )
}

fn push_trae_config_entry(obj: &Map<String, Value>, out: &mut Vec<UpstreamModelOption>) {
    let Some(raw_id) = obj
        .get("config_name")
        .or_else(|| obj.get("model_name"))
        .or_else(|| obj.get("model"))
        .or_else(|| obj.get("id"))
        .or_else(|| obj.get("name"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    if raw_id.contains(' ') || is_noise_variant_id(raw_id) {
        return;
    }
    if let Some(usage) = obj
        .get("usage")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if usage != "chat_completion" {
            return;
        }
    }
    if obj.get("config_switch").and_then(Value::as_bool) == Some(false)
        || obj.get("status").and_then(Value::as_bool) == Some(false)
        || obj.get("is_invisible_to_user").and_then(Value::as_bool) == Some(true)
    {
        return;
    }
    let enabled = obj
        .get("enabled")
        .or_else(|| obj.get("enable"))
        .or_else(|| obj.get("available"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if !enabled {
        return;
    }
    let is_enterprise = obj.get("config_source").and_then(Value::as_i64) == Some(2);
    if !is_enterprise {
        let is_custom = obj.get("is_custom_model").and_then(Value::as_bool) == Some(true)
            || obj
                .get("display_config")
                .and_then(|d| d.get("is_custom_model"))
                .and_then(Value::as_bool)
                == Some(true);
        if is_custom || raw_id.to_ascii_lowercase().starts_with("custom_model") {
            return;
        }
    }

    let display = obj
        .get("display_name")
        .or_else(|| obj.get("displayName"))
        .or_else(|| {
            obj.get("display_config")
                .and_then(|d| d.get("display_name"))
        })
        .or_else(|| obj.get("name"))
        .and_then(Value::as_str);
    let rate = parse_trae_consumption_rate(obj);
    let is_free = obj
        .get("free")
        .or_else(|| obj.get("is_free"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut opt = normalize_upstream_model("trae_cn", raw_id, display, rate, is_free, "live");
    opt.reasoning_levels = extract_trae_reasoning_levels(obj);
    let obj_val = Value::Object(obj.clone());
    let (ctx, max_out, tiers) = extract_live_context_limits(&obj_val);
    apply_live_context_limits(&mut opt, ctx, max_out, tiers, "live");

    let dev_detail = extract_trae_detail_limit(obj, "__dev");
    let max_detail = extract_trae_detail_limit(obj, "__max");
    if let Some((dev_name, dev_max_out)) = dev_detail {
        opt.upstream_model_name = Some(dev_name);
        if let Some(m) = dev_max_out {
            opt.max_output_tokens = Some(m);
        }
        if let (Some(c), Some(o)) = (opt.context_window, opt.max_output_tokens) {
            if o > c {
                opt.max_output_tokens = None;
            }
        }
    }

    let dev_ctx = opt
        .context_window_tiers
        .iter()
        .find(|t| t.key == "dev")
        .map(|t| t.tokens)
        .or(opt.context_window)
        .unwrap_or(0);
    let max_ctx = opt
        .context_window_tiers
        .iter()
        .find(|t| t.key == "max")
        .map(|t| t.tokens)
        .unwrap_or(0);

    if !has_distinct_tiers(&opt.context_window_tiers) {
        opt.context_window_tiers.clear();
    }

    if let Some((max_name, max_out_limit)) = max_detail {
        if max_ctx > dev_ctx && max_ctx > 0 {
            opt.context_window_tiers.clear();
            let mut max_opt = opt.clone();
            max_opt.id = format!("{}@max", opt.id);
            max_opt.display_name = format!("{} (MAX)", opt.display_name);
            max_opt.upstream_model_name = Some(max_name);
            max_opt.context_window = Some(max_ctx);
            max_opt.max_output_tokens = max_out_limit.or(opt.max_output_tokens);
            if let (Some(c), Some(o)) = (max_opt.context_window, max_opt.max_output_tokens) {
                if o > c {
                    max_opt.max_output_tokens = None;
                }
            }
            max_opt.context_window_tiers.clear();
            max_opt.context_source = Some("live".to_string());
            out.push(opt);
            out.push(max_opt);
            return;
        }
    }

    out.push(opt);
}

/// 解析 Trae CN `/api/ide/v1/batch_get_detail_param` 与 `/get_detail_param` 响应。
///
/// 仅读取 `function_configs[].config_info_list[]` 或顶层 `config_info_list[]`，
/// 与 Trae IDE 客户端模型选择器对齐（不递归进入 `model_detail_list`，
/// 并剔除 `is_invisible_to_user`、非 `chat_completion`、已停用及个人自定义槽位）。
pub fn parse_trae_detail_param(body: &Value) -> Vec<UpstreamModelOption> {
    let mut raw = Vec::new();
    let collect_list = |arr: &[Value], raw: &mut Vec<UpstreamModelOption>| {
        for item in arr {
            if let Some(obj) = item.as_object() {
                push_trae_config_entry(obj, raw);
            }
        }
    };
    for groups in [
        body.get("function_configs").and_then(Value::as_array),
        body.pointer("/data/function_configs")
            .and_then(Value::as_array),
    ]
    .into_iter()
    .flatten()
    {
        for group in groups {
            if let Some(list) = group.get("config_info_list").and_then(Value::as_array) {
                collect_list(list, &mut raw);
            }
        }
    }
    for list in [
        body.get("config_info_list").and_then(Value::as_array),
        body.pointer("/data/config_info_list")
            .and_then(Value::as_array),
    ]
    .into_iter()
    .flatten()
    {
        collect_list(list, &mut raw);
    }
    dedup_model_options(raw)
}

/// Trae 账号级设备身份（`trae_device.json`），用于补齐服务端版本门控所需的设备头。
fn extract_trae_device_headers(files: &HashMap<String, String>) -> Vec<(&'static str, String)> {
    let Some(dev) = extract_snapshot_file_json(files, TRAE_DEVICE_KEY) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut push = |name: &'static str, value: Option<&Value>| {
        if let Some(v) = value
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push((name, v.to_string()));
        }
    };
    push("x-device-id", dev.get("device_id"));
    push("x-device-brand", dev.get("device_brand"));
    push("x-device-type", dev.get("device_type"));
    push("x-os-version", dev.get("os_version"));
    push("x-app-version", dev.get("app_version"));
    out
}

pub(crate) async fn probe_trae_cn_models(
    cred: &CredentialEnvelope,
) -> Result<Vec<UpstreamModelOption>, String> {
    let client = discovery_http_client()?;
    let (token_opt, _, _) = extract_token_and_extra(cred);
    let token = token_opt.ok_or_else(|| "ERR_MODEL_CATALOG_MISSING_TOKEN|trae_cn".to_string())?;
    let device_headers = if let CredentialPayload::LocalSnapshot { files } = &cred.payload {
        extract_trae_device_headers(files)
    } else {
        Vec::new()
    };
    let build_trae_req = |url: &str| {
        let mut req = client
            .post(url)
            .header("Authorization", format!("Cloud-IDE-JWT {token}"))
            .header("X-Cloudide-Token", &token)
            .header("x-ide-token", &token)
            .header("x-uid", &cred.uid)
            .header("x-app-id", TRAE_APP_ID)
            .header("x-request-id", uuid::Uuid::new_v4().to_string())
            .header("x-app-version", TRAE_SOLO_CLIENT_VERSION)
            .header("x-app-version-code", TRAE_SOLO_CLIENT_VERSION_CODE)
            .header("x-ide-version", TRAE_SOLO_CLIENT_VERSION)
            .header("x-ide-version-code", TRAE_SOLO_CLIENT_VERSION_CODE)
            .header("x-ide-version-type", "stable")
            .header("Accept", "application/json")
            .header("X-User-Region", "CN");
        for (name, value) in &device_headers {
            if name.eq_ignore_ascii_case("x-app-version")
                || name.eq_ignore_ascii_case("x-app-version-code")
                || name.eq_ignore_ascii_case("x-ide-version")
                || name.eq_ignore_ascii_case("x-ide-version-code")
                || name.eq_ignore_ascii_case("x-app-id")
                || name.eq_ignore_ascii_case("x-uid")
                || name.eq_ignore_ascii_case("x-request-id")
            {
                continue;
            }
            req = req.header(*name, value);
        }
        req
    };

    let batch_url = "https://trae-api-cn.mchost.guru/api/ide/v1/batch_get_detail_param";
    let batch_resp = build_trae_req(batch_url)
        .json(&json!({
            "functions": TRAE_CHAT_FUNCTIONS,
            "agent_type": "",
            "current_config_info": { "config_name": "", "is_custom_model": false },
            "mode_type": 0,
            "access_type": 0,
            "ab_force_vids": "",
            "ab_autotest_advanced_mode": 0,
            "show_custom_model": true
        }))
        .send()
        .await
        .map_err(|e| {
            format!(
                "ERR_MODEL_CATALOG_REQUEST_FAILED|trae_cn / {}",
                e.without_url()
            )
        })?;
    let batch_status = batch_resp.status();
    let mut parsed = if batch_status.is_success() {
        let json: Value = batch_resp.json().await.map_err(|e| {
            format!(
                "ERR_MODEL_CATALOG_PARSE_FAILED|trae_cn / {}",
                e.without_url()
            )
        })?;
        parse_trae_detail_param(&json)
    } else {
        Vec::new()
    };

    // batch_get_detail_param 无结果时，按 Magpie 同款方式逐个拉取 get_detail_param
    if parsed.is_empty() {
        let single_url = "https://trae-api-cn.mchost.guru/api/ide/v1/get_detail_param";
        let mut combined = Vec::new();
        for func_name in TRAE_CHAT_FUNCTIONS {
            let Ok(resp) = build_trae_req(single_url)
                .json(&json!({
                    "function": func_name,
                    "config_names": Value::Null,
                    "need_prompt": false,
                    "current_config_info": Value::Null,
                    "poly_prompt": true,
                    "mode_type": Value::Null,
                    "agent_type": Value::Null
                }))
                .send()
                .await
            else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            if let Ok(json) = resp.json::<Value>().await {
                combined.extend(parse_trae_detail_param(&json));
            }
        }
        parsed = dedup_model_options(combined);
    }

    if parsed.is_empty() {
        if !batch_status.is_success() {
            return Err(format!("ERR_MODEL_CATALOG_HTTP_TRAE_CN|{batch_status}"));
        }
        Err("ERR_MODEL_CATALOG_EMPTY_TRAE_CN".into())
    } else {
        let _ = TRAE_APP_VERSION;
        Ok(parsed)
    }
}

pub fn probe_models(cred: &CredentialEnvelope) -> ProbeFuture<'_> {
    Box::pin(probe_trae_cn_models(cred))
}
