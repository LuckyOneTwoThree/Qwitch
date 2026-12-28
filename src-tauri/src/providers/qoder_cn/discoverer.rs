use serde_json::Value;
use std::collections::HashSet;

use crate::domain::{
    apply_live_context_limits, dedup_model_options, normalize_upstream_model, CredentialEnvelope,
    UpstreamModelOption,
};
use crate::providers::probe::{
    as_opt_f64, discovery_http_client, extract_live_context_limits, extract_token_and_extra,
    is_noise_variant_id,
};
use crate::providers::ProbeFuture;

/// 解析 Qoder CN `/algo/api/v2/model/list?Encode=1` 真实响应。
///
/// 历史实现只遍历 `["app", "chat"]` 两个写死的场景桶，`code` / `agent` / `quest` /
/// `cli` 等桶里的模型全部被丢弃。现改为遍历 `data` 下**所有**值为数组的场景桶。
pub fn parse_qoder_model_list(body: &Value) -> Vec<UpstreamModelOption> {
    if body.get("success").and_then(Value::as_bool) == Some(false)
        || body
            .get("code")
            .and_then(Value::as_i64)
            .is_some_and(|c| c != 0)
    {
        return Vec::new();
    }
    let listing = body.get("data").unwrap_or(body);
    let mut combined: Vec<&Value> = Vec::new();
    let mut seen_keys = HashSet::new();

    // `data` 既可能是「场景名 -> 模型数组」的对象，也可能直接是模型数组。
    let mut scenes: Vec<(&str, &Value)> = Vec::new();
    match listing {
        Value::Object(map) => {
            for (scene, value) in map {
                if value.is_array() {
                    scenes.push((scene.as_str(), value));
                }
            }
        }
        Value::Array(arr) => {
            scenes.push(("", listing));
            let _ = arr;
        }
        _ => {}
    }

    // 场景顺序决定模型展示顺序：优先「对话/应用」场景（用户日常主用），
    // 其次编码场景，最后是 agent / quest 等附加场景。
    // 不排序的话 serde_json 的 BTreeMap 会按字母序把 `agent` 排在 `chat` 前面，
    // 导致对话主力模型被挤到列表末尾。
    scenes.sort_by_key(|(scene, _)| match *scene {
        "chat" => 0,
        "app" => 1,
        "code" => 2,
        "agent" => 3,
        "cli" => 4,
        "quest" => 5,
        _ => 6,
    });

    for (_scene, arr) in scenes {
        let Some(items) = arr.as_array() else {
            continue;
        };
        for item in items {
            let enabled = item.get("enable").and_then(|v| v.as_bool()).unwrap_or(true);
            if !enabled {
                continue;
            }
            let Some(key) = item.get("key").and_then(|v| v.as_str()).map(str::trim) else {
                continue;
            };
            if is_noise_variant_id(key) {
                continue;
            }
            if seen_keys.insert(key.to_string()) {
                combined.push(item);
            }
        }
    }

    let mut out = Vec::new();
    for item in combined {
        let Some(key) = item.get("key").and_then(|v| v.as_str()).map(str::trim) else {
            continue;
        };
        let display = item.get("display_name").and_then(|v| v.as_str());
        let price = as_opt_f64(item.get("price_factor").or_else(|| item.get("priceFactor")));
        let promo = item.get("promotion").or_else(|| item.get("prommotion"));
        let promo_active = promo
            .and_then(|p| p.get("active"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let promo_before = promo.and_then(|p| {
            as_opt_f64(
                p.get("before_promotion_price_factor")
                    .or_else(|| p.get("beforePromotionPriceFactor")),
            )
        });
        let is_free = match price {
            Some(0.0) => !(promo_active && promo_before.is_some_and(|b| b > 0.0)),
            Some(_) => false,
            None => item
                .get("is_free")
                .or_else(|| item.get("isFree"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        };
        let mut opt = normalize_upstream_model("qoder_cn", key, display, price, is_free, "live");
        let (ctx, max_out, tiers) = extract_live_context_limits(item);
        apply_live_context_limits(&mut opt, ctx, max_out, tiers, "live");
        out.push(opt);
    }

    dedup_model_options(out)
}

pub(crate) async fn probe_qoder_cn_models(
    cred: &CredentialEnvelope,
) -> Result<Vec<UpstreamModelOption>, String> {
    let client = discovery_http_client()?;
    let (token_opt, _, mid_opt) = extract_token_and_extra(cred);
    let token = token_opt.ok_or_else(|| "ERR_MODEL_CATALOG_MISSING_TOKEN|qoder".to_string())?;
    let url = "https://gateway.qoder.com.cn/algo/api/v2/model/list?Encode=1";
    let machine_id = mid_opt.unwrap_or_default();
    let mut req = client.get(url);
    if let Ok(cosy_hdrs) = crate::adapter::qoder_cosy::cosy_headers(
        url,
        &cred.uid,
        cred.display_name.as_deref().unwrap_or(""),
        cred.display_email.as_deref().unwrap_or(""),
        &token,
        &machine_id,
        "",
        false,
        None,
        None,
    ) {
        for (k, v) in cosy_hdrs {
            req = req.header(k, v);
        }
    } else {
        req = req
            .bearer_auth(&token)
            .header("Accept", "application/json")
            .header("User-Agent", "Qoder/claim")
            .header("Cosy-ClientType", "10");
        if !machine_id.trim().is_empty() {
            req = req.header("Cosy-MachineId", machine_id);
        }
    }
    let resp = req.send().await.map_err(|e| {
        format!(
            "ERR_MODEL_CATALOG_REQUEST_FAILED|qoder / {}",
            e.without_url()
        )
    })?;
    if !resp.status().is_success() {
        return Err(format!("ERR_MODEL_CATALOG_HTTP_QODER|{}", resp.status()));
    }
    let json: Value = resp
        .json()
        .await
        .map_err(|e| format!("ERR_MODEL_CATALOG_PARSE_FAILED|qoder / {}", e.without_url()))?;
    let parsed = parse_qoder_model_list(&json);
    if parsed.is_empty() {
        Err("ERR_MODEL_CATALOG_EMPTY_QODER".into())
    } else {
        Ok(parsed)
    }
}

pub fn probe_models(cred: &CredentialEnvelope) -> ProbeFuture<'_> {
    Box::pin(probe_qoder_cn_models(cred))
}
