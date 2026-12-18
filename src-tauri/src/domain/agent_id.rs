//! 插件化边界的 Agent 标识类型（Phase 0）。
//!
//! 本模块只新增类型，不替换既有 [`TargetAgentId`](super::pools::TargetAgentId)：
//! - [`BuiltinAgentId`] 保留 `Copy` 与穷尽匹配，供内核与 `agent_wiring` 内部继续使用；
//! - [`AgentId`] 作为注册表、命令 DTO 与 SQLite 边界使用的开放字符串类型。
//!
//! `AgentId` 使用 `#[serde(transparent)]`，序列化结果与原始字符串完全一致，
//! 不会改变 `agent_bindings.agent_id` 或 `stash_aad` 的存量字节。

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

use super::pools::TargetAgentId;

/// 内置 Agent 的封闭枚举。
///
/// 与 `TargetAgentId` 保持一一对应，顺序也保持一致；两者之间提供无损转换，
/// 便于 Phase 1/2 逐步把边界迁移到 [`AgentId`] 而不破坏内部穷尽匹配。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuiltinAgentId {
    CodexDesktop,
    ClaudeDesktop,
    Dsh,
    Opencode,
    Mimo,
    Zcode,
    Hermes,
}

impl BuiltinAgentId {
    /// 与 [`TargetAgentId::all`] 完全相同的顺序。
    pub const ALL: [Self; 7] = [
        Self::Dsh,
        Self::Opencode,
        Self::CodexDesktop,
        Self::ClaudeDesktop,
        Self::Mimo,
        Self::Zcode,
        Self::Hermes,
    ];

    pub fn all() -> [Self; 7] {
        Self::ALL
    }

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
}

impl From<TargetAgentId> for BuiltinAgentId {
    fn from(agent: TargetAgentId) -> Self {
        match agent {
            TargetAgentId::CodexDesktop => Self::CodexDesktop,
            TargetAgentId::ClaudeDesktop => Self::ClaudeDesktop,
            TargetAgentId::Dsh => Self::Dsh,
            TargetAgentId::Opencode => Self::Opencode,
            TargetAgentId::Mimo => Self::Mimo,
            TargetAgentId::Zcode => Self::Zcode,
            TargetAgentId::Hermes => Self::Hermes,
        }
    }
}

impl From<BuiltinAgentId> for TargetAgentId {
    fn from(agent: BuiltinAgentId) -> Self {
        match agent {
            BuiltinAgentId::CodexDesktop => Self::CodexDesktop,
            BuiltinAgentId::ClaudeDesktop => Self::ClaudeDesktop,
            BuiltinAgentId::Dsh => Self::Dsh,
            BuiltinAgentId::Opencode => Self::Opencode,
            BuiltinAgentId::Mimo => Self::Mimo,
            BuiltinAgentId::Zcode => Self::Zcode,
            BuiltinAgentId::Hermes => Self::Hermes,
        }
    }
}

/// 开放的 Agent 标识（注册表 / 命令 / 存储边界）。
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
    pub fn builtin(&self) -> Option<BuiltinAgentId> {
        BuiltinAgentId::from_id(&self.0)
    }
}

impl From<BuiltinAgentId> for AgentId {
    fn from(agent: BuiltinAgentId) -> Self {
        Self(agent.as_str().to_string())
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
    fn builtin_enum_matches_target_agent_id() {
        assert_eq!(BuiltinAgentId::all(), TargetAgentId::all().map(Into::into));
        for agent in TargetAgentId::all() {
            let builtin = BuiltinAgentId::from(agent);
            assert_eq!(builtin.as_str(), agent.as_str());
            assert_eq!(BuiltinAgentId::from_id(agent.as_str()), Some(builtin));
            assert_eq!(TargetAgentId::from(builtin), agent);
        }
    }

    #[test]
    fn agent_id_is_serde_transparent() {
        let id = AgentId::from(BuiltinAgentId::CodexDesktop);
        let json = serde_json::to_string(&id).expect("serialize");
        assert_eq!(json, "\"codex_desktop\"");
        let parsed: AgentId = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, id);
        assert_eq!(parsed.builtin(), Some(BuiltinAgentId::CodexDesktop));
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
