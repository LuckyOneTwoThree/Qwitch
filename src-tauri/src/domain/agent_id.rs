//! Agent 标识类型：内置封闭枚举与开放边界类型。
//!
//! - [`TargetAgentId`]：内置 Agent 的封闭枚举，保留 `Copy` 与穷尽匹配，供内核、
//!   内置入口插件与 `agent_wiring` 内部使用；清单与顺序以 [`TargetAgentId::all`] 为准。
//! - [`AgentId`]：注册表、命令 DTO、SQLite 与网关边界使用的开放字符串类型，
//!   校验规则与插件 ID 一致。
//!
//! 两者在线格式上都是 snake_case 字符串：`AgentId` 使用 `#[serde(transparent)]`，
//! `TargetAgentId` 使用 `#[serde(rename_all = "snake_case")]`，因此
//! `agent_bindings.agent_id` 与 `stash_aad` 的存量字节保持不变。
//! 开放 ID 通过 [`AgentId::builtin`] 判断是否属于内置 Agent，内置枚举通过
//! `From<TargetAgentId> for AgentId` 转为开放 ID。

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// 内置 Agent 的封闭枚举。
///
/// 与 `plugins/ingress` 的内置入口插件清单不是同一口径：`claude_code` /
/// `minimax_code` 等内置 Ingress 插件走开放 [`AgentId`]，不在本枚举内。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetAgentId {
    CodexDesktop,
    ClaudeDesktop,
    Dsh,
    Opencode,
    Mimo,
    Zcode,
    Hermes,
}

impl TargetAgentId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CodexDesktop => "codex_desktop",
            Self::ClaudeDesktop => "claude_desktop",
            Self::Dsh => "dsh",
            Self::Opencode => "opencode",
            Self::Mimo => "mimo",
            Self::Zcode => "zcode",
            Self::Hermes => "hermes",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "codex_desktop" => Some(Self::CodexDesktop),
            "claude_desktop" => Some(Self::ClaudeDesktop),
            "dsh" => Some(Self::Dsh),
            "opencode" => Some(Self::Opencode),
            "mimo" => Some(Self::Mimo),
            "zcode" => Some(Self::Zcode),
            "hermes" => Some(Self::Hermes),
            _ => None,
        }
    }

    pub fn all() -> [Self; 7] {
        [
            Self::Dsh,
            Self::Opencode,
            Self::CodexDesktop,
            Self::ClaudeDesktop,
            Self::Mimo,
            Self::Zcode,
            Self::Hermes,
        ]
    }
}

/// 开放的 Agent 标识（注册表 / 命令 / 存储 / 网关边界）。
///
/// 校验规则与插件 ID 一致：非空、≤ 64 字符、ASCII 小写字母或数字开头，
/// 仅允许小写字母、数字、`-`、`_`，且不含 `..`。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct AgentId(String);

impl<'de> Deserialize<'de> for AgentId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        // 不再直接接受任意字符串：开放 ID 仍按同一套规则校验，非法值在反序列化
        // 边界（IPC / 存储读取）即被拒绝，而不是带病进入亲和键与轨迹。
        let raw = String::deserialize(deserializer)?;
        AgentId::new(raw).map_err(serde::de::Error::custom)
    }
}

impl AgentId {
    pub fn new(raw: impl Into<String>) -> Result<Self, String> {
        let raw = raw.into();
        if Self::is_valid(&raw) {
            Ok(Self(raw))
        } else {
            Err(format!("ERR_INVALID_AGENT_ID|{raw}"))
        }
    }

    /// 与 `plugins::manifest::is_valid_plugin_id` 共享同一套规则。
    pub fn is_valid(raw: &str) -> bool {
        if raw.is_empty() || raw.len() > 64 || raw.contains("..") {
            return false;
        }
        let mut chars = raw.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
            return false;
        }
        chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }

    /// 若 ID 属于内置 Agent，返回对应的封闭枚举。
    pub fn builtin(&self) -> Option<TargetAgentId> {
        TargetAgentId::from_id(&self.0)
    }
}

impl From<TargetAgentId> for AgentId {
    fn from(agent: TargetAgentId) -> Self {
        Self(agent.as_str().to_string())
    }
}

impl TryFrom<&str> for AgentId {
    type Error = String;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::new(raw)
    }
}

