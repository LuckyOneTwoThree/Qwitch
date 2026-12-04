use std::path::{Path, PathBuf};

use crate::platform::ClientSpec;
use crate::providers::PathSpec;

pub fn client_spec(tool_id: &str) -> Option<ClientSpec> {
    (tool_id == "workbuddy").then_some(ClientSpec {
        mac_app_names: &["WorkBuddy.app"],
        mac_process_names: &["WorkBuddy"],
        win_exe_names: &["WorkBuddy.exe"],
        win_folder_names: &["WorkBuddy"],
        mac_sidecar_process_names: &[],
    })
}

pub fn macos_config(tool_id: &str, app_support: &Path) -> Option<PathBuf> {
    (tool_id == "workbuddy").then(|| app_support.join("CodeBuddyExtension/Data/Public/auth"))
}

pub fn windows_config(tool_id: &str, _roaming: &Path, local: &Path) -> Option<PathBuf> {
    (tool_id == "workbuddy").then(|| {
        local
            .join("CodeBuddyExtension")
            .join("Data")
            .join("Public")
            .join("auth")
    })
}

pub const PATH: PathSpec = PathSpec {
    client_spec,
    macos_config,
    windows_config,
};
