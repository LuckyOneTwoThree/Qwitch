use std::path::{Path, PathBuf};

use crate::platform::{find_latest_prefixed_dir, ClientSpec};
use crate::providers::PathSpec;

pub fn client_spec(tool_id: &str) -> Option<ClientSpec> {
    match tool_id {
        "qoder" => Some(ClientSpec {
            mac_app_names: &["Qoder.app"],
            mac_process_names: &["Qoder"],
            win_exe_names: &["Qoder.exe"],
            win_process_names: &[],
            win_folder_names: &["Qoder"],
            mac_sidecar_process_names: &[],
        }),
        "qoder_cn" => Some(ClientSpec {
            mac_app_names: &["Qoder CN.app", "Qoder.app"],
            mac_process_names: &["Qoder CN", "Qoder"],
            win_exe_names: &["Qoder CN.exe", "Qoder.exe"],
            win_process_names: &[],
            win_folder_names: &["Qoder CN", "Qoder"],
            mac_sidecar_process_names: &[],
        }),
        _ => None,
    }
}

pub fn macos_config(tool_id: &str, app_support: &Path) -> Option<PathBuf> {
    match tool_id {
        "qoder" => Some(
            find_latest_prefixed_dir(app_support, "com.qoder.app")
                .unwrap_or_else(|| app_support.join("com.qoder.app")),
        ),
        "qoder_cn" => Some(
            find_latest_prefixed_dir(app_support, "com.qodercn.app")
                .unwrap_or_else(|| app_support.join("com.qodercn.app")),
        ),
        _ => None,
    }
}

pub fn windows_config(tool_id: &str, roaming: &Path, _local: &Path) -> Option<PathBuf> {
    match tool_id {
        "qoder" => Some(
            find_latest_prefixed_dir(roaming, "com.qoder.app")
                .unwrap_or_else(|| roaming.join("com.qoder.app")),
        ),
        "qoder_cn" => Some(
            find_latest_prefixed_dir(roaming, "com.qodercn.app")
                .unwrap_or_else(|| roaming.join("com.qodercn.app")),
        ),
        _ => None,
    }
}

pub const PATH: PathSpec = PathSpec {
    client_spec,
    macos_config,
    windows_config,
};
