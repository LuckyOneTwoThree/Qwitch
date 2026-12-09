use async_trait::async_trait;
use std::sync::Arc;

use crate::domain::{CredentialEnvelope, CredentialPayload, PoolMember, WireProtocolKind};
use crate::gateway::ir::IrRequest;
use crate::plugins::egress::EgressTransport;

const CODEX_RESPONSES_URL: &str = "https://chatgpt.com/backend-api/codex/responses#";

pub struct CodexSubEgress;

pub fn egress() -> Arc<dyn EgressTransport> {
    Arc::new(CodexSubEgress)
}

fn extra_headers(cred: &CredentialEnvelope) -> Vec<(String, String)> {
    let mut headers = Vec::new();
    if let CredentialPayload::Token { extra, .. } = &cred.payload {
        if let Some(account_id) = extra
            .get("chatgpt_account_id")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            headers.push(("ChatGPT-Account-Id".to_string(), account_id.to_string()));
        }
    }
    headers
}

#[async_trait]
impl EgressTransport for CodexSubEgress {
    fn id(&self) -> &str {
        "codex_sub"
    }

    async fn send_stream(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<reqwest::Response, String> {
        let headers = extra_headers(cred);
        crate::gateway::send_standard_http_stream(
            member,
            cred,
            ir_req,
            upstream_model,
            crate::gateway::StandardHttpOptions {
                default_base: CODEX_RESPONSES_URL,
                plugin_headers: &headers,
                explicit_protocol: Some(WireProtocolKind::OpenaiResponses),
                auth_scheme: crate::domain::ApiAuthScheme::Bearer,
                auth_header_name: None,
                allow_lan_http: false,
            },
        )
        .await
    }

    async fn call_buffered(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<(u16, String), String> {
        let headers = extra_headers(cred);
        crate::gateway::call_standard_http_buffered(
            member,
            cred,
            ir_req,
            upstream_model,
            crate::gateway::StandardHttpOptions {
                default_base: CODEX_RESPONSES_URL,
                plugin_headers: &headers,
                explicit_protocol: Some(WireProtocolKind::OpenaiResponses),
                auth_scheme: crate::domain::ApiAuthScheme::Bearer,
                auth_header_name: None,
                allow_lan_http: false,
            },
        )
        .await
    }
}
