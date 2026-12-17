use std::path::{Path, PathBuf};

use crate::platform::ClientSpec;
use crate::providers::PathSpec;

pub fn client_spec(tool_id: &str) -> Option<ClientSpec> {
    (tool_id == "codearts").then_some(ClientSpec {
        mac_app_names: &["CodeArts.app"],
        mac_process_names: &["CodeArts"],
        win_exe_names: &["CodeArts.exe"],
        win_process_names: &[],
        win_folder_names: &["CodeArts"],
        mac_sidecar_process_names: &[],
    })
}

pub fn macos_config(tool_id: &str, app_support: &Path) -> Option<PathBuf> {
    // CodeArts 的 Electron userData 目录为小写 `codearts`
    (tool_id == "codearts").then(|| app_support.join("codearts"))
}

pub fn windows_config(tool_id: &str, roaming: &Path, _local: &Path) -> Option<PathBuf> {
    (tool_id == "codearts").then(|| roaming.join("codearts"))
}

pub const PATH: PathSpec = PathSpec {
    client_spec,
    macos_config,
    windows_config,
};
