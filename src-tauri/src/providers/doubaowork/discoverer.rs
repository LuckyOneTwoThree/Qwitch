use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;

use crate::domain::{
    dedup_model_options, normalize_upstream_model, CredentialEnvelope, UpstreamModelOption,
};
use crate::providers::probe::{as_opt_f64, discovery_http_client};
use crate::providers::ProbeFuture;

/// 豆包工作 `brief_list` 动作条查询使用的官方 bot_id
const DOUBAO_BRIEF_LIST_BOT_ID: &str = "7338286299411103781";

fn doubao_label_to_id(label: &str) -> String {
    let text = label.trim();
    if text.is_empty() || text == "自动" {
        return "auto".to_string();
    }
    let replaced = text.replace("豆包", "doubao ").replace("高速", " fast ");
    let mut out = String::with_capacity(replaced.len());
    let mut prev_dash = false;
    for ch in replaced.chars() {
        let lc = ch.to_ascii_lowercase();
        if lc.is_ascii_lowercase() || lc.is_ascii_digit() || lc == '.' {
            out.push(lc);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        let mut h: u32 = 0;
        for ch in text.chars() {
            h = h.wrapping_mul(31).wrapping_add(ch as u32);
        }
        format!("model-{h:x}")
    } else if !trimmed.starts_with(|c: char| c.is_ascii_alphabetic()) {
        format!("model-{trimmed}")
    } else {
        trimmed
    }
}

fn extract_doubao_rate(item: &Value) -> Option<f64> {
    for key in [
        "rate",
        "credit_cost",
        "multiple",
        "price_factor",
        "consumption_rate",
    ] {
        if let Some(v) = as_opt_f64(item.get(key)) {
            if v > 0.0 {
                return Some(v);
            }
        }
    }
    for key in ["tag", "badge", "sub_title", "desc"] {
        if let Some(s) = item.get(key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if let Some(num_part) = trimmed
                .strip_suffix('x')
                .or_else(|| trimmed.strip_suffix('X'))
                .or_else(|| trimmed.strip_suffix('倍'))
            {
                if let Ok(v) = num_part.trim().parse::<f64>() {
                    if v > 0.0 {
                        return Some(v);
                    }
                }
            }
        }
    }
    None
}

/// 豆包推理强度名称 → 统一档位名；未知名称返回 None。
fn doubao_effort_name(raw: &str) -> Option<&'static str> {
    let raw = raw.trim();
    if raw == "低" {
        Some("low")
    } else if raw == "中" {
        Some("medium")
    } else if raw == "高" {
        Some("high")
    } else if raw == "极高" {
        Some("xhigh")
    } else if raw == "最高" {
        Some("max")
    } else {
        None
    }
}

/// 读取模型条目声明的推理档位：返回同序的（统一档位名, 上游 level 文本）。
///
/// 结构见 magpie `doubao.mjs#listOf`：`reasoning_effort_config.option_list[]`
/// 的每项含 `name`（低/中/高/极高/最高）与 `level`（上游真实取值）。
fn extract_doubao_reasoning_levels(item: &Value) -> (Vec<String>, Vec<String>) {
    let Some(opts) = item
        .pointer("/reasoning_effort_config/option_list")
        .and_then(Value::as_array)
    else {
        return (Vec::new(), Vec::new());
    };
    let mut levels = Vec::new();
    let mut ids = Vec::new();
    for opt in opts {
        let Some(name) = opt.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(normalized) = doubao_effort_name(name) else {
            continue;
        };
        let level = match opt.get("level") {
            Some(Value::String(s)) => s.trim().to_string(),
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        };
        if level.is_empty() {
            continue;
        }
        levels.push(normalized.to_string());
        ids.push(level);
    }
    (levels, ids)
}

