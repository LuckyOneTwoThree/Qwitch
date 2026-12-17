use std::path::{Path, PathBuf};

use crate::platform::ClientSpec;
use crate::providers::PathSpec;

const AUTH_FILENAME: &str = "workbuddy-desktop-ai.info";
const MIGRATED_MARKER_FILENAME: &str = "workbuddy-desktop-ai.info.migrated";
const LOGOUT_MARKER_FILENAME: &str = "workbuddy-desktop-ai.info.logged-out";

pub fn modern_auth_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("WORKBUDDY_AI_CONFIG_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("auth");
        }
    }
    crate::plugins::ingress::common::home_dir()
        .join(".workbuddy-ai")
        .join("auth")
}

fn has_auth_state(dir: &Path, include_migrated: bool) -> bool {
    dir.join(AUTH_FILENAME).exists()
        || dir.join(LOGOUT_MARKER_FILENAME).exists()
        || (include_migrated && dir.join(MIGRATED_MARKER_FILENAME).exists())
}

fn resolve_auth_dir_with_modern(modern: PathBuf, legacy: PathBuf) -> PathBuf {
    if has_auth_state(&modern, true) {
        modern
    } else if has_auth_state(&legacy, false) {
        legacy
    } else {
        modern
    }
}

fn resolve_auth_dir(legacy: PathBuf) -> PathBuf {
    resolve_auth_dir_with_modern(modern_auth_dir(), legacy)
}

pub fn client_spec(tool_id: &str) -> Option<ClientSpec> {
    (tool_id == "workbuddy_ai").then_some(ClientSpec {
        mac_app_names: &["WorkBuddy AI.app"],
        mac_process_names: &["WorkBuddy AI"],
        // 国际版历史/不同构建的安装目录与可执行文件名不统一：
        // 实际机器上存在 `WorkBuddyAI\WorkBuddyAI.exe` 与 `WorkBuddy AI\WorkBuddy AI.exe` 两种布局。
        win_exe_names: &["WorkBuddy AI.exe", "WorkBuddyAI.exe"],
        win_process_names: &[],
        win_folder_names: &["WorkBuddy AI", "WorkBuddyAI"],
        mac_sidecar_process_names: &[],
    })
}

pub fn macos_config(tool_id: &str, app_support: &Path) -> Option<PathBuf> {
    (tool_id == "workbuddy_ai")
        .then(|| resolve_auth_dir(app_support.join("CodeBuddyExtension/Data/Public/auth")))
}

pub fn windows_config(tool_id: &str, _roaming: &Path, local: &Path) -> Option<PathBuf> {
    (tool_id == "workbuddy_ai").then(|| {
        resolve_auth_dir(
            local
                .join("CodeBuddyExtension")
                .join("Data")
                .join("Public")
                .join("auth"),
        )
    })
}

pub const PATH: PathSpec = PathSpec {
    client_spec,
    macos_config,
    windows_config,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_pair(label: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "qwitch_wb_ai_paths_{label}_{}",
            uuid::Uuid::new_v4()
        ));
        let modern = root.join("modern");
        let legacy = root.join("legacy");
        std::fs::create_dir_all(&modern).unwrap();
        std::fs::create_dir_all(&legacy).unwrap();
        (root, modern, legacy)
    }

    #[test]
    fn prefers_modern_dir_when_any_modern_state_exists() {
        for marker in [
            AUTH_FILENAME,
            MIGRATED_MARKER_FILENAME,
            LOGOUT_MARKER_FILENAME,
        ] {
            let (root, modern, legacy) = temp_pair("modern");
            std::fs::write(modern.join(marker), b"{}").unwrap();
            std::fs::write(legacy.join(AUTH_FILENAME), b"{}").unwrap();

            assert_eq!(
                resolve_auth_dir_with_modern(modern.clone(), legacy),
                modern,
                "marker {marker} should select modern dir"
            );
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn falls_back_to_legacy_dir_when_only_legacy_state_exists() {
        for marker in [AUTH_FILENAME, LOGOUT_MARKER_FILENAME] {
            let (root, modern, legacy) = temp_pair("legacy");
            std::fs::write(legacy.join(marker), b"{}").unwrap();

            assert_eq!(
                resolve_auth_dir_with_modern(modern, legacy.clone()),
                legacy,
                "legacy marker {marker} should select legacy dir"
            );
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn defaults_to_modern_dir_when_both_are_empty() {
        let (root, modern, legacy) = temp_pair("empty");
        assert_eq!(resolve_auth_dir_with_modern(modern.clone(), legacy), modern);
        let _ = std::fs::remove_dir_all(root);
    }
}
