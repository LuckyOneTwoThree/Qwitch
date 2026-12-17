use std::path::{Path, PathBuf};

use crate::platform::ClientSpec;
use crate::providers::PathSpec;

pub fn copilot_config_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let trimmed = local.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed).join("github-copilot");
            }
        }
    }
    crate::plugins::ingress::common::home_dir()
        .join(".config")
        .join("github-copilot")
}

pub fn copilot_config_candidates() -> Vec<PathBuf> {
    let dir = copilot_config_dir();
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut paths = vec![dir.join("apps.json"), dir.join("hosts.json")];
    #[cfg(target_os = "macos")]
    {
        let app_support = crate::plugins::ingress::common::home_dir()
            .join("Library")
            .join("Application Support")
            .join("github-copilot");
        paths.push(app_support.join("apps.json"));
        paths.push(app_support.join("hosts.json"));
    }
    paths
}

pub fn gh_hosts_yml_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            let trimmed = appdata.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed).join("GitHub CLI").join("hosts.yml");
            }
        }
    }
    crate::plugins::ingress::common::home_dir()
        .join(".config")
        .join("gh")
        .join("hosts.yml")
}

pub fn client_spec(tool_id: &str) -> Option<ClientSpec> {
    (tool_id == "github_copilot").then_some(ClientSpec {
        mac_app_names: &["Visual Studio Code.app"],
        mac_process_names: &["Code Helper"],
        win_exe_names: &["Code.exe"],
        win_process_names: &[],
        win_folder_names: &["github-copilot"],
        mac_sidecar_process_names: &[],
    })
}

pub fn macos_config(tool_id: &str, _app_support: &Path) -> Option<PathBuf> {
    (tool_id == "github_copilot").then(copilot_config_dir)
}

pub fn windows_config(tool_id: &str, _roaming: &Path, local: &Path) -> Option<PathBuf> {
    (tool_id == "github_copilot").then(|| local.join("github-copilot"))
}

pub const PATH: PathSpec = PathSpec {
    client_spec,
    macos_config,
    windows_config,
};
