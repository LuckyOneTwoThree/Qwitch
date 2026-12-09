use async_trait::async_trait;
use std::sync::Arc;

use crate::domain::{CredentialEnvelope, PoolMember};
use crate::gateway::ir::IrRequest;
use crate::plugins::egress::EgressTransport;

pub struct ClaudeSubComplianceEgress;

pub fn egress() -> Arc<dyn EgressTransport> {
    Arc::new(ClaudeSubComplianceEgress)
}

#[async_trait]
impl EgressTransport for ClaudeSubComplianceEgress {
    fn id(&self) -> &str {
        "claude_sub"
    }

    async fn send_stream(
        &self,
        _member: &PoolMember,
        _cred: &CredentialEnvelope,
        _ir_req: &IrRequest,
        _upstream_model: &str,
    ) -> Result<reqwest::Response, String> {
        Err(
            "ERR_CLAUDE_SUB_COMPLIANCE_ONLY|Claude Pro/Max is restricted to quota monitoring and local Claude Code account switching."
                .into(),
        )
    }

    async fn call_buffered(
        &self,
        _member: &PoolMember,
        _cred: &CredentialEnvelope,
        _ir_req: &IrRequest,
        _upstream_model: &str,
    ) -> Result<(u16, String), String> {
        Err(
            "ERR_CLAUDE_SUB_COMPLIANCE_ONLY|Claude Pro/Max is restricted to quota monitoring and local Claude Code account switching."
                .into(),
        )
    }
}
