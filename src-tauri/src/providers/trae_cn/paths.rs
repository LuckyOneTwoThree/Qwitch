use std::path::{Path, PathBuf};

use crate::platform::ClientSpec;
use crate::providers::PathSpec;

pub fn client_spec(tool_id: &str) -> Option<ClientSpec> {
    match tool_id {
        "trae" => Some(ClientSpec {
            mac_app_names: &["Trae.app"],
            mac_process_names: &["Trae"],
            win_exe_names: &["Trae.exe"],
            win_process_names: &[],
            win_folder_names: &["Trae"],
            mac_sidecar_process_names: &[],
        }),
        "trae_cn" => Some(ClientSpec {
            mac_app_names: &["Trae CN.app"],
            mac_process_names: &["Trae CN"],
            win_exe_names: &["Trae CN.exe"],
            win_process_names: &[],
            win_folder_names: &["Trae CN"],
            mac_sidecar_process_names: &[],
        }),
        _ => None,
    }
}

pub fn macos_config(tool_id: &str, app_support: &Path) -> Option<PathBuf> {
    match tool_id {
        "trae" => Some(app_support.join("Trae/User/globalStorage")),
        "trae_cn" => Some(app_support.join("Trae CN/User/globalStorage")),
        _ => None,
    }
}

pub fn windows_config(tool_id: &str, roaming: &Path, _local: &Path) -> Option<PathBuf> {
    match tool_id {
        "trae" => Some(roaming.join("Trae").join("User").join("globalStorage")),
        "trae_cn" => Some(roaming.join("Trae CN").join("User").join("globalStorage")),
        _ => None,
    }
}

pub const PATH: PathSpec = PathSpec {
    client_spec,
    macos_config,
    windows_config,
};
