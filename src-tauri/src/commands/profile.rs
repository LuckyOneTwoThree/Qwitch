use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use crate::platform::{PlatformHost, ScopedPlatformHost};

use super::{load_app_settings, resolve_client_executable, AppState};

/// 临时解压目录守卫：无论正常返回还是提前 `?` 失败，Drop 时都会清理明文临时目录。
pub(crate) struct TempDirGuard(pub(crate) PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 在目录（含至多 4 层子目录）中查找 Trae CN 的 user-data 根：
/// 即存在 `<root>/User/globalStorage/storage.json` 的目录（跳过符号链接防逃逸）。
fn find_storage_root(dir: &Path, depth: u32) -> Option<PathBuf> {
    if depth > 4 {
        return None;
    }
    if dir
        .join("User")
        .join("globalStorage")
        .join("storage.json")
        .is_file()
    {
        return Some(dir.to_path_buf());
    }
    let rd = std::fs::read_dir(dir).ok()?;
    for entry in rd.flatten() {
        let is_real_dir = entry
            .file_type()
            .map(|t| t.is_dir() && !t.is_symlink())
            .unwrap_or(false);
        if is_real_dir {
            let p = entry.path();
            if let Some(root) = find_storage_root(&p, depth + 1) {
                return Some(root);
            }
        }
    }
    None
}

#[cfg(unix)]
fn set_private_dir_perms(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn set_private_dir_perms(_path: &Path) {}

#[cfg(unix)]
fn set_private_file_perms(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn set_private_file_perms(_path: &Path) {}

fn extract_zip_to(zip_path: &Path, dest: &Path) -> Result<(), String> {
    use std::io::Read;

    const MAX_ZIP_FILE_BYTES: u64 = 200 * 1024 * 1024;
    const MAX_TOTAL_EXTRACTED_BYTES: u64 = 160 * 1024 * 1024;
    const MAX_ARCHIVE_ENTRIES: usize = 4096;
    const SMALL_FILE_CAP: u64 = 16 * 1024 * 1024;
    const VSCDB_FILE_CAP: u64 = 128 * 1024 * 1024;

    let meta = std::fs::metadata(zip_path)
        .map_err(|e| format!("ERR_PROFILE_ARCHIVE_METADATA_FAILED|{e}"))?;
    if meta.len() > MAX_ZIP_FILE_BYTES {
        return Err("ERR_PROFILE_ZIP_TOO_LARGE".into());
    }

    std::fs::create_dir_all(dest)
        .map_err(|e| format!("ERR_PROFILE_EXTRACT_DIR_CREATE_FAILED|{e}"))?;
    set_private_dir_perms(dest);

    let file = std::fs::File::open(zip_path)
        .map_err(|e| format!("ERR_PROFILE_ARCHIVE_OPEN_FAILED|{e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("ERR_PROFILE_ARCHIVE_INVALID|{e}"))?;

    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err("ERR_PROFILE_ZIP_TOO_MANY_ENTRIES".into());
    }

    let mut total_extracted: u64 = 0;

    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("ERR_PROFILE_ARCHIVE_ENTRY_READ_FAILED|{e}"))?;

        if entry.enclosed_name().is_none() {
            return Err("ERR_PROFILE_ZIP_UNSAFE_PATH".into());
        }

        let entry_name = entry
            .name()
            .map_err(|e| format!("ERR_PROFILE_ARCHIVE_ENTRY_NAME_FAILED|{e}"))?;
        let parts: Vec<&str> = entry_name
            .split(['/', '\\'])
            .filter(|s| !s.is_empty())
            .collect();

        if parts.iter().any(|&p| p == ".." || p.contains('\0'))
            || parts.first().is_some_and(|p| p.ends_with(':'))
        {
            return Err("ERR_PROFILE_ZIP_UNSAFE_PATH".into());
        }

        if entry.is_dir()
            || entry.is_symlink()
            || parts.contains(&"__MACOSX")
            || parts.last().is_some_and(|f| f.starts_with("._"))
        {
            continue;
        }

        // 仅允许解压 Trae CN 登录与设备校验所需的白名单文件，并使用常量路径写盘
        let (target_rel, file_cap): (&[&str], u64) =
            if parts.ends_with(&["User", "globalStorage", "storage.json"]) {
                (&["User", "globalStorage", "storage.json"], SMALL_FILE_CAP)
            } else if parts.ends_with(&["User", "globalStorage", "state.vscdb"]) {
                (&["User", "globalStorage", "state.vscdb"], VSCDB_FILE_CAP)
            } else if parts.ends_with(&["aha", "TinyStorage"]) {
                (&["aha", "TinyStorage"], SMALL_FILE_CAP)
            } else {
                continue;
            };

        if entry.size() > file_cap {
            return Err(format!(
                "ERR_PROFILE_ZIP_ENTRY_TOO_LARGE|{}",
                target_rel.join("/")
            ));
        }

        let mut target_path = dest.to_path_buf();
        for seg in target_rel {
            target_path.push(seg);
        }
        if let Some(parent) = target_path.parent() {
            let mut cur = dest.to_path_buf();
            if let Ok(rel_parent) = parent.strip_prefix(dest) {
                for comp in rel_parent.components() {
                    cur.push(comp);
                    if !cur.exists() {
                        std::fs::create_dir_all(&cur)
                            .map_err(|e| format!("ERR_PROFILE_TARGET_DIR_CREATE_FAILED|{e}"))?;
                        set_private_dir_perms(&cur);
                    }
                }
            }
        }

        let mut limited = entry.take(file_cap + 1);
        let mut buf = Vec::new();
        let written = limited
            .read_to_end(&mut buf)
            .map_err(|e| format!("ERR_PROFILE_ENTRY_EXTRACT_FAILED|{e}"))?
            as u64;
        if written > file_cap {
            return Err(format!("ERR_PROFILE_ZIP_BOMB|{}", target_rel.join("/")));
        }

        total_extracted = total_extracted.saturating_add(written);
        if total_extracted > MAX_TOTAL_EXTRACTED_BYTES {
            return Err("ERR_PROFILE_ZIP_TOTAL_TOO_LARGE".into());
        }

        {
            use std::io::Write;
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut out = opts
                .open(&target_path)
                .map_err(|e| format!("ERR_PROFILE_EXTRACT_WRITE_FAILED|{e}"))?;
            out.write_all(&buf)
                .map_err(|e| format!("ERR_PROFILE_EXTRACT_WRITE_FAILED|{e}"))?;
        }
        set_private_file_perms(&target_path);
    }

    Ok(())
}

/// 把用户给的「导出包」解析成 Trae CN 的 user-data 根目录。
/// 支持三种输入，尽量傻瓜化、不用用户理解内部结构：
/// - `.zip` 导出包（自动解压、递归定位）
/// - 文件夹（自动在其及子目录里找 `User/globalStorage/storage.json`）
/// - 直接选中 `storage.json`
///
/// 返回 (根目录, 临时解压目录 RAII 守卫)。
fn resolve_profile_root_input(input: &str) -> Result<(PathBuf, Option<TempDirGuard>), String> {
    let p = PathBuf::from(input.trim());
    if !p.exists() {
        return Err(format!("ERR_PATH_NOT_FOUND_DETAIL|{}", p.display()));
    }
    if p.is_file() {
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if name.ends_with(".zip") {
            let dest =
                std::env::temp_dir().join(format!("qwitch-profile-{}", uuid::Uuid::new_v4()));
            let guard = TempDirGuard(dest.clone());
            extract_zip_to(&p, &dest)?;
            return match find_storage_root(&dest, 0) {
                Some(root) => Ok((root, Some(guard))),
                None => Err("ERR_PROFILE_STORAGE_JSON_MISSING".into()),
            };
        }
        if name == "storage.json" {
            if let Some(root) = p.parent().and_then(|g| g.parent()).and_then(|u| u.parent()) {
                return Ok((root.to_path_buf(), None));
            }
        }
        return Err("ERR_PROFILE_PICK_ZIP_OR_FOLDER".into());
    }
    let root =
        find_storage_root(&p, 0).ok_or_else(|| "ERR_PROFILE_TRAE_STORAGE_NOT_FOUND".to_string())?;
    Ok((root, None))
}

/// 解析导入来源宿主：指定导出包/文件夹时用 ScopedPlatformHost 把 config_dir 指向它，
/// 从而采集该 profile 独立注册的设备身份（多设备方案 A）。
pub(crate) fn resolve_import_host(
    host: &Arc<dyn PlatformHost>,
    tool_id: &str,
    profile: Option<&str>,
) -> Result<(Arc<dyn PlatformHost>, Option<TempDirGuard>), String> {
    match profile.map(str::trim).filter(|s| !s.is_empty()) {
        Some(input) => {
            let (root, guard) = resolve_profile_root_input(input)?;
            let config_dir = root.join("User").join("globalStorage");
            Ok((
                Arc::new(ScopedPlatformHost::new(
                    Arc::clone(host),
                    tool_id,
                    config_dir,
                )),
                guard,
            ))
        }
        None => Ok((Arc::clone(host), None)),
    }
}

fn mask_device_id(id: &str) -> String {
    let chars: Vec<char> = id.chars().collect();
    if chars.len() <= 8 {
        format!("{}****", chars.iter().take(4).collect::<String>())
    } else {
        let prefix: String = chars.iter().take(4).collect();
        let suffix: String = chars[chars.len() - 4..].iter().collect();
        format!("{prefix}****{suffix}")
    }
}

/// 只读预检一个“设备 profile 目录”是否可用于导入：
/// 是否含 storage.json、其设备 ID（脱敏）、是否与当前本机同一设备。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileInspectResult {
    pub has_storage: bool,
    pub storage_path: String,
    pub device_id_masked: Option<String>,
    pub same_as_local: Option<bool>,
}

#[tauri::command]
pub async fn inspect_profile_dir(
    state: State<'_, AppState>,
    tool_id: String,
    profile_dir: String,
) -> Result<ProfileInspectResult, String> {
    let input = profile_dir.trim().to_string();
    if input.is_empty() {
        return Err("ERR_PROFILE_EMPTY".into());
    }
    let host = Arc::clone(&state.host);
    tokio::task::spawn_blocking(move || {
        let (root, _temp_guard) = resolve_profile_root_input(&input)?;
        let storage = root.join("User").join("globalStorage").join("storage.json");
        let has_storage = storage.is_file();
        let config_dir = root.join("User").join("globalStorage");
        let device_id = if has_storage {
            crate::adapter::trae::TraeAdapter::read_device_id_from_config_dir(&config_dir)
        } else {
            None
        };
        let local_id = host
            .client_config_dir(&tool_id)
            .ok()
            .and_then(|d| crate::adapter::trae::TraeAdapter::read_device_id_from_config_dir(&d));
        let same_as_local = match (&device_id, &local_id) {
            (Some(a), Some(b)) => Some(a == b),
            _ => None,
        };
        Ok(ProfileInspectResult {
            has_storage,
            storage_path: storage.to_string_lossy().to_string(),
            device_id_masked: device_id.as_deref().map(mask_device_id),
            same_as_local,
        })
    })
    .await
    .map_err(|e| format!("ERR_PROFILE_PRECHECK_FAILED|{e}"))?
}

/// 原生“选择文件夹”对话框（macOS 需在主线程执行 rfd 弹窗；Windows/Linux 使用异步弹窗并绑定父窗口）。
#[tauri::command]
pub async fn pick_folder(app: AppHandle, default_path: Option<String>) -> Option<String> {
    let default = default_path.filter(|p| !p.trim().is_empty());
    #[cfg(target_os = "macos")]
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let app_c = app.clone();
        let spawn = app.run_on_main_thread(move || {
            let mut dialog = rfd::FileDialog::new();
            if let Some(win) = app_c.get_webview_window("main") {
                dialog = dialog.set_parent(&win);
            }
            if let Some(p) = default.as_deref() {
                if std::path::Path::new(p).exists() {
                    dialog = dialog.set_directory(p);
                }
            }
            let picked = dialog
                .pick_folder()
                .map(|p| p.to_string_lossy().to_string());
            let _ = tx.send(picked);
        });
        if spawn.is_err() {
            return None;
        }
        rx.await.ok().flatten()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut dialog = rfd::AsyncFileDialog::new();
        if let Some(win) = app.get_webview_window("main") {
            dialog = dialog.set_parent(&win);
        }
        if let Some(p) = default.as_deref() {
            if std::path::Path::new(p).exists() {
                dialog = dialog.set_directory(p);
            }
        }
        dialog
            .pick_folder()
            .await
            .map(|h| h.path().to_string_lossy().to_string())
    }
}

