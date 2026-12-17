use std::path::{Path, PathBuf};

use crate::platform::ClientSpec;
use crate::providers::PathSpec;

pub fn codex_home_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("CODEX_HOME") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    crate::plugins::ingress::common::home_dir().join(".codex")
}

pub fn codex_auth_path() -> PathBuf {
    codex_home_dir().join("auth.json")
}

pub fn client_spec(tool_id: &str) -> Option<ClientSpec> {
    (tool_id == "codex_sub").then_some(ClientSpec {
        mac_app_names: &["Codex.app", "ChatGPT.app"],
        mac_process_names: &["Codex", "ChatGPT"],
        win_exe_names: &["Codex.exe", "ChatGPT.exe"],
        win_process_names: &[],
        win_folder_names: &["Codex", "ChatGPT"],
        mac_sidecar_process_names: &[],
    })
}

pub fn macos_config(tool_id: &str, _app_support: &Path) -> Option<PathBuf> {
    (tool_id == "codex_sub").then(codex_home_dir)
}

pub fn windows_config(tool_id: &str, _roaming: &Path, _local: &Path) -> Option<PathBuf> {
    (tool_id == "codex_sub").then(codex_home_dir)
}

pub const PATH: PathSpec = PathSpec {
    client_spec,
    macos_config,
    windows_config,
};
