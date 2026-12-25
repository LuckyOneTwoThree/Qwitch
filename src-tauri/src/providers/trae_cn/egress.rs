use async_trait::async_trait;
use std::sync::Arc;

use crate::domain::{CredentialEnvelope, PoolMember};
use crate::gateway::ir::IrRequest;
use crate::gateway::FollowUpTracker;
use crate::plugins::egress::EgressTransport;

pub struct TraeEgress;

pub fn egress() -> Arc<dyn EgressTransport> {
    Arc::new(TraeEgress)
}

#[async_trait]
impl EgressTransport for TraeEgress {
    fn id(&self) -> &str {
        "trae_cn"
    }

    async fn send_stream(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<reqwest::Response, String> {
        let client = crate::adapter::common::streaming_http_client();
        let (_, bare) = crate::domain::split_scoped_model_id(upstream_model);
        crate::gateway::send_trae_stream(client, member, cred, ir_req, bare).await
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

    async fn send_stream_with_patch_and_follow_up(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
        _auth_patch_tx: Option<&crate::plugins::egress::AuthPatchSender>,
        follow_up: &FollowUpTracker,
    ) -> Result<reqwest::Response, String> {
        let client = crate::adapter::common::streaming_http_client();
        let (_, bare) = crate::domain::split_scoped_model_id(upstream_model);
        crate::gateway::send_trae_stream_with_tracker(
            client,
            member,
            cred,
            ir_req,
            bare,
            Some(follow_up),
        )
        .await
    }

    async fn call_buffered_with_patch_and_follow_up(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
        auth_patch_tx: Option<&crate::plugins::egress::AuthPatchSender>,
        follow_up: &FollowUpTracker,
    ) -> Result<(u16, String), String> {
        let resp = self
            .send_stream_with_patch_and_follow_up(
                member,
                cred,
                ir_req,
                upstream_model,
                auth_patch_tx,
                follow_up,
            )
            .await?;
        let code = resp.status().as_u16();
        let text = crate::gateway::read_bounded_response_text(resp, &member.tool_id).await?;
        Ok((code, text))
    }
}
