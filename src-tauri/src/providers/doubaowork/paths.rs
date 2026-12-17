use std::path::{Path, PathBuf};

use crate::platform::ClientSpec;
use crate::providers::PathSpec;

pub fn client_spec(tool_id: &str) -> Option<ClientSpec> {
    (tool_id == "doubaowork").then_some(ClientSpec {
        mac_app_names: &["DoubaoWork.app"],
        mac_process_names: &["DoubaoWork", "DoubaoWork Browser"],
        win_exe_names: &["DoubaoWork.exe"],
        win_process_names: &[],
        win_folder_names: &["DoubaoWork"],
        mac_sidecar_process_names: &[],
    })
}

pub fn macos_config(tool_id: &str, app_support: &Path) -> Option<PathBuf> {
    (tool_id == "doubaowork").then(|| app_support.join("DoubaoWork"))
}

pub fn windows_config(tool_id: &str, _roaming: &Path, local: &Path) -> Option<PathBuf> {
    (tool_id == "doubaowork").then(|| local.join("DoubaoWork").join("User Data"))
}

pub const PATH: PathSpec = PathSpec {
    client_spec,
    macos_config,
    windows_config,
};