/// 原生“选择文件”对话框（用于选择导出的 zip 包）。
#[tauri::command]
pub async fn pick_file(
    app: AppHandle,
    default_path: Option<String>,
    extensions: Option<Vec<String>>,
) -> Option<String> {
    let def = default_path.filter(|p| !p.trim().is_empty());
    let exts: Vec<String> = extensions
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| vec!["zip".to_string()]);
    let locale = if let Some(st) = app.try_state::<AppState>() {
        let db = Arc::clone(&st.db);
        tokio::task::spawn_blocking(move || {
            crate::i18n::resolve_locale(&load_app_settings(&db).locale)
        })
        .await
        .unwrap_or_else(|_| crate::i18n::resolve_locale("system"))
    } else {
        crate::i18n::resolve_locale("system")
    };
    #[cfg(target_os = "macos")]
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let app_c = app.clone();
        let spawn = app.run_on_main_thread(move || {
            let ext_refs: Vec<&str> = exts.iter().map(String::as_str).collect();
            let filter_label = if ext_refs.contains(&"json") {
                crate::i18n::file_dialog_filter_plugin(locale)
            } else {
                crate::i18n::file_dialog_filter_trae_export(locale)
            };
            let mut dialog = rfd::FileDialog::new().add_filter(filter_label, &ext_refs);
            if let Some(win) = app_c.get_webview_window("main") {
                dialog = dialog.set_parent(&win);
            }
            if let Some(p) = def.as_deref() {
                let path = std::path::Path::new(p);
                if path.is_dir() {
                    dialog = dialog.set_directory(path);
                }
            }
            let picked = dialog.pick_file().map(|p| p.to_string_lossy().to_string());
            let _ = tx.send(picked);
        });
        if spawn.is_err() {
            return None;
        }
        rx.await.ok().flatten()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let ext_refs: Vec<&str> = exts.iter().map(String::as_str).collect();
        let filter_label = if ext_refs.contains(&"json") {
            crate::i18n::file_dialog_filter_plugin(locale)
        } else {
            crate::i18n::file_dialog_filter_trae_export(locale)
        };
        let mut dialog = rfd::AsyncFileDialog::new().add_filter(filter_label, &ext_refs);
        if let Some(win) = app.get_webview_window("main") {
            dialog = dialog.set_parent(&win);
        }
        if let Some(p) = def.as_deref() {
            let path = std::path::Path::new(p);
            if path.is_dir() {
                dialog = dialog.set_directory(path);
            }
        }
        dialog
            .pick_file()
            .await
            .map(|h| h.path().to_string_lossy().to_string())
    }
}

