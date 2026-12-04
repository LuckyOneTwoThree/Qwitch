use async_trait::async_trait;
use std::sync::Arc;

use crate::domain::{CredentialEnvelope, PoolMember};
use crate::gateway::ir::IrRequest;
use crate::plugins::egress::EgressTransport;

pub struct MiniMaxEgress;

pub fn egress() -> Arc<dyn EgressTransport> {
    Arc::new(MiniMaxEgress)
}

#[async_trait]
impl EgressTransport for MiniMaxEgress {
    fn id(&self) -> &str {
        "minimax_code_cn"
    }

    async fn send_stream(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<reqwest::Response, String> {
        crate::gateway::send_minimax_stream(member, cred, ir_req, upstream_model).await
    }

    async fn call_buffered(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<(u16, String), String> {
        crate::gateway::call_minimax_buffered(member, cred, ir_req, upstream_model).await
    }
}
