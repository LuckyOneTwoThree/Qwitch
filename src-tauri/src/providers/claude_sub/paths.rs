use std::path::{Path, PathBuf};

use crate::platform::ClientSpec;
use crate::providers::PathSpec;

pub fn claude_config_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("CLAUDE_CONFIG_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    crate::plugins::ingress::common::home_dir().join(".claude")
}

pub fn claude_credentials_path() -> PathBuf {
    claude_config_dir().join(".credentials.json")
}

pub fn client_spec(tool_id: &str) -> Option<ClientSpec> {
    (tool_id == "claude_sub").then_some(ClientSpec {
        mac_app_names: &["Claude.app"],
        mac_process_names: &["Claude"],
        win_exe_names: &["Claude.exe"],
        win_process_names: &[],
        win_folder_names: &["Claude"],
        mac_sidecar_process_names: &[],
    })
}

pub fn macos_config(tool_id: &str, _app_support: &Path) -> Option<PathBuf> {
    (tool_id == "claude_sub").then(claude_config_dir)
}

pub fn windows_config(tool_id: &str, _roaming: &Path, _local: &Path) -> Option<PathBuf> {
    (tool_id == "claude_sub").then(claude_config_dir)
}

pub const PATH: PathSpec = PathSpec {
    client_spec,
    macos_config,
    windows_config,
};
