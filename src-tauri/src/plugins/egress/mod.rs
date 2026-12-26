use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

use crate::domain::{ApiAuthScheme, CredentialEnvelope, PoolMember, WireProtocolKind};
use crate::gateway::ir::IrRequest;
use crate::gateway::FollowUpTracker;

/// 外部插件在代理过程中刷新凭据后，把 `auth_refreshed.authPatch` 回传给网关的通道。
///
/// 网关侧统一用单飞锁把补丁合并进加密凭据；插件实现只需发送补丁，无需接触存储。
pub type AuthPatchSender = tokio::sync::mpsc::UnboundedSender<Value>;

#[async_trait]
pub trait EgressTransport: Send + Sync {
    fn id(&self) -> &str;

    async fn send_stream(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<reqwest::Response, String>;

    async fn call_buffered(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<(u16, String), String>;

    /// 支持回传 `authPatch` 的流式入口。默认实现忽略通道。
    async fn send_stream_with_patch(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
        _auth_patch_tx: Option<&AuthPatchSender>,
    ) -> Result<reqwest::Response, String> {
        self.send_stream(member, cred, ir_req, upstream_model).await
    }

    /// 支持回传 `authPatch` 的非流式入口。默认实现忽略通道。
    async fn call_buffered_with_patch(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
        _auth_patch_tx: Option<&AuthPatchSender>,
    ) -> Result<(u16, String), String> {
        self.call_buffered(member, cred, ir_req, upstream_model)
            .await
    }

    /// 流式入口 + 空回合追问记录通道。默认实现忽略追问通道。
    async fn send_stream_with_patch_and_follow_up(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
        auth_patch_tx: Option<&AuthPatchSender>,
        _follow_up: &FollowUpTracker,
    ) -> Result<reqwest::Response, String> {
        self.send_stream_with_patch(member, cred, ir_req, upstream_model, auth_patch_tx)
            .await
    }

    /// 非流式入口 + 空回合追问记录通道。默认实现忽略追问通道。
    async fn call_buffered_with_patch_and_follow_up(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
        auth_patch_tx: Option<&AuthPatchSender>,
        _follow_up: &FollowUpTracker,
    ) -> Result<(u16, String), String> {
        self.call_buffered_with_patch(member, cred, ir_req, upstream_model, auth_patch_tx)
            .await
    }
}

pub struct StandardHttpEgress {
    id: String,
    default_base_url: String,
    extra_headers: Vec<(String, String)>,
    wire_protocols: Vec<WireProtocolKind>,
    auth_scheme: ApiAuthScheme,
    auth_header_name: Option<String>,
    allow_lan_http: bool,
}

impl StandardHttpEgress {
    pub fn new(id: impl Into<String>, default_base_url: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            default_base_url: default_base_url.into(),
            extra_headers: Vec::new(),
            wire_protocols: Vec::new(),
            auth_scheme: ApiAuthScheme::Bearer,
            auth_header_name: None,
            allow_lan_http: false,
        }
    }

    pub fn with_headers(mut self, headers: Vec<(String, String)>) -> Self {
        self.extra_headers = headers;
        self
    }

    pub fn with_protocol(mut self, protocol: WireProtocolKind) -> Self {
        self.wire_protocols = vec![protocol];
        self
    }

    pub fn with_protocols(mut self, protocols: Vec<WireProtocolKind>) -> Self {
        self.wire_protocols = protocols;
        self
    }

    pub(crate) fn protocol_for(&self, incoming: WireProtocolKind) -> Option<WireProtocolKind> {
        if self.wire_protocols.is_empty() {
            None
        } else {
            Some(crate::plugins::manifest::select_egress_protocol(
                &self.wire_protocols,
                incoming,
            ))
        }
    }

    pub fn with_auth(mut self, scheme: ApiAuthScheme, header_name: Option<String>) -> Self {
        self.auth_scheme = scheme;
        self.auth_header_name = header_name;
        self
    }

    pub fn with_allow_lan_http(mut self, allow: bool) -> Self {
        self.allow_lan_http = allow;
        self
    }
}

#[async_trait]
impl EgressTransport for StandardHttpEgress {
    fn id(&self) -> &str {
        &self.id
    }

    async fn send_stream(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<reqwest::Response, String> {
        crate::gateway::send_standard_http_stream(
            member,
            cred,
            ir_req,
            upstream_model,
            crate::gateway::StandardHttpOptions {
                default_base: &self.default_base_url,
                plugin_headers: &self.extra_headers,
                explicit_protocol: self.protocol_for(ir_req.incoming_protocol),
                auth_scheme: self.auth_scheme,
                auth_header_name: self.auth_header_name.as_deref(),
                allow_lan_http: self.allow_lan_http,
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
        crate::gateway::call_standard_http_buffered(
            member,
            cred,
            ir_req,
            upstream_model,
            crate::gateway::StandardHttpOptions {
                default_base: &self.default_base_url,
                plugin_headers: &self.extra_headers,
                explicit_protocol: self.protocol_for(ir_req.incoming_protocol),
                auth_scheme: self.auth_scheme,
                auth_header_name: self.auth_header_name.as_deref(),
                allow_lan_http: self.allow_lan_http,
            },
        )
        .await
    }
}

pub use crate::providers::codearts::egress::CodeArtsEgress;
pub use crate::providers::doubaowork::egress::DoubaoEgress;
pub use crate::providers::minimax_code_cn::egress::MiniMaxEgress;
pub use crate::providers::qoder_cn::egress::QoderEgress;
pub use crate::providers::trae_cn::egress::TraeEgress;
pub use crate::providers::workbuddy::egress::WorkBuddyEgress;
pub use crate::providers::workbuddy_ai::egress::WorkBuddyAiEgress;

pub fn create_builtin_egress_transports() -> HashMap<String, Arc<dyn EgressTransport>> {
    crate::providers::all()
        .iter()
        .map(|provider| (provider.id.to_string(), (provider.egress)()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_all_builtin_egress_transports() {
        let map = create_builtin_egress_transports();
        for id in [
            "trae_cn",
            "workbuddy",
            "workbuddy_ai",
            "qoder_cn",
            "minimax_code_cn",
            "lobsterai",
            "doubaowork",
            "codearts",
            "codex_sub",
            "github_copilot",
            "claude_sub",
        ] {
            assert!(
                map.contains_key(id),
                "missing builtin egress transport {id}"
            );
            assert_eq!(map[id].id(), id);
        }
    }
}
