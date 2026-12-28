//! ACL 一致性守护。
//!
//! Qwitch 在 `build.rs` 里声明了 `AppManifest::commands`，Tauri 会**强制**校验
//! capability；命令只要漏登记在其中一处，调用就会在运行时被 ACL 拒绝，而前端
//! 往往把错误吞成 `console.warn`，表现为「功能静默失效」。
//!
//! 历史上已经踩过两次（`ensure_upstream_models_cmd` 导致自动模型探测长期不生效），
//! 所以这里把三份清单钉在一起：
//!   1. `src/lib.rs` 的 `generate_handler!` 注册
//!   2. `build.rs` 的 `APP_COMMANDS` 清单
//!   3. `capabilities/default.json` 的 `allow-*` 授权

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("读取 {rel} 失败: {e}"))
}

fn registered_commands(lib: &str) -> BTreeSet<String> {
    let start = lib
        .find("invoke_handler")
        .expect("lib.rs 中找不到 invoke_handler");
    let tail = &lib[start..];
    let end = tail.find("])").expect("invoke_handler 块没有结束");
    let block = &tail[..end];

    let mut out = BTreeSet::new();
    for prefix in ["commands::", "update::"] {
        let mut rest = block;
        while let Some(idx) = rest.find(prefix) {
            rest = &rest[idx + prefix.len()..];
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                out.insert(name);
            }
        }
    }
    out
}

fn manifest_commands(build: &str) -> BTreeSet<String> {
    let start = build
        .find("APP_COMMANDS")
        .expect("build.rs 中找不到 APP_COMMANDS");
    let tail = &build[start..];
    let end = tail.find("];").expect("APP_COMMANDS 数组没有结束");
    tail[..end]
        .split('"')
        .skip(1)
        .step_by(2)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn allowed_commands(caps: &str) -> BTreeSet<String> {
    caps.split('"')
        .filter_map(|s| s.strip_prefix("allow-"))
        .filter(|s| !s.contains(':') && !s.contains('"'))
        .map(|s| s.replace('-', "_"))
        .collect()
}

#[test]
fn every_ipc_command_is_registered_manifested_and_allowed() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let registered = registered_commands(&read(root, "src/lib.rs"));
    let manifested = manifest_commands(&read(root, "build.rs"));
    let allowed = allowed_commands(&read(root, "capabilities/default.json"));

    assert!(!registered.is_empty(), "未能解析出任何已注册命令");

    let missing_manifest: Vec<_> = registered.difference(&manifested).cloned().collect();
    let missing_acl: Vec<_> = registered.difference(&allowed).cloned().collect();
    let orphan_manifest: Vec<_> = manifested.difference(&registered).cloned().collect();

    assert!(
        missing_manifest.is_empty(),
        "build.rs 的 APP_COMMANDS 缺少这些命令（运行时会直接被 ACL 拒绝）：{missing_manifest:?}"
    );
    assert!(
        missing_acl.is_empty(),
        "capabilities/default.json 缺少这些命令的 allow-* 授权：{missing_acl:?}"
    );
    assert!(
        orphan_manifest.is_empty(),
        "build.rs 声明了未在 lib.rs 注册的命令：{orphan_manifest:?}"
    );
}

#[test]
fn tray_capabilities_are_a_subset_of_registered_commands() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let registered = registered_commands(&read(root, "src/lib.rs"));
    let default_raw = read(root, "capabilities/default.json");
    let default_json: serde_json::Value =
        serde_json::from_str(&default_raw).expect("default.json must be valid JSON");
    let default_windows: Vec<&str> = default_json
        .get("windows")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    assert!(
        default_windows.contains(&"main") && default_windows.contains(&"tray"),
        "capabilities/default.json 的 windows 必须同时覆盖 main 与 tray：{default_windows:?}"
    );
    // default.json 同时覆盖 main 与 tray 窗口；tray.json 只保留托盘额外窗口权限。
    let mut tray = allowed_commands(&default_raw);
    tray.extend(allowed_commands(&read(root, "capabilities/tray.json")));
    let unknown: Vec<_> = tray.difference(&registered).cloned().collect();
    assert!(
        unknown.is_empty(),
        "tray 窗口授权了未注册的命令：{unknown:?}"
    );
}

#[test]
fn capsule_capabilities_are_a_subset_of_registered_commands() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let registered = registered_commands(&read(root, "src/lib.rs"));
    let capsule = allowed_commands(&read(root, "capabilities/capsule.json"));
    let unknown: Vec<_> = capsule.difference(&registered).cloned().collect();
    assert!(
        unknown.is_empty(),
        "capsule.json 授权了未注册的命令：{unknown:?}"
    );
    let default_allowed = allowed_commands(&read(root, "capabilities/default.json"));
    let outside_default: Vec<_> = capsule.difference(&default_allowed).cloned().collect();
    assert!(
        outside_default.is_empty(),
        "capsule.json 授权了 default.json 之外的应用命令：{outside_default:?}"
    );
    // 隔离窗口最小权限校验：严禁暴露备份/插件安装/删除账号等高危命令
    for forbidden in [
        "export_encrypted_backup",
        "apply_encrypted_backup",
        "delete_account",
        "install_external_plugin_cmd",
        "save_app_settings",
    ] {
        assert!(
            !capsule.contains(forbidden),
            "capsule.json 不应授权高危命令：{forbidden}"
        );
    }
}

