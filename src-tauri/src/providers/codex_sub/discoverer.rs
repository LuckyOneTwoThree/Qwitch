use reqwest::header::{ACCEPT, AUTHORIZATION, USER_AGENT};
use serde_json::Value;

use crate::adapter::common::shared_http_client;
use crate::domain::{CredentialEnvelope, CredentialPayload, UpstreamModelOption};
use crate::providers::ProbeFuture;

const CODEX_MODELS_URL: &str =
    "https://chatgpt.com/backend-api/codex/models?client_version=0.104.0";
const CODEX_USER_AGENT: &str = "codex_cli_rs/0.104.0";

pub fn parse_codex_models_json(val: &Value, source: &str) -> Vec<UpstreamModelOption> {
    let arr = val
        .get("models")
        .or_else(|| val.get("data"))
        .and_then(Value::as_array);
    let Some(arr) = arr else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        if item.get("visibility").and_then(Value::as_str) == Some("hide") {
            continue;
        }
        if item.get("supported_in_api").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let Some(slug) = item
            .get("slug")
            .or_else(|| item.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let display_name = item
            .get("display_name")
            .or_else(|| item.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut opt = crate::domain::pools::normalize_upstream_model(
            "codex_sub",
            slug,
            display_name,
            None,
            false,
            source,
        );
        if let Some(ctx) = item.get("context_window").and_then(Value::as_u64) {
            opt.context_window = Some(ctx);
        }
        out.push(opt);
    }
    out
}

fn read_local_models_cache() -> Vec<UpstreamModelOption> {
    let path = crate::providers::codex_sub::paths::codex_home_dir().join("models_cache.json");
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    parse_codex_models_json(&val, "client")
}

pub fn probe_models(cred: &CredentialEnvelope) -> ProbeFuture<'_> {
    Box::pin(async move {
        let (access_token, account_id) = match &cred.payload {
            CredentialPayload::Token {
                access_token,
                extra,
                ..
            } => (
                access_token.trim().to_string(),
                extra
                    .get("chatgpt_account_id")
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
            ),
            _ => {
                let cached = read_local_models_cache();
                if !cached.is_empty() {
                    return Ok(cached);
                }
                return Err("Codex credential is not a token".to_string());
            }
        };

        let last_err;
        if !access_token.is_empty() {
            let client = shared_http_client();
            let mut req = client
                .get(CODEX_MODELS_URL)
                .header(AUTHORIZATION, format!("Bearer {access_token}"))
                .header(ACCEPT, "application/json")
                .header(USER_AGENT, CODEX_USER_AGENT);
            if let Some(acc_id) = account_id {
                req = req.header("ChatGPT-Account-Id", acc_id);
            }
            match req.send().await {
                Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
                    Ok(val) => {
                        let parsed = parse_codex_models_json(&val, "live");
                        if !parsed.is_empty() {
                            return Ok(parsed);
                        }
                        last_err = Some("Codex models catalog returned empty".to_string());
                    }
                    Err(e) => {
                        last_err = Some(format!("Codex models decode failed: {e}"));
                    }
                },
                Ok(resp) => {
                    last_err = Some(format!("Codex models HTTP {}", resp.status().as_u16()));
                }
                Err(e) => {
                    last_err = Some(format!("Codex models request failed: {e}"));
                }
            }
        } else {
            last_err = Some("Codex access token missing".to_string());
        }

        let cached = read_local_models_cache();
        if !cached.is_empty() {
            return Ok(cached);
        }

        Err(last_err.unwrap_or_else(|| "Codex models discovery failed".to_string()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_codex_models_filters_hidden_and_unsupported() {
        let val = json!({
            "models": [
                {
                    "slug": "gpt-5.4",
                    "display_name": "gpt-5.4",
                    "visibility": "list",
                    "supported_in_api": true,
                    "context_window": 272000
                },
                {
                    "slug": "hidden-model",
                    "visibility": "hide",
                    "supported_in_api": true
                },
                {
                    "slug": "unsupported-api",
                    "visibility": "list",
                    "supported_in_api": false
                }
            ]
        });

        let models = parse_codex_models_json(&val, "live");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].vendor_wire_id, "gpt-5.4");
        assert_eq!(models[0].context_window, Some(272000));
        assert_eq!(models[0].source, "live");
    }
}
