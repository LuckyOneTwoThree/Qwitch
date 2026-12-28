use std::path::{Path, PathBuf};

use crate::platform::ClientSpec;
use crate::providers::PathSpec;

use super::edition::WorkBuddyEdition;

fn edition_for(tool_id: &str) -> Option<WorkBuddyEdition> {
    match tool_id {
        "workbuddy" => Some(WorkBuddyEdition::CN),
        "workbuddy_ai" => Some(WorkBuddyEdition::AI),
        _ => None,
    }
}

pub fn modern_auth_dir(edition: WorkBuddyEdition) -> PathBuf {
    if let Ok(custom) = std::env::var(edition.config_dir_env) {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("auth");
        }
    }
    crate::plugins::ingress::common::home_dir()
        .join(edition.home_dir_name)
        .join("auth")
}

fn has_auth_state(dir: &Path, edition: WorkBuddyEdition, include_migrated: bool) -> bool {
    dir.join(edition.auth_filename).exists()
        || dir.join(edition.logout_marker_filename).exists()
        || (include_migrated && dir.join(edition.migrated_marker_filename).exists())
}

fn resolve_auth_dir_with_modern(
    modern: PathBuf,
    legacy: PathBuf,
    edition: WorkBuddyEdition,
) -> PathBuf {
    if has_auth_state(&modern, edition, true) {
        modern
    } else if has_auth_state(&legacy, edition, false) {
        legacy
    } else {
        modern
    }
}

fn resolve_auth_dir(legacy: PathBuf, edition: WorkBuddyEdition) -> PathBuf {
    resolve_auth_dir_with_modern(modern_auth_dir(edition), legacy, edition)
}

pub fn client_spec(tool_id: &str) -> Option<ClientSpec> {
    match tool_id {
        "workbuddy" => Some(ClientSpec {
            mac_app_names: &["WorkBuddy.app"],
            mac_process_names: &["WorkBuddy"],
            win_exe_names: &["WorkBuddy.exe"],
            win_process_names: &["WorkBuddy-app.exe"],
            win_folder_names: &["WorkBuddy"],
            mac_sidecar_process_names: &[],
        }),
        "workbuddy_ai" => Some(ClientSpec {
            mac_app_names: &["WorkBuddy AI.app"],
            mac_process_names: &["WorkBuddy AI"],
            // 国际版历史/不同构建的安装目录与可执行文件名不统一：
            // 实际机器上存在 `WorkBuddyAI\WorkBuddyAI.exe` 与 `WorkBuddy AI\WorkBuddy AI.exe` 两种布局。
            win_exe_names: &["WorkBuddy AI.exe", "WorkBuddyAI.exe"],
            win_process_names: &[],
            win_folder_names: &["WorkBuddy AI", "WorkBuddyAI"],
            mac_sidecar_process_names: &[],
        }),
        _ => None,
    }
}

pub fn macos_config(tool_id: &str, app_support: &Path) -> Option<PathBuf> {
    let edition = edition_for(tool_id)?;
    Some(resolve_auth_dir(
        app_support.join("CodeBuddyExtension/Data/Public/auth"),
        edition,
    ))
}

pub fn windows_config(tool_id: &str, _roaming: &Path, local: &Path) -> Option<PathBuf> {
    let edition = edition_for(tool_id)?;
    Some(resolve_auth_dir(
        local
            .join("CodeBuddyExtension")
            .join("Data")
            .join("Public")
            .join("auth"),
        edition,
    ))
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
        let root =
            std::env::temp_dir().join(format!("qwitch_wb_paths_{label}_{}", uuid::Uuid::new_v4()));
        let modern = root.join("modern");
        let legacy = root.join("legacy");
        std::fs::create_dir_all(&modern).unwrap();
        std::fs::create_dir_all(&legacy).unwrap();
        (root, modern, legacy)
    }

    #[test]
    fn prefers_modern_dir_when_any_modern_state_exists() {
        for edition in [WorkBuddyEdition::CN, WorkBuddyEdition::AI] {
            for marker in [
                edition.auth_filename,
                edition.migrated_marker_filename,
                edition.logout_marker_filename,
            ] {
                let (root, modern, legacy) = temp_pair("modern");
                std::fs::write(modern.join(marker), b"{}").unwrap();
                std::fs::write(legacy.join(edition.auth_filename), b"{}").unwrap();

                assert_eq!(
                    resolve_auth_dir_with_modern(modern.clone(), legacy, edition),
                    modern,
                    "marker {marker} should select modern dir"
                );
                let _ = std::fs::remove_dir_all(root);
            }
        }
    }

    #[test]
    fn falls_back_to_legacy_dir_when_only_legacy_state_exists() {
        for edition in [WorkBuddyEdition::CN, WorkBuddyEdition::AI] {
            for marker in [edition.auth_filename, edition.logout_marker_filename] {
                let (root, modern, legacy) = temp_pair("legacy");
                std::fs::write(legacy.join(marker), b"{}").unwrap();

                assert_eq!(
                    resolve_auth_dir_with_modern(modern, legacy.clone(), edition),
                    legacy,
                    "legacy marker {marker} should select legacy dir"
                );
                let _ = std::fs::remove_dir_all(root);
            }
        }
    }

    #[test]
    fn defaults_to_modern_dir_when_both_are_empty() {
        for edition in [WorkBuddyEdition::CN, WorkBuddyEdition::AI] {
            let (root, modern, legacy) = temp_pair("empty");
            assert_eq!(
                resolve_auth_dir_with_modern(modern.clone(), legacy, edition),
                modern
            );
            let _ = std::fs::remove_dir_all(root);
        }
    }
}
