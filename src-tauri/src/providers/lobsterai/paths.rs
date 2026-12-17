use std::path::{Path, PathBuf};

use crate::platform::ClientSpec;
use crate::providers::PathSpec;

pub fn client_spec(tool_id: &str) -> Option<ClientSpec> {
    (tool_id == "lobsterai").then_some(ClientSpec {
        mac_app_names: &["LobsterAI.app"],
        mac_process_names: &["LobsterAI"],
        win_exe_names: &["LobsterAI.exe"],
        win_process_names: &[],
        win_folder_names: &["LobsterAI"],
        mac_sidecar_process_names: &["openclaw-gateway"],
    })
}

pub fn macos_config(tool_id: &str, app_support: &Path) -> Option<PathBuf> {
    (tool_id == "lobsterai").then(|| app_support.join("LobsterAI"))
}

pub fn windows_config(tool_id: &str, roaming: &Path, _local: &Path) -> Option<PathBuf> {
    (tool_id == "lobsterai").then(|| roaming.join("LobsterAI"))
}

pub const PATH: PathSpec = PathSpec {
    client_spec,
    macos_config,
    windows_config,
};