/// 拉起某工具的隔离 profile（`--user-data-dir`），用于首次在该 profile 登录以注册独立设备。
/// 返回 profile 根目录（即 `--user-data-dir` 指向目录），供后续按 profile 导入采集设备身份。
#[tauri::command]
pub async fn launch_tool_profile(
    state: State<'_, AppState>,
    tool_id: String,
    profile_dir: String,
) -> Result<String, String> {
    let dir = profile_dir.trim().to_string();
    if dir.is_empty() {
        return Err("ERR_PROFILE_DIR_EMPTY".into());
    }
    let Some(adapter) = super::tool_adapter(&state, &tool_id) else {
        return Err(format!("ERR_TOOL_UNKNOWN|{tool_id}"));
    };
    if !adapter.manifest().capabilities.supports_multi_instance {
        return Err(format!(
            "ERR_TOOL_ISOLATED_LAUNCH_UNSUPPORTED|{}",
            adapter.manifest().name
        ));
    }
    let db = Arc::clone(&state.db);
    let host = Arc::clone(&state.host);
    tokio::task::spawn_blocking(move || {
        let settings = load_app_settings(&db);
        let exe = resolve_client_executable(host.as_ref(), &settings, &tool_id)
            .ok_or_else(|| format!("ERR_PROFILE_CLIENT_PATH_NOT_FOUND|{tool_id}"))?;
        let profile = PathBuf::from(dir);
        std::fs::create_dir_all(&profile)
            .map_err(|e| format!("ERR_PROFILE_DIR_CREATE_FAILED|{e}"))?;
        let extensions_dir = profile.join("extensions");
        std::fs::create_dir_all(&extensions_dir).ok();
        let args = vec![
            "--user-data-dir".to_string(),
            profile.to_string_lossy().to_string(),
            "--extensions-dir".to_string(),
            extensions_dir.to_string_lossy().to_string(),
        ];
        host.launch_client(&exe, &args).map_err(|e| e.to_string())?;
        Ok(profile.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?
}

#[cfg(test)]
mod profile_resolve_tests {
    use super::*;

    #[test]
    fn resolve_profile_root_supports_dir_nested_and_storage_json() {
        let base = std::env::temp_dir().join(format!("qw_profile_{}", uuid::Uuid::new_v4()));
        let root = base.join("Trae CN");
        std::fs::create_dir_all(root.join("User/globalStorage")).unwrap();
        std::fs::write(root.join("User/globalStorage/storage.json"), b"{}").unwrap();

        // 直接选 user-data 根
        let (r1, t1) = resolve_profile_root_input(root.to_str().unwrap()).unwrap();
        assert_eq!(r1, root);
        assert!(t1.is_none());

        // 选上级目录（递归定位）
        let (r2, _) = resolve_profile_root_input(base.to_str().unwrap()).unwrap();
        assert_eq!(r2, root);

        // 直接选 storage.json
        let sj = root.join("User/globalStorage/storage.json");
        let (r3, _) = resolve_profile_root_input(sj.to_str().unwrap()).unwrap();
        assert_eq!(r3, root);

        // 不存在的路径报错
        assert!(resolve_profile_root_input("/no/such/path/xyz").is_err());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn resolve_profile_root_extracts_valid_zip_and_guard_cleans_up_temp_dir() {
        use std::io::Write;

        let base = std::env::temp_dir().join(format!("qw_zip_ok_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let zip_path = base.join("TraeCN-profile.zip");

        let file = std::fs::File::create(&zip_path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();

        writer
            .start_file("Trae CN/User/globalStorage/storage.json", opts)
            .unwrap();
        writer
            .write_all(br#"{"iCubeAuthInfo://icube-dc:dev123":"{}"}"#)
            .unwrap();

        writer.start_file("Trae CN/aha/TinyStorage", opts).unwrap();
        writer.write_all(b"tiny-token").unwrap();

        writer.start_file("Trae CN/ignored.txt", opts).unwrap();
        writer.write_all(b"should-not-extract").unwrap();

        writer
            .start_file("__MACOSX/Trae CN/User/globalStorage/._storage.json", opts)
            .unwrap();
        writer.write_all(b"apple-double").unwrap();

        writer.finish().unwrap();

        let (root, guard) = resolve_profile_root_input(zip_path.to_str().unwrap()).unwrap();
        assert!(guard.is_some());
        assert!(root.join("User/globalStorage/storage.json").is_file());
        assert!(root.join("aha/TinyStorage").is_file());
        assert!(!root.join("ignored.txt").exists());
        assert!(!root.join("Trae CN").exists());

        let extracted_dir = root.clone();
        assert!(extracted_dir.exists());
        drop(guard);
        assert!(!extracted_dir.exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn extract_zip_to_rejects_zip_slip_traversal() {
        use std::io::Write;

        let base = std::env::temp_dir().join(format!("qw_zip_slip_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let zip_path = base.join("malicious.zip");
        let dest = base.join("dest");

        let file = std::fs::File::create(&zip_path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        writer.start_file("../../escape.txt", opts).unwrap();
        writer.write_all(b"evil").unwrap();
        writer.finish().unwrap();

        let err = extract_zip_to(&zip_path, &dest).unwrap_err();
        // 错误码化后「非法路径」描述在词典里，断言码即可
        assert!(
            err.contains("ERR_PROFILE_ZIP_UNSAFE_PATH"),
            "unexpected err: {err}"
        );
        assert!(!base.join("escape.txt").exists());

        let _ = std::fs::remove_dir_all(&base);
    }
}

/// 启动指定工具的官方客户端（不注入多开参数）。
///
/// 用途：某些工具的凭据由客户端自行托管与刷新（如码道 CodeArts 的
/// AK/SK 走一次性 refresh token 轮换，Qwitch 不应代刷）。当凭据过期时，
/// UI 上给用户一个「打开客户端」按钮，由客户端完成刷新，比让用户自己去
/// 找安装路径更省事。
///
/// **安全**：可执行文件经 `resolve_client_executable` → `validate_client_executable`
/// 双重校验（名称白名单 + bundle 结构 + 受信任安装目录），与切号路径同一套约束。
#[tauri::command]
pub async fn launch_tool_client(
    state: State<'_, AppState>,
    tool_id: String,
) -> Result<String, String> {
    let db = Arc::clone(&state.db);
    let host = Arc::clone(&state.host);
    tokio::task::spawn_blocking(move || {
        let settings = load_app_settings(&db);
        let exe = resolve_client_executable(host.as_ref(), &settings, &tool_id)
            .ok_or_else(|| format!("ERR_PROFILE_CLIENT_PATH_MISSING|{tool_id}"))?;
        host.launch_client(&exe, &[])
            .map_err(|e| format!("ERR_PROFILE_CLIENT_START_FAILED|{tool_id} / {e}"))?;
        Ok(exe.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?
}
