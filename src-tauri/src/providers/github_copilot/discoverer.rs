use reqwest::header::{ACCEPT, AUTHORIZATION};
use serde_json::Value;

use crate::adapter::common::shared_http_client;
use crate::domain::{CredentialEnvelope, CredentialPayload, UpstreamModelOption};
use crate::providers::ProbeFuture;

use super::adapter::exchange_copilot_token;

pub fn parse_copilot_models_json(val: &Value) -> Vec<UpstreamModelOption> {
    let Some(arr) = val.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        if item.get("model_picker_enabled").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        if let Some(cap_type) = item
            .pointer("/capabilities/type")
            .and_then(Value::as_str)
            .map(str::trim)
        {
            if !cap_type.eq_ignore_ascii_case("chat") {
                continue;
            }
        }
        let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let multiplier = item.pointer("/billing/multiplier").and_then(Value::as_f64);
        let is_free = multiplier.map(|m| m <= 0.0).unwrap_or(false);
        let mut opt = crate::domain::pools::normalize_upstream_model(
            "github_copilot",
            id,
            name,
            multiplier,
            is_free,
            "live",
        );
        if let Some(ctx) = item
            .pointer("/capabilities/limits/max_context_window_tokens")
            .and_then(Value::as_u64)
        {
            opt.context_window = Some(ctx);
        }
        if let Some(max_out) = item
            .pointer("/capabilities/limits/max_output_tokens")
            .and_then(Value::as_u64)
        {
            opt.max_output_tokens = Some(max_out);
        }
        out.push(opt);
    }
    out
}

pub fn probe_models(cred: &CredentialEnvelope) -> ProbeFuture<'_> {
    Box::pin(async move {
        let oauth_token = match &cred.payload {
            CredentialPayload::Token { access_token, .. } => access_token.as_str(),
            _ => return Err("GitHub Copilot credential is not a token".to_string()),
        };
        let (token, _, api_base) = exchange_copilot_token(oauth_token)
            .await
            .map_err(|e| format!("Copilot token exchange failed: {e}"))?;
        let client = shared_http_client();
        let resp = client
            .get(format!("{api_base}/models"))
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .header(ACCEPT, "application/json")
            .header("Copilot-Integration-Id", "vscode-chat")
            .header("Editor-Version", "vscode/1.99.0")
            .send()
            .await
            .map_err(|e| format!("Copilot models request failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Copilot models HTTP {}", resp.status().as_u16()));
        }
        let val = resp
            .json::<Value>()
            .await
            .map_err(|e| format!("Copilot models decode failed: {e}"))?;
        let out = parse_copilot_models_json(&val);
        if out.is_empty() {
            Err("Copilot models catalog returned empty".to_string())
        } else {
            Ok(out)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_copilot_models_filters_embeddings_and_disabled_picker() {
        let val = json!({
            "data": [
                {
                    "id": "gpt-4.1",
                    "name": "GPT-4.1",
                    "model_picker_enabled": true,
                    "billing": { "multiplier": 0.0 },
                    "capabilities": {
                        "type": "chat",
                        "limits": {
                            "max_context_window_tokens": 128000,
                            "max_output_tokens": 16384
                        }
                    }
                },
                {
                    "id": "text-embedding-3-small",
                    "model_picker_enabled": true,
                    "capabilities": { "type": "embeddings" }
                },
                {
                    "id": "internal-model",
                    "model_picker_enabled": false,
                    "capabilities": { "type": "chat" }
                }
            ]
        });

        let models = parse_copilot_models_json(&val);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].vendor_wire_id, "gpt-4.1");
        assert!(models[0].is_free);
        assert_eq!(models[0].context_window, Some(128000));
        assert_eq!(models[0].max_output_tokens, Some(16384));
        assert_eq!(models[0].source, "live");
    }
}
