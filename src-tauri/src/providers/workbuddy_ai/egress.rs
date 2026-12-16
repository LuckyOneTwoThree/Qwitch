use async_trait::async_trait;
use std::sync::Arc;

use crate::domain::{CredentialEnvelope, PoolMember};
use crate::gateway::ir::IrRequest;
use crate::plugins::egress::EgressTransport;

pub struct WorkBuddyAiEgress;

pub fn egress() -> Arc<dyn EgressTransport> {
    Arc::new(WorkBuddyAiEgress)
}

#[async_trait]
impl EgressTransport for WorkBuddyAiEgress {
    fn id(&self) -> &str {
        "workbuddy_ai"
    }

    async fn send_stream(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<reqwest::Response, String> {
        crate::gateway::send_workbuddy_stream(member, cred, ir_req, upstream_model).await
    }

    async fn call_buffered(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<(u16, String), String> {
        crate::gateway::call_workbuddy_buffered(member, cred, ir_req, upstream_model).await
    }
}
