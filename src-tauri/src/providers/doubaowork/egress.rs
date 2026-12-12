use async_trait::async_trait;
use std::sync::Arc;

use crate::domain::{CredentialEnvelope, PoolMember};
use crate::gateway::ir::IrRequest;
use crate::plugins::egress::EgressTransport;

pub struct DoubaoEgress;

pub fn egress() -> Arc<dyn EgressTransport> {
    Arc::new(DoubaoEgress)
}

#[async_trait]
impl EgressTransport for DoubaoEgress {
    fn id(&self) -> &str {
        "doubaowork"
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
        let wire_model = crate::domain::resolve_vendor_wire_model_id(&member.tool_id, bare);
        crate::gateway::doubao::send_doubao_stream(client, member, cred, ir_req, &wire_model).await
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
        // 豆包的流式体可能以 error 帧收尾：200 + 空正文会被上层当成「成功的
        // 空回复」，必须还原成可路由的错误状态（429/401/502）才能触发故障转移。
        if code == 200 {
            if let Some((err_code, msg)) = crate::gateway::first_sse_error_frame(&text) {
                return Ok((
                    err_code,
                    serde_json::json!({ "error": { "message": msg } }).to_string(),
                ));
            }
            // 内容审核话术是以 200 正常流下发的：不识别就会变成「成功的正常回复」，
            // 既写进客户端历史、又不会触发换号重试。
            if crate::gateway::doubao::is_doubao_moderation_notice(
                &crate::gateway::doubao::openai_sse_content_text(&text),
            ) {
                return Ok((
                    502,
                    serde_json::json!({
                        "error": { "message": crate::gateway::doubao::DOUBAO_MODERATION_ERROR }
                    })
                    .to_string(),
                ));
            }
        }
        Ok((code, text))
    }
}
