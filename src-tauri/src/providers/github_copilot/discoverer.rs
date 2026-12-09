use reqwest::header::{ACCEPT, AUTHORIZATION};
use serde_json::Value;

use crate::adapter::common::shared_http_client;
use crate::domain::{CredentialEnvelope, CredentialPayload};
use crate::providers::ProbeFuture;

use super::adapter::exchange_copilot_token;

pub fn probe_models(cred: &CredentialEnvelope) -> ProbeFuture<'_> {
    Box::pin(async move {
        let oauth_token = match &cred.payload {
            CredentialPayload::Token { access_token, .. } => access_token.as_str(),
            _ => return Ok(super::default_models("github_copilot")),
        };
        let Ok((token, _, api_base)) = exchange_copilot_token(oauth_token).await else {
            return Ok(super::default_models("github_copilot"));
        };
        let client = shared_http_client();
        let Ok(resp) = client
            .get(format!("{api_base}/models"))
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .header(ACCEPT, "application/json")
            .header("Copilot-Integration-Id", "vscode-chat")
            .header("Editor-Version", "vscode/1.99.0")
            .send()
            .await
        else {
            return Ok(super::default_models("github_copilot"));
        };
        if !resp.status().is_success() {
            return Ok(super::default_models("github_copilot"));
        }
        let Ok(val) = resp.json::<Value>().await else {
            return Ok(super::default_models("github_copilot"));
        };
        let mut out = Vec::new();
        if let Some(arr) = val.get("data").and_then(Value::as_array) {
            for item in arr {
                if let Some(id) = item.get("id").and_then(Value::as_str) {
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    out.push(crate::domain::pools::normalize_upstream_model(
                        "github_copilot",
                        id,
                        name.as_deref(),
                        None,
                        false,
                        "live",
                    ));
                }
            }
        }
        if out.is_empty() {
            Ok(super::default_models("github_copilot"))
        } else {
            Ok(out)
        }
    })
}
