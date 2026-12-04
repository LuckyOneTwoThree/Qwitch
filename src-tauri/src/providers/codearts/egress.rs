use async_trait::async_trait;
use std::sync::Arc;

use crate::domain::{CredentialEnvelope, PoolMember};
use crate::gateway::ir::IrRequest;
use crate::plugins::egress::EgressTransport;

pub struct CodeArtsEgress;

pub fn egress() -> Arc<dyn EgressTransport> {
    Arc::new(CodeArtsEgress)
}

#[async_trait]
impl EgressTransport for CodeArtsEgress {
    fn id(&self) -> &str {
        "codearts"
    }

    async fn send_stream(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<reqwest::Response, String> {
        let client = crate::adapter::common::long_running_http_client();
        let (_, bare) = crate::domain::split_scoped_model_id(upstream_model);
        let wire_model = crate::domain::resolve_vendor_wire_model_id(&member.tool_id, bare);
        crate::gateway::send_codearts_stream(client, member, cred, ir_req, &wire_model).await
    }

    async fn call_buffered(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<(u16, String), String> {
        let resp = self
            .send_stream(member, cred, ir_req, upstream_model)
            .await?;
        let code = resp.status().as_u16();
        let text = crate::gateway::read_bounded_response_text(resp, &member.tool_id).await?;
        Ok((code, text))
    }
}
