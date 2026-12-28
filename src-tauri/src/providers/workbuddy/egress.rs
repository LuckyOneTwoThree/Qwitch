use async_trait::async_trait;
use std::sync::Arc;

use crate::domain::{CredentialEnvelope, PoolMember};
use crate::gateway::ir::IrRequest;
use crate::plugins::egress::EgressTransport;

pub struct WorkBuddyEgress {
    tool_id: &'static str,
}

impl WorkBuddyEgress {
    pub fn new(tool_id: &'static str) -> Self {
        Self { tool_id }
    }
}

pub fn egress() -> Arc<dyn EgressTransport> {
    egress_for("workbuddy")
}

pub fn egress_for(tool_id: &'static str) -> Arc<dyn EgressTransport> {
    Arc::new(WorkBuddyEgress::new(tool_id))
}

#[async_trait]
impl EgressTransport for WorkBuddyEgress {
    fn id(&self) -> &str {
        self.tool_id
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