/// 递归收集前端源码文件。
fn collect_frontend_sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_frontend_sources(&path, out);
        } else if matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("ts") | Some("tsx")
        ) && !path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.contains(".test."))
        {
            out.push(path);
        }
    }
}

/// 跳过 `invoke<...>` 的泛型参数，支持嵌套泛型（如 `Record<string, T>`）。
fn skip_generics(source: &str, mut cursor: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    if bytes.get(cursor) != Some(&b'<') {
        return Some(cursor);
    }
    let mut depth = 0usize;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'<' => depth += 1,
            b'>' => {
                if cursor > 0 && bytes[cursor - 1] == b'=' {
                    cursor += 1;
                    continue;
                }
                depth -= 1;
                if depth == 0 {
                    return Some(cursor + 1);
                }
            }
            b'"' | b'\'' | b'`' => {
                let quote = bytes[cursor];
                cursor += 1;
                while cursor < bytes.len() {
                    if bytes[cursor] == b'\\' {
                        cursor += 2;
                        continue;
                    }
                    if bytes[cursor] == quote {
                        break;
                    }
                    cursor += 1;
                }
            }
            _ => {}
        }
        cursor += 1;
    }
    None
}

fn skip_ws(bytes: &[u8], mut cursor: usize) -> usize {
    while bytes.get(cursor).is_some_and(|b| b.is_ascii_whitespace()) {
        cursor += 1;
    }
    cursor
}

fn command_name_at(source: &str, cursor: usize) -> Option<String> {
    let bytes = source.as_bytes();
    let quote = *bytes.get(cursor)?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let rest = &source[cursor + 1..];
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_')
        .collect();
    (!name.is_empty()).then_some(name)
}

/// 从 `invoke("cmd")` / `invoke<T>("cmd")` 里提取命令名。
fn invoked_commands(source: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let bytes = source.as_bytes();
    let mut idx = 0usize;
    while let Some(pos) = source[idx..].find("invoke") {
        let abs = idx + pos;
        idx = abs + "invoke".len();
        if abs > 0 && (bytes[abs - 1].is_ascii_alphanumeric() || bytes[abs - 1] == b'_') {
            continue;
        }
        let mut cursor = skip_ws(bytes, idx);
        if bytes.get(cursor) == Some(&b'<') {
            let Some(next) = skip_generics(source, cursor) else {
                continue;
            };
            cursor = skip_ws(bytes, next);
        }
        if bytes.get(cursor) != Some(&b'(') {
            continue;
        }
        cursor = skip_ws(bytes, cursor + 1);
        if let Some(name) = command_name_at(source, cursor) {
            out.insert(name);
        }
    }
    out
}

/// 解析封装了 `invoke(command, ...)` 的调用点（当前只有 `syncWorkspaceCommand`）。
fn wrapped_invoked_commands(source: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let bytes = source.as_bytes();
    for wrapper in ["syncWorkspaceCommand"] {
        let mut idx = 0usize;
        while let Some(pos) = source[idx..].find(wrapper) {
            let abs = idx + pos;
            idx = abs + wrapper.len();
            if abs > 0 && (bytes[abs - 1].is_ascii_alphanumeric() || bytes[abs - 1] == b'_') {
                continue;
            }
            let mut cursor = skip_ws(bytes, idx);
            if bytes.get(cursor) != Some(&b'(') {
                continue;
            }
            cursor = skip_ws(bytes, cursor + 1);
            if let Some(name) = command_name_at(source, cursor) {
                out.insert(name);
            }
        }
    }
    out
}

/// 前端实际 invoke 的命令，必须在**每个**窗口的 capability 里都被授权。
///
/// 这条不变式比「capability ⊆ 已注册命令」更贴近用户可见的失败：托盘与主窗口加载
/// 同一份 bundle，任何一条命令漏在 tray.json 里，托盘上的合法操作就会在运行时被
/// ACL 拒绝（真机踩过：托盘切换主题触发 save_app_settings 被拒，前端把错误吞成
/// 一条 toast，表现为「按钮点了没反应」）。
#[test]
fn frontend_invoked_commands_are_allowed_in_every_window() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    collect_frontend_sources(&root.join("../src"), &mut files);
    assert!(!files.is_empty(), "未找到任何前端源码");

    let mut invoked = BTreeSet::new();
    for file in files {
        let source = fs::read_to_string(&file).unwrap_or_default();
        invoked.extend(invoked_commands(&source));
        invoked.extend(wrapped_invoked_commands(&source));
    }
    assert!(!invoked.is_empty(), "未能解析出任何 invoke 调用");

    let default_allowed = allowed_commands(&read(root, "capabilities/default.json"));
    let mut tray_allowed = default_allowed.clone();
    tray_allowed.extend(allowed_commands(&read(root, "capabilities/tray.json")));
    for (label, allowed) in [
        ("capabilities/default.json", default_allowed),
        ("capabilities/default.json + tray.json", tray_allowed),
    ] {
        let missing: Vec<_> = invoked.difference(&allowed).cloned().collect();
        assert!(
            missing.is_empty(),
            "{label} 缺少前端实际调用的命令授权（运行时会报 `not allowed by ACL`）：{missing:?}"
        );
    }
}
