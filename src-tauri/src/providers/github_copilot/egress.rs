use async_trait::async_trait;
use chrono::Utc;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use tokio::sync::RwLock;

use crate::domain::{CredentialEnvelope, CredentialPayload, PoolMember, WireProtocolKind};
use crate::gateway::ir::IrRequest;
use crate::plugins::egress::EgressTransport;

use super::adapter::exchange_copilot_token;

#[derive(Clone)]
struct CachedCopilotToken {
    oauth_fingerprint: [u8; 32],
    token: String,
    expires_at_secs: i64,
    api_base: String,
}

static TOKEN_CACHE: OnceLock<RwLock<HashMap<String, CachedCopilotToken>>> = OnceLock::new();

fn token_cache() -> &'static RwLock<HashMap<String, CachedCopilotToken>> {
    TOKEN_CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn token_fingerprint(oauth_token: &str) -> [u8; 32] {
    Sha256::digest(oauth_token.as_bytes()).into()
}

pub(crate) async fn invalidate_copilot_token_cache(account_id: &str) {
    let mut guard = token_cache().write().await;
    guard.remove(account_id);
}

pub struct GithubCopilotEgress;

pub fn egress() -> Arc<dyn EgressTransport> {
    Arc::new(GithubCopilotEgress)
}

fn exchange_lock_for(account_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: std::sync::OnceLock<
        std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    > = std::sync::OnceLock::new();
    let map_lock = LOCKS.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    let mut map = map_lock.lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(
        map.entry(account_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
    )
}

async fn resolve_copilot_cred(
    member: &PoolMember,
    cred: &CredentialEnvelope,
) -> Result<(CredentialEnvelope, String), String> {
    let oauth_token = match &cred.payload {
        CredentialPayload::Token { access_token, .. } => access_token.clone(),
        _ => return Err("ERR_COPILOT_INVALID_CREDENTIAL".into()),
    };

    let oauth_fp = token_fingerprint(&oauth_token);
    let check_cache =
        |cached: &CachedCopilotToken, now: i64| -> Option<(CredentialEnvelope, String)> {
            if cached.oauth_fingerprint == oauth_fp && cached.expires_at_secs - now > 60 {
                let mut cloned = cred.clone();
                if let CredentialPayload::Token { access_token, .. } = &mut cloned.payload {
                    *access_token = cached.token.clone();
                }
                return Some((cloned, format!("{}/chat/completions#", cached.api_base)));
            }
            None
        };

    let now = Utc::now().timestamp();
    {
        let guard = token_cache().read().await;
        if let Some(cached) = guard.get(&member.account_id) {
            if let Some(hit) = check_cache(cached, now) {
                return Ok(hit);
            }
        }
    }

    let lock = exchange_lock_for(&member.account_id);
    let _singleflight = lock.lock().await;
    let now_after = Utc::now().timestamp();
    {
        let guard = token_cache().read().await;
        if let Some(cached) = guard.get(&member.account_id) {
            if let Some(hit) = check_cache(cached, now_after) {
                return Ok(hit);
            }
        }
    }

    let (short_token, expires_at_secs, api_base) = exchange_copilot_token(&oauth_token).await?;
    {
        let mut guard = token_cache().write().await;
        guard.insert(
            member.account_id.clone(),
            CachedCopilotToken {
                oauth_fingerprint: oauth_fp,
                token: short_token.clone(),
                expires_at_secs,
                api_base: api_base.clone(),
            },
        );
    }

    let mut cloned = cred.clone();
    if let CredentialPayload::Token { access_token, .. } = &mut cloned.payload {
        *access_token = short_token;
    }
    Ok((cloned, format!("{api_base}/chat/completions#")))
}

fn copilot_headers() -> Vec<(String, String)> {
    vec![
        (
            "Copilot-Integration-Id".to_string(),
            "vscode-chat".to_string(),
        ),
        ("Editor-Version".to_string(), "vscode/1.99.0".to_string()),
        (
            "Editor-Plugin-Version".to_string(),
            "copilot-chat/0.26.0".to_string(),
        ),
        (
            "Openai-Intent".to_string(),
            "conversation-panel".to_string(),
        ),
    ]
}

#[async_trait]
impl EgressTransport for GithubCopilotEgress {
    fn id(&self) -> &str {
        "github_copilot"
    }

    async fn send_stream(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<reqwest::Response, String> {
        let (copilot_cred, endpoint) = resolve_copilot_cred(member, cred).await?;
        let headers = copilot_headers();
        let resp = crate::gateway::send_standard_http_stream(
            member,
            &copilot_cred,
            ir_req,
            upstream_model,
            crate::gateway::StandardHttpOptions {
                default_base: &endpoint,
                plugin_headers: &headers,
                explicit_protocol: Some(WireProtocolKind::OpenaiChat),
                auth_scheme: crate::domain::ApiAuthScheme::Bearer,
                auth_header_name: None,
                allow_lan_http: false,
            },
        )
        .await?;
        if matches!(resp.status().as_u16(), 401 | 403) {
            invalidate_copilot_token_cache(&member.account_id).await;
        }
        Ok(resp)
    }

    async fn call_buffered(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<(u16, String), String> {
        let (copilot_cred, endpoint) = resolve_copilot_cred(member, cred).await?;
        let headers = copilot_headers();
        let (status, body) = crate::gateway::call_standard_http_buffered(
            member,
            &copilot_cred,
            ir_req,
            upstream_model,
            crate::gateway::StandardHttpOptions {
                default_base: &endpoint,
                plugin_headers: &headers,
                explicit_protocol: Some(WireProtocolKind::OpenaiChat),
                auth_scheme: crate::domain::ApiAuthScheme::Bearer,
                auth_header_name: None,
                allow_lan_http: false,
            },
        )
        .await?;
        if matches!(status, 401 | 403) {
            invalidate_copilot_token_cache(&member.account_id).await;
        }
        Ok((status, body))
    }
}
