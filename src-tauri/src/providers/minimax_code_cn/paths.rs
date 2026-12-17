use std::path::{Path, PathBuf};

use crate::platform::ClientSpec;
use crate::providers::PathSpec;

pub fn client_spec(tool_id: &str) -> Option<ClientSpec> {
    (tool_id == "minimax_code_cn").then_some(ClientSpec {
        mac_app_names: &["MiniMax Code.app"],
        mac_process_names: &["MiniMax Code"],
        win_exe_names: &["MiniMax Code.exe"],
        win_process_names: &[],
        win_folder_names: &["MiniMax Code", "MiniMax"],
        mac_sidecar_process_names: &[],
    })
}

pub fn macos_config(tool_id: &str, app_support: &Path) -> Option<PathBuf> {
    (tool_id == "minimax_code_cn").then(|| app_support.join("MiniMax"))
}

pub fn windows_config(tool_id: &str, roaming: &Path, _local: &Path) -> Option<PathBuf> {
    (tool_id == "minimax_code_cn").then(|| roaming.join("MiniMax"))
}

pub const PATH: PathSpec = PathSpec {
    client_spec,
    macos_config,
    windows_config,
};
