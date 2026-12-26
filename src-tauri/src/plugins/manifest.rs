use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::domain::{AuthMethod, WireProtocolKind};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
    Egress,
    Ingress,
    Hybrid,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PluginTransport {
    Builtin,
    Declarative,
    Subprocess,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PluginSource {
    Builtin,
    External,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PluginEntryMode {
    #[default]
    Oneshot,
    Daemon,
}

fn default_entry_timeout_ms() -> u64 {
    30_000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginEntry {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub mode: PluginEntryMode,
    #[serde(default = "default_entry_timeout_ms")]
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PluginBrand {
    #[serde(default)]
    pub short_tagline: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tagline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SystemPromptPolicy {
    #[default]
    Standard,
    SanitizeAgentOpeners,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ModelIdPolicy {
    #[default]
    Scoped,
    AnthropicWhitelistAlias,
}

/// 仅凭 Token 凭据（没有本机快照）能否写回客户端完成切号。
///
/// 与 `supports_client_switch`（本机快照切号）区分：部分厂商可以用明文令牌
/// 重建客户端配置，另一些必须依赖原始快照文件。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TokenSwitchPolicy {
    /// 纯令牌凭据不可写回客户端。
    #[default]
    Never,
    /// 纯令牌凭据可直接写回。
    Always,
    /// 只有携带完整会话快照（`session_snapshot_b64`）的令牌才可写回。
    RequiresSessionSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct EgressAccountCapabilities {
    #[serde(default)]
    pub supports_quota_query: bool,
    #[serde(default)]
    pub supports_daily_claim: bool,
    #[serde(default)]
    pub supports_client_switch: bool,
    #[serde(default)]
    pub claim_requires_client_switch: bool,
    #[serde(default)]
    pub supports_multi_instance: bool,
    #[serde(default)]
    pub concurrent_with_desktop_client: bool,
    /// 纯令牌凭据的切号能力（默认不可）。
    #[serde(default)]
    pub token_switch: TokenSwitchPolicy,
    /// 本机快照中代表「可直接用于查额/签到的 API 令牌」的文件键。
    ///
    /// 命中任一文件即视为有令牌；未声明的插件（含未知外部插件）一律视为没有，
    /// 避免历史 `_ => true` 的乐观兜底把无令牌快照误判为可查额。
    #[serde(default)]
    pub local_snapshot_token_files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct EgressProvides {
    #[serde(default)]
    pub streaming: bool,
    #[serde(default)]
    pub tools: bool,
    #[serde(default)]
    pub tool_choice: bool,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub thinking: bool,
    #[serde(default)]
    pub encrypted_reasoning: bool,
    #[serde(default)]
    pub json_schema: bool,
    #[serde(default)]
    pub count_tokens: bool,
    #[serde(default)]
    pub compact: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct EgressConstraints {
    #[serde(default)]
    pub must_stream: bool,
    #[serde(default)]
    pub requires_instructions: bool,
    #[serde(default)]
    pub disallow_store: bool,
    #[serde(default)]
    pub strip_temperature_on_reasoning: bool,
    #[serde(default)]
    pub system_prompt_policy: SystemPromptPolicy,
    /// 该出口的上游是否使用「私有 SSE，需要网关做协议转换」。
    ///
    /// Trae CN / Qoder CN 这类私有 SSE 上游无法字节透传：网关要把上游事件逐帧转成
    /// OpenAI chunk。**逐帧转换开启时（默认）正文是增量下发的**；关闭逐帧转换
    /// （急停开关 `QWITCH_GATEWAY_PRIV_STREAMING=0`）时只能读全量再转换，正文会
    /// 等整轮生成结束才成块到达。
    ///
    /// 这与「跨协议桥接是否增量」是两个正交的维度：前者是出口自身的能力边界，
    /// 后者取决于入口/出口协议组合。兼容徽标按后者判定（协议组合是否可用），
    /// 但必须把前者作为说明透出，否则「协议兼容」会让人误以为正文会逐块流出来。
    #[serde(default)]
    pub upstream_buffers_response: bool,
}

fn default_auth_scheme() -> String {
    "bearer".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeclarativeHttpSpec {
    pub base_url: String,
    #[serde(default = "default_auth_scheme")]
    pub auth_scheme: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models_path: Option<String>,
    #[serde(default)]
    pub extra_headers: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct EgressProfile {
    #[serde(default)]
    pub wire_protocols: Vec<WireProtocolKind>,
    #[serde(default)]
    pub auth_methods: Vec<AuthMethod>,
    #[serde(default)]
    pub account_capabilities: EgressAccountCapabilities,
    #[serde(default)]
    pub provides: EgressProvides,
    #[serde(default)]
    pub constraints: EgressConstraints,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declarative_http: Option<DeclarativeHttpSpec>,
    #[serde(default)]
    pub default_models: Vec<String>,
}

/// 按入口协议协商出口线协议：入口协议在出口支持列表内时优先同协议直通，
/// 否则按 manifest 声明的优先级取第一个；列表为空时回退 OpenAI Chat。
pub fn select_egress_protocol(
    wire_protocols: &[WireProtocolKind],
    incoming: WireProtocolKind,
) -> WireProtocolKind {
    if wire_protocols.contains(&incoming) {
        return incoming;
    }
    wire_protocols
        .first()
        .copied()
        .unwrap_or(WireProtocolKind::OpenaiChat)
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct IngressRequires {
    #[serde(default)]
    pub streaming: bool,
    #[serde(default)]
    pub tools: bool,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub thinking: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct IngressOptional {
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub thinking: bool,
    #[serde(default)]
    pub tool_choice: bool,
    #[serde(default)]
    pub count_tokens: bool,
    #[serde(default)]
    pub compact: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IngressQuirks {
    #[serde(default = "default_true")]
    pub supports_custom_base_url: bool,
    #[serde(default)]
    pub model_id_policy: ModelIdPolicy,
    #[serde(default)]
    pub requires_ws_426_fallback: bool,
    #[serde(default)]
    pub supports_own_auth_passthrough: bool,
}

impl Default for IngressQuirks {
    fn default() -> Self {
        Self {
            supports_custom_base_url: true,
            model_id_policy: ModelIdPolicy::Scoped,
            requires_ws_426_fallback: false,
            supports_own_auth_passthrough: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DeclarativeWiringDetect {
    #[serde(default)]
    pub macos_config_paths: Vec<String>,
    #[serde(default)]
    pub windows_config_paths: Vec<String>,
    #[serde(default)]
    pub macos_process_patterns: Vec<String>,
    #[serde(default)]
    pub windows_exe_names: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DeclarativeWiringPatch {
    pub format: String,
    #[serde(default)]
    pub target_file_index: usize,
    #[serde(default)]
    pub set_keys: HashMap<String, serde_json::Value>,
    #[serde(default)]
    pub drift_assert_contains: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeclarativeWiringSpec {
    #[serde(default)]
    pub detect: DeclarativeWiringDetect,
    pub patch: DeclarativeWiringPatch,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct IngressProfile {
    #[serde(default)]
    pub wire_protocols: Vec<WireProtocolKind>,
    #[serde(default)]
    pub requires: IngressRequires,
    #[serde(default)]
    pub optional: IngressOptional,
    #[serde(default)]
    pub quirks: IngressQuirks,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declarative_wiring: Option<DeclarativeWiringSpec>,
}

fn default_schema_version() -> u32 {
    crate::plugins::MANIFEST_SCHEMA_VERSION
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub kind: PluginKind,
    pub transport: PluginTransport,
    #[serde(default)]
    pub platforms: Vec<String>,
    #[serde(default)]
    pub brand: PluginBrand,
    /// 插件要求的最低 Qwitch 版本（semver）；安装器在落盘前校验，内置插件为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_qwitch_version: Option<String>,
    /// 插件支持的思考档位（如 `low`/`medium`/`high`/`xhigh`）。
    ///
    /// 未声明的插件（尤其是外部插件）一律视为不支持思考强度控制，前端不得显示该控件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_efforts: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<PluginEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress_profile: Option<EgressProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ingress_profile: Option<IngressProfile>,
}

/// 校验插件 ID：非空、<= 64 字符、ASCII 字母数字开头，仅允许小写字母、数字、`-`、`_`，且不含 `..`。
///
/// 与 `domain::AgentId::is_valid` 共用同一套规则，避免插件 ID 与 Agent ID 校验漂移。
pub fn is_valid_plugin_id(id: &str) -> bool {
    crate::domain::AgentId::is_valid(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_plugin_ids() {
        assert!(is_valid_plugin_id("codex_sub"));
        assert!(is_valid_plugin_id("qoder-ingress-1"));
        assert!(!is_valid_plugin_id(""));
        assert!(!is_valid_plugin_id("..evil"));
        assert!(!is_valid_plugin_id("-bad"));
        assert!(!is_valid_plugin_id("UpperCase"));
        assert!(!is_valid_plugin_id("bad/slash"));
    }

    #[test]
    fn select_egress_protocol_prefers_incoming_then_priority_order() {
        let protocols = [
            WireProtocolKind::OpenaiResponses,
            WireProtocolKind::AnthropicMessages,
        ];
        assert_eq!(
            select_egress_protocol(&protocols, WireProtocolKind::AnthropicMessages),
            WireProtocolKind::AnthropicMessages
        );
        assert_eq!(
            select_egress_protocol(&protocols, WireProtocolKind::OpenaiChat),
            WireProtocolKind::OpenaiResponses
        );
        assert_eq!(
            select_egress_protocol(&[], WireProtocolKind::AnthropicMessages),
            WireProtocolKind::OpenaiChat
        );
    }

    #[test]
    fn example_plugin_manifests_deserialize_cleanly() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins");
        for rel in [
            "egress-codex-sub/manifest.json",
            "ingress-qoder/manifest.json",
        ] {
            let path = root.join(rel);
            let raw = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("读取示例插件清单 {} 失败: {e}", path.display()));
            let manifest: PluginManifest = serde_json::from_str(&raw)
                .unwrap_or_else(|e| panic!("反序列化示例插件清单 {} 失败: {e}", path.display()));
            assert!(
                is_valid_plugin_id(&manifest.id),
                "示例插件 ID 非法: {}",
                manifest.id
            );
        }
    }
}