impl TryFrom<String> for AgentId {
    type Error = String;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::new(raw)
    }
}

impl FromStr for AgentId {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::new(raw)
    }
}

impl AsRef<str> for AgentId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for AgentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_agent_id_matches_strings_and_serde() {
        let expected = [
            (TargetAgentId::Dsh, "dsh"),
            (TargetAgentId::Opencode, "opencode"),
            (TargetAgentId::CodexDesktop, "codex_desktop"),
            (TargetAgentId::ClaudeDesktop, "claude_desktop"),
            (TargetAgentId::Mimo, "mimo"),
            (TargetAgentId::Zcode, "zcode"),
            (TargetAgentId::Hermes, "hermes"),
        ];
        assert_eq!(TargetAgentId::all(), expected.map(|(agent, _)| agent));
        for (agent, raw) in expected {
            assert_eq!(agent.as_str(), raw);
            assert_eq!(TargetAgentId::from_id(raw), Some(agent));
            let json = serde_json::to_string(&agent).expect("serialize");
            assert_eq!(json, format!("\"{raw}\""));
            let parsed: TargetAgentId = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(parsed, agent);
        }
        assert_eq!(TargetAgentId::from_id("claude_code"), None);
        assert_eq!(TargetAgentId::from_id("qoder_ingress"), None);
    }

    #[test]
    fn agent_id_bridges_builtin_and_open_ids() {
        for agent in TargetAgentId::all() {
            let open = AgentId::from(agent);
            assert_eq!(open.as_str(), agent.as_str());
            assert_eq!(open.builtin(), Some(agent));
        }
        for raw in ["claude_code", "minimax_code", "qoder_ingress", "cursor"] {
            let open = AgentId::new(raw).expect("valid open id");
            assert_eq!(open.builtin(), None, "external id {raw:?}");
        }
    }

    #[test]
    fn agent_id_is_serde_transparent() {
        let id = AgentId::from(TargetAgentId::CodexDesktop);
        let json = serde_json::to_string(&id).expect("serialize");
        assert_eq!(json, "\"codex_desktop\"");
        let parsed: AgentId = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, id);
        assert_eq!(parsed.builtin(), Some(TargetAgentId::CodexDesktop));
    }

    /// 存量 `stash_aad` 的格式铁律：由 `AgentId` 生成的 AAD 必须与
    /// 旧实现（`TargetAgentId::as_str`）逐字节一致。
    #[test]
    fn stash_aad_bytes_are_stable_via_agent_id() {
        for agent in TargetAgentId::all() {
            let legacy = format!(
                "stash:{}:{path}",
                agent.as_str(),
                path = "/tmp/qwitch/a.json"
            );
            let migrated = format!(
                "stash:{}:{path}",
                AgentId::from(agent).as_str(),
                path = "/tmp/qwitch/a.json"
            );
            assert_eq!(legacy.as_bytes(), migrated.as_bytes(), "agent={agent:?}");
        }
    }

    #[test]
    fn rejects_invalid_agent_ids() {
        for raw in ["", "..evil", "-bad", "UpperCase", "bad/slash"] {
            assert!(AgentId::new(raw).is_err(), "should reject {raw:?}");
        }
        for raw in ["codex_desktop", "qoder_ingress", "cursor", "agent-1"] {
            assert!(AgentId::new(raw).is_ok(), "should accept {raw:?}");
        }
    }

    #[test]
    fn deserialize_rejects_invalid_agent_ids() {
        assert!(serde_json::from_str::<AgentId>(r#""bad/slash""#).is_err());
        assert!(serde_json::from_str::<AgentId>(r#""UpperCase""#).is_err());
        assert_eq!(
            serde_json::from_str::<AgentId>(r#""cursor""#)
                .unwrap()
                .as_str(),
            "cursor"
        );
    }

    #[test]
    fn validator_matches_plugin_id_rules() {
        for raw in [
            "",
            "..evil",
            "-bad",
            "UpperCase",
            "bad/slash",
            "codex_desktop",
            "qoder-ingress-1",
            "agent_1",
            &"a".repeat(64),
            &"a".repeat(65),
        ] {
            assert_eq!(
                AgentId::is_valid(raw),
                crate::plugins::manifest::is_valid_plugin_id(raw),
                "rule drift for {raw:?}"
            );
        }
    }
}