/// 解析豆包工作 `POST /alice/slot/action_bar_v3/brief_list` 响应。
pub fn parse_doubao_brief_list(json: &Value) -> Vec<UpstreamModelOption> {
    if json.get("code").and_then(Value::as_i64).unwrap_or(0) != 0 {
        return Vec::new();
    }
    let Some(entries) = json.pointer("/data/entry_list").and_then(Value::as_array) else {
        return Vec::new();
    };
    let Some(deep_thinking) = entries
        .iter()
        .find(|e| e.get("action_bar_key").and_then(Value::as_str) == Some("coco_deep_thinking"))
    else {
        return Vec::new();
    };
    let Some(conf) = deep_thinking.pointer("/active_switch_conf/menu_conf_v2") else {
        return Vec::new();
    };
    let modes = conf
        .pointer("/mode_list/item_list")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mode = modes
        .iter()
        .find(|m| {
            m.get("mode_id").and_then(Value::as_str) == Some("3")
                || m.get("mode_id").and_then(Value::as_i64) == Some(3)
        })
        .or_else(|| {
            modes
                .iter()
                .find(|m| m.get("agent_mode").and_then(Value::as_i64) == Some(1))
        })
        .or_else(|| {
            modes.iter().find(|m| {
                let has_office = m
                    .get("conversation_mode_list")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("office")));
                let def = m
                    .get("default_conversation_mode")
                    .and_then(Value::as_str)
                    .unwrap_or("office");
                has_office && def == "office"
            })
        });

    let mut items: Vec<&Value> = mode
        .and_then(|m| m.pointer("/model_list/item_list"))
        .and_then(Value::as_array)
        .map(|arr| arr.iter().collect())
        .unwrap_or_default();

    if items.is_empty() {
        let all = conf
            .pointer("/model_list/item_list")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let support_keys: HashSet<String> = mode
            .and_then(|m| m.get("support_models"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| {
                        m.get("model_item_key").and_then(|v| {
                            v.as_str()
                                .map(str::to_string)
                                .or_else(|| v.as_i64().map(|n| n.to_string()))
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !support_keys.is_empty() {
            items = all
                .iter()
                .filter(|item| {
                    item.get("model_item_key")
                        .and_then(|v| {
                            v.as_str()
                                .map(str::to_string)
                                .or_else(|| v.as_i64().map(|n| n.to_string()))
                        })
                        .is_some_and(|k| support_keys.contains(&k))
                })
                .collect();
        } else if mode.is_none() && modes.is_empty() {
            items = all.iter().collect();
        }
    }

    let mut out = Vec::new();
    for item in items {
        let Some(label) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let wire_key = item
            .get("model_item_key")
            .and_then(|v| {
                v.as_str()
                    .map(|s| s.trim().to_string())
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            })
            .filter(|s| !s.is_empty());
        let slug = doubao_label_to_id(label);
        let rate = extract_doubao_rate(item);
        let mut opt =
            normalize_upstream_model("doubaowork", &slug, Some(label), rate, false, "live");
        if let Some(k) = wire_key {
            opt.vendor_wire_id = k;
        }
        let (levels, level_ids) = extract_doubao_reasoning_levels(item);
        opt.reasoning_levels = levels;
        opt.reasoning_level_ids = level_ids;
        out.push(opt);
    }
    dedup_model_options(out)
}

pub(crate) async fn probe_doubao_work_live_models(
    client: &reqwest::Client,
    cred: &CredentialEnvelope,
) -> Result<Vec<UpstreamModelOption>, String> {
    let cookie = crate::adapter::doubaowork::DoubaoWorkAdapter::extract_cookie_header(cred)?;
    let query = crate::adapter::doubaowork::build_doubao_query_for_cred(cred);
    let url = format!("https://www.doubao.com/alice/slot/action_bar_v3/brief_list?{query}");
    let resp = client
        .post(&url)
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .header("User-Agent", crate::adapter::doubaowork::DOUBAO_USER_AGENT)
        .header("agw-js-conv", "str")
        .header("Origin", "https://www.doubao.com")
        .header("Referer", "https://www.doubao.com/chat/")
        .header("Cookie", cookie)
        .json(&json!({
            "bot_id": DOUBAO_BRIEF_LIST_BOT_ID,
            "language_code": "zh",
        }))
        .send()
        .await
        .map_err(|e| {
            format!(
                "ERR_MODEL_CATALOG_REQUEST_FAILED|doubaowork / {}",
                e.without_url()
            )
        })?;
    if !resp.status().is_success() {
        return Err(format!(
            "ERR_MODEL_CATALOG_HTTP_DOUBAOWORK|{}",
            resp.status()
        ));
    }
    let json: Value = resp.json().await.map_err(|e| {
        format!(
            "ERR_MODEL_CATALOG_PARSE_FAILED|doubaowork / {}",
            e.without_url()
        )
    })?;
    let models = parse_doubao_brief_list(&json);
    if models.is_empty() {
        Err("ERR_MODEL_CATALOG_EMPTY_DOUBAOWORK".into())
    } else {
        Ok(models)
    }
}

/// 豆包工作（DoubaoWork）的模型清单：优先调用实时 `brief_list` 接口，失败时回退 magpie 缓存。
///
/// 豆包工作**没有给第三方用的模型接口**（magpie 也是靠 CDP 驱动桌面端），
/// 但它自己的「工作任务」模型菜单是真实存在的：magpie 的 doubao-work 插件
/// 会把 `brief_list` 的结果缓存到 `magpie-doubao-work/<app>/models.json`。
/// 我们只读这份缓存（不启动、不驱动客户端），拿到的是该账号菜单里真实可选的模型。
pub(crate) fn probe_doubao_work_models() -> Result<Vec<UpstreamModelOption>, String> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let home_dir = PathBuf::from(home);
        roots.push(home_dir.join("Library/Application Support/magpie-doubao-work"));
        roots.push(home_dir.join(".config/magpie-doubao-work"));
    }
    if let Some(roaming) = std::env::var_os("APPDATA") {
        roots.push(PathBuf::from(roaming).join("magpie-doubao-work"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("magpie-doubao-work"));
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    for root in roots {
        for app in ["doubaowork", "doubao"] {
            let p = root.join(app).join("models.json");
            if p.is_file() {
                candidates.push(p);
            }
        }
    }
    if candidates.is_empty() {
        return Err("ERR_DOUBAOWORK_CACHE_MISSING".into());
    }
    // 新缓存优先（文件名固定，按修改时间排序）
    candidates.sort_by_key(|p| {
        std::fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .map(std::cmp::Reverse)
    });
    for path in candidates {
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Some(models) = doubao_models_from_cache(&raw) {
            return Ok(models);
        }
    }
    Err("ERR_DOUBAOWORK_CACHE_INVALID".into())
}

/// 解析 magpie 的 `models.json`：`{ "models": { "<id>": { "label"|"name" } } }`。
pub(crate) fn doubao_models_from_cache(raw: &str) -> Option<Vec<UpstreamModelOption>> {
    let root: Value = serde_json::from_str(raw).ok()?;
    let map = root.get("models")?.as_object()?;
    let mut out = Vec::new();
    for (id, item) in map {
        // 注意：不能用 is_noise_variant_id 过滤——豆包工作的「自动」就是 id `auto`，
        // 是菜单里真实存在的一项，不是噪声变体。
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
        let label = item
            .get("label")
            .and_then(Value::as_str)
            .or_else(|| item.get("name").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut opt = normalize_upstream_model("doubaowork", id, label, None, false, "client");
        if let Some(wire_key) = item
            .get("key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            opt.vendor_wire_id = wire_key.to_string();
        }
        out.push(opt);
    }
    let mut out = dedup_model_options(out);
    if out.is_empty() {
        return None;
    }
    // JSON 对象在 serde 里是 BTreeMap，顺序不稳定；按展示名排序保证列表可复现
    out.sort_by(|a, b| a.display_name.cmp(&b.display_name));
    Some(out)
}

pub fn probe_models(cred: &CredentialEnvelope) -> ProbeFuture<'_> {
    Box::pin(async move {
        let client = discovery_http_client()?;
        match probe_doubao_work_live_models(&client, cred).await {
            Ok(models) => Ok(models),
            Err(live_err) => probe_doubao_work_models().map_err(|_| live_err),
        }
    })
}
