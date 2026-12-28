use async_trait::async_trait;
use keyring::Entry;
use rand::RngCore;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;

const KEYRING_SERVICE: &str = "dev.qwitch.app";
const LEGACY_KEYRING_SERVICE: &str = "dev.quiver.app";
const KEYRING_MASTER_USER: &str = "master_key_v1";

/// 本次构建是否来自「已签名发布」流程（build.rs 依据 `QWITCH_SIGNED` 注入）。
///
/// 签名版的钥匙串 ACL 绑定签名身份，覆盖升级不会失效，因此新装不再把主密钥
/// 明文镜像落盘；未签名构建保持既有行为（macOS 保留 0600 兜底镜像）。
///
/// 用函数而不是 `const`：`env!` 与字符串字面量的比较在 const 语境下尚未稳定。
fn signed_build() -> bool {
    env!("QWITCH_SIGNED") == "1"
}

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 为子进程隐藏控制台窗口（仅在 Windows 生效，其他平台为空操作）。
///
/// release 构建使用 `windows_subsystem = "windows"`，进程本身没有控制台。此时 spawn
/// 控制台程序（`tasklist` / `taskkill` / `node` / `bun` 等）会让 Windows 为子进程
/// **新建**一个控制台窗口并闪一下黑框。凡是只读取输出、不面向用户的探测型子进程，
/// 都必须经过本函数，否则会出现周期性闪窗。
///
/// 统一收口到 platform，避免各模块各自写 `creation_flags` 时漏掉某一处。
pub fn hide_console_std(cmd: &mut Command) -> &mut Command {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW)
    }
    #[cfg(not(target_os = "windows"))]
    {
        cmd
    }
}

/// 带超时的同步子进程执行（读取 stdout/stderr 后限时等待退出，超时则强杀，避免 Windows WMI/杀毒挂死工作线程）。
///
/// 子进程退出后仍给读取线程一个**宽限期**：若孙进程继承了 stdout/stderr 管道并一直不关闭，
/// `read_to_end` 永不返回，直接 `join()` 会把阻塞线程永久挂死（此时超时保护已失效）。
/// 宽限期满即放弃该流（返回空），读取线程随管道关闭自然结束。
/// 带超时的子进程退出码等待（不捕获 stdout/stderr，适合 `open -a` 等只看退出状态的命令）。
#[cfg(target_os = "macos")]
fn run_status_with_timeout(
    mut cmd: Command,
    timeout: Duration,
) -> std::io::Result<std::process::ExitStatus> {
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = cmd.spawn()?;
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "command timed out",
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

pub fn run_command_with_timeout(
    mut cmd: Command,
    timeout: Duration,
) -> std::io::Result<std::process::Output> {
    use std::io::Read;
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let (stdout_tx, stdout_rx) = std::sync::mpsc::channel();
    let (stderr_tx, stderr_rx) = std::sync::mpsc::channel();
    let _stdout_thread = child.stdout.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            let _ = stdout_tx.send(buf);
        })
    });
    let _stderr_thread = child.stderr.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            let _ = stderr_tx.send(buf);
        })
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait()? {
            Some(status) => break status,
            None => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "subprocess timed out",
                    ));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    };
    // 子进程已退出，正常情况下管道立刻 EOF；给 2s 宽限期兜住孙进程持有管道的情况
    let grace = Duration::from_secs(2);
    let stdout = stdout_rx.recv_timeout(grace).unwrap_or_default();
    let stderr = stderr_rx.recv_timeout(grace).unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// [`hide_console_std`] 的 tokio 版本。
pub fn hide_console_tokio(cmd: &mut tokio::process::Command) -> &mut tokio::process::Command {
    #[cfg(target_os = "windows")]
    {
        // tokio::process::Command 自带 CreationFlags 支持，无需再导入 CommandExt
        cmd.creation_flags(CREATE_NO_WINDOW)
    }
    #[cfg(not(target_os = "windows"))]
    {
        cmd
    }
}

/// 异步子进程的限时等待：超时先 `start_kill` 再 `wait` 回收，避免子进程不退出时
/// `.status().await` 永久挂住调用方（切号 / 拉起流程会整个卡死）。
#[cfg(any(target_os = "macos", target_os = "windows"))]
async fn wait_status_with_timeout(
    mut cmd: tokio::process::Command,
    timeout: Duration,
) -> Option<std::process::ExitStatus> {
    let mut child = cmd.spawn().ok()?;
    match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => Some(status),
        Ok(Err(_)) => None,
        Err(_) => {
            // 超时：必须先 start_kill 再 wait，否则 wait 永久阻塞、kill 永远不会执行
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            None
        }
    }
}

#[cfg(target_os = "macos")]
fn escape_pgrep_regex(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if matches!(
            ch,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '^' | '$' | '|'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[cfg(target_os = "macos")]
fn apply_mac_user_filter(cmd: &mut tokio::process::Command) {
    if let Ok(user) = std::env::var("USER") {
        let trimmed = user.trim();
        if !trimmed.is_empty() {
            cmd.args(["-u", trimmed]);
        }
    }
}

/// 等待并（必要时）强制结束某 app 的全部辅助进程（Renderer/GPU/utility 等）。
/// 用于切号：主进程退出后仍残留的 helper 会占用单实例锁/用户数据，导致重启秒退。
#[cfg(target_os = "macos")]
async fn cleanup_bundle_leftovers(app_names: &[String], extra_ms: u64) {
    for app_name in app_names {
        let needle = format!("/{}/Contents/", escape_pgrep_regex(app_name));
        let deadline = Instant::now() + Duration::from_millis(extra_ms);
        loop {
            let mut pgrep_cmd = tokio::process::Command::new("pgrep");
            apply_mac_user_filter(&mut pgrep_cmd);
            pgrep_cmd
                .args(["-f", &needle])
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let running = wait_status_with_timeout(pgrep_cmd, Duration::from_secs(3))
                .await
                .map(|s| s.success())
                .unwrap_or(false);
            if !running {
                break;
            }
            if Instant::now() >= deadline {
                let mut pkill_cmd = tokio::process::Command::new("pkill");
                apply_mac_user_filter(&mut pkill_cmd);
                pkill_cmd
                    .args(["-KILL", "-f", &needle])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                let _ = wait_status_with_timeout(pkill_cmd, Duration::from_secs(5)).await;
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

/// 在给定预算内轮询「主进程是否已退出」，退出即返回 true。
async fn wait_until_stopped(
    primary_names: &[String],
    proc_names: &[String],
    budget_ms: u64,
) -> Result<bool, HostError> {
    let p_clone = primary_names.to_vec();
    let proc_clone = proc_names.to_vec();
    let deadline = Instant::now() + Duration::from_millis(budget_ms);
    loop {
        let p = p_clone.clone();
        let pr = proc_clone.clone();
        let running = tokio::task::spawn_blocking(move || {
            NativePlatformHost::is_client_running_names(&p, &pr)
        })
        .await
        .map_err(|e| HostError::OperationFailed(e.to_string()))??;
        if !running {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// 终止客户端自带的常驻子进程（网关/本地服务）。
///
/// 这些进程不在 `.app` bundle 内，`cleanup_bundle_leftovers` 抓不到。客户端被
/// 外部终止后它们会变成孤儿并继续占用客户端数据目录，下一次启动的新实例会
/// 拒绝迁移（有道龙虾 `openclaw-gateway` → 「Another gateway already owns this
/// state directory」→ 客户端弹「AI 引擎网关启动失败」）。
#[cfg(target_os = "macos")]
async fn stop_mac_sidecar_processes(names: &[&str], budget_ms: u64) {
    let current_user = std::env::var("USER").ok().filter(|u| !u.trim().is_empty());
    for name in names {
        let escaped = escape_pgrep_regex(name);
        let needle = format!("(^|/){escaped}( |$)");
        let build_args = |extra: Option<&str>| {
            let mut args: Vec<String> = Vec::new();
            if let Some(flag) = extra {
                args.push(flag.to_string());
            }
            if let Some(ref user) = current_user {
                args.push("-u".to_string());
                args.push(user.clone());
            }
            args.push("-f".to_string());
            args.push(needle.clone());
            args
        };
        let is_alive = || {
            let args = build_args(None);
            async move {
                let mut cmd = tokio::process::Command::new("pgrep");
                cmd.args(&args).stdout(Stdio::null()).stderr(Stdio::null());
                wait_status_with_timeout(cmd, Duration::from_secs(3))
                    .await
                    .map(|s| s.success())
                    .unwrap_or(false)
            }
        };
        if !is_alive().await {
            continue;
        }
        let term_args = build_args(Some("-TERM"));
        let mut term_cmd = tokio::process::Command::new("pkill");
        term_cmd
            .args(&term_args)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = wait_status_with_timeout(term_cmd, Duration::from_secs(5)).await;
        let deadline = Instant::now() + Duration::from_millis(budget_ms.max(500));
        while is_alive().await {
            if Instant::now() >= deadline {
                let kill_args = build_args(Some("-KILL"));
                let mut kill_cmd = tokio::process::Command::new("pkill");
                kill_cmd
                    .args(&kill_args)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                let _ = wait_status_with_timeout(kill_cmd, Duration::from_secs(5)).await;
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

#[derive(Debug, Error)]
pub enum HostError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Keyring error: {0}")]
    Keyring(String),
    #[error("Platform operation unsupported or failed: {0}")]
    OperationFailed(String),
}

#[derive(Debug, Clone)]
pub struct ClientSpec {
    pub mac_app_names: &'static [&'static str],
    pub mac_process_names: &'static [&'static str],
    /// 客户端自带的**常驻子进程**（网关/本地服务）。
    ///
    /// 这些进程不在 `.app` bundle 内，`cleanup_bundle_leftovers` 抓不到；
    /// 客户端被外部终止后会变成孤儿并继续占用它自己的数据目录，
    /// 下次启动的新实例会因此拒绝迁移（有道龙虾的 `openclaw-gateway` 就是这样：
    /// 日志 `Another gateway (pid …) already owns this state directory`，
    /// 客户端弹「AI 引擎网关启动失败」）。
    pub mac_sidecar_process_names: &'static [&'static str],
    pub win_exe_names: &'static [&'static str],
    /// Windows 运行期主进程名（可执行入口名之外的真正常驻进程名）。
    ///
    /// 例如 WorkBuddy 的安装入口是 `WorkBuddy.exe`（启动器），它拉起并常驻的
    /// 实际主进程是 `WorkBuddy-app.exe`；只看入口名会把「运行中」误判为「未运行」。
    /// 空切片表示与 `win_exe_names` 相同。
    pub win_process_names: &'static [&'static str],
    pub win_folder_names: &'static [&'static str],
}

/// 把盘符展开为 `<盘符>:\Program Files` 与 `<盘符>:\Program Files (x86)` 信任根。
///
/// 盘符来源与目录存在性由调用方注入：Windows 传固定盘与真实 `is_dir()`，
/// 单测可在任意平台验证展开规则。非 Windows 构建只在单测中调用。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn extra_program_files_roots<I, F>(drive_letters: I, dir_exists: F) -> Vec<PathBuf>
where
    I: IntoIterator<Item = char>,
    F: Fn(&Path) -> bool,
{
    let mut roots = Vec::new();
    for letter in drive_letters {
        for folder in ["Program Files", "Program Files (x86)"] {
            let root = PathBuf::from(format!("{letter}:\\{folder}"));
            if dir_exists(&root) {
                roots.push(root);
            }
        }
    }
    roots
}

/// 判断盘符是否为固定本地磁盘（`GetDriveTypeW == DRIVE_FIXED`）。
///
/// 刻意排除可移动盘（U 盘 / 移动硬盘）与网络盘：FAT32/exFAT 上的 `Program Files`
/// 不继承管理员独占 ACL，普通用户可写，放行即绕过「目录可信」的前提。
#[cfg(target_os = "windows")]
fn is_fixed_drive(letter: char) -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
    }
    const DRIVE_FIXED: u32 = 3;
    let mut root: Vec<u16> = format!("{letter}:\\").encode_utf16().collect();
    root.push(0);
    unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_FIXED }
}

/// 校验可执行文件的名称与形态是否符合该工具的官方客户端。
///
/// 只做「名称白名单 + 可执行形态（macOS `.app` bundle / Windows `.exe`）」校验，
/// **不**校验所在目录。目录是否可信由 [`validate_client_executable`] 结合受信任
/// 安装根目录与用户显式信任列表判断；保存自定义路径时需要先单独调用本函数，
/// 再决定是否要求用户确认信任。
/// 把用户填写的自定义路径归一成真正的客户端可执行路径。
///
/// Windows 上官方安装器常把主程序放在 `%LOCALAPPDATA%\<产品>\Application\<exe>`，
/// 用户很容易直接选中或粘贴 `Application` 目录；这里在目录内按白名单 exe 名解析，
/// 避免把合法国路径误判成「可执行文件名不受支持」。macOS 同样兼容选中包含 `.app`
/// 的上级目录；非白名单文件保持原样交给后续校验拒绝。
fn trim_client_path_noise(s: &str) -> &str {
    s.trim_matches(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '\u{feff}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
            )
    })
}

/// 归一化用户输入的自定义客户端路径。
///
/// Windows 资源管理器「复制文件地址」会在路径两侧附带双引号，属性页会附带
/// `\u{202a}` 等不可见方向控制符，PowerShell 常见单引号；统一剥除后再校验。
pub fn normalize_client_path(raw: &str) -> &str {
    let trimmed = trim_client_path_noise(raw);
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trim_client_path_noise(&trimmed[1..trimmed.len() - 1])
    } else {
        trimmed
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn is_ignored_win_subdir(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "user data"
            | "cache"
            | "code cache"
            | "gpucache"
            | "temp"
            | "logs"
            | "locales"
            | "resources"
    )
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn match_exe_in_single_dir(dir: &Path, exe_names: &[&str]) -> Option<PathBuf> {
    let entries: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().collect();
    for exe_name in exe_names {
        if let Some(found) = entries.iter().find(|entry| {
            entry
                .file_name()
                .to_str()
                .map(|n| n.eq_ignore_ascii_case(exe_name))
                .unwrap_or(false)
                && entry.path().is_file()
        }) {
            return Some(found.path());
        }
    }
    None
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn sorted_child_dirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|entry| {
            let p = entry.path();
            if !p.is_dir() {
                return None;
            }
            let name = entry.file_name();
            if name.to_str().map(is_ignored_win_subdir).unwrap_or(false) {
                return None;
            }
            Some(p)
        })
        .collect();
    dirs.sort();
    dirs
}

/// 在 Windows 安装目录内按层级解析官方可执行文件（限一层业务子目录，避开用户数据与缓存目录）。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn find_windows_executable_in_dir(root: &Path, exe_names: &[&str]) -> Option<PathBuf> {
    let app_dir = root.join("Application");
    let direct_dirs = [
        root.to_path_buf(),
        app_dir.clone(),
        root.join("app"),
        app_dir.join("app"),
    ];
    for dir in &direct_dirs {
        if dir.is_dir() {
            if let Some(found) = match_exe_in_single_dir(dir, exe_names) {
                return Some(found);
            }
        }
    }
    for parent in [root, app_dir.as_path()] {
        if !parent.is_dir() {
            continue;
        }
        for sub in sorted_child_dirs(parent) {
            if let Some(found) = match_exe_in_single_dir(&sub, exe_names) {
                return Some(found);
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn collect_dir_exe_names(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for probe in [dir.to_path_buf(), dir.join("Application")] {
        let Ok(entries) = std::fs::read_dir(&probe) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            if p.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("exe"))
                .unwrap_or(false)
            {
                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    let s = name.to_string();
                    if !found.contains(&s) {
                        found.push(s);
                    }
                }
            }
        }
    }
    found.sort();
    found.truncate(3);
    found
}

pub fn resolve_client_executable_candidate(tool_id: &str, path: &Path) -> PathBuf {
    if path.is_file() || !path.is_dir() {
        return path.to_path_buf();
    }
    let Some(spec) = client_spec(tool_id) else {
        return path.to_path_buf();
    };
    #[cfg(target_os = "macos")]
    {
        if path.extension().and_then(|e| e.to_str()) != Some("app") {
            for app_name in spec.mac_app_names {
                let candidate = path.join(app_name);
                if candidate.is_dir() {
                    return candidate;
                }
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(found) = find_windows_executable_in_dir(path, spec.win_exe_names) {
            return found;
        }
    }
    let _ = spec;
    path.to_path_buf()
}

pub fn validate_client_executable_shape(tool_id: &str, executable: &Path) -> Result<(), String> {
    let spec =
        client_spec(tool_id).ok_or_else(|| format!("ERR_PLATFORM_UNKNOWN_TOOL|{tool_id}"))?;

    let Some(file_name) = executable.file_name().and_then(|n| n.to_str()) else {
        return Err(format!("ERR_CLIENT_PATH_ILLEGAL|{}", executable.display()));
    };

    #[cfg(target_os = "macos")]
    {
        let name_ok = spec.mac_app_names.iter().any(|n| n == &file_name);
        if !name_ok {
            return Err(format!(
                "ERR_CLIENT_FILENAME_UNSUPPORTED|{file_name} ({tool_id}: {})",
                spec.mac_app_names.join(" / ")
            ));
        }
        if executable.extension().and_then(|e| e.to_str()) != Some("app") {
            return Err(format!(
                "ERR_CLIENT_PATH_MUST_BE_APP|{}",
                executable.display()
            ));
        }
        let macos_dir = executable.join("Contents/MacOS");
        let has_binary = std::fs::read_dir(&macos_dir)
            .map(|entries| {
                entries
                    .flatten()
                    .any(|e| e.path().is_file() && e.path().extension().is_none())
            })
            .unwrap_or(false);
        if !has_binary {
            return Err(format!(
                "ERR_CLIENT_BUNDLE_MISSING_EXE|{}",
                macos_dir.display()
            ));
        }
    }

    #[cfg(target_os = "windows")]
    {
        let name_ok = spec
            .win_exe_names
            .iter()
            .any(|n| n.eq_ignore_ascii_case(file_name))
            || windows_store_alias_target_supported(executable, spec.win_exe_names);
        if !name_ok {
            let found_hint = if executable.is_dir() {
                let found = collect_dir_exe_names(executable);
                if found.is_empty() {
                    String::new()
                } else {
                    format!("; found: {}", found.join(", "))
                }
            } else {
                String::new()
            };
            return Err(format!(
                "ERR_CLIENT_FILENAME_UNSUPPORTED|{file_name} ({tool_id}: {}{found_hint})",
                spec.win_exe_names.join(" / ")
            ));
        }
        if executable
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| !e.eq_ignore_ascii_case("exe"))
            .unwrap_or(true)
        {
            return Err(format!(
                "ERR_CLIENT_PATH_MUST_BE_EXE|{}",
                executable.display()
            ));
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (spec, file_name);
        return Err("ERR_CLIENT_PATH_OVERRIDE_UNSUPPORTED".to_string());
    }

    Ok(())
}

/// 判断客户端可执行路径是否存在。
///
/// Windows Store/MSIX 的「应用执行别名」是 APPEXECLINK 重解析点：`Path::exists()`
/// 按普通文件访问时可能因 `ERROR_CANT_ACCESS_FILE` 返回 false。此时改以「能否读取
/// 重解析点数据」作为存在判据，后续仍由 `validate_client_executable` 校验目标与白名单。
pub fn client_path_exists(path: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        path.exists() || is_windows_app_exec_alias(path)
    }
    #[cfg(not(target_os = "windows"))]
    {
        path.exists()
    }
}

/// 规范化客户端可执行文件路径（解析符号链接、Windows 短路径等）。
pub fn canonical_client_executable(executable: &Path) -> Result<PathBuf, String> {
    // Windows 应用执行别名是 0 字节 APPEXECLINK 重解析点，canonicalize 无法稳定
    // 解析其目标（目标在受 ACL 保护的 WindowsApps 版本化目录内，且会随商店更新
    // 失效）。别名本身即稳定的可执行入口，信任校验由 validate_client_executable
    // 通过解析重解析点目标完成。
    #[cfg(target_os = "windows")]
    if is_windows_app_exec_alias(executable) {
        return Ok(executable.to_path_buf());
    }
    std::fs::canonicalize(executable).map_err(|e| {
        format!(
            "ERR_PLATFORM_CLIENT_PATH_RESOLVE_FAILED|{} / {e}",
            executable.display()
        )
    })
}

/// `%LOCALAPPDATA%` 下各已知产品的默认安装根目录。
///
/// 豆包工作等字节系桌面端默认安装到 `%LOCALAPPDATA%\<产品>\Application\<exe>`；
/// 若信任目录里不包含 `<产品>` 目录，自动探测和自定义路径即便解析成功，也会在
/// 复核阶段被当成「非受信任安装目录」而丢弃。产品目录名直接取自各厂商
/// `ClientSpec`，与自动探测候选保持同一真相源。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn windows_local_product_install_roots(local_app_data: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for provider in crate::providers::all() {
        for id in std::iter::once(&provider.id).chain(provider.aliases.iter()) {
            let Some(spec) = (provider.paths.client_spec)(id) else {
                continue;
            };
            for folder in spec.win_folder_names {
                let root = local_app_data.join(folder);
                if !roots.contains(&root) {
                    roots.push(root);
                }
            }
        }
    }
    roots
}

fn path_contains_untrusted_data_segment(path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    parent.components().any(|comp| {
        let std::path::Component::Normal(seg) = comp else {
            return false;
        };
        seg.to_str()
            .map(|s| {
                matches!(
                    s.to_ascii_lowercase().as_str(),
                    "user data" | "cache" | "code cache" | "gpucache" | "temp"
                )
            })
            .unwrap_or(false)
    })
}

/// 无需用户确认的受信任安装根目录（目录白名单）。
pub fn trusted_install_roots() -> Vec<PathBuf> {
    let mut allowed_roots: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "macos")]
    {
        allowed_roots.push(PathBuf::from("/Applications"));
        if let Some(home) = std::env::var_os("HOME") {
            allowed_roots.push(PathBuf::from(&home).join("Applications"));
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let local = PathBuf::from(&local);
            allowed_roots.push(local.join("Programs"));
            // 豆包工作等桌面端默认安装到 `%LOCALAPPDATA%\<产品>\Application\<exe>`，
            // 不在这里登记产品目录会导致自动探测到的路径在复核时被丢弃。
            allowed_roots.extend(windows_local_product_install_roots(&local));
        }
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            allowed_roots.push(PathBuf::from(pf));
        }
        if let Some(pf86) = std::env::var_os("ProgramFiles(x86)") {
            allowed_roots.push(PathBuf::from(pf86));
        }
        // 环境变量只指向系统盘的默认位置；装到非系统盘（如 `E:\Program Files (x86)`）
        // 是 Windows 上的常见做法。这里补上所有固定磁盘上的 `Program Files` /
        // `Program Files (x86)`：这些目录默认 ACL 仅管理员可写，与系统盘白名单
        // 同级安全，不放宽「指向用户可写目录即执行」的防护。
        allowed_roots.extend(extra_program_files_roots(
            ('A'..='Z').filter(|letter| is_fixed_drive(*letter)),
            |path| path.is_dir(),
        ));
    }
    allowed_roots
}

/// 已规范化的可执行文件路径是否位于某个受信任安装根目录内。
///
/// 根目录列表为空时返回 `ERR_TRUSTED_INSTALL_DIR_UNKNOWN`（无法判断即拒绝）。
pub fn is_within_trusted_install_roots(canonical: &Path) -> Result<bool, String> {
    let roots = trusted_install_roots();
    if roots.is_empty() {
        return Err("ERR_TRUSTED_INSTALL_DIR_UNKNOWN".into());
    }
    if path_contains_untrusted_data_segment(canonical) {
        return Ok(false);
    }
    Ok(roots.iter().any(|root| {
        std::fs::canonicalize(root)
            .map(|r| canonical.starts_with(&r))
            .unwrap_or(false)
    }))
}

/// 纯函数：工具在信任表中登记的规范化路径与目标路径完全一致即视为命中。
fn trusted_path_matches(
    trusted: &std::collections::HashMap<String, String>,
    tool_id: &str,
    canonical: &Path,
) -> bool {
    let Some(approved) = trusted.get(tool_id) else {
        return false;
    };
    let approved = approved.trim();
    if approved.is_empty() {
        return false;
    }
    Path::new(approved) == canonical
}

/// 用户显式信任的自定义客户端路径缓存：`tool_id -> 规范化后的可执行文件路径`。
///
/// 与 `custom_client_paths` 缓存分开存放：前者是用户原始输入，本缓存是经原生确认
/// 弹窗（`request_client_path_trust`）批准后的规范化路径。默认空；不随备份迁移。
static TRUSTED_CLIENT_PATHS_CACHE: std::sync::OnceLock<
    std::sync::RwLock<Option<std::collections::HashMap<String, String>>>,
> = std::sync::OnceLock::new();

static TRUSTED_CLIENT_PATH_HASHES_CACHE: std::sync::OnceLock<
    std::sync::RwLock<Option<std::collections::HashMap<String, String>>>,
> = std::sync::OnceLock::new();

fn trusted_client_paths_cache(
) -> &'static std::sync::RwLock<Option<std::collections::HashMap<String, String>>> {
    TRUSTED_CLIENT_PATHS_CACHE.get_or_init(|| std::sync::RwLock::new(None))
}

fn trusted_client_path_hashes_cache(
) -> &'static std::sync::RwLock<Option<std::collections::HashMap<String, String>>> {
    TRUSTED_CLIENT_PATH_HASHES_CACHE.get_or_init(|| std::sync::RwLock::new(None))
}

/// 同步内存中的「已信任自定义客户端路径」缓存（启动与保存设置后调用）。
pub fn sync_trusted_client_paths(paths: &std::collections::HashMap<String, String>) {
    if let Ok(mut guard) = trusted_client_paths_cache().write() {
        *guard = Some(paths.clone());
    }
}

/// 同步内存中的「已信任自定义客户端路径指纹」缓存（启动与保存设置后调用）。
pub fn sync_trusted_client_path_hashes(hashes: &std::collections::HashMap<String, String>) {
    if let Ok(mut guard) = trusted_client_path_hashes_cache().write() {
        *guard = Some(hashes.clone());
    }
}

/// 判断已规范化的可执行文件路径是否命中用户显式信任的路径。
pub fn is_trusted_client_path(tool_id: &str, canonical: &Path) -> bool {
    let Ok(guard) = trusted_client_paths_cache().read() else {
        return false;
    };
    let Some(trusted) = guard.as_ref() else {
        return false;
    };
    trusted_path_matches(trusted, tool_id, canonical)
}

fn trusted_client_path_hash(tool_id: &str) -> Option<String> {
    let Ok(guard) = trusted_client_path_hashes_cache().read() else {
        return None;
    };
    guard
        .as_ref()?
        .get(tool_id)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 计算客户端可执行文件的 SHA-256（小写 hex），用于把用户确认绑定到当时的文件内容。
///
/// macOS 的 `executable` 是 `.app` 目录，取 `Contents/MacOS` 下无扩展名的主二进制
/// （优先与 bundle 同名的主程序，否则按文件名排序取第一个）；Windows 直接哈希 `.exe`。
/// 分块流式读取，避免大客户端一次性载入内存。
pub fn client_executable_fingerprint(executable: &Path) -> Result<String, String> {
    client_executable_fingerprint_inner(executable, true)
}

/// 绕过缓存读取重新计算指纹（仍会刷新缓存），用于安全敏感的信任校验，
/// 防止攻击者保持大小/mtime 不变替换已信任二进制时命中旧缓存。
pub fn client_executable_fingerprint_fresh(executable: &Path) -> Result<String, String> {
    client_executable_fingerprint_inner(executable, false)
}

fn client_executable_fingerprint_inner(
    executable: &Path,
    allow_cache_read: bool,
) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let target = client_fingerprint_target(executable)?;
    let meta = std::fs::metadata(&target)
        .map_err(|e| format!("ERR_CLIENT_PATH_HASH_FAILED|{} / {e}", target.display()))?;
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    // 缓存键除大小/mtime 外再带 inode/ctime（Unix）或创建时间/写入时间/属性（Windows）：
    // 尽量避免原地改写后命中旧缓存；安全敏感的信任校验另由 *_fresh 绕过缓存强制重算。
    #[cfg(unix)]
    let identity: u128 = {
        use std::os::unix::fs::MetadataExt;
        ((meta.ino() as u128) << 64) ^ (meta.ctime() as u128) ^ (meta.ctime_nsec() as u128)
    };
    #[cfg(target_os = "windows")]
    let identity: u128 = {
        use std::os::windows::fs::MetadataExt;
        ((meta.creation_time() as u128) << 64)
            ^ (meta.last_write_time() as u128)
            ^ (meta.file_attributes() as u128)
    };
    #[cfg(not(any(unix, target_os = "windows")))]
    let identity: u128 = 0;
    let cache_key = (
        target.to_string_lossy().to_string(),
        meta.len(),
        mtime_ns,
        identity,
    );
    if allow_cache_read {
        if let Ok(guard) = fingerprint_cache_cell().read() {
            if let Some(entry) = guard.get(&cache_key.0) {
                if entry.0 == cache_key {
                    return Ok(entry.1.clone());
                }
            }
        }
    }
    let file = std::fs::File::open(&target)
        .map_err(|e| format!("ERR_CLIENT_PATH_HASH_FAILED|{} / {e}", target.display()))?;
    let mut reader = std::io::BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = std::io::Read::read(&mut reader, &mut buf)
            .map_err(|e| format!("ERR_CLIENT_PATH_HASH_FAILED|{} / {e}", target.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let hash = hex::encode(hasher.finalize());
    if let Ok(mut guard) = fingerprint_cache_cell().write() {
        // 小容量缓存：多自定义客户端同时轮询时不互相挤出；超出上限淘汰最早插入项。
        const MAX_FINGERPRINT_CACHE_ENTRIES: usize = 16;
        if guard.len() >= MAX_FINGERPRINT_CACHE_ENTRIES {
            if let Some(oldest) = guard.keys().next().cloned() {
                guard.remove(&oldest);
            }
        }
        guard.insert(cache_key.0.clone(), (cache_key, hash.clone()));
    }
    Ok(hash)
}

/// 指纹计算缓存：`target path -> ((target, len, mtime_ns), sha256)`。
///
/// 状态轮询（detect_client_status_batch / tray）会反复校验同一个已信任客户端，
/// 大型 Electron 可执行文件每次全量读取数百 MB。仅在 (路径, 大小, mtime) 完全一致时
/// 复用结果，文件被替换/篡改会立刻重算并触发既有 `ERR_CLIENT_PATH_TRUST_CHANGED`。
type FingerprintCacheKey = (String, u64, u128, u128);
type FingerprintCacheMap = HashMap<String, (FingerprintCacheKey, String)>;
static FINGERPRINT_CACHE: std::sync::OnceLock<std::sync::RwLock<FingerprintCacheMap>> =
    std::sync::OnceLock::new();

fn fingerprint_cache_cell() -> &'static std::sync::RwLock<FingerprintCacheMap> {
    FINGERPRINT_CACHE.get_or_init(|| std::sync::RwLock::new(HashMap::new()))
}

/// 选出用于指纹的主二进制文件。
///
/// `.app/Contents/MacOS` 下可能有多个可执行文件（主程序 + 辅助二进制），而
/// `read_dir` 的返回顺序不保证稳定：必须做确定性选择，否则「确认信任」与「保存」
/// 两次计算可能落到不同文件，误报文件已变更（`ERR_CLIENT_PATH_TRUST_CHANGED`）。
fn parse_xml_plist_bundle_executable(raw: &str) -> Option<String> {
    let key_idx = raw.find("<key>CFBundleExecutable</key>")?;
    let after_key = &raw[key_idx + "<key>CFBundleExecutable</key>".len()..];
    let str_start = after_key.find("<string>")? + "<string>".len();
    let rest = &after_key[str_start..];
    let str_end = rest.find("</string>")?;
    let val = rest[..str_end].trim();
    if val.is_empty() {
        None
    } else {
        Some(val.to_string())
    }
}

fn read_bundle_executable_name(info_plist: &Path) -> Option<String> {
    let bytes = std::fs::read(info_plist).ok()?;
    if !bytes.starts_with(b"bplist") {
        if let Ok(text) = std::str::from_utf8(&bytes) {
            if let Some(name) = parse_xml_plist_bundle_executable(text) {
                return Some(name);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(output) = std::process::Command::new("/usr/bin/plutil")
            .args(["-extract", "CFBundleExecutable", "raw", "-o", "-"])
            .arg(info_plist)
            .output()
        {
            if output.status.success() {
                let s = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
    }
    None
}

fn client_fingerprint_target(executable: &Path) -> Result<PathBuf, String> {
    #[cfg(target_os = "windows")]
    if is_windows_app_exec_alias(executable) {
        // APPEXECLINK 别名按普通文件打开会失败（ERROR_CANT_ACCESS_FILE），
        // 指纹必须落在重解析点解析出的真实 exe 上。
        if let Some(target) = windows_app_exec_alias_target(executable) {
            return Ok(target);
        }
    }
    if !executable.is_dir() {
        return Ok(executable.to_path_buf());
    }
    let macos_dir = executable.join("Contents/MacOS");
    let info_plist = executable.join("Contents/Info.plist");
    if info_plist.is_file() {
        if let Some(exe_name) = read_bundle_executable_name(&info_plist) {
            if !exe_name.contains('/')
                && !exe_name.contains('\\')
                && !exe_name.contains("..")
                && !exe_name.contains('\0')
            {
                let candidate = macos_dir.join(&exe_name);
                if let (Ok(canon_dir), Ok(canon_exe)) = (
                    std::fs::canonicalize(&macos_dir),
                    std::fs::canonicalize(&candidate),
                ) {
                    if canon_exe.starts_with(&canon_dir) && canon_exe.is_file() {
                        return Ok(canon_exe);
                    }
                }
            }
        }
    }
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(&macos_dir)
        .map_err(|e| {
            format!(
                "ERR_CLIENT_BUNDLE_MISSING_EXE|{} / {e}",
                macos_dir.display()
            )
        })?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_none())
        .collect();
    if candidates.is_empty() {
        return Err(format!(
            "ERR_CLIENT_BUNDLE_MISSING_EXE|{}",
            macos_dir.display()
        ));
    }
    candidates.sort();
    if let Some(stem) = executable.file_stem() {
        if let Some(main) = candidates
            .iter()
            .find(|path| path.file_name() == Some(stem))
        {
            return Ok(main.clone());
        }
    }
    Ok(candidates.remove(0))
}

/// 校验「将被启动的客户端可执行文件」是否可信。
///
/// 背景：`custom_client_paths` 允许用户覆盖客户端路径，历史实现只校验
/// 「绝对路径且存在」，随后该路径被 `launch_client` 直接 `Command::new(...)`
/// 执行。这使一次渲染进程污染即可升级为任意代码执行（写入 `/bin/sh` 之类的
/// 路径再触发启动）。
///
/// 本函数不改变「自定义路径」这一合法能力，只在真正启动前复核三点：
/// 1. 名称必须匹配该工具的官方客户端名（`ClientSpec` 的 app/exe 白名单）；
/// 2. macOS 必须是 `.app` bundle，且其 `Contents/MacOS/<name>` 存在；
/// 3. 路径必须位于受信任的安装位置（`/Applications`、`~/Applications`、
///    `%LOCALAPPDATA%\Programs`、任一固定磁盘上的 `Program Files` /
///    `Program Files (x86)`），**或**命中用户显式信任的自定义路径（经原生确认
///    弹窗批准，见 `request_client_path_trust`，保存在 settings 的
///    `trusted_client_paths` 并复核 `trusted_client_path_hashes`）。
///
/// 说明：此处**不做**代码签名校验（本项目暂不做 Apple 签名），因此它挡的是
/// 「指向系统二进制的劫持」与「未经确认的任意目录执行」。
pub fn validate_client_executable(tool_id: &str, executable: &Path) -> Result<(), String> {
    validate_client_executable_inner(tool_id, executable, false)
}

/// 同 [`validate_client_executable`]，但在只读探测/状态轮询路径复用 `FINGERPRINT_CACHE`，
/// 避免每次轮询重复读取并 SHA-256 哈希数百 MB 的 Electron 二进制。
pub fn validate_client_executable_cached(tool_id: &str, executable: &Path) -> Result<(), String> {
    validate_client_executable_inner(tool_id, executable, true)
}

fn validate_client_executable_inner(
    tool_id: &str,
    executable: &Path,
    use_cache: bool,
) -> Result<(), String> {
    validate_client_executable_shape(tool_id, executable)?;

    let canonical = canonical_client_executable(executable)?;
    validate_client_executable_shape(tool_id, &canonical)?;
    // Store/MSIX 打包应用的「应用执行别名」：别名本身位于用户可写的 WindowsApps
    // 别名目录，只有解析重解析点确认目标 exe 位于 `Program Files\WindowsApps` 且
    // 文件名在白名单内时才放行（普通文件或指向别处的伪造别名一律拒绝）。
    #[cfg(target_os = "windows")]
    if let Some(spec) = client_spec(tool_id) {
        if windows_store_alias_target_supported(&canonical, spec.win_exe_names) {
            return Ok(());
        }
    }
    let allowed_roots = trusted_install_roots();
    if allowed_roots.is_empty() {
        return Err("ERR_TRUSTED_INSTALL_DIR_UNKNOWN".into());
    }
    let within_trusted_root = !path_contains_untrusted_data_segment(&canonical)
        && allowed_roots.iter().any(|root| {
            std::fs::canonicalize(root)
                .map(|r| canonical.starts_with(&r))
                .unwrap_or(false)
        });
    if within_trusted_root {
        return Ok(());
    }
    if is_trusted_client_path(tool_id, &canonical) {
        let Some(expected_hash) = trusted_client_path_hash(tool_id) else {
            return Err(format!(
                "ERR_CLIENT_PATH_TRUST_CHANGED|{}",
                canonical.display()
            ));
        };
        let actual_hash = if use_cache {
            client_executable_fingerprint(&canonical)?
        } else {
            client_executable_fingerprint_fresh(&canonical)?
        };
        if !actual_hash.eq_ignore_ascii_case(&expected_hash) {
            return Err(format!(
                "ERR_CLIENT_PATH_TRUST_CHANGED|{}",
                canonical.display()
            ));
        }
        return Ok(());
    }
    // 保留白名单（这是防「设置里写入任意二进制即可执行」的关键约束），但把
    // 可操作指引写清楚：Windows 上装到 D:\Software 之类会命中这里，而 macOS
    // 上 /Applications 几乎天然覆盖，所以文案必须显式告诉用户该放哪里。
    Err(format!(
        "ERR_CLIENT_PATH_OUTSIDE_TRUSTED|{} ({})",
        canonical.display(),
        allowed_roots
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join("、")
    ))
}

pub fn client_spec(tool_id: &str) -> Option<ClientSpec> {
    crate::providers::find(tool_id).and_then(|provider| (provider.paths.client_spec)(tool_id))
}

/// 客户端进程探测结果。
///
/// 三态而不是 `bool`：`ps`/`pgrep` 都读不到时（沙箱、TCC 拒绝、探测超时）既不能
/// 断言「在运行」，也不能断言「未运行」。过去这里一律落成 `true`，表现就是
/// 客户端明明退出了、界面却永远显示「桌面端运行中」，用户无从判断。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunningState {
    Running,
    Stopped,
    /// 探测手段不可用，结论未知
    Unknown,
}

impl RunningState {
    pub fn as_str(self) -> &'static str {
        match self {
            RunningState::Running => "running",
            RunningState::Stopped => "stopped",
            RunningState::Unknown => "unknown",
        }
    }

    /// 保守解读：`Unknown` 按「在运行」处理。
    ///
    /// 仅用于切号/终止这类「宁可多试一次优雅关闭，也不要让旧进程继续持有会话文件」
    /// 的场景。UI 与统计应直接使用三态，不要退化成 bool。
    pub fn is_running_conservative(self) -> bool {
        !matches!(self, RunningState::Stopped)
    }
}

/// 客户端进程探测结果的聚合（多工具批量探测用）。
/// Windows 客户端候选可执行文件路径。
///
/// 除传统的 `%LOCALAPPDATA%\Programs\<产品>\<exe>` 与 Program Files 安装外，
/// 豆包工作等字节系桌面端使用 `%LOCALAPPDATA%\<产品>\Application\<exe>`；
/// 目录顺序即探测优先级，提取成纯函数便于在非 Windows 平台单测。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn windows_client_candidates(
    spec: &ClientSpec,
    local_app_data: Option<&Path>,
    program_roots: &[PathBuf],
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(local) = local_app_data {
        for folder in spec.win_folder_names {
            for exe in spec.win_exe_names {
                out.push(local.join("Programs").join(folder).join(exe));
                out.push(
                    local
                        .join("Programs")
                        .join(folder)
                        .join("Application")
                        .join(exe),
                );
                out.push(local.join(folder).join("Application").join(exe));
                out.push(local.join(folder).join(exe));
            }
        }
    }
    for root in program_roots {
        for folder in spec.win_folder_names {
            for exe in spec.win_exe_names {
                out.push(root.join(folder).join(exe));
                out.push(root.join(folder).join("Application").join(exe));
            }
        }
    }
    out
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn parse_windows_registry_exe_hint(raw: &str, exe_names: &[&str]) -> Option<PathBuf> {
    let mut cleaned = normalize_client_path(raw);
    if let Some((prefix, suffix)) = cleaned.rsplit_once(',') {
        let idx = suffix.trim();
        if !idx.is_empty()
            && idx
                .trim_start_matches('-')
                .chars()
                .all(|c| c.is_ascii_digit())
        {
            cleaned = normalize_client_path(prefix);
        }
    }
    if cleaned.is_empty() {
        return None;
    }
    let file_name = cleaned.rsplit(['\\', '/']).next()?;
    exe_names
        .iter()
        .any(|expected| file_name.eq_ignore_ascii_case(expected))
        .then(|| PathBuf::from(cleaned))
}

#[cfg(target_os = "windows")]
fn detect_windows_client_from_registry(spec: &ClientSpec) -> Option<PathBuf> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};
    use winreg::RegKey;

    let hives = [
        RegKey::predef(HKEY_CURRENT_USER),
        RegKey::predef(HKEY_LOCAL_MACHINE),
    ];

    for hive in &hives {
        for exe in spec.win_exe_names {
            let subkey = format!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{exe}");
            if let Ok(key) = hive.open_subkey_with_flags(&subkey, KEY_READ) {
                if let Ok(val) = key.get_value::<String, _>("") {
                    if let Some(p) = parse_windows_registry_exe_hint(&val, spec.win_exe_names) {
                        if p.is_file() {
                            return Some(p);
                        }
                    }
                }
            }
        }
    }

    let uninstall_paths = [
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
        "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
    ];
    for hive in &hives {
        for uninstall_path in &uninstall_paths {
            let Ok(uninstall_key) = hive.open_subkey_with_flags(uninstall_path, KEY_READ) else {
                continue;
            };
            for sub_name in uninstall_key.enum_keys().flatten() {
                let Ok(app_key) = uninstall_key.open_subkey_with_flags(&sub_name, KEY_READ) else {
                    continue;
                };
                if let Ok(icon) = app_key.get_value::<String, _>("DisplayIcon") {
                    if let Some(p) = parse_windows_registry_exe_hint(&icon, spec.win_exe_names) {
                        if p.is_file() {
                            return Some(p);
                        }
                    }
                }
                if let Ok(loc) = app_key.get_value::<String, _>("InstallLocation") {
                    let loc = normalize_client_path(&loc);
                    if !loc.is_empty() {
                        let dir = Path::new(loc);
                        if dir.is_dir() {
                            if let Some(p) = find_windows_executable_in_dir(dir, spec.win_exe_names)
                            {
                                return Some(p);
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

/// Windows「应用执行别名」（App Execution Alias）重解析标签。
///
/// Store/MSIX 打包应用（新版 Claude Desktop、ChatGPT/Codex 桌面端等）的真实 exe
/// 位于 `C:\Program Files\WindowsApps\<包名+版本>\app\*.exe`，普通用户无法枚举
/// 该目录；系统在 `%LOCALAPPDATA%\Microsoft\WindowsApps\` 下为它建立 0 字节别名
/// 重解析点。只有解析 `IO_REPARSE_TAG_APPEXECLINK` 才能拿到真实目标。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const IO_REPARSE_TAG_APPEXECLINK: u32 = 0x8000_001B;

/// 从 `FSCTL_GET_REPARSE_POINT` 返回的缓冲区中解析 APPEXECLINK 的目标 exe 绝对路径。
///
/// 纯函数：数据区由若干 UTF-16LE NUL 结尾字段组成（版本号后依次为包族名、
/// 入口点、目标可执行文件路径等）。按 NUL 分段后取第一个形如 `<盘符>:\...\*.exe`
/// 的字段，避免依赖不同 Windows 版本间字段顺序的细微差异。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn parse_app_exec_link_target(buf: &[u8]) -> Option<PathBuf> {
    if buf.len() < 8 {
        return None;
    }
    let tag = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    if tag != IO_REPARSE_TAG_APPEXECLINK {
        return None;
    }
    let units: Vec<u16> = buf[8..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| u16::from_le_bytes(*chunk))
        .collect();
    for segment in units.split(|unit| *unit == 0) {
        if segment.is_empty() {
            continue;
        }
        let text = String::from_utf16_lossy(segment);
        let looks_like_exe_path = text.len() > 3
            && text.get(1..2) == Some(":")
            && text.contains("\\")
            && text.to_ascii_lowercase().ends_with(".exe");
        if looks_like_exe_path {
            return Some(PathBuf::from(text));
        }
    }
    None
}

/// 读取任意 NTFS 重解析点的原始数据（`FSCTL_GET_REPARSE_POINT`）。
#[cfg(target_os = "windows")]
fn read_windows_reparse_data(path: &Path) -> Option<Vec<u8>> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    #[link(name = "kernel32")]
    extern "system" {
        fn DeviceIoControl(
            h_device: *mut std::ffi::c_void,
            io_control_code: u32,
            in_buffer: *const std::ffi::c_void,
            in_buffer_size: u32,
            out_buffer: *mut std::ffi::c_void,
            out_buffer_size: u32,
            bytes_returned: *mut u32,
            overlapped: *mut std::ffi::c_void,
        ) -> i32;
    }
    const FSCTL_GET_REPARSE_POINT: u32 = 0x0009_00A8;
    /// `FILE_FLAG_OPEN_REPARSE_POINT`：直接打开重解析点本身而不是跟随它。
    /// APPEXECLINK 别名若按普通文件打开会失败（os error 1920 / ERROR_CANT_ACCESS_FILE）。
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let mut buf = vec![0u8; 16 * 1024];
    let mut returned: u32 = 0;
    // SAFETY: file 是有效句柄；in_buffer 为 NULL 且 in_buffer_size 为 0 是该 IOCTL 的
    // 合法入参；out_buffer 指向 buf 且长度与分配一致；overlapped 为 NULL 表示同步
    // 调用，kernel32 返回前不会保留指针。
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle().cast(),
            FSCTL_GET_REPARSE_POINT,
            std::ptr::null(),
            0,
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 || returned == 0 || returned as usize > buf.len() {
        return None;
    }
    buf.truncate(returned as usize);
    Some(buf)
}

/// 路径是否为 Windows 应用执行别名（APPEXECLINK 重解析点）。
#[cfg(target_os = "windows")]
fn is_windows_app_exec_alias(path: &Path) -> bool {
    read_windows_reparse_data(path)
        .map(|data| {
            data.len() >= 4
                && u32::from_le_bytes([data[0], data[1], data[2], data[3]])
                    == IO_REPARSE_TAG_APPEXECLINK
        })
        .unwrap_or(false)
}

#[cfg(target_os = "windows")]
fn windows_apps_alias_dir(local_app_data: &Path) -> PathBuf {
    local_app_data.join("Microsoft").join("WindowsApps")
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn normalize_windows_path_text(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// 路径相等比较（Windows 大小写不敏感、`/` 与 `\` 等价、忽略末尾分隔符）。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn windows_path_eq_ci(left: &Path, right: &Path) -> bool {
    normalize_windows_path_text(left) == normalize_windows_path_text(right)
}

/// `child` 是否位于 `root` 目录之下（Windows 大小写不敏感，要求路径段边界匹配）。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn windows_path_starts_with_ci(child: &Path, root: &Path) -> bool {
    let child_text = normalize_windows_path_text(child);
    let root_text = normalize_windows_path_text(root);
    if root_text.is_empty() {
        return false;
    }
    child_text == root_text || child_text.starts_with(&format!("{root_text}\\"))
}

/// 在应用执行别名目录中查找目标 exe 命中该工具白名单的别名。
///
/// `resolve_target` 注入别名重解析点解析逻辑（生产环境走 APPEXECLINK 解析，
/// 单测可注入假映射验证筛选与排序）。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn find_windows_store_alias<F>(
    alias_dir: &Path,
    exe_names: &[&str],
    resolve_target: F,
) -> Option<PathBuf>
where
    F: Fn(&Path) -> Option<PathBuf>,
{
    let entries = std::fs::read_dir(alias_dir).ok()?;
    let mut matches: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let is_exe = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("exe"))
                .unwrap_or(false);
            if !is_exe {
                return None;
            }
            let target = resolve_target(&path)?;
            let name = target.file_name()?.to_str()?;
            exe_names
                .iter()
                .any(|expected| expected.eq_ignore_ascii_case(name))
                .then_some(path)
        })
        .collect();
    matches.sort();
    matches.into_iter().next()
}

#[cfg(target_os = "windows")]
fn windows_app_exec_alias_target(alias: &Path) -> Option<PathBuf> {
    read_windows_reparse_data(alias).and_then(|data| parse_app_exec_link_target(&data))
}

#[cfg(target_os = "windows")]
fn find_windows_store_alias_in_dir(alias_dir: &Path, exe_names: &[&str]) -> Option<PathBuf> {
    find_windows_store_alias(alias_dir, exe_names, windows_app_exec_alias_target)
}

/// 去除 `std::fs::canonicalize` 在 Windows 上附加的 `\\?\` / `\\?\UNC\` 前缀，
/// 便于与常规 `%ProgramFiles%\WindowsApps` 路径做前缀比对。
#[cfg(target_os = "windows")]
fn strip_windows_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// 校验「应用执行别名」是否可信：本身必须位于系统 `%LOCALAPPDATA%\Microsoft\WindowsApps`，
/// 且 APPEXECLINK 目标 exe 位于 `%ProgramFiles%\WindowsApps`（管理员/包安装受保护目录）
/// 并命中该工具的官方 exe 名白名单。
#[cfg(target_os = "windows")]
fn windows_store_alias_target_supported(alias: &Path, exe_names: &[&str]) -> bool {
    let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) else {
        return false;
    };
    let Some(parent) = alias.parent() else {
        return false;
    };
    if !windows_path_eq_ci(parent, &windows_apps_alias_dir(&local)) {
        return false;
    }
    let Some(target) = windows_app_exec_alias_target(alias) else {
        return false;
    };
    if target
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    let Some(program_files) = std::env::var_os("ProgramFiles").map(PathBuf::from) else {
        return false;
    };
    let canonical_target = std::fs::canonicalize(&target).unwrap_or_else(|_| target.clone());
    let target_to_check = strip_windows_verbatim_prefix(&canonical_target);
    if !windows_path_starts_with_ci(&target_to_check, &program_files.join("WindowsApps")) {
        return false;
    }
    target_to_check
        .file_name()
        .and_then(|n| n.to_str())
        .map(|name| {
            exe_names
                .iter()
                .any(|expected| expected.eq_ignore_ascii_case(name))
        })
        .unwrap_or(false)
}

/// 通过当前运行中的进程反查客户端真实安装路径。
///
/// 覆盖绿色解压版、自定义安装目录且未写注册表的场景；只接受 exe 名命中该工具
/// 白名单的进程。结果仍需经 `validate_client_executable` 复核。
#[cfg(target_os = "windows")]
fn detect_windows_client_from_running_process(spec: &ClientSpec) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, th32_process_id: u32) -> *mut std::ffi::c_void;
        fn Process32FirstW(snapshot: *mut std::ffi::c_void, entry: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(snapshot: *mut std::ffi::c_void, entry: *mut ProcessEntry32W) -> i32;
        fn OpenProcess(
            desired_access: u32,
            inherit_handle: i32,
            process_id: u32,
        ) -> *mut std::ffi::c_void;
        fn QueryFullProcessImageNameW(
            process: *mut std::ffi::c_void,
            flags: u32,
            exe_name: *mut u16,
            size: *mut u32,
        ) -> i32;
        fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    }

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const INVALID_HANDLE_VALUE: *mut std::ffi::c_void = -1isize as *mut std::ffi::c_void;

    // SAFETY: 句柄均按 Win32 约定检查无效值并在用后关闭；输出缓冲区长度先按 u16
    // 元素个数传入，返回后按实际写入长度截取。
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: ProcessEntry32W = std::mem::zeroed();
        entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
        let mut found: Option<PathBuf> = None;
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let name_len = entry
                    .sz_exe_file
                    .iter()
                    .position(|unit| *unit == 0)
                    .unwrap_or(entry.sz_exe_file.len());
                let exe_name = OsString::from_wide(&entry.sz_exe_file[..name_len])
                    .to_string_lossy()
                    .into_owned();
                let matched = spec
                    .win_exe_names
                    .iter()
                    .any(|expected| expected.eq_ignore_ascii_case(&exe_name));
                if matched {
                    let process =
                        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32_process_id);
                    if !process.is_null() {
                        let mut path_buf = [0u16; 1024];
                        let mut path_len = path_buf.len() as u32;
                        if QueryFullProcessImageNameW(
                            process,
                            0,
                            path_buf.as_mut_ptr(),
                            &mut path_len,
                        ) != 0
                        {
                            let image =
                                PathBuf::from(OsString::from_wide(&path_buf[..path_len as usize]));
                            if image.is_file() {
                                found = Some(image);
                            }
                        }
                        CloseHandle(process);
                    }
                    if found.is_some() {
                        break;
                    }
                }
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
        found
    }
}

fn aggregate_running_states(states: impl IntoIterator<Item = RunningState>) -> RunningState {
    let mut unknown = false;
    for state in states {
        match state {
            RunningState::Running => return RunningState::Running,
            RunningState::Unknown => unknown = true,
            RunningState::Stopped => {}
        }
    }
    if unknown {
        RunningState::Unknown
    } else {
        RunningState::Stopped
    }
}

#[async_trait]
pub trait PlatformHost: Send + Sync {
    fn qwitch_data_dir(&self) -> Result<PathBuf, HostError>;
    fn client_config_dir(&self, tool_id: &str) -> Result<PathBuf, HostError>;
    fn detect_client_executable(&self, tool_id: &str) -> Option<PathBuf>;
    /// 一次自动发现扫描同时给出：`(已通过校验的可执行路径, 发现但尚未授信的候选路径)`。
    ///
    /// 候选路径用于界面提示「已找到，确认信任后启用」（非默认目录安装的合法客户端
    /// 不会被静默判成「未检测到」），未确认信任前不会被执行。
    fn resolve_detected_client_paths(&self, tool_id: &str) -> (Option<PathBuf>, Option<PathBuf>) {
        match self.detect_client_executable(tool_id) {
            Some(path) => (Some(path), None),
            None => (None, None),
        }
    }
    fn is_client_running(&self, tool_id: &str) -> Result<bool, HostError>;
    /// 三态版本：`Unknown` 表示探测手段不可用，调用方应如实告知用户。
    ///
    /// 默认实现退化为两态（探测失败即错误），只有本机宿主会区分 `Unknown`。
    fn client_running_state(&self, tool_id: &str) -> Result<RunningState, HostError> {
        Ok(if self.is_client_running(tool_id)? {
            RunningState::Running
        } else {
            RunningState::Stopped
        })
    }
    /// 批量探测（三态）。默认逐个调用 `client_running_state`。
    fn running_client_states(
        &self,
        tool_ids: &[String],
    ) -> Result<HashMap<String, RunningState>, HostError> {
        let mut out = HashMap::new();
        for tool_id in tool_ids {
            out.insert(tool_id.clone(), self.client_running_state(tool_id)?);
        }
        Ok(out)
    }
    /// 批量探测客户端运行状态。
    ///
    /// 默认实现逐个调用 `is_client_running`；本机宿主会覆盖为「一次进程快照
    /// 判定全部工具」，避免前端轮询时对每个工具各 spawn 一次 `ps`/`pgrep`。
    fn running_clients(&self, tool_ids: &[String]) -> Result<HashMap<String, bool>, HostError> {
        let mut out = HashMap::new();
        for tool_id in tool_ids {
            out.insert(tool_id.clone(), self.is_client_running(tool_id)?);
        }
        Ok(out)
    }
    /// 判断客户端是否有**任何**进程存在（不区分主进程与辅助进程）。
    ///
    /// 用于「客户端已拉起、但主进程未被确认存活」的兜底判定：
    /// 这种情况下**不应**回滚已经写入的会话快照（回滚会与正在运行的客户端
    /// 抢同一个会话文件）。默认实现复用 `is_client_running`。
    fn client_process_present(&self, tool_id: &str) -> Result<bool, HostError> {
        self.is_client_running(tool_id)
    }
    async fn terminate_client_gracefully(
        &self,
        tool_id: &str,
        timeout_ms: u64,
    ) -> Result<(), HostError>;
    fn launch_client(&self, executable: &Path, args: &[String]) -> Result<(), HostError>;
    fn get_or_create_master_key(&self, expectation: &KeyExpectation)
        -> Result<[u8; 32], HostError>;
    fn set_launch_at_login(&self, enabled: bool) -> Result<(), String>;
    fn sync_launch_at_login_on_startup(&self, enabled: bool) -> Result<(), String> {
        self.set_launch_at_login(enabled)
    }
    fn inspect_launch_at_login_warning(&self, _enabled: bool) -> Option<String> {
        None
    }
}

/// 多实例 profile 作用域宿主：仅覆盖目标工具的 `client_config_dir`，
/// 指向 `--user-data-dir` 指定的隔离 profile，用于“从某个 profile 导入并采集设备身份”。
/// 其余能力全部委托给本机真实宿主。
pub struct ScopedPlatformHost {
    inner: Arc<dyn PlatformHost>,
    tool_id: String,
    config_dir: PathBuf,
}

impl ScopedPlatformHost {
    pub fn new(inner: Arc<dyn PlatformHost>, tool_id: &str, config_dir: PathBuf) -> Self {
        Self {
            inner,
            tool_id: tool_id.to_string(),
            config_dir,
        }
    }
}

#[async_trait]
impl PlatformHost for ScopedPlatformHost {
    fn qwitch_data_dir(&self) -> Result<PathBuf, HostError> {
        self.inner.qwitch_data_dir()
    }

    fn client_config_dir(&self, tool_id: &str) -> Result<PathBuf, HostError> {
        if tool_id == self.tool_id {
            Ok(self.config_dir.clone())
        } else {
            self.inner.client_config_dir(tool_id)
        }
    }

    fn detect_client_executable(&self, tool_id: &str) -> Option<PathBuf> {
        self.inner.detect_client_executable(tool_id)
    }

    fn resolve_detected_client_paths(&self, tool_id: &str) -> (Option<PathBuf>, Option<PathBuf>) {
        self.inner.resolve_detected_client_paths(tool_id)
    }

    fn is_client_running(&self, tool_id: &str) -> Result<bool, HostError> {
        self.inner.is_client_running(tool_id)
    }

    fn client_process_present(&self, tool_id: &str) -> Result<bool, HostError> {
        self.inner.client_process_present(tool_id)
    }

    async fn terminate_client_gracefully(
        &self,
        tool_id: &str,
        timeout_ms: u64,
    ) -> Result<(), HostError> {
        self.inner
            .terminate_client_gracefully(tool_id, timeout_ms)
            .await
    }

    fn launch_client(&self, executable: &Path, args: &[String]) -> Result<(), HostError> {
        self.inner.launch_client(executable, args)
    }

    fn get_or_create_master_key(
        &self,
        expectation: &KeyExpectation,
    ) -> Result<[u8; 32], HostError> {
        self.inner.get_or_create_master_key(expectation)
    }

    fn set_launch_at_login(&self, enabled: bool) -> Result<(), String> {
        self.inner.set_launch_at_login(enabled)
    }

    fn sync_launch_at_login_on_startup(&self, enabled: bool) -> Result<(), String> {
        self.inner.sync_launch_at_login_on_startup(enabled)
    }

    fn inspect_launch_at_login_warning(&self, enabled: bool) -> Option<String> {
        self.inner.inspect_launch_at_login_warning(enabled)
    }
}

static CUSTOM_PATHS_CACHE: std::sync::OnceLock<
    std::sync::RwLock<Option<std::collections::HashMap<String, String>>>,
> = std::sync::OnceLock::new();

static LEGACY_MIGRATED: std::sync::Once = std::sync::Once::new();

fn custom_paths_cache(
) -> &'static std::sync::RwLock<Option<std::collections::HashMap<String, String>>> {
    CUSTOM_PATHS_CACHE.get_or_init(|| std::sync::RwLock::new(None))
}

/// 同步内存中的自定义客户端路径缓存，避免每次进程检测都重新打开 SQLite 连接。
pub fn sync_custom_client_paths(paths: &std::collections::HashMap<String, String>) {
    if let Ok(mut guard) = custom_paths_cache().write() {
        *guard = Some(paths.clone());
    }
}

pub struct NativePlatformHost;

impl NativePlatformHost {
    fn detect_installed_client_executable(&self, tool_id: &str) -> Option<PathBuf> {
        const DETECT_CACHE_TTL: Duration = Duration::from_secs(15);
        type DetectCache = HashMap<String, (Instant, Option<PathBuf>)>;
        static DETECT_CACHE: std::sync::OnceLock<std::sync::Mutex<DetectCache>> =
            std::sync::OnceLock::new();
        let cache = DETECT_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
        if let Ok(guard) = cache.lock() {
            if let Some((at, cached)) = guard.get(tool_id) {
                if at.elapsed() < DETECT_CACHE_TTL {
                    return cached.clone();
                }
            }
        }
        let result = self.detect_installed_client_executable_uncached(tool_id);
        if let Ok(mut guard) = cache.lock() {
            guard.insert(tool_id.to_string(), (Instant::now(), result.clone()));
        }
        result
    }

    fn detect_installed_client_executable_uncached(&self, tool_id: &str) -> Option<PathBuf> {
        let spec = client_spec(tool_id)?;

        #[cfg(target_os = "macos")]
        {
            let mut roots = vec![PathBuf::from("/Applications")];
            if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
                roots.push(home.join("Applications"));
            }
            for root in roots {
                for app_name in spec.mac_app_names {
                    let bundle = root.join(app_name);
                    if bundle.is_dir() {
                        return Some(bundle);
                    }
                }
            }
            None
        }

        #[cfg(target_os = "windows")]
        {
            let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
            let mut program_roots = Vec::new();
            if let Some(pf) = std::env::var_os("ProgramFiles").map(PathBuf::from) {
                program_roots.push(pf);
            }
            if let Some(pf86) = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from) {
                program_roots.push(pf86);
            }
            // 与受信任安装根目录保持一致：非系统盘的 Program Files 也参与自动探测，
            // 避免「自定义路径信任根已放行、自动探测却找不到」的同类漂移。
            for extra in extra_program_files_roots(
                ('A'..='Z').filter(|letter| is_fixed_drive(*letter)),
                |path| path.is_dir(),
            ) {
                if !program_roots.contains(&extra) {
                    program_roots.push(extra);
                }
            }
            if let Some(direct) = windows_client_candidates(&spec, local.as_deref(), &program_roots)
                .into_iter()
                .find(|candidate| candidate.is_file())
            {
                return Some(direct);
            }
            for folder in spec.win_folder_names {
                if let Some(ref l) = local {
                    for base in [l.join("Programs").join(folder), l.join(folder)] {
                        if base.is_dir() {
                            if let Some(found) =
                                find_windows_executable_in_dir(&base, spec.win_exe_names)
                            {
                                return Some(found);
                            }
                        }
                    }
                }
                for root in &program_roots {
                    let base = root.join(folder);
                    if base.is_dir() {
                        if let Some(found) =
                            find_windows_executable_in_dir(&base, spec.win_exe_names)
                        {
                            return Some(found);
                        }
                    }
                }
            }
            // Store/MSIX 打包版：真实 exe 藏在不可枚举的 WindowsApps 包目录里，
            // 通过 `%LOCALAPPDATA%\Microsoft\WindowsApps` 的应用执行别名发现。
            if let Some(alias) = local.as_deref().and_then(|dir| {
                find_windows_store_alias_in_dir(&windows_apps_alias_dir(dir), spec.win_exe_names)
            }) {
                return Some(alias);
            }
            // 自定义目录 / 绿色版：从运行中的客户端进程反查真实 exe 路径。
            if let Some(running) = detect_windows_client_from_running_process(&spec) {
                return Some(running);
            }
            detect_windows_client_from_registry(&spec)
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = spec;
            None
        }
    }

    fn read_custom_client_path(&self, tool_id: &str) -> Option<PathBuf> {
        if let Ok(guard) = custom_paths_cache().read() {
            if let Some(map) = guard.as_ref() {
                let raw = map
                    .get(tool_id)
                    .map(|s| normalize_client_path(s))
                    .filter(|s| !s.is_empty())?;
                let path = resolve_client_executable_candidate(tool_id, Path::new(raw));
                return (client_path_exists(&path)
                    && validate_client_executable_cached(tool_id, &path).is_ok())
                .then_some(path);
            }
        }

        let db_path = self.qwitch_data_dir().ok()?.join("qwitch.db");
        if !db_path.is_file() {
            return None;
        }
        let conn = rusqlite::Connection::open_with_flags(
            db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .ok()?;
        let _ = conn.busy_timeout(Duration::from_millis(2000));
        let json: String = conn
            .query_row(
                "SELECT value_json FROM app_settings WHERE key = 'app.settings'",
                [],
                |row| row.get(0),
            )
            .ok()?;
        let val: serde_json::Value = serde_json::from_str(&json).ok()?;
        let raw = val
            .get("customClientPaths")
            .and_then(|m| m.get(tool_id))
            .and_then(|v| v.as_str())
            .map(normalize_client_path)
            .filter(|s| !s.is_empty())?;
        let path = resolve_client_executable_candidate(tool_id, Path::new(raw));
        if client_path_exists(&path) && validate_client_executable_cached(tool_id, &path).is_ok() {
            Some(path)
        } else {
            None
        }
    }

    fn resolve_target_process_names(&self, tool_id: &str) -> (Vec<String>, Vec<String>) {
        let mut mac_apps = Vec::new();
        let mut mac_procs = Vec::new();
        let mut win_exes = Vec::new();

        if let Some(spec) = client_spec(tool_id) {
            for a in spec.mac_app_names {
                mac_apps.push((*a).to_string());
            }
            for p in spec.mac_process_names {
                mac_procs.push((*p).to_string());
            }
            for e in spec.win_exe_names {
                win_exes.push((*e).to_string());
            }
            for p in spec.win_process_names {
                if !win_exes
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(p))
                {
                    win_exes.push((*p).to_string());
                }
            }
        }

        if let Some(custom) = self.read_custom_client_path(tool_id) {
            if let Some(name) = custom.file_name().and_then(|n| n.to_str()) {
                #[cfg(target_os = "macos")]
                {
                    if name.ends_with(".app") {
                        if !mac_apps.iter().any(|x| x == name) {
                            mac_apps.push(name.to_string());
                        }
                        let stem = name.trim_end_matches(".app").to_string();
                        if !mac_procs.iter().any(|x| x == &stem) {
                            mac_procs.push(stem);
                        }
                    } else if !mac_procs.iter().any(|x| x == name) {
                        mac_procs.push(name.to_string());
                    }
                }
                #[cfg(target_os = "windows")]
                {
                    if name.to_lowercase().ends_with(".exe")
                        && !win_exes.iter().any(|x| x.eq_ignore_ascii_case(name))
                    {
                        win_exes.push(name.to_string());
                    }
                }
                #[cfg(not(any(target_os = "macos", target_os = "windows")))]
                {
                    let _ = name;
                }
            }
        }

        #[cfg(target_os = "macos")]
        {
            (mac_apps, mac_procs)
        }
        #[cfg(target_os = "windows")]
        {
            let _ = (mac_apps, mac_procs);
            (win_exes, Vec::new())
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = (mac_apps, mac_procs, win_exes);
            (Vec::new(), Vec::new())
        }
    }

    /// 按进程名探测运行状态。
    ///
    /// **注意**：`pgrep -x` 对 Electron 应用的 Native Messaging Host 同样会命中
    /// —— 该进程的 `comm` 字段就是主二进制路径（如
    /// `/Applications/Qoder CN.app/Contents/MacOS/Qoder CN`），只是 argv 多了
    /// 一个 `.cjs` 脚本参数。因此命中后必须逐个 PID 取完整命令行，交给
    /// [`Self::line_matches_main_process`] 复核。
    #[cfg(target_os = "macos")]
    fn is_macos_proc_running(proc_name: &str) -> Result<RunningState, HostError> {
        if proc_name.len() <= 15 {
            let mut cmd = Command::new("pgrep");
            if let Ok(user) = std::env::var("USER") {
                let u = user.trim();
                if !u.is_empty() {
                    cmd.args(["-u", u]);
                }
            }
            cmd.args(["-x", proc_name])
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            let output = run_command_with_timeout(cmd, Duration::from_secs(5))?;
            if !output.status.success() {
                return Ok(RunningState::Stopped);
            }
            return Ok(Self::pids_running_state(
                &String::from_utf8_lossy(&output.stdout),
                proc_name,
            ));
        }
        let needle = format!("/Contents/MacOS/{}", escape_pgrep_regex(proc_name));
        let mut cmd = Command::new("pgrep");
        if let Ok(user) = std::env::var("USER") {
            let u = user.trim();
            if !u.is_empty() {
                cmd.args(["-u", u]);
            }
        }
        cmd.args(["-f", &needle])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let output = run_command_with_timeout(cmd, Duration::from_secs(5))?;
        if output.status.success() {
            let state =
                Self::pids_running_state(&String::from_utf8_lossy(&output.stdout), proc_name);
            if state != RunningState::Stopped {
                return Ok(state);
            }
        }
        let prefix: String = proc_name.chars().take(15).collect();
        let mut fallback = Command::new("pgrep");
        if let Ok(user) = std::env::var("USER") {
            let u = user.trim();
            if !u.is_empty() {
                fallback.args(["-u", u]);
            }
        }
        fallback
            .args(["-x", &prefix])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let fallback_output = run_command_with_timeout(fallback, Duration::from_secs(5))?;
        if !fallback_output.status.success() {
            return Ok(RunningState::Stopped);
        }
        Ok(Self::pids_running_state(
            &String::from_utf8_lossy(&fallback_output.stdout),
            proc_name,
        ))
    }

    /// 判定 `pgrep` 命中的这批 PID 里是否存在**主进程**。
    ///
    /// 只有「全部命中项都不是主进程」才返回 `Stopped`；只要有一个 PID 的命令行
    /// 读不到（`ps` 与 `pgrep -fl` 同时不可用）就返回 `Unknown` —— 探测失败不等于
    /// 客户端未运行。
    #[cfg(target_os = "macos")]
    fn pids_running_state(pids_stdout: &str, proc_name: &str) -> RunningState {
        let mut unknown = false;
        for pid in pids_stdout.split_whitespace() {
            match Self::command_line_of_pid(pid, proc_name) {
                Some(command) => {
                    if Self::line_matches_main_process(&command, &[], &[proc_name.to_string()]) {
                        return RunningState::Running;
                    }
                }
                None => unknown = true,
            }
        }
        if unknown {
            RunningState::Unknown
        } else {
            RunningState::Stopped
        }
    }

    /// 取指定 PID 的完整命令行：优先 `ps -p`，不可用时退回 `pgrep -fl`。
    #[cfg(target_os = "macos")]
    fn command_line_of_pid(pid: &str, pattern: &str) -> Option<String> {
        let mut ps_cmd = Command::new("ps");
        ps_cmd
            .args(["-p", pid, "-o", "command="])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Ok(out) = run_command_with_timeout(ps_cmd, Duration::from_secs(5)) {
            let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !text.is_empty() {
                return Some(text);
            }
        }
        Self::command_line_for_pid(pid, pattern)
    }

    /// 用 `pgrep -fl` 取指定 pid 的完整命令行。
    ///
    /// 仅在 `ps` 不可用时使用：`pgrep -fl` 的输出是「pid + 完整 argv」，
    /// 且不经过 `ps`，因此在沙箱 / TCC 受限环境里仍可读。
    #[cfg(target_os = "macos")]
    fn command_line_for_pid(pid: &str, pattern: &str) -> Option<String> {
        let mut cmd = Command::new("pgrep");
        cmd.args(["-fl", &escape_pgrep_regex(pattern)])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let output = run_command_with_timeout(cmd, Duration::from_secs(5)).ok()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            let line = line.trim();
            let Some((candidate, cmd)) = line.split_once(char::is_whitespace) else {
                continue;
            };
            if candidate.trim() == pid.trim() {
                return Some(cmd.trim().to_string());
            }
        }
        None
    }

    /// 一行 `ps`/`pgrep -fl` 输出是否属于客户端**主进程**。
    ///
    /// 这是全仓唯一的判定实现：单账号探测（`is_client_running`）与批量快照
    /// （`running_clients`）都走它。此前两条路径各写一套解析，结果是同型误判
    /// 反复出现——单账号路径修好了、批量路径还在误报（Qoder 扩展宿主）。
    ///
    /// 依次匹配：
    /// 1. `/<app>.app/Contents/MacOS/<exe>`，紧跟 bundle 目录的必须是可执行文件名；
    /// 2. `/Contents/MacOS/<proc_name>`，且 argv0 到此结束（结尾或后接空白）；
    /// 3. argv[0] 的 basename 等于 `<proc_name>`（Electron 可能改主二进制名）。
    ///
    /// 三条都要求 argv[0] 之后**没有**辅助进程标记（Native Messaging Host /
    /// renderer / GPU / Frameworks 下的 Helper）。
    #[cfg(target_os = "macos")]
    fn line_matches_main_process(
        command: &str,
        app_names: &[String],
        proc_names: &[String],
    ) -> bool {
        let command = command.trim();
        if command.is_empty() {
            return false;
        }

        // 应用路径可能含空格（`Qoder CN.app`），按首个空白切出来的 argv[0] 会被截断；
        // 但截断后残余的 "CN.app/Contents/MacOS/Qoder CN <args>" 里依然带着辅助进程
        // 标记，正好可以用来排除 Chrome 扩展宿主这类伪装成主二进制的进程。
        let argv0_end = command.find(char::is_whitespace).unwrap_or(command.len());
        let argv0 = &command[..argv0_end];
        let rest = command[argv0_end..].trim();
        if !rest.is_empty() && Self::is_macos_helper_argv(rest) {
            return false;
        }

        for app in app_names {
            let bundle_dir = format!("/{app}/Contents/MacOS/");
            if let Some(idx) = command.find(&bundle_dir) {
                let after = &command[idx + bundle_dir.len()..];
                let end = after.find(char::is_whitespace).unwrap_or(after.len());
                let exe = &after[..end];
                if !exe.is_empty() && !exe.contains('/') {
                    return true;
                }
            }
        }

        for proc_name in proc_names {
            let needle = format!("/Contents/MacOS/{proc_name}");
            if let Some(idx) = command.find(&needle) {
                let after = &command[idx + needle.len()..];
                if after.is_empty() || after.starts_with(char::is_whitespace) {
                    return true;
                }
            }
        }

        let base = argv0.rsplit('/').next().unwrap_or(argv0);
        !base.is_empty() && proc_names.iter().any(|p| p == base)
    }

    /// 把 `ps -axo pid=,command=` / `pgrep -fl` 的输出逐行拆成完整命令行。
    #[cfg(target_os = "macos")]
    fn ps_commands(ps_stdout: &str) -> impl Iterator<Item = String> + '_ {
        ps_stdout.lines().filter_map(|line| {
            let mut parts = line.trim_start().splitn(2, char::is_whitespace);
            parts.next()?; // pid
            parts.next().map(|cmd| cmd.trim().to_string())
        })
    }

    /// 在一次性快照里判断指定进程名是否在运行（批量路径用）。
    #[cfg(target_os = "macos")]
    fn parse_macos_ps_has_proc(ps_stdout: &str, proc_name: &str) -> bool {
        let proc_names = [proc_name.to_string()];
        Self::ps_commands(ps_stdout)
            .any(|cmd| Self::line_matches_main_process(&cmd, &[], &proc_names))
    }

    /// 解析 `ps -axo pid=,command=` 的输出，判断指定 `.app` bundle 是否存在非辅助主进程。
    ///
    /// **主二进制名不一定与 `.app` 同名**：WorkBuddy、Trae CN 等 Electron 打包
    /// 客户端把主可执行文件命名为 `Electron`（Electron 打包的默认产物名），
    /// 形如 `/Applications/WorkBuddy.app/Contents/MacOS/Electron`。
    /// 历史实现要求 argv[0] 严格等于 `/<App>.app/Contents/MacOS/<App>`，
    /// 对这类客户端**永远匹配不到** → 误判「客户端未运行」，连锁后果：
    /// ① 切号时跳过优雅关闭，旧进程仍持有会话文件；
    /// ② 切号后的存活轮询必然超时，UI 一直卡在「重启桌面端」，
    ///    最终还被判为失败并回滚快照 —— 而客户端其实已经起来了。
    ///
    /// 现改为：只要进程位于 `<App>.app/Contents/MacOS/` 目录下即视为候选主进程
    /// （辅助进程位于 `Contents/Frameworks/...`，天然不匹配该路径），
    /// 再沿用既有的 argv 辅助进程过滤排除 Native Messaging Host / Renderer / GPU。
    #[cfg(target_os = "macos")]
    fn parse_macos_ps_has_main_process(ps_stdout: &str, app_name: &str) -> bool {
        let app_names = [app_name.to_string()];
        Self::ps_commands(ps_stdout)
            .any(|cmd| Self::line_matches_main_process(&cmd, &app_names, &[]))
    }

    /// 判断指定 `.app` bundle 下是否存在**任意**进程（不区分主/辅助）。
    ///
    /// 与 `is_macos_app_bundle_running` 的差别只在于不做主进程识别，
    /// 用于「客户端确实已拉起」的最弱判定。
    #[cfg(target_os = "macos")]
    fn is_macos_bundle_process_present(app_name: &str) -> bool {
        let bundle_needle = format!("/{}/Contents/MacOS/", escape_pgrep_regex(app_name));
        let mut cmd = Command::new("pgrep");
        if let Ok(user) = std::env::var("USER") {
            let u = user.trim();
            if !u.is_empty() {
                cmd.args(["-u", u]);
            }
        }
        // macOS BSD pgrep 的 -a 会输出祖先进程而非命令行；用 -l 才能拿到完整 argv 以过滤 native-messaging-host。
        cmd.args(["-lf", &bundle_needle])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let Ok(out) = run_command_with_timeout(cmd, Duration::from_secs(5)) else {
            return false;
        };
        if !out.status.success() {
            return false;
        }
        // 排除浏览器扩展拉起的 native-messaging-host 辅助进程，避免切号启动崩溃时误判存活跳过回滚。
        String::from_utf8_lossy(&out.stdout).lines().any(|line| {
            let trimmed = line.trim();
            !trimmed.is_empty()
                && !trimmed
                    .to_ascii_lowercase()
                    .contains("native-messaging-host")
        })
    }

    /// 判断 Electron 系 macOS 应用的**主进程**是否在运行（三态）。
    ///
    /// 不能用 `pgrep -f "/X.app/Contents/MacOS/"` 直接判定：该模式会同时匹配到
    /// 大量辅助进程，最典型的是 Chrome Native Messaging Host —— 官方客户端注册
    /// 的浏览器扩展配套进程，其命令行形如：
    ///
    /// ```text
    /// /Applications/Qoder CN.app/Contents/MacOS/Qoder CN \
    ///   /Applications/Qoder CN.app/Contents/Resources/native-messaging-host/qoder-app-host.cjs
    /// ```
    ///
    /// 只要 Chrome 在运行且装了对应扩展，该进程就常驻，导致 Qwitch 把「浏览器扩展
    /// 通道存活」误判为「客户端正在运行」。因此这里解析 `ps` 的完整 argv，
    /// 交给 [`Self::line_matches_main_process`] 排除辅助形态。
    ///
    /// 探测手段全部不可用时返回 `Unknown`，而不是默认「运行中」。
    #[cfg(target_os = "macos")]
    fn is_macos_app_bundle_running(app_name: &str) -> RunningState {
        // 快速前置过滤：先用 pgrep 判断「是否存在任何同名进程」。
        // 绝大多数情况下（客户端未启动）在此直接返回，避免为一次探测付出
        // `ps -axo` 的全进程遍历开销（实测 ps ≈25ms vs pgrep ≈13ms，
        // 而该函数在切号弹窗、窗口聚焦等路径上会被反复调用）。
        let current_user = std::env::var("USER").ok().filter(|u| !u.trim().is_empty());
        let bundle_needle = format!("/{}/Contents/MacOS/", escape_pgrep_regex(app_name));
        let mut prefilter = Command::new("pgrep");
        if let Some(ref user) = current_user {
            prefilter.args(["-u", user]);
        }
        prefilter
            .args(["-f", &bundle_needle])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match run_command_with_timeout(prefilter, Duration::from_secs(5)) {
            // 明确没有同名进程 → 未运行（这是唯一能下定论的「否」）
            Ok(out) if !out.status.success() => return RunningState::Stopped,
            Ok(_) => {}
            // pgrep 都跑不起来：探测手段不可用，不能猜
            Err(_) => return RunningState::Unknown,
        }

        let mut ps_cmd = Command::new("ps");
        if let Some(ref user) = current_user {
            ps_cmd.args(["-u", user, "-o", "pid=,command="]);
        } else {
            ps_cmd.args(["-axo", "pid=,command="]);
        }
        ps_cmd.stdout(Stdio::piped()).stderr(Stdio::null());
        let output = match run_command_with_timeout(ps_cmd, Duration::from_secs(5)) {
            Ok(out) if out.status.success() => out,
            // 受限环境（沙箱 / TCC 拒绝执行 ps 或 ps 非零退出）下退回 pgrep -fl。
            // `pgrep -fl` 输出的「pid + 完整命令行」与 `ps -axo pid=,command=`
            // 同构，可直接复用同一套主/辅助进程判定。
            _ => {
                let mut fallback = Command::new("pgrep");
                if let Some(ref user) = current_user {
                    fallback.args(["-u", user]);
                }
                fallback.args(["-fl", &bundle_needle]);
                return match run_command_with_timeout(fallback, Duration::from_secs(5)) {
                    Ok(pg) if pg.status.success() => {
                        let stdout = String::from_utf8_lossy(&pg.stdout);
                        if Self::parse_macos_ps_has_main_process(&stdout, app_name) {
                            RunningState::Running
                        } else {
                            RunningState::Stopped
                        }
                    }
                    // 连命令行都读不到：结论未知（旧实现这里默认「运行中」，
                    // 于是客户端退出后界面会永远显示运行中）
                    _ => RunningState::Unknown,
                };
            }
        };

        let stdout = String::from_utf8_lossy(&output.stdout);
        if Self::parse_macos_ps_has_main_process(&stdout, app_name) {
            RunningState::Running
        } else {
            RunningState::Stopped
        }
    }

    /// 判断 Electron 应用主二进制之后的 argv 是否属于**辅助进程**。
    ///
    /// 覆盖两类已知形态：
    /// - 显式脚本参数：`.../native-messaging-host/qoder-app-host.cjs`、
    ///   `--type=renderer`、`--type=gpu-process` 等；
    /// - 路径参数指向 Resources 下的辅助资源。
    #[cfg(target_os = "macos")]
    fn is_macos_helper_argv(rest: &str) -> bool {
        const HELPER_MARKERS: &[&str] = &[
            "native-messaging-host",
            "--type=",
            ".app/Contents/Frameworks/",
            "Helper.app/",
            "crashpad",
            "GPU Process",
        ];
        HELPER_MARKERS.iter().any(|marker| rest.contains(marker))
    }

    fn client_running_state_names(
        primary_names: &[String],
        proc_names: &[String],
    ) -> Result<RunningState, HostError> {
        if primary_names.is_empty() && proc_names.is_empty() {
            return Ok(RunningState::Stopped);
        }

        #[cfg(target_os = "macos")]
        {
            let mut states = Vec::with_capacity(primary_names.len() + proc_names.len());
            for app_name in primary_names {
                states.push(Self::is_macos_app_bundle_running(app_name));
            }
            for proc_name in proc_names {
                states.push(Self::is_macos_proc_running(proc_name)?);
            }
            Ok(aggregate_running_states(states))
        }

        #[cfg(target_os = "windows")]
        {
            let _ = proc_names;
            let mut states = Vec::with_capacity(primary_names.len());
            for exe in primary_names {
                let mut cmd = Command::new("tasklist");
                hide_console_std(&mut cmd);
                cmd.args(["/FI", &format!("IMAGENAME eq {exe}"), "/FO", "CSV", "/NH"]);
                let output =
                    run_command_with_timeout(cmd, Duration::from_secs(5)).map_err(|e| {
                        HostError::OperationFailed(format!(
                            "ERR_PLATFORM_PROCESS_CHECK_FAILED|{exe} / {e}"
                        ))
                    })?;
                if !output.status.success() {
                    states.push(RunningState::Unknown);
                    continue;
                }
                let stdout = String::from_utf8_lossy(&output.stdout).to_lowercase();
                let target_quoted = format!("\"{}\"", exe.to_lowercase());
                states.push(if stdout.contains(&target_quoted) {
                    RunningState::Running
                } else {
                    RunningState::Stopped
                });
            }
            Ok(aggregate_running_states(states))
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = (primary_names, proc_names);
            Ok(RunningState::Stopped)
        }
    }

    /// 兼容包装：切号 / 终止路径仍需要 bool，`Unknown` 按「在运行」处理
    /// （宁可多尝试一次优雅关闭，也不要让旧进程继续持有会话文件）。
    fn is_client_running_names(
        primary_names: &[String],
        proc_names: &[String],
    ) -> Result<bool, HostError> {
        Ok(Self::client_running_state_names(primary_names, proc_names)?.is_running_conservative())
    }

    fn resolve_data_dirs() -> Result<(PathBuf, PathBuf), HostError> {
        #[cfg(target_os = "macos")]
        {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .ok_or_else(|| HostError::OperationFailed("HOME not set".into()))?;
            let app_support = home.join("Library/Application Support");
            Ok((app_support.join("qwitch"), app_support.join("quiver")))
        }
        #[cfg(target_os = "windows")]
        {
            let appdata = std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .ok_or_else(|| HostError::OperationFailed("APPDATA not set".into()))?;
            Ok((appdata.join("qwitch"), appdata.join("quiver")))
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .ok_or_else(|| HostError::OperationFailed("HOME not set".into()))?;
            let share = home.join(".local/share");
            Ok((share.join("qwitch"), share.join("quiver")))
        }
    }

    fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dst)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            // 不跟随符号链接，避免迁移目录中存在循环链接导致栈溢出。
            if ft.is_symlink() {
                continue;
            }
            let src_path = entry.path();
            let dst_path = dst.join(entry.file_name());
            if ft.is_dir() {
                Self::copy_dir_recursive(&src_path, &dst_path)?;
            } else if ft.is_file() {
                let _ = std::fs::copy(&src_path, &dst_path);
            }
        }
        Ok(())
    }

    /// 首次从旧版 Quiver 数据目录平滑迁移本地数据库、主密钥文件与自定义扩展目录
    fn migrate_legacy_data_dir(legacy_dir: &Path, new_dir: &Path) {
        if !legacy_dir.is_dir() || legacy_dir == new_dir {
            return;
        }

        let legacy_db = legacy_dir.join("quiver.db");
        let new_db = new_dir.join("qwitch.db");
        if legacy_db.is_file() && !new_db.exists() {
            let tmp_db = new_dir.join(".qwitch.db.migrating");
            if std::fs::copy(&legacy_db, &tmp_db).is_ok() {
                let _ = std::fs::rename(&tmp_db, &new_db);
                for suffix in ["-wal", "-shm"] {
                    let old_side = legacy_dir.join(format!("quiver.db{suffix}"));
                    let new_side = new_dir.join(format!("qwitch.db{suffix}"));
                    if old_side.is_file() && !new_side.exists() {
                        let _ = std::fs::copy(&old_side, &new_side);
                    }
                }
            } else {
                let _ = std::fs::remove_file(&tmp_db);
            }
        }

        let legacy_key = legacy_dir.join("master.key");
        let new_key = new_dir.join("master.key");
        if legacy_key.is_file() && !new_key.exists() {
            let tmp_key = new_dir.join(".master.key.migrating");
            if std::fs::copy(&legacy_key, &tmp_key).is_ok() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ =
                        std::fs::set_permissions(&tmp_key, std::fs::Permissions::from_mode(0o600));
                }
                let _ = std::fs::rename(&tmp_key, &new_key);
            } else {
                let _ = std::fs::remove_file(&tmp_key);
            }
        }

        for subdir in ["adapters", "clients"] {
            let old_sub = legacy_dir.join(subdir);
            let new_sub = new_dir.join(subdir);
            if old_sub.is_dir() && !new_sub.exists() {
                let _ = Self::copy_dir_recursive(&old_sub, &new_sub);
            }
        }
    }

    fn keyring_persistence_ok() -> bool {
        matches!(
            keyring::default::default_credential_builder().persistence(),
            keyring::credential::CredentialPersistence::UntilDelete
        )
    }

    fn parse_hex_master_key(hex_str: &str) -> Option<[u8; 32]> {
        let bytes = hex::decode(hex_str.trim()).ok()?;
        if bytes.len() != 32 {
            return None;
        }
        let mut key = [0u8; 32];
        key.copy_from_slice(&bytes);
        Some(key)
    }

    fn should_probe_legacy_keyring(
        keyring_hex: Option<&str>,
        persistent: bool,
        expectation: &KeyExpectation,
    ) -> bool {
        if !persistent {
            return false;
        }
        match keyring_hex.and_then(Self::parse_hex_master_key) {
            Some(key) => !Self::key_matches_expectation(&key, expectation),
            None => true,
        }
    }

    fn resolve_master_key_logic(
        keyring_hex: Option<&str>,
        legacy_hex: Option<&str>,
        file_hex: Option<&str>,
        keyring_persistent: bool,
        expectation: &KeyExpectation,
    ) -> Result<([u8; 32], KeySource), HostError> {
        // 收集全部候选（仅当钥匙串真正跨进程持久化时才信任其中的密钥），
        // 逐个用指纹/密文样本验证后选中匹配者；验证通过前不做任何删除/迁移
        let mut candidates: Vec<([u8; 32], KeySource)> = Vec::new();
        if keyring_persistent {
            if let Some(key) = keyring_hex.and_then(Self::parse_hex_master_key) {
                candidates.push((key, KeySource::Keyring));
            }
        }
        if let Some(key) = legacy_hex.and_then(Self::parse_hex_master_key) {
            candidates.push((key, KeySource::LegacyKeyring));
        }
        if let Some(key) = file_hex.and_then(Self::parse_hex_master_key) {
            candidates.push((key, KeySource::File));
        }

        let any_decrypts = !expectation.sample_blobs.is_empty()
            && candidates.iter().any(|(key, _)| {
                expectation
                    .sample_blobs
                    .iter()
                    .any(|(aad, blob)| crate::storage::crypto::sample_blob_decrypts(key, aad, blob))
            });
        let any_fp_match = expectation.fingerprint.as_deref().is_some_and(|fp| {
            candidates
                .iter()
                .any(|(key, _)| crate::storage::crypto::key_fingerprint(key) == fp)
        });

        for &(key, source) in &candidates {
            if Self::key_matches_expectation(&key, expectation) {
                return Ok((key, source));
            }
        }

        if !expectation.requires_match() {
            if let Some(&(key, source)) = candidates.first() {
                return Ok((key, source));
            }
            let mut key = [0u8; 32];
            rand::thread_rng().fill_bytes(&mut key);
            return Ok((key, KeySource::Generated));
        }

        let message = if any_decrypts && expectation.fingerprint.is_some() {
            "ERR_PLATFORM_MASTER_KEY_FINGERPRINT_CONFLICT"
        } else if any_fp_match && !expectation.sample_blobs.is_empty() {
            "ERR_PLATFORM_MASTER_KEY_SAMPLE_DECRYPT_FAILED"
        } else {
            "ERR_PLATFORM_MASTER_KEY_MISSING"
        };
        Err(HostError::Keyring(message.into()))
    }

    fn key_matches_expectation(key: &[u8; 32], expectation: &KeyExpectation) -> bool {
        let fp_ok = expectation
            .fingerprint
            .as_deref()
            .map(|fp| crate::storage::crypto::key_fingerprint(key) == fp);
        let sample_ok = (!expectation.sample_blobs.is_empty()).then(|| {
            expectation
                .sample_blobs
                .iter()
                .any(|(aad, blob)| crate::storage::crypto::sample_blob_decrypts(key, aad, blob))
        });
        match (fp_ok, sample_ok) {
            // 指纹与样本同时存在时必须两者都匹配，防止旧 key_id 选错钥
            (Some(f), Some(s)) => f && s,
            (Some(f), None) => f,
            (None, Some(s)) => s,
            // 无指纹也无样本（首次运行/空库）：接受候选
            (None, None) => true,
        }
    }

    #[cfg(test)]
    fn get_or_create_master_key_with(
        data_dir: &Path,
        persistent: bool,
    ) -> Result<[u8; 32], HostError> {
        Self::get_or_create_master_key_with_expectation(
            data_dir,
            persistent,
            &KeyExpectation::default(),
        )
    }

    fn get_or_create_master_key_with_expectation(
        data_dir: &Path,
        persistent: bool,
        expectation: &KeyExpectation,
    ) -> Result<[u8; 32], HostError> {
        Self::get_or_create_master_key_with_flags(data_dir, persistent, expectation, signed_build())
    }

    /// `signed_build` 显式入参而不是直接读编译期常量：单测需要在同一个测试里
    /// 同时覆盖「已签名 / 未签名」两种镜像策略，编译期常量无法在测试中切换。
    fn get_or_create_master_key_with_flags(
        data_dir: &Path,
        persistent: bool,
        expectation: &KeyExpectation,
        signed_build: bool,
    ) -> Result<[u8; 32], HostError> {
        let key_file = data_dir.join("master.key");

        // 原子写入明文密钥副本：临时文件（0600）→ fsync → rename。
        // 避免断电/崩溃留下截断的 master.key，进而让「唯一密钥源」不可用。
        let write_key_file = |path: &Path, hex_key: &str| -> Result<(), std::io::Error> {
            use std::io::Write;
            let parent = path.parent().unwrap_or_else(|| Path::new("."));
            let tmp = parent.join(format!(".master.key.tmp-{}", uuid::Uuid::new_v4()));
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let write_res = (|| -> std::io::Result<()> {
                let mut f = opts.open(&tmp)?;
                f.write_all(hex_key.as_bytes())?;
                f.sync_all()?;
                Ok(())
            })();
            if let Err(e) = write_res {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
            if let Err(e) = std::fs::rename(&tmp, path) {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
            // rename 只保证目录项变更在内存里；再 fsync 父目录才能在掉电/崩溃后保住新文件名。
            #[cfg(unix)]
            if let Ok(dir) = std::fs::File::open(parent) {
                let _ = dir.sync_all();
            }
            Ok(())
        };
        // 兜底镜像：钥匙串托管成功后是否**保留**一份 0600 明文副本，按平台区分。
        //
        // - macOS 未签名构建：保留。本项目默认不做代码签名，每次覆盖升级都会让钥匙串
        //   ACL 失效，用户若在弹窗中误点「拒绝」，或重装系统/清理钥匙串，主密钥将再无
        //   副本，全部账号凭据永久不可恢复（见 verify_or_init_key_fingerprint 的拒启分支）。
        //   保留镜像后，钥匙串失效时仍可正常启动；镜像本身仍受 0600 文件权限保护。
        // - macOS 已签名构建（QWITCH_SIGNED=1）：**不再新增**明文镜像。签名后钥匙串 ACL
        //   绑定签名身份、覆盖升级不再失效，镜像的唯一存在理由消失；而「同用户进程可读
        //   master.key + qwitch.db」等于把静态加密降级成裸文件权限，备份/同步工具还会
        //   把密钥一并带出本机。已存在的历史镜像**继续维护**（保持与钥匙串一致），
        //   主动删除等于赌钥匙串永不丢失——那是不可逆的可用性让渡，留给用户显式决定。
        // - Windows / Linux：不保留。Credential Manager 与 Secret Service 随用户配置
        //   持久化，覆盖升级不会使其失效；此时再把主密钥明文落盘，收益极低而风险变高
        //   （同机其他账户可读，备份/同步工具会把密钥带出本机）。只在钥匙串**不可用**
        //   时才落盘（见下面 KeySource::Generated / LegacyKeyring 的失败分支）。
        //   代价：用户手动清理凭据管理器条目或迁移 profile 后无副本，需按 README
        //   「主密钥与恢复」章节用既有数据库指纹判断是恢复还是重新导入账号。
        let keep_backup_copy = |hex_key: &str| {
            #[cfg(target_os = "macos")]
            {
                if signed_build && !key_file.exists() {
                    // 已签名构建的新装：钥匙串已是唯一权威来源，不落明文副本
                    return;
                }
                if let Err(e) = write_key_file(&key_file, hex_key) {
                    // 镜像写入失败不应阻断启动：钥匙串已是有效来源
                    eprintln!("Qwitch 主密钥兜底副本写入失败（不影响本次启动）: {e}");
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = (hex_key, signed_build);
            }
        };
        let persist_in_keyring = |kr: &Entry, hex_key: &str| -> bool {
            if kr.set_password(hex_key.trim()).is_err() {
                return false;
            }
            kr.get_password()
                .ok()
                .map(|stored| stored.trim().eq_ignore_ascii_case(hex_key.trim()))
                .unwrap_or(false)
        };

        // macOS 上主密钥一直留有 0600 明文镜像（见上面 keep_backup_copy 的说明）。
        // 开发构建（`tauri dev`）每次重编译都会换掉二进制 cdhash，钥匙串 ACL 随之失效：
        // 每次启动都弹「请输入登录钥匙串密码」，而读密钥在启动主路径上，点掉弹窗之前
        // 应用一直卡着；请求进程先退出还会留下没人认领的系统弹窗。
        // → debug 构建里只要文件镜像能通过指纹/密文样本校验，就完全不去碰钥匙串；
        //   release 构建行为不变（仍是先钥匙串、失败才回落文件）。
        let file_hex = std::fs::read_to_string(&key_file).ok();
        let file_key_is_trusted = file_hex
            .as_deref()
            .and_then(Self::parse_hex_master_key)
            .is_some_and(|key| Self::key_matches_expectation(&key, expectation));
        // `cfg(test)` 仍按 release 语义跑：单测要覆盖「钥匙串条目被修复为正确钥」这条路径
        let skip_keychain =
            cfg!(debug_assertions) && !cfg!(test) && persistent && file_key_is_trusted;

        let entry = if persistent && !skip_keychain {
            Entry::new(KEYRING_SERVICE, KEYRING_MASTER_USER).ok()
        } else {
            None
        };
        let keyring_hex = entry.as_ref().and_then(|kr| kr.get_password().ok());
        // 当前钥匙串条目缺失、格式非法或无法通过指纹/样本验证时，探测历史条目（避免正确钥正常启动时多一次钥匙串访问）
        let legacy_hex = if !skip_keychain
            && Self::should_probe_legacy_keyring(keyring_hex.as_deref(), persistent, expectation)
        {
            Entry::new(LEGACY_KEYRING_SERVICE, KEYRING_MASTER_USER)
                .ok()
                .and_then(|kr| kr.get_password().ok())
        } else {
            None
        };

        let (key, source) = Self::resolve_master_key_logic(
            keyring_hex.as_deref(),
            legacy_hex.as_deref(),
            file_hex.as_deref(),
            persistent,
            expectation,
        )?;
        let hex_key = hex::encode(key);

        match source {
            KeySource::Keyring => keep_backup_copy(&hex_key),
            KeySource::LegacyKeyring => {
                let migrated = entry
                    .as_ref()
                    .map(|kr| persist_in_keyring(kr, &hex_key))
                    .unwrap_or(false);
                if migrated {
                    keep_backup_copy(&hex_key);
                } else if write_key_file(&key_file, &hex_key).is_err() {
                    return Err(HostError::Keyring(
                        "ERR_PLATFORM_LEGACY_KEY_MIGRATION_WRITE_FAILED".into(),
                    ));
                }
            }
            KeySource::File => {
                // 仅在钥匙串可靠持久化时才迁移并清理明文副本，否则保留文件作为唯一密钥源
                if let Some(kr) = entry.as_ref() {
                    if persist_in_keyring(kr, &hex_key) {
                        keep_backup_copy(&hex_key);
                        #[cfg(not(target_os = "macos"))]
                        {
                            let _ = std::fs::remove_file(&key_file);
                        }
                    }
                }
            }
            KeySource::Generated => {
                let persisted = entry
                    .as_ref()
                    .map(|kr| persist_in_keyring(kr, &hex_key))
                    .unwrap_or(false);
                if persisted {
                    keep_backup_copy(&hex_key);
                } else if write_key_file(&key_file, &hex_key).is_err() {
                    return Err(HostError::Keyring(
                        "ERR_PLATFORM_MASTER_KEY_PERSIST_FAILED".into(),
                    ));
                }
            }
        }
        Ok(key)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeySource {
    Keyring,
    LegacyKeyring,
    File,
    Generated,
}

/// 启动时用于验证候选主密钥是否匹配当前数据库的依据：
/// 优先 key_id 指纹 + 多条密文样本双验证；无指纹的旧库用样本试解密。
/// has_encrypted_data 区分"空库首装"与"已有加密数据"——
/// 若仅有孤儿 key_id 而数据库已空（无加密账号），允许恢复/重初始化而不阻塞启动
#[derive(Debug, Clone, Default)]
pub struct KeyExpectation {
    pub fingerprint: Option<String>,
    pub sample_blobs: Vec<crate::storage::crypto::AadBlob>,
    pub has_encrypted_data: bool,
}

impl KeyExpectation {
    fn requires_match(&self) -> bool {
        self.has_encrypted_data || !self.sample_blobs.is_empty()
    }
}

#[async_trait]
impl PlatformHost for NativePlatformHost {
    fn qwitch_data_dir(&self) -> Result<PathBuf, HostError> {
        let (dir, legacy_dir) = Self::resolve_data_dirs()?;
        if !dir.exists() {
            std::fs::create_dir_all(&dir)?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        LEGACY_MIGRATED.call_once(|| {
            Self::migrate_legacy_data_dir(&legacy_dir, &dir);
        });
        Ok(dir)
    }

    fn client_config_dir(&self, tool_id: &str) -> Result<PathBuf, HostError> {
        let validate_fallback_tool_id = |id: &str| -> Result<(), HostError> {
            let t = id.trim();
            if t.is_empty()
                || t.contains('/')
                || t.contains('\\')
                || t.contains("..")
                || t.contains('\0')
            {
                return Err(HostError::OperationFailed(format!(
                    "ERR_CLIENT_PATH_INVALID|{id}"
                )));
            }
            Ok(())
        };
        #[cfg(target_os = "macos")]
        {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .ok_or_else(|| HostError::OperationFailed("HOME not set".into()))?;
            let app_support = home.join("Library/Application Support");
            if let Some(provider) = crate::providers::find(tool_id) {
                if let Some(path) = (provider.paths.macos_config)(tool_id, &app_support) {
                    return Ok(path);
                }
            }
            validate_fallback_tool_id(tool_id)?;
            Ok(self.qwitch_data_dir()?.join("clients").join(tool_id))
        }
        #[cfg(target_os = "windows")]
        {
            let roaming = std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .ok_or_else(|| HostError::OperationFailed("APPDATA not set".into()))?;
            let local = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| roaming.clone());
            if let Some(provider) = crate::providers::find(tool_id) {
                if let Some(path) = (provider.paths.windows_config)(tool_id, &roaming, &local) {
                    return Ok(path);
                }
            }
            validate_fallback_tool_id(tool_id)?;
            Ok(self.qwitch_data_dir()?.join("clients").join(tool_id))
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            validate_fallback_tool_id(tool_id)?;
            let base = self.qwitch_data_dir()?;
            Ok(base.join("clients").join(tool_id))
        }
    }

    fn detect_client_executable(&self, tool_id: &str) -> Option<PathBuf> {
        if let Some(custom) = self.read_custom_client_path(tool_id) {
            return Some(custom);
        }
        let detected = self.detect_installed_client_executable(tool_id)?;
        // 所有探测结果（含 Windows 注册表 App Paths / Uninstall 命中）返回前统一
        // 过受信任目录与名称白名单校验，避免同名恶意 exe 被后续以 Electron 运行时执行。
        validate_client_executable_cached(tool_id, &detected)
            .ok()
            .map(|_| detected)
    }

    fn resolve_detected_client_paths(&self, tool_id: &str) -> (Option<PathBuf>, Option<PathBuf>) {
        if let Some(custom) = self.read_custom_client_path(tool_id) {
            return (Some(custom), None);
        }
        let Some(candidate) = self.detect_installed_client_executable(tool_id) else {
            return (None, None);
        };
        if validate_client_executable_cached(tool_id, &candidate).is_ok() {
            (Some(candidate), None)
        } else if validate_client_executable_shape(tool_id, &candidate).is_ok() {
            // 形态合法（官方 exe 名 / 应用执行别名）但位于受信任安装根之外：
            // 仅作为待用户确认信任的候选返回，不视为可用路径。
            (None, Some(candidate))
        } else {
            (None, None)
        }
    }

    fn is_client_running(&self, tool_id: &str) -> Result<bool, HostError> {
        let (primary_names, proc_names) = self.resolve_target_process_names(tool_id);
        Self::is_client_running_names(&primary_names, &proc_names)
    }

    fn client_running_state(&self, tool_id: &str) -> Result<RunningState, HostError> {
        let (primary_names, proc_names) = self.resolve_target_process_names(tool_id);
        Self::client_running_state_names(&primary_names, &proc_names)
    }

    fn running_client_states(
        &self,
        tool_ids: &[String],
    ) -> Result<HashMap<String, RunningState>, HostError> {
        #[cfg(target_os = "macos")]
        {
            let mut cmd = Command::new("ps");
            if let Ok(user) = std::env::var("USER") {
                if !user.trim().is_empty() {
                    cmd.args(["-u", &user, "-o", "pid=,command="]);
                } else {
                    cmd.args(["-axo", "pid=,command="]);
                }
            } else {
                cmd.args(["-axo", "pid=,command="]);
            }
            cmd.stdout(Stdio::piped()).stderr(Stdio::null());
            // ps 可用：一次快照判定全部工具（快照里没有命中即「未运行」，
            // 这是确定结论，不需要退化成 Unknown）
            if let Ok(output) = run_command_with_timeout(cmd, Duration::from_secs(5)) {
                if output.status.success() {
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    let mut out = HashMap::new();
                    for tool_id in tool_ids {
                        let (primary_names, proc_names) =
                            self.resolve_target_process_names(tool_id);
                        let mut states = Vec::with_capacity(primary_names.len() + proc_names.len());
                        for app in &primary_names {
                            states.push(if Self::parse_macos_ps_has_main_process(&stdout, app) {
                                RunningState::Running
                            } else {
                                RunningState::Stopped
                            });
                        }
                        for proc_name in &proc_names {
                            states.push(if Self::parse_macos_ps_has_proc(&stdout, proc_name) {
                                RunningState::Running
                            } else {
                                RunningState::Stopped
                            });
                        }
                        out.insert(tool_id.clone(), aggregate_running_states(states));
                    }
                    return Ok(out);
                }
            }
            // ps 不可用（沙箱 / TCC）：退回逐工具探测，语义与单账号一致（含 Unknown）
            let mut out = HashMap::new();
            for tool_id in tool_ids {
                out.insert(tool_id.clone(), self.client_running_state(tool_id)?);
            }
            Ok(out)
        }

        #[cfg(target_os = "windows")]
        {
            let mut cmd = Command::new("tasklist");
            hide_console_std(&mut cmd);
            cmd.args(["/FO", "CSV", "/NH"]);
            let output = run_command_with_timeout(cmd, Duration::from_secs(5))?;
            if !output.status.success() {
                let mut out = HashMap::new();
                for tool_id in tool_ids {
                    out.insert(tool_id.clone(), RunningState::Unknown);
                }
                return Ok(out);
            }
            let stdout = String::from_utf8_lossy(&output.stdout).to_lowercase();
            let mut out = HashMap::new();
            for tool_id in tool_ids {
                let (exe_names, _) = self.resolve_target_process_names(tool_id);
                let running = exe_names.iter().any(|exe| {
                    let needle = format!("\"{}\"", exe.to_lowercase());
                    stdout.contains(&needle)
                });
                out.insert(
                    tool_id.clone(),
                    if running {
                        RunningState::Running
                    } else {
                        RunningState::Stopped
                    },
                );
            }
            Ok(out)
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let mut out = HashMap::new();
            for tool_id in tool_ids {
                out.insert(tool_id.clone(), RunningState::Stopped);
            }
            Ok(out)
        }
    }

    /// 兼容旧调用方（网关/调度器）的 bool 视图，`Unknown` 按运行中处理。
    fn running_clients(&self, tool_ids: &[String]) -> Result<HashMap<String, bool>, HostError> {
        Ok(self
            .running_client_states(tool_ids)?
            .into_iter()
            .map(|(tool_id, state)| (tool_id, state.is_running_conservative()))
            .collect())
    }

    /// 只要客户端 bundle 下存在任意进程即视为「进程存在」。
    ///
    /// 与 `is_client_running` 的区别是不要求能识别出主进程：
    /// Electron 打包客户端（WorkBuddy / Trae CN）的主二进制名为 `Electron`，
    /// 在极端情况下（如主进程刚启动尚未就绪）可能识别不出主进程，
    /// 但此时客户端进程确实已经拉起，不应据此回滚会话快照。
    fn client_process_present(&self, tool_id: &str) -> Result<bool, HostError> {
        #[cfg(target_os = "macos")]
        {
            let (primary_names, _) = self.resolve_target_process_names(tool_id);
            for app_name in &primary_names {
                if Self::is_macos_bundle_process_present(app_name) {
                    return Ok(true);
                }
            }
        }
        self.is_client_running(tool_id)
    }

    async fn terminate_client_gracefully(
        &self,
        tool_id: &str,
        timeout_ms: u64,
    ) -> Result<(), HostError> {
        let tid = tool_id.to_string();
        #[cfg(target_os = "macos")]
        let sidecar_names: Vec<&'static str> = client_spec(tool_id)
            .map(|s| s.mac_sidecar_process_names)
            .unwrap_or(&[])
            .to_vec();
        let (primary_names, proc_names) = tokio::task::spawn_blocking(move || {
            NativePlatformHost.resolve_target_process_names(&tid)
        })
        .await
        .map_err(|e| HostError::OperationFailed(e.to_string()))?;

        if primary_names.is_empty() && proc_names.is_empty() {
            return Ok(());
        }

        let check_running = |p_names: &[String], procs: &[String]| {
            let p_clone = p_names.to_vec();
            let proc_clone = procs.to_vec();
            async move {
                tokio::task::spawn_blocking(move || {
                    NativePlatformHost::is_client_running_names(&p_clone, &proc_clone)
                })
                .await
                .map_err(|e| HostError::OperationFailed(e.to_string()))?
            }
        };

        if !check_running(&primary_names, &proc_names).await? {
            // 主进程已不在，但可能仍残留 Renderer/GPU/utility 等辅助进程，
            // 它们会占用单实例锁/用户数据，导致随后的重启“秒退”，这里一并清理。
            #[cfg(target_os = "macos")]
            {
                cleanup_bundle_leftovers(&primary_names, 1200).await;
                // 主进程已不在，但它留下的网关子进程可能还占着数据目录
                stop_mac_sidecar_processes(&sidecar_names, 3000).await;
            }
            return Ok(());
        }

        // 是否有任何一次「优雅退出」请求真的发出去了。
        // osascript 在无 Automation 权限（或被沙箱拦截）时会立刻报 -10004，
        // 这时不该再傻等 3 秒优雅期，直接进入 TERM 阶段。
        #[allow(unused_mut)]
        let mut quit_requested = false;
        #[cfg(target_os = "macos")]
        {
            for app_name in &primary_names {
                let app_for_check = app_name.clone();
                let app_state = tokio::task::spawn_blocking(move || {
                    NativePlatformHost::is_macos_app_bundle_running(&app_for_check)
                })
                .await
                .unwrap_or(RunningState::Unknown);
                // 未知也继续尝试：osascript 对未运行的应用是 no-op，
                // 但漏发会让旧进程继续持有会话文件。
                if !app_state.is_running_conservative() {
                    continue;
                }
                let clean = app_name
                    .trim_end_matches(".app")
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"");
                // osascript 在目标应用无响应 / 被系统弹窗挂住时会一直不返回，
                // 不限时的话整个切号流程会卡死在这里（后面的 pkill 兜底永远走不到）。
                let mut cmd = tokio::process::Command::new("osascript");
                cmd.args(["-e", &format!("tell application \"{clean}\" to quit")])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                if let Some(status) = wait_status_with_timeout(cmd, Duration::from_secs(5)).await {
                    if status.success() {
                        quit_requested = true;
                    }
                }
            }
        }

        #[cfg(target_os = "windows")]
        {
            for exe in &primary_names {
                let mut cmd = tokio::process::Command::new("taskkill");
                hide_console_tokio(&mut cmd);
                cmd.args(["/IM", exe])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                if let Some(status) = wait_status_with_timeout(cmd, Duration::from_secs(5)).await {
                    if status.success() {
                        quit_requested = true;
                    }
                }
            }
        }

        if quit_requested {
            // 优雅退出请求已送达：给它一段收尾时间（关闭窗口/落盘/销毁 WebView）
            let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1000));
            while Instant::now() < deadline {
                if !check_running(&primary_names, &proc_names).await? {
                    // 额外等待 300ms 确保文件锁完全释放
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    #[cfg(target_os = "macos")]
                    {
                        cleanup_bundle_leftovers(&primary_names, 2500).await;
                        stop_mac_sidecar_processes(&sidecar_names, 3000).await;
                    }
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }

        // 超时后尝试温和信号或强杀兜底
        #[cfg(target_os = "macos")]
        {
            for app_name in &primary_names {
                let needle = format!("/{}/Contents/MacOS/", escape_pgrep_regex(app_name));
                let mut cmd = tokio::process::Command::new("pkill");
                apply_mac_user_filter(&mut cmd);
                cmd.args(["-TERM", "-f", &needle])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                let _ = wait_status_with_timeout(cmd, Duration::from_secs(5)).await;
            }
            for proc_name in &proc_names {
                let mut cmd = tokio::process::Command::new("pkill");
                apply_mac_user_filter(&mut cmd);
                if proc_name.len() <= 15 {
                    cmd.args(["-TERM", "-x", proc_name]);
                } else {
                    let needle = format!("/Contents/MacOS/{}", escape_pgrep_regex(proc_name));
                    cmd.args(["-TERM", "-f", &needle]);
                }
                cmd.stdout(Stdio::null()).stderr(Stdio::null());
                let _ = wait_status_with_timeout(cmd, Duration::from_secs(5)).await;
            }
        }
        #[cfg(target_os = "windows")]
        {
            for exe in &primary_names {
                let mut cmd = tokio::process::Command::new("taskkill");
                hide_console_tokio(&mut cmd);
                cmd.args(["/F", "/IM", exe])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                let _ = wait_status_with_timeout(cmd, Duration::from_secs(5)).await;
            }
        }

        // TERM 之后不能只等固定 500ms：Electron 客户端收到 SIGTERM 还要走
        // 「关闭窗口 → 清理 → 退出」的收尾流程，实测豆包要 ~1.5s。
        // 旧实现 500ms 后就判定「仍在运行」直接报错，于是豆包/龙虾这类客户端
        // 每次切号都失败，UI 上表现为「切号卡死」。
        if wait_until_stopped(&primary_names, &proc_names, 2500).await? {
            #[cfg(target_os = "macos")]
            {
                cleanup_bundle_leftovers(&primary_names, 2500).await;
                stop_mac_sidecar_processes(&sidecar_names, 3000).await;
            }
            return Ok(());
        }

        // 最后兜底：强杀（SIGKILL 不可被忽略）
        #[cfg(target_os = "macos")]
        {
            for app_name in &primary_names {
                let needle = format!("/{}/Contents/", escape_pgrep_regex(app_name));
                let mut cmd = tokio::process::Command::new("pkill");
                apply_mac_user_filter(&mut cmd);
                cmd.args(["-KILL", "-f", &needle])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                let _ = wait_status_with_timeout(cmd, Duration::from_secs(5)).await;
            }
            for proc_name in &proc_names {
                let mut cmd = tokio::process::Command::new("pkill");
                apply_mac_user_filter(&mut cmd);
                cmd.args([
                    "-KILL",
                    "-f",
                    &format!("/Contents/MacOS/{}", escape_pgrep_regex(proc_name)),
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::null());
                let _ = wait_status_with_timeout(cmd, Duration::from_secs(5)).await;
            }
        }
        #[cfg(target_os = "windows")]
        {
            for exe in &primary_names {
                let mut cmd = tokio::process::Command::new("taskkill");
                hide_console_tokio(&mut cmd);
                cmd.args(["/F", "/T", "/IM", exe])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                let _ = wait_status_with_timeout(cmd, Duration::from_secs(5)).await;
            }
        }
        if wait_until_stopped(&primary_names, &proc_names, 2000).await? {
            #[cfg(target_os = "macos")]
            {
                cleanup_bundle_leftovers(&primary_names, 2500).await;
                stop_mac_sidecar_processes(&sidecar_names, 3000).await;
            }
            return Ok(());
        }
        Err(HostError::OperationFailed(format!(
            "ERR_PLATFORM_CLIENT_STOP_FAILED|{tool_id}"
        )))
    }

    fn launch_client(&self, executable: &Path, args: &[String]) -> Result<(), HostError> {
        // 关键：避免把宿主进程的 Electron/Node 环境泄漏给被启动的客户端。
        // 例如从某个 Electron/Node 环境（如开发工具终端）启动 Qwitch 时，
        // 环境里可能带有 ELECTRON_RUN_AS_NODE=1，若传给客户端的 Electron 主进程，
        // 它会以 Node 模式启动并立刻 exit(0)（表现为“重启后秒退/切号失败”）。
        #[cfg(target_os = "macos")]
        {
            if executable.extension().and_then(|e| e.to_str()) == Some("app") {
                let mut cmd = Command::new("open");
                cmd.env_remove("ELECTRON_RUN_AS_NODE");
                cmd.env_remove("NODE_OPTIONS");
                if !args.is_empty() {
                    cmd.arg("-n");
                }
                cmd.arg("-a").arg(executable);
                if !args.is_empty() {
                    cmd.arg("--args").args(args);
                }
                let status = run_status_with_timeout(cmd, Duration::from_secs(10))?;
                if !status.success() {
                    return Err(HostError::OperationFailed(format!(
                        "ERR_PLATFORM_CLIENT_LAUNCH_FAILED|{status}: {}",
                        executable.display()
                    )));
                }
                return Ok(());
            }
        }

        let mut child = Command::new(executable)
            .env_remove("ELECTRON_RUN_AS_NODE")
            .env_remove("NODE_OPTIONS")
            .args(args)
            .spawn()?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    fn get_or_create_master_key(
        &self,
        expectation: &KeyExpectation,
    ) -> Result<[u8; 32], HostError> {
        let data_dir = self
            .qwitch_data_dir()
            .map_err(|e| HostError::Keyring(format!("ERR_PLATFORM_DATA_DIR_RESOLVE_FAILED|{e}")))?;
        Self::get_or_create_master_key_with_expectation(
            &data_dir,
            Self::keyring_persistence_ok(),
            expectation,
        )
    }

    fn set_launch_at_login(&self, enabled: bool) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            let plist_path = macos_launch_agent_plist_path()?;
            let agents_dir = plist_path
                .parent()
                .ok_or_else(|| "ERR_PLATFORM_LAUNCH_AGENTS_DIR_NOT_FOUND".to_string())?;
            if enabled {
                let exe = std::env::current_exe()
                    .map_err(|e| format!("ERR_PLATFORM_CURRENT_EXE_FAILED|{e}"))?;
                // 仅 .app 包支持真正的开机自启；开发模式(裸二进制、需 Vite)会拉起坏实例，
                // 直接拒绝并清理可能遗留的坏自启。
                if macos_app_bundle(&exe).is_none() {
                    if let Some(uid) = macos_current_uid() {
                        macos_bootout_and_wait(&uid);
                    }
                    let _ = std::fs::remove_file(&plist_path);
                    return Err("ERR_PLATFORM_AUTOSTART_DEV_MODE_BLOCKED".to_string());
                }
                std::fs::create_dir_all(agents_dir)
                    .map_err(|e| format!("ERR_PLATFORM_LAUNCH_AGENTS_DIR_CREATE_FAILED|{e}"))?;
                let plist = render_macos_launch_agent_plist(&exe);
                std::fs::write(&plist_path, plist.as_bytes())
                    .map_err(|e| format!("ERR_PLATFORM_AUTOSTART_WRITE_FAILED|{e}"))?;
                // 先确认旧 job 完全卸载，再带退避重试 bootstrap，避免 launchd 异步竞态
                // 返回 exit code 5 / 37，同时把 BTM 禁用等系统拦截当场暴露为明确错误。
                if let Some(uid) = macos_current_uid() {
                    macos_bootout_and_wait(&uid);
                    macos_bootstrap_with_retry(&uid, &plist_path)?;
                }
                Ok(())
            } else {
                if let Some(uid) = macos_current_uid() {
                    macos_bootout_and_wait(&uid);
                }
                if plist_path.exists() {
                    std::fs::remove_file(&plist_path)
                        .map_err(|e| format!("ERR_PLATFORM_AUTOSTART_REMOVE_FAILED|{e}"))?;
                }
                Ok(())
            }
        }

        #[cfg(target_os = "windows")]
        {
            const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
            if enabled {
                let exe = std::env::current_exe()
                    .map_err(|e| format!("ERR_PLATFORM_CURRENT_EXE_FAILED|{e}"))?;
                let value = format!("\"{}\" --autostart", exe.to_string_lossy());
                let mut cmd = Command::new("reg");
                hide_console_std(&mut cmd);
                cmd.args([
                    "add", RUN_KEY, "/v", "Qwitch", "/t", "REG_SZ", "/d", &value, "/f",
                ]);
                // 注册表操作被安全软件拦截时有概率长时间无响应；这里限时，
                // 超时按失败上报，避免设置页永久卡住。
                let output = run_command_with_timeout(cmd, Duration::from_secs(10))
                    .map_err(|e| format!("ERR_PLATFORM_REG_ADD_FAILED|{e}"))?;
                if !output.status.success() {
                    return Err(format!(
                        "ERR_PLATFORM_WINDOWS_AUTOSTART_REG_FAILED|{}",
                        String::from_utf8_lossy(&output.stderr).trim()
                    ));
                }
            } else {
                let mut cmd = Command::new("reg");
                cmd.args(["delete", RUN_KEY, "/v", "Qwitch", "/f"]);
                hide_console_std(&mut cmd);
                let _ = run_command_with_timeout(cmd, Duration::from_secs(10));
            }
            Ok(())
        }

        #[cfg(target_os = "linux")]
        {
            let desktop_path = linux_autostart_desktop_path()?;
            let autostart_dir = desktop_path
                .parent()
                .ok_or_else(|| "ERR_PLATFORM_AUTOSTART_DIR_NOT_FOUND".to_string())?;
            if enabled {
                let exe = std::env::current_exe()
                    .map_err(|e| format!("ERR_PLATFORM_CURRENT_EXE_FAILED|{e}"))?;
                std::fs::create_dir_all(autostart_dir)
                    .map_err(|e| format!("ERR_PLATFORM_AUTOSTART_DIR_CREATE_FAILED|{e}"))?;
                let content = render_linux_autostart_desktop(&exe);
                std::fs::write(&desktop_path, content.as_bytes())
                    .map_err(|e| format!("ERR_PLATFORM_AUTOSTART_WRITE_FAILED|{e}"))?;
            } else if desktop_path.exists() {
                std::fs::remove_file(&desktop_path)
                    .map_err(|e| format!("ERR_PLATFORM_AUTOSTART_REMOVE_FAILED|{e}"))?;
            }
            Ok(())
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = enabled;
            Ok(())
        }
    }

    fn sync_launch_at_login_on_startup(&self, enabled: bool) -> Result<(), String> {
        if !enabled {
            return Ok(());
        }
        #[cfg(target_os = "macos")]
        {
            let exe = std::env::current_exe()
                .map_err(|e| format!("ERR_PLATFORM_CURRENT_EXE_FAILED|{e}"))?;
            // 开发模式运行 cargo tauri dev 时，不要误删用户已安装 Qwitch.app 的自启配置
            if macos_app_bundle(&exe).is_none() {
                return Ok(());
            }
            let plist_path = macos_launch_agent_plist_path()?;
            let expected = render_macos_launch_agent_plist(&exe);
            if std::fs::read_to_string(&plist_path).ok().as_deref() == Some(expected.as_str()) {
                return Ok(());
            }
            self.set_launch_at_login(true)
        }
        #[cfg(target_os = "linux")]
        {
            let exe = std::env::current_exe()
                .map_err(|e| format!("ERR_PLATFORM_CURRENT_EXE_FAILED|{e}"))?;
            let desktop_path = linux_autostart_desktop_path()?;
            let expected = render_linux_autostart_desktop(&exe);
            if std::fs::read_to_string(&desktop_path).ok().as_deref() == Some(expected.as_str()) {
                return Ok(());
            }
            self.set_launch_at_login(true)
        }
        #[cfg(target_os = "windows")]
        {
            if let Ok(exe) = std::env::current_exe() {
                let expected = format!("\"{}\" --autostart", exe.to_string_lossy());
                let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
                let already_set = hkcu
                    .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")
                    .and_then(|run_key| run_key.get_value::<String, _>("Qwitch"))
                    .is_ok_and(|cur| cur == expected);
                if already_set {
                    return Ok(());
                }
            }
            self.set_launch_at_login(true)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            Ok(())
        }
    }

    fn inspect_launch_at_login_warning(&self, enabled: bool) -> Option<String> {
        if !enabled {
            return None;
        }
        #[cfg(target_os = "macos")]
        {
            let exe = match std::env::current_exe() {
                Ok(p) => p,
                Err(_) => return None,
            };
            if macos_app_bundle(&exe).is_none() {
                return Some("ERR_PLATFORM_AUTOSTART_DEV_MODE_HINT".to_string());
            }
            let plist_path = match macos_launch_agent_plist_path() {
                Ok(p) => p,
                Err(_) => return None,
            };
            if !plist_path.exists() {
                return Some("ERR_PLATFORM_MACOS_AUTOSTART_MISSING".to_string());
            }
            if let Some(uid) = macos_current_uid() {
                if macos_is_service_disabled(&uid, "dev.qwitch.app") {
                    return Some("ERR_PLATFORM_MACOS_LOGIN_ITEM_DISABLED_HINT".to_string());
                }
            }
            let expected = render_macos_launch_agent_plist(&exe);
            if std::fs::read_to_string(&plist_path).ok().as_deref() != Some(expected.as_str()) {
                return Some("ERR_PLATFORM_AUTOSTART_PATH_MISMATCH".to_string());
            }
            None
        }
        #[cfg(target_os = "linux")]
        {
            let desktop_path = match linux_autostart_desktop_path() {
                Ok(p) => p,
                Err(_) => return None,
            };
            if !desktop_path.exists() {
                return Some("ERR_PLATFORM_LINUX_AUTOSTART_MISSING".to_string());
            }
            None
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            None
        }
    }
}

fn escape_xml(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub fn render_macos_launch_agent_plist(exe_path: &Path) -> String {
    // 直接指向 .app 内主可执行文件（而非 `/usr/bin/open -a`）：
    // 1) 不会抢前台焦点或闪一下 Dock 图标；
    // 2) 若应用已在运行，不会触发 LaunchServices Reopen 强制弹出主窗口；
    // 3) 配合 AssociatedBundleIdentifiers，macOS 13+ 登录项能准确归属到 Qwitch.app。
    let escaped_exe = escape_xml(&exe_path.to_string_lossy());
    let associated_bundle = if macos_app_bundle(exe_path).is_some() {
        "\n  <key>AssociatedBundleIdentifiers</key>\n  <string>dev.qwitch.app</string>"
    } else {
        ""
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>dev.qwitch.app</string>
  <key>ProgramArguments</key>
  <array>
    <string>{escaped_exe}</string>
    <string>--autostart</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>LimitLoadToSessionType</key>
  <string>Aqua</string>
  <key>ProcessType</key>
  <string>Interactive</string>{associated_bundle}
</dict>
</plist>
"#
    )
}

#[cfg(target_os = "macos")]
fn macos_launch_agent_plist_path() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "ERR_PLATFORM_HOME_DIR_NOT_FOUND".to_string())?;
    Ok(home
        .join("Library")
        .join("LaunchAgents")
        .join("dev.qwitch.app.plist"))
}

#[cfg(target_os = "linux")]
fn linux_autostart_desktop_path() -> Result<PathBuf, String> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .ok_or_else(|| "ERR_PLATFORM_LINUX_CONFIG_DIR_NOT_FOUND".to_string())?;
    Ok(base.join("autostart").join("dev.qwitch.app.desktop"))
}

#[cfg(target_os = "linux")]
fn render_linux_autostart_desktop(exe: &Path) -> String {
    let escaped_exe = exe
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('`', "\\`")
        .replace('$', "\\$")
        .replace('%', "%%");
    format!(
        "[Desktop Entry]\nType=Application\nName=Qwitch\nExec=\"{escaped_exe}\" --autostart\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
    )
}

pub fn is_macos_launch_agent_disabled(print_disabled_output: &str, label: &str) -> bool {
    let needle = format!("\"{label}\"");
    for line in print_disabled_output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(&needle) {
            if let Some((_, rhs)) = rest.split_once("=>") {
                let status = rhs.trim().trim_end_matches(',').trim().to_ascii_lowercase();
                return matches!(status.as_str(), "disabled" | "true");
            }
        }
    }
    false
}

#[cfg(target_os = "macos")]
fn macos_is_service_disabled(uid: &str, label: &str) -> bool {
    let mut cmd = Command::new("launchctl");
    cmd.args(["print-disabled", &format!("gui/{uid}")]);
    let Ok(out) = run_command_with_timeout(cmd, Duration::from_secs(5)) else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    is_macos_launch_agent_disabled(&stdout, label)
}

#[cfg(target_os = "macos")]
fn macos_bootout_and_wait(uid: &str) {
    let target = format!("gui/{uid}/dev.qwitch.app");
    // launchctl 在服务状态异常时可能挂住；这些调用跑在登录项设置/启动流程上，必须限时
    let mut bootout = Command::new("launchctl");
    bootout
        .args(["bootout", &target])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _ = run_command_with_timeout(bootout, Duration::from_secs(5));
    // launchctl bootout 为异步卸载：短轮询确认服务已从 gui/<uid> 域卸载，避免紧接着 bootstrap 报竞态错误
    for _ in 0..10 {
        let mut probe = Command::new("launchctl");
        probe
            .args(["print", &target])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let still_loaded = run_command_with_timeout(probe, Duration::from_secs(3))
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !still_loaded {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(target_os = "macos")]
fn macos_bootstrap_with_retry(uid: &str, plist_path: &Path) -> Result<(), String> {
    let domain = format!("gui/{uid}");
    let plist_str = plist_path.to_string_lossy().to_string();
    let delays_ms = [150u64, 300u64, 0u64];
    let mut last_detail = String::new();
    for (attempt, delay_ms) in delays_ms.iter().enumerate() {
        let mut cmd = Command::new("launchctl");
        cmd.args(["bootstrap", &domain, &plist_str]);
        let out = run_command_with_timeout(cmd, Duration::from_secs(10))
            .map_err(|e| format!("ERR_PLATFORM_LAUNCHCTL_BOOTSTRAP_FAILED|{e}"))?;
        if out.status.success() {
            return Ok(());
        }
        let code = out.status.code().unwrap_or(-1);
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        last_detail = if stderr.is_empty() {
            format!("ERR_PLATFORM_LAUNCHCTL_EXIT_CODE|{code}")
        } else {
            stderr.clone()
        };
        let is_transient_race = matches!(code, 5 | 37)
            || stderr.contains("Input/output error")
            || stderr.contains("Operation already in progress");
        if is_transient_race && attempt + 1 < delays_ms.len() && *delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(*delay_ms));
            continue;
        }
        break;
    }
    if macos_is_service_disabled(uid, "dev.qwitch.app") {
        return Err("ERR_PLATFORM_MACOS_LOGIN_ITEM_DISABLED".to_string());
    }
    Err(format!(
        "ERR_PLATFORM_AUTOSTART_REGISTER_FAILED|{last_detail}"
    ))
}

/// 从可执行文件路径向上查找所属的 `.app` bundle（macOS）。
fn macos_app_bundle(exe_path: &Path) -> Option<PathBuf> {
    for anc in exe_path.ancestors() {
        if anc.extension().and_then(|e| e.to_str()) == Some("app") {
            return Some(anc.to_path_buf());
        }
    }
    None
}

/// 当前登录用户的 uid（用于 launchctl gui/<uid> 域操作）。
#[cfg(target_os = "macos")]
fn macos_current_uid() -> Option<String> {
    let out = Command::new("id").arg("-u").output().ok()?;
    let uid = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!uid.is_empty()).then_some(uid)
}

pub(crate) fn find_latest_prefixed_dir(parent: &Path, prefix: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(parent).ok()?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with(prefix) {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        match &best {
            Some((best_time, _)) if *best_time >= mtime => {}
            _ => best = Some((mtime, path)),
        }
    }

    best.map(|(_, p)| p)
}

#[cfg(test)]
mod tests {

    /// 限时执行器是网关/接入侧所有探测型子进程的安全网：必须真的在超时后杀掉子进程
    /// 并返回，否则调用方（尤其是 spawn_blocking 里的 runtime_state）会永久占住线程。
    #[test]
    fn run_command_with_timeout_kills_hanging_child() {
        if cfg!(not(unix)) {
            return;
        }
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 30"]);
        let started = Instant::now();
        let res = run_command_with_timeout(cmd, Duration::from_millis(300));
        let elapsed = started.elapsed();
        assert!(res.is_err(), "超时应返回 Err，而不是等到子进程自然结束");
        assert!(
            elapsed < Duration::from_secs(5),
            "超时后必须尽快返回，实际耗时 {elapsed:?}"
        );
    }

    use super::*;
    use uuid::Uuid;

    /// 空进程名列表必须立刻判定「已停止」，不能进轮询空转。
    #[tokio::test]
    async fn wait_until_stopped_returns_immediately_without_processes() {
        let started = std::time::Instant::now();
        assert!(wait_until_stopped(&[], &[], 2_000).await.unwrap());
        assert!(started.elapsed() < std::time::Duration::from_millis(500));
    }

    #[test]
    fn macos_launch_agent_plist_bundle_aware_and_escaped() {
        // .app 包内：直接指向主可执行文件并附带 AssociatedBundleIdentifiers，不再走 /usr/bin/open
        let exe = PathBuf::from("/Applications/Qwitch & Tools.app/Contents/MacOS/qwitch");
        let plist = render_macos_launch_agent_plist(&exe);
        assert!(plist.contains("<string>dev.qwitch.app</string>"));
        assert!(!plist.contains("/usr/bin/open"));
        assert!(plist.contains(
            "<string>/Applications/Qwitch &amp; Tools.app/Contents/MacOS/qwitch</string>"
        ));
        assert!(plist.contains("<string>--autostart</string>"));
        assert!(plist
            .contains("<key>AssociatedBundleIdentifiers</key>\n  <string>dev.qwitch.app</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>\n  <true/>"));
        assert!(plist.contains("<key>LimitLoadToSessionType</key>\n  <string>Aqua</string>"));

        // 非 bundle（开发/直跑）：无 AssociatedBundleIdentifiers
        let dev = PathBuf::from("/Users/x/dev/qwitch");
        let p2 = render_macos_launch_agent_plist(&dev);
        assert!(p2.contains("<string>/Users/x/dev/qwitch</string>"));
        assert!(p2.contains("<string>--autostart</string>"));
        assert!(!p2.contains("AssociatedBundleIdentifiers"));
    }

    #[test]
    fn macos_launch_agent_disabled_parser() {
        let sample = r#"
disabled services = {
    "com.apple.other" => disabled
    "dev.qwitch.app" => disabled
}
"#;
        assert!(is_macos_launch_agent_disabled(sample, "dev.qwitch.app"));
        assert!(!is_macos_launch_agent_disabled(sample, "dev.other.app"));

        let sample_true = r#"    "dev.qwitch.app" => true,"#;
        assert!(is_macos_launch_agent_disabled(
            sample_true,
            "dev.qwitch.app"
        ));

        let sample_enabled = r#"
disabled services = {
    "dev.qwitch.app" => enabled
    "com.other.disabled" => disabled
}
"#;
        assert!(!is_macos_launch_agent_disabled(
            sample_enabled,
            "dev.qwitch.app"
        ));

        let sample_false = r#"    "dev.qwitch.app" => false"#;
        assert!(!is_macos_launch_agent_disabled(
            sample_false,
            "dev.qwitch.app"
        ));
    }

    #[test]
    fn master_key_resolution_decision_matrix() {
        let key = [9u8; 32];
        let hex_key = hex::encode(key);
        let wrong_key = [8u8; 32];
        let wrong_hex = hex::encode(wrong_key);
        let no_exp = KeyExpectation::default();
        let resolve = |kr: Option<&str>,
                       legacy: Option<&str>,
                       file: Option<&str>,
                       db: bool,
                       persistent: bool,
                       exp: &KeyExpectation| {
            let mut e = exp.clone();
            e.has_encrypted_data = e.has_encrypted_data || db;
            NativePlatformHost::resolve_master_key_logic(kr, legacy, file, persistent, &e)
        };

        // 已有数据库且所有密钥源不可用：绝不生成新密钥
        assert!(resolve(None, None, None, true, true, &no_exp).is_err());
        assert!(resolve(None, None, None, true, false, &no_exp).is_err());
        // 首次运行才允许生成
        let (_, src) = resolve(None, None, None, false, true, &no_exp).expect("first run");
        assert_eq!(src, KeySource::Generated);
        // 无验证依据时持久化钥匙串优先
        let (k, src) = resolve(Some(&hex_key), None, None, true, true, &no_exp).expect("keyring");
        assert_eq!(k, key);
        assert_eq!(src, KeySource::Keyring);
        // 非持久化（mock）钥匙串不可信，即使有值也回退文件
        let (k, src) =
            resolve(Some(&hex_key), None, Some(&hex_key), true, false, &no_exp).expect("file");
        assert_eq!(k, key);
        assert_eq!(src, KeySource::File);
        // 旧版 Quiver 钥匙串迁移
        let (_, src) = resolve(None, Some(&hex_key), None, true, true, &no_exp).expect("legacy");
        assert_eq!(src, KeySource::LegacyKeyring);
        // 文件迁移
        let (_, src) =
            resolve(None, None, Some(&hex_key), true, true, &no_exp).expect("file migrate");
        assert_eq!(src, KeySource::File);
        // 非法 hex 长度跳过，落到下一来源
        let (_, src) =
            resolve(Some("abcd"), None, Some(&hex_key), true, true, &no_exp).expect("skip bad");
        assert_eq!(src, KeySource::File);

        // 冲突来源：钥匙串是旧钥、文件才是匹配 key_id 的正确钥 → 选文件
        let fp_exp = KeyExpectation {
            fingerprint: Some(crate::storage::crypto::key_fingerprint(&key)),
            sample_blobs: Vec::new(),
            has_encrypted_data: true,
        };
        let (k, src) = resolve(Some(&wrong_hex), None, Some(&hex_key), true, true, &fp_exp)
            .expect("conflict picks file");
        assert_eq!(k, key);
        assert_eq!(src, KeySource::File);

        // 冲突来源：钥匙串匹配指纹 → 选钥匙串（即使文件也存在）
        let (k, src) = resolve(Some(&hex_key), None, Some(&wrong_hex), true, true, &fp_exp)
            .expect("conflict picks keyring");
        assert_eq!(k, key);
        assert_eq!(src, KeySource::Keyring);

        // 全部候选都不匹配指纹 → 拒绝（保留文件交由调用方处理）
        assert!(resolve(
            Some(&wrong_hex),
            None,
            Some(&wrong_hex),
            true,
            true,
            &fp_exp
        )
        .is_err());

        // 孤儿 key_id + 空库（无任何加密账号）：不阻塞启动，复用候选密钥
        let orphan_fp_empty = KeyExpectation {
            fingerprint: Some(crate::storage::crypto::key_fingerprint(&wrong_key)),
            sample_blobs: Vec::new(),
            has_encrypted_data: false,
        };
        let (k, src) =
            resolve(Some(&hex_key), None, None, false, true, &orphan_fp_empty).expect("orphan fp");
        assert_eq!(k, key);
        assert_eq!(src, KeySource::Keyring);

        // 无指纹旧库：用多条密文样本验证（第一条损坏时第二条能解密仍应匹配）
        let env = crate::domain::CredentialEnvelope {
            tool_id: "qoder_cn".to_string(),
            uid: "sample_uid".to_string(),
            display_name: None,
            display_email: None,
            payload: crate::domain::CredentialPayload::Token {
                access_token: "sample-token".to_string(),
                refresh_token: None,
                expires_at: None,
                extra: std::collections::HashMap::new(),
            },
        };
        let aad = crate::storage::crypto::credential_aad("qoder_cn", "acc-sample");
        let blob = crate::storage::crypto::encrypt_credential(&key, &aad, &env).expect("encrypt");
        let corrupt_blob = vec![1u8; 32];
        let sample_exp = KeyExpectation {
            fingerprint: None,
            sample_blobs: vec![(aad.clone(), corrupt_blob), (aad.clone(), blob.clone())],
            has_encrypted_data: true,
        };
        let (k, src) = resolve(
            Some(&wrong_hex),
            None,
            Some(&hex_key),
            true,
            true,
            &sample_exp,
        )
        .expect("multi-sample picks file even when first blob corrupt");
        assert_eq!(k, key);
        assert_eq!(src, KeySource::File);
        assert!(resolve(Some(&wrong_hex), None, None, true, true, &sample_exp).is_err());

        // 双验证：指纹与样本都指向正确钥 B 时，旧钥 A（钥匙串）落选、B（文件）选中
        let dual_exp = KeyExpectation {
            fingerprint: Some(crate::storage::crypto::key_fingerprint(&key)),
            sample_blobs: vec![(aad.clone(), blob.clone())],
            has_encrypted_data: true,
        };
        let (k, src) = resolve(
            Some(&wrong_hex),
            None,
            Some(&hex_key),
            true,
            true,
            &dual_exp,
        )
        .expect("dual verification picks file");
        assert_eq!(k, key);
        assert_eq!(src, KeySource::File);
        // 只有旧钥 A（指纹/样本都不匹配）→ 拒绝
        assert!(resolve(Some(&wrong_hex), None, None, true, true, &dual_exp).is_err());

        // 指纹与样本互相矛盾（部分备份恢复）：任何候选都无法同时通过 → Fail-Closed
        let split_exp = KeyExpectation {
            fingerprint: Some(crate::storage::crypto::key_fingerprint(&wrong_key)),
            sample_blobs: sample_exp.sample_blobs.clone(),
            has_encrypted_data: true,
        };
        assert!(resolve(
            Some(&wrong_hex),
            None,
            Some(&hex_key),
            true,
            true,
            &split_exp
        )
        .is_err());
    }

    struct FakeCredential {
        id: String,
    }

    fn fake_store() -> &'static std::sync::Mutex<std::collections::HashMap<String, String>> {
        static STORE: std::sync::OnceLock<
            std::sync::Mutex<std::collections::HashMap<String, String>>,
        > = std::sync::OnceLock::new();
        STORE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
    }

    impl keyring::credential::CredentialApi for FakeCredential {
        fn set_secret(&self, password: &[u8]) -> keyring::Result<()> {
            fake_store().lock().unwrap().insert(
                self.id.clone(),
                String::from_utf8_lossy(password).to_string(),
            );
            Ok(())
        }
        fn get_secret(&self) -> keyring::Result<Vec<u8>> {
            fake_store()
                .lock()
                .unwrap()
                .get(&self.id)
                .map(|s| s.clone().into_bytes())
                .ok_or(keyring::Error::NoEntry)
        }
        fn delete_credential(&self) -> keyring::Result<()> {
            fake_store()
                .lock()
                .unwrap()
                .remove(&self.id)
                .map(|_| ())
                .ok_or(keyring::Error::NoEntry)
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    struct FakePersistentBuilder;

    impl keyring::credential::CredentialBuilderApi for FakePersistentBuilder {
        fn build(
            &self,
            _target: Option<&str>,
            service: &str,
            user: &str,
        ) -> keyring::Result<Box<keyring::Credential>> {
            Ok(Box::new(FakeCredential {
                id: format!("{service}:{user}"),
            }))
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn persistence(&self) -> keyring::credential::CredentialPersistence {
            keyring::credential::CredentialPersistence::UntilDelete
        }
    }

    fn temp_data_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("qwitch_keytest_{tag}_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    // 全局 credential builder 是进程级状态，所有涉及 builder 切换的场景
    // 必须在单个测试内串行执行，避免与其他测试竞态。
    // 注意：set_default_credential_builder 只影响 Entry::new，不影响
    // default::default_credential_builder()，因此持久化标志经参数显式传入。
    #[test]
    fn master_key_restart_regression_and_persistence_guards() {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        assert!(
            NativePlatformHost::keyring_persistence_ok(),
            "启用原生 feature 后平台默认钥匙串必须跨进程持久化"
        );

        // --- 场景 0：生产顺序首装回归 — open 先创建空 DB，随后选钥必须成功生成 ---
        keyring::set_default_credential_builder(keyring::mock::default_credential_builder());
        let dir = temp_data_dir("firstboot");
        let db =
            crate::storage::QwitchDatabase::open(&dir.join("qwitch.db")).expect("open creates db");
        assert!(dir.join("qwitch.db").exists());
        let samples = db.credential_sample_blobs(5).expect("query ok");
        assert!(samples.is_empty());
        let first_exp = KeyExpectation {
            fingerprint: None,
            sample_blobs: samples,
            has_encrypted_data: false,
        };
        let first_key =
            NativePlatformHost::get_or_create_master_key_with_expectation(&dir, false, &first_exp)
                .expect("空库首装必须成功生成密钥");
        assert!(dir.join("master.key").exists());
        db.verify_or_init_key_fingerprint(&dir, &first_key)
            .expect("bless first key");
        let _ = std::fs::remove_dir_all(&dir);

        // --- 场景 1：mock（非持久化）钥匙串下重启不得丢钥、不得删明文副本 ---
        keyring::set_default_credential_builder(keyring::mock::default_credential_builder());

        let dir = temp_data_dir("mock");
        let key1 =
            NativePlatformHost::get_or_create_master_key_with(&dir, false).expect("first boot");
        assert!(
            dir.join("master.key").exists(),
            "mock 环境必须保留明文密钥文件"
        );

        // 模拟已有数据库
        std::fs::write(dir.join("qwitch.db"), b"placeholder").unwrap();
        // 模拟重启：新 Entry 的 mock 存储为空
        let key2 = NativePlatformHost::get_or_create_master_key_with(&dir, false).expect("restart");
        assert_eq!(key1, key2, "重启后必须取回同一主密钥");
        assert!(dir.join("master.key").exists(), "重启后明文副本仍须保留");
        let _ = std::fs::remove_dir_all(&dir);

        // --- 场景 2：已有加密数据但密钥源全失 → 拒绝启动而非生成新钥 ---
        let dir = temp_data_dir("lost");
        std::fs::write(dir.join("qwitch.db"), b"placeholder").unwrap();
        let lost_exp = KeyExpectation {
            has_encrypted_data: true,
            ..Default::default()
        };
        assert!(
            NativePlatformHost::get_or_create_master_key_with_expectation(&dir, false, &lost_exp)
                .is_err()
        );
        assert!(!dir.join("master.key").exists());
        let _ = std::fs::remove_dir_all(&dir);

        // --- 场景 3：真正持久化的钥匙串 → 托管成功后按平台策略决定是否保留明文镜像 ---
        fake_store().lock().unwrap().clear();
        keyring::set_default_credential_builder(Box::new(FakePersistentBuilder));

        let dir = temp_data_dir("persistent");
        let key1 =
            NativePlatformHost::get_or_create_master_key_with(&dir, true).expect("first boot");
        #[cfg(target_os = "macos")]
        {
            // macOS 不做代码签名，覆盖升级会使钥匙串 ACL 失效；无镜像则密钥丢失即凭据永久不可恢复
            assert!(
                dir.join("master.key").exists(),
                "持久化钥匙串应保留 0600 兜底镜像"
            );
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("master.key"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "兜底镜像必须是 0600，实际 {mode:o}");
            assert_eq!(
                std::fs::read_to_string(dir.join("master.key"))
                    .unwrap()
                    .trim(),
                hex::encode(key1),
                "兜底镜像必须与钥匙串中的密钥一致"
            );
        }
        #[cfg(not(target_os = "macos"))]
        {
            // Windows / Linux 的钥匙串随用户配置持久化，覆盖升级不失效；
            // 这里反向断言「不落明文」，防止有人误把镜像逻辑加回来。
            assert!(
                !dir.join("master.key").exists(),
                "非 macOS 平台在钥匙串可用时不得落明文主密钥副本"
            );
        }
        let key2 = NativePlatformHost::get_or_create_master_key_with(&dir, true).expect("restart");
        assert_eq!(key1, key2, "重启后必须仍能从钥匙串取回同一主密钥");
        let _ = std::fs::remove_dir_all(&dir);

        // --- 场景 4：遗留 master.key 迁移到可靠钥匙串后才清理 ---
        fake_store().lock().unwrap().clear();
        let dir = temp_data_dir("migrate");
        let legacy_key = [5u8; 32];
        std::fs::write(dir.join("master.key"), hex::encode(legacy_key)).unwrap();
        std::fs::write(dir.join("qwitch.db"), b"placeholder").unwrap();
        let key = NativePlatformHost::get_or_create_master_key_with(&dir, true).expect("migrate");
        assert_eq!(key, legacy_key);
        #[cfg(target_os = "macos")]
        assert_eq!(
            std::fs::read_to_string(dir.join("master.key"))
                .unwrap()
                .trim(),
            hex::encode(legacy_key),
            "迁移成功后兜底镜像内容须与迁移的密钥一致"
        );
        #[cfg(not(target_os = "macos"))]
        assert!(
            !dir.join("master.key").exists(),
            "非 macOS 平台迁移至钥匙串后须清理明文 master.key"
        );
        let key_again =
            NativePlatformHost::get_or_create_master_key_with(&dir, true).expect("restart");
        assert_eq!(key_again, legacy_key);
        let _ = std::fs::remove_dir_all(&dir);

        // --- 场景 4b：钥匙串丢失（模拟覆盖升级后 ACL 失效/重装系统）---
        // macOS 靠兜底镜像救回；Windows / Linux 不落明文镜像，因此只能保证
        // 「绝不静默换钥让既有密文解不开」，也就是必须拒启（见下）。
        fake_store().lock().unwrap().clear();
        let dir = temp_data_dir("keyring_lost_backup");
        let key_first =
            NativePlatformHost::get_or_create_master_key_with(&dir, true).expect("first boot");

        #[cfg(target_os = "macos")]
        {
            let backup_hex = std::fs::read_to_string(dir.join("master.key"))
                .expect("兜底镜像必须存在")
                .trim()
                .to_string();
            assert_eq!(backup_hex, hex::encode(key_first));

            // 模拟钥匙串条目消失（用户误点拒绝 / 系统重装 / ACL 失效）
            fake_store().lock().unwrap().clear();

            let key_recovered = NativePlatformHost::get_or_create_master_key_with(&dir, true)
                .expect("recover from backup");
            assert_eq!(
                key_recovered, key_first,
                "钥匙串丢失后必须从兜底镜像恢复同一主密钥，而不是生成新钥"
            );
        }

        #[cfg(not(target_os = "macos"))]
        {
            let _ = &key_first;
            assert!(
                !dir.join("master.key").exists(),
                "非 macOS 平台在钥匙串可用时不得落明文主密钥副本"
            );
            fake_store().lock().unwrap().clear();
            let lost_expectation = KeyExpectation {
                has_encrypted_data: true,
                ..Default::default()
            };
            assert!(
                NativePlatformHost::get_or_create_master_key_with_expectation(
                    &dir,
                    true,
                    &lost_expectation
                )
                .is_err(),
                "钥匙串条目丢失且无镜像时，已有加密数据必须拒启而不是生成新钥"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);

        // --- 场景 5：旧版 Quiver 钥匙串迁移 ---
        fake_store().lock().unwrap().clear();
        let dir = temp_data_dir("quiver");
        let quiver_key = [6u8; 32];
        fake_store().lock().unwrap().insert(
            format!("{LEGACY_KEYRING_SERVICE}:{KEYRING_MASTER_USER}"),
            hex::encode(quiver_key),
        );
        std::fs::write(dir.join("qwitch.db"), b"placeholder").unwrap();
        let key =
            NativePlatformHost::get_or_create_master_key_with(&dir, true).expect("quiver migrate");
        assert_eq!(key, quiver_key);
        let stored = fake_store()
            .lock()
            .unwrap()
            .get(&format!("{KEYRING_SERVICE}:{KEYRING_MASTER_USER}"))
            .cloned();
        assert_eq!(stored, Some(hex::encode(quiver_key)));
        let _ = std::fs::remove_dir_all(&dir);

        // --- 场景 6：钥匙串残留旧钥 + master.key 是正确钥 + key_id 指向正确钥 ---
        // 必须选中文件密钥、修复钥匙串，且不得在验证前删除正确文件
        fake_store().lock().unwrap().clear();
        let dir = temp_data_dir("conflict");
        let correct_key = [7u8; 32];
        let stale_key = [4u8; 32];
        fake_store().lock().unwrap().insert(
            format!("{KEYRING_SERVICE}:{KEYRING_MASTER_USER}"),
            hex::encode(stale_key),
        );
        std::fs::write(dir.join("master.key"), hex::encode(correct_key)).unwrap();
        std::fs::write(dir.join("qwitch.db"), b"placeholder").unwrap();
        std::fs::write(
            dir.join("key_id"),
            crate::storage::crypto::key_fingerprint(&correct_key),
        )
        .unwrap();
        let expectation = KeyExpectation {
            fingerprint: Some(crate::storage::crypto::key_fingerprint(&correct_key)),
            sample_blobs: Vec::new(),
            has_encrypted_data: true,
        };
        let key =
            NativePlatformHost::get_or_create_master_key_with_expectation(&dir, true, &expectation)
                .expect("conflict resolves to file key");
        assert_eq!(key, correct_key);
        let repaired = fake_store()
            .lock()
            .unwrap()
            .get(&format!("{KEYRING_SERVICE}:{KEYRING_MASTER_USER}"))
            .cloned();
        assert_eq!(
            repaired,
            Some(hex::encode(correct_key)),
            "钥匙串应被修复为正确钥"
        );
        let _ = std::fs::remove_dir_all(&dir);

        // --- 场景 7：所有候选都不匹配 → 拒绝启动且保留全部密钥文件 ---
        fake_store().lock().unwrap().clear();
        let dir = temp_data_dir("allwrong");
        fake_store().lock().unwrap().insert(
            format!("{KEYRING_SERVICE}:{KEYRING_MASTER_USER}"),
            hex::encode(stale_key),
        );
        std::fs::write(dir.join("master.key"), hex::encode(stale_key)).unwrap();
        std::fs::write(dir.join("qwitch.db"), b"placeholder").unwrap();
        std::fs::write(
            dir.join("key_id"),
            crate::storage::crypto::key_fingerprint(&correct_key),
        )
        .unwrap();
        assert!(
            NativePlatformHost::get_or_create_master_key_with_expectation(&dir, true, &expectation)
                .is_err()
        );
        assert!(
            dir.join("master.key").exists(),
            "不匹配时不得删除任何候选密钥文件"
        );

        let _ = std::fs::remove_dir_all(&dir);

        // --- 场景 8：新钥匙串存有错钥，但历史 Quiver 钥匙串存有正确钥 → 触发回退并选出历史钥 ---
        let legacy_hex = hex::encode(correct_key);
        let stale_hex = hex::encode(stale_key);
        assert!(
            !NativePlatformHost::should_probe_legacy_keyring(Some(&legacy_hex), true, &expectation),
            "已匹配当前钥匙串条目时不应额外探测历史条目"
        );
        assert!(
            NativePlatformHost::should_probe_legacy_keyring(Some(&stale_hex), true, &expectation),
            "当前钥匙串条目不匹配时必须允许探测历史条目"
        );
        fake_store().lock().unwrap().clear();
        let dir = temp_data_dir("legacy_fallback");
        fake_store().lock().unwrap().insert(
            format!("{KEYRING_SERVICE}:{KEYRING_MASTER_USER}"),
            stale_hex.clone(),
        );
        fake_store().lock().unwrap().insert(
            format!("{LEGACY_KEYRING_SERVICE}:{KEYRING_MASTER_USER}"),
            legacy_hex.clone(),
        );
        std::fs::write(dir.join("qwitch.db"), b"placeholder").unwrap();
        std::fs::write(
            dir.join("key_id"),
            crate::storage::crypto::key_fingerprint(&correct_key),
        )
        .unwrap();
        let recovered =
            NativePlatformHost::get_or_create_master_key_with_expectation(&dir, true, &expectation)
                .expect("legacy keyring fallback should recover correct key");
        assert_eq!(recovered, correct_key);
        let _ = std::fs::remove_dir_all(&dir);

        // --- 场景 9：已签名构建（QWITCH_SIGNED=1）新装不得落明文主密钥镜像 ---
        // 签名后钥匙串 ACL 绑定签名身份，覆盖升级不再失效，镜像的唯一存在理由消失；
        // 而「同用户进程可读 master.key + qwitch.db」等于把静态加密降级成裸文件权限。
        #[cfg(target_os = "macos")]
        {
            fake_store().lock().unwrap().clear();
            let dir = temp_data_dir("signed_fresh");
            let signed_exp = KeyExpectation::default();
            let key_signed = NativePlatformHost::get_or_create_master_key_with_flags(
                &dir,
                true,
                &signed_exp,
                true,
            )
            .expect("signed first boot");
            assert!(
                !dir.join("master.key").exists(),
                "已签名构建的新装不得落明文主密钥镜像"
            );
            // 镜像缺席不影响正常路径：重启仍必须从钥匙串取回同一主密钥
            let key_signed_again = NativePlatformHost::get_or_create_master_key_with_flags(
                &dir,
                true,
                &signed_exp,
                true,
            )
            .expect("signed restart");
            assert_eq!(key_signed, key_signed_again);
            let _ = std::fs::remove_dir_all(&dir);

            // --- 场景 10：已签名构建遇到历史镜像 → 继续维护，不删除也不放任变旧 ---
            fake_store().lock().unwrap().clear();
            let dir = temp_data_dir("signed_legacy_mirror");
            let legacy_mirror_key = [11u8; 32];
            std::fs::write(dir.join("master.key"), hex::encode(legacy_mirror_key)).unwrap();
            std::fs::write(dir.join("qwitch.db"), b"placeholder").unwrap();
            let key_migrated = NativePlatformHost::get_or_create_master_key_with_flags(
                &dir,
                true,
                &KeyExpectation::default(),
                true,
            )
            .expect("signed migrate");
            assert_eq!(key_migrated, legacy_mirror_key);
            assert_eq!(
                std::fs::read_to_string(dir.join("master.key"))
                    .unwrap()
                    .trim(),
                hex::encode(legacy_mirror_key),
                "历史镜像必须保持与钥匙串一致：既不能被删除，也不能留下过期内容"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }

        // 恢复 mock，避免影响后续可能使用 keyring 的测试
        keyring::set_default_credential_builder(keyring::mock::default_credential_builder());
    }
}

#[cfg(test)]
mod client_executable_validation_tests {
    use super::validate_client_executable;
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    /// 进程级全局信任缓存会被「已信任路径被篡改」用例改写，而 cargo test 默认并行执行：
    /// 其他用例同时调用 `validate_client_executable` 时可能读到被改写的表，造成偶发失败。
    /// 用一把测试内互斥锁串行化所有触达全局缓存的用例，并由 guard 的 Drop 无条件清空，
    /// 保证断言 panic 时也不会把脏状态留给后续用例。
    static TRUSTED_CACHE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct TrustedCacheGuard<'a> {
        _lock: std::sync::MutexGuard<'a, ()>,
    }

    impl Drop for TrustedCacheGuard<'_> {
        fn drop(&mut self) {
            super::sync_trusted_client_paths(&HashMap::new());
            super::sync_trusted_client_path_hashes(&HashMap::new());
        }
    }

    fn lock_trusted_cache() -> TrustedCacheGuard<'static> {
        let guard = TRUSTED_CACHE_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // 进入前先清空，隔离上一个用例可能留下的状态
        super::sync_trusted_client_paths(&HashMap::new());
        super::sync_trusted_client_path_hashes(&HashMap::new());
        TrustedCacheGuard { _lock: guard }
    }

    #[test]
    fn trusted_path_matches_requires_exact_canonical_path_per_tool() {
        use super::trusted_path_matches;
        let mut map = HashMap::new();
        map.insert(
            "workbuddy".to_string(),
            "E:\\Apps\\WorkBuddy\\WorkBuddy.exe".to_string(),
        );
        assert!(trusted_path_matches(
            &map,
            "workbuddy",
            Path::new("E:\\Apps\\WorkBuddy\\WorkBuddy.exe")
        ));
        // 工具不匹配、路径不匹配都不算命中
        assert!(!trusted_path_matches(
            &map,
            "trae_cn",
            Path::new("E:\\Apps\\WorkBuddy\\WorkBuddy.exe")
        ));
        assert!(!trusted_path_matches(
            &map,
            "workbuddy",
            Path::new("E:\\Apps\\WorkBuddy2\\WorkBuddy.exe")
        ));
        // 空白条目不构成信任
        map.insert("qoder_cn".to_string(), "   ".to_string());
        assert!(!trusted_path_matches(
            &map,
            "qoder_cn",
            Path::new("/Applications/Qoder.app")
        ));
    }

    #[test]
    fn fingerprint_hashes_file_contents_and_detects_replacement() {
        use super::client_executable_fingerprint;
        let dir = std::env::temp_dir().join(format!("qwitch_fp_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("WorkBuddy.exe");
        std::fs::write(&file, b"hello").unwrap();
        let hash = client_executable_fingerprint(&file).unwrap();
        assert_eq!(
            hash,
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        std::fs::write(&file, b"tampered").unwrap();
        assert_ne!(client_executable_fingerprint(&file).unwrap(), hash);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归（P2-6）：指纹缓存必须按 (路径, 大小, mtime) 失效——文件内容被替换后
    /// 必须立刻重算，不能因缓存继续放行被篡改的二进制。
    /// 回归（P2-9）：普通路径存在判断保持原语义；Windows 别名重解析点由
    /// `client_path_exists` 额外兜底（Windows 专用分支在 Windows 用例中覆盖）。
    #[test]
    fn client_path_exists_accepts_existing_file_and_rejects_missing() {
        let dir = std::env::temp_dir().join(format!("qwitch_exists_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("WorkBuddy.exe");
        std::fs::write(&file, b"x").unwrap();
        assert!(super::client_path_exists(&file));
        assert!(!super::client_path_exists(&dir.join("missing.exe")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 信任校验走 fresh 路径：即便攻击者保持文件大小与 mtime 不变替换内容，
    /// 也不能命中旧缓存哈希（mtime 被恢复，但 ctime/inode 或 fresh 重算会识破）。
    #[test]
    fn fresh_fingerprint_never_trusts_stale_cache_entry() {
        use super::{client_executable_fingerprint, client_executable_fingerprint_fresh};
        let dir = std::env::temp_dir().join(format!("qwitch_fp_fresh_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("WorkBuddy.exe");
        std::fs::write(&file, b"aaaaa").unwrap();
        let original_mtime = std::fs::metadata(&file).unwrap().modified().unwrap();
        let hash_v1 = client_executable_fingerprint(&file).unwrap();
        // 同长度替换内容并把 mtime 还原
        std::fs::write(&file, b"bbbbb").unwrap();
        let file_handle = std::fs::File::options().write(true).open(&file).unwrap();
        file_handle.set_modified(original_mtime).unwrap();
        drop(file_handle);
        let fresh = client_executable_fingerprint_fresh(&file).unwrap();
        assert_ne!(fresh, hash_v1, "fresh 指纹必须识别被替换的内容");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fingerprint_cache_invalidates_when_file_changes() {
        use super::client_executable_fingerprint;
        let dir = std::env::temp_dir().join(format!("qwitch_fp_cache_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("WorkBuddy.exe");
        std::fs::write(&file, b"v1-content").unwrap();
        let hash_v1 = client_executable_fingerprint(&file).unwrap();
        // 同内容重复调用命中缓存并保持一致
        assert_eq!(client_executable_fingerprint(&file).unwrap(), hash_v1);
        // 内容长度变化（mtime/大小任一变化）必须立即重算
        std::fs::write(&file, b"v2-content-longer").unwrap();
        let hash_v2 = client_executable_fingerprint(&file).unwrap();
        assert_ne!(hash_v2, hash_v1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fingerprint_prefers_main_binary_inside_app_bundle_deterministically() {
        use super::client_executable_fingerprint;
        let dir = std::env::temp_dir().join(format!("qwitch_bundle_{}", uuid::Uuid::new_v4()));
        let bundle = dir.join("WorkBuddy.app");
        let macos = bundle.join("Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        std::fs::write(macos.join("WorkBuddy"), b"main-binary").unwrap();
        // 名称排序在前的辅助二进制不应被误选
        std::fs::write(macos.join("aaa-helper"), b"helper-binary").unwrap();
        let expected = {
            use sha2::{Digest, Sha256};
            hex::encode(Sha256::digest(b"main-binary"))
        };
        for _ in 0..3 {
            assert_eq!(client_executable_fingerprint(&bundle).unwrap(), expected);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn extra_program_files_roots_expand_fixed_drives_and_skip_missing_dirs() {
        use super::extra_program_files_roots;
        // 模拟 C 盘只有 Program Files、E 盘两个目录都在（issue #2 的安装形态）
        let roots = extra_program_files_roots(['C', 'E'], |path| {
            matches!(
                path.to_str(),
                Some("C:\\Program Files")
                    | Some("E:\\Program Files")
                    | Some("E:\\Program Files (x86)")
            )
        });
        assert_eq!(
            roots,
            vec![
                PathBuf::from("C:\\Program Files"),
                PathBuf::from("E:\\Program Files"),
                PathBuf::from("E:\\Program Files (x86)"),
            ]
        );
        // 没有任何盘符命中时不应凭空产生信任根
        assert!(extra_program_files_roots(['Z'], |_| false).is_empty());
    }

    #[test]
    fn windows_candidates_cover_local_appdata_application_layout() {
        use super::{client_spec, windows_client_candidates};
        let spec = client_spec("doubaowork").expect("doubaowork client spec");
        let local = PathBuf::from("C:/Users/demo/AppData/Local");
        let program_roots = vec![PathBuf::from("C:/Program Files")];
        let candidates = windows_client_candidates(&spec, Some(&local), &program_roots);
        assert!(
            candidates.contains(
                &local
                    .join("DoubaoWork")
                    .join("Application")
                    .join("DoubaoWork.exe")
            ),
            "必须覆盖 %LOCALAPPDATA%\\DoubaoWork\\Application\\DoubaoWork.exe，实际: {candidates:?}"
        );
        assert!(
            candidates.contains(
                &local
                    .join("Programs")
                    .join("DoubaoWork")
                    .join("DoubaoWork.exe")
            ),
            "传统的 LOCALAPPDATA\\Programs 布局不能丢"
        );
        assert!(candidates.contains(
            &PathBuf::from("C:/Program Files")
                .join("DoubaoWork")
                .join("DoubaoWork.exe")
        ));
    }

    #[test]
    fn workbuddy_ai_candidates_cover_both_shipped_windows_layouts() {
        use super::{client_spec, windows_client_candidates, windows_local_product_install_roots};
        let spec = client_spec("workbuddy_ai").expect("workbuddy_ai client spec");
        let local = PathBuf::from("C:/Users/demo/AppData/Local");
        let program_roots = vec![PathBuf::from("C:/Program Files")];
        let candidates = windows_client_candidates(&spec, Some(&local), &program_roots);
        assert!(candidates.contains(
            &local
                .join("Programs")
                .join("WorkBuddyAI")
                .join("WorkBuddyAI.exe")
        ));
        assert!(candidates.contains(
            &local
                .join("Programs")
                .join("WorkBuddy AI")
                .join("WorkBuddy AI.exe")
        ));
        let roots = windows_local_product_install_roots(&local);
        assert!(roots.contains(&local.join("WorkBuddyAI")));
        assert!(roots.contains(&local.join("WorkBuddy AI")));
    }

    #[test]
    fn normalize_client_path_strips_windows_copy_as_path_quotes() {
        use super::normalize_client_path;
        assert_eq!(
            normalize_client_path("  \"C:\\Users\\demo\\DoubaoWork\\Application\"  "),
            "C:\\Users\\demo\\DoubaoWork\\Application"
        );
        assert_eq!(
            normalize_client_path("\u{202a}C:\\Users\\demo\\DoubaoWork\u{feff}"),
            "C:\\Users\\demo\\DoubaoWork"
        );
        assert_eq!(
            normalize_client_path("  '\u{202a}D:\\Apps\\DoubaoWork\\Application'  "),
            "D:\\Apps\\DoubaoWork\\Application"
        );
        assert_eq!(
            normalize_client_path("C:\\Users\\demo\\DoubaoWork"),
            "C:\\Users\\demo\\DoubaoWork"
        );
        assert_eq!(normalize_client_path("\"\"  "), "");
    }

    #[test]
    fn find_windows_executable_in_dir_covers_nested_app_and_version_dirs() {
        use super::find_windows_executable_in_dir;
        let base = std::env::temp_dir().join(format!("qwitch_win_find_{}", uuid::Uuid::new_v4()));

        let root_exe = base.join("case1/DoubaoWork.exe");
        std::fs::create_dir_all(root_exe.parent().unwrap()).unwrap();
        std::fs::write(&root_exe, b"exe").unwrap();
        assert_eq!(
            find_windows_executable_in_dir(&base.join("case1"), &["DoubaoWork.exe"]),
            Some(root_exe)
        );

        let app_exe = base.join("case2/Application/DoubaoWork.exe");
        std::fs::create_dir_all(app_exe.parent().unwrap()).unwrap();
        std::fs::write(&app_exe, b"exe").unwrap();
        assert_eq!(
            find_windows_executable_in_dir(&base.join("case2"), &["DoubaoWork.exe"]),
            Some(app_exe)
        );

        let nested_app_exe = base.join("case3/Application/app/DoubaoWork.exe");
        std::fs::create_dir_all(nested_app_exe.parent().unwrap()).unwrap();
        std::fs::write(&nested_app_exe, b"exe").unwrap();
        assert_eq!(
            find_windows_executable_in_dir(&base.join("case3"), &["DoubaoWork.exe"]),
            Some(nested_app_exe)
        );

        let ver_exe = base.join("case4/Application/2.37.19/DoubaoWork.exe");
        std::fs::create_dir_all(ver_exe.parent().unwrap()).unwrap();
        std::fs::write(&ver_exe, b"exe").unwrap();
        assert_eq!(
            find_windows_executable_in_dir(&base.join("case4"), &["DoubaoWork.exe"]),
            Some(ver_exe)
        );

        let user_data_exe = base.join("case5/User Data/DoubaoWork.exe");
        std::fs::create_dir_all(user_data_exe.parent().unwrap()).unwrap();
        std::fs::write(&user_data_exe, b"exe").unwrap();
        assert_eq!(
            find_windows_executable_in_dir(&base.join("case5"), &["DoubaoWork.exe"]),
            None
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn parse_windows_registry_exe_hint_strips_quotes_and_icon_index() {
        use super::parse_windows_registry_exe_hint;
        assert_eq!(
            parse_windows_registry_exe_hint(
                "\"C:\\Apps\\DoubaoWork\\Application\\DoubaoWork.exe\",0",
                &["DoubaoWork.exe"]
            ),
            Some(PathBuf::from(
                "C:\\Apps\\DoubaoWork\\Application\\DoubaoWork.exe"
            ))
        );
        assert_eq!(
            parse_windows_registry_exe_hint(
                "\"C:\\Apps\\Other\\Other.exe\",0",
                &["DoubaoWork.exe"]
            ),
            None
        );
    }

    #[test]
    fn path_contains_untrusted_data_segment_blocks_user_data_and_cache() {
        use super::path_contains_untrusted_data_segment;
        assert!(path_contains_untrusted_data_segment(Path::new(
            "C:/Users/demo/AppData/Local/DoubaoWork/User Data/DoubaoWork.exe"
        )));
        assert!(path_contains_untrusted_data_segment(Path::new(
            "C:/Users/demo/AppData/Local/DoubaoWork/Cache/DoubaoWork.exe"
        )));
        assert!(!path_contains_untrusted_data_segment(Path::new(
            "C:/Users/demo/AppData/Local/DoubaoWork/Application/DoubaoWork.exe"
        )));
    }

    #[test]
    fn local_appdata_product_roots_cover_doubaowork_default_install_layout() {
        use super::windows_local_product_install_roots;
        let local = PathBuf::from("C:/Users/demo/AppData/Local");
        let roots = windows_local_product_install_roots(&local);
        assert!(
            roots.contains(&local.join("DoubaoWork")),
            "必须信任 %LOCALAPPDATA%\\DoubaoWork，否则默认安装会被复核拒绝，实际: {roots:?}"
        );
        assert!(roots.contains(&local.join("WorkBuddy")));
        assert!(roots.contains(&local.join("Trae CN")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn resolve_candidate_accepts_parent_folder_containing_app_bundle() {
        use super::resolve_client_executable_candidate;
        let dir = std::env::temp_dir().join(format!("qwitch_resolve_{}", uuid::Uuid::new_v4()));
        let app = dir.join("WorkBuddy AI.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::write(app.join("Contents/MacOS/Electron"), b"#!/bin/sh\n").unwrap();
        assert_eq!(
            resolve_client_executable_candidate("workbuddy_ai", &dir),
            app
        );
        assert_eq!(
            resolve_client_executable_candidate("workbuddy_ai", &app),
            app
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_paths_outside_trusted_install_roots_and_wrong_names() {
        let _guard = lock_trusted_cache();
        // 指向系统二进制：名称不匹配即拒绝
        assert!(validate_client_executable("trae_cn", Path::new("/bin/sh")).is_err());
        assert!(validate_client_executable("workbuddy", Path::new("/bin/echo")).is_err());

        // 未知工具
        assert!(
            validate_client_executable("not_a_tool", Path::new("/Applications/X.app")).is_err()
        );

        // 名称正确但不在受信任目录：拒绝（临时目录用唯一名，避免并发/残留目录互相干扰）
        let tmp_app = std::env::temp_dir()
            .join(format!("qwitch_untrusted_{}", uuid::Uuid::new_v4()))
            .join("Trae CN.app");
        let _ = std::fs::create_dir_all(tmp_app.join("Contents/MacOS"));
        let _ = std::fs::write(tmp_app.join("Contents/MacOS/Trae CN"), b"#!/bin/sh\n");
        // /tmp 不在 /Applications、~/Applications 或 HOME 之下（macOS 上 /tmp 是 /private/tmp）
        assert!(
            validate_client_executable("trae_cn", &tmp_app).is_err(),
            "非受信任安装目录内的同名 bundle 必须被拒绝"
        );
        let _ = std::fs::remove_dir_all(&tmp_app);
    }

    #[test]
    fn rejects_home_downloads_symlink_bypass_and_tampered_trusted_path() {
        let _guard = lock_trusted_cache();
        // 1. $HOME 下非 ~/Applications 目录不得自动入白名单
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            let downloads_root = PathBuf::from(home).join("Downloads");
            let fake_in_downloads = downloads_root.join("Trae CN.app");
            assert!(
                !super::is_within_trusted_install_roots(&fake_in_downloads).unwrap_or(true),
                "$HOME/Downloads 不应位于受信任安装根目录内"
            );
        }

        // 2. 符号链接伪装合法名称指向任意目标：canonical 后必须被形态校验拒绝
        let dir =
            std::env::temp_dir().join(format!("qwitch-symlink-test-{}", uuid::Uuid::new_v4()));
        let real_target = dir.join("arbitrary_dir");
        let _ = std::fs::create_dir_all(real_target.join("Contents/MacOS"));
        let _ = std::fs::write(real_target.join("Contents/MacOS/Trae CN"), b"#!/bin/sh\n");
        #[cfg(unix)]
        {
            let link_app = dir.join("Trae CN.app");
            std::os::unix::fs::symlink(&real_target, &link_app).expect("create symlink");
            assert!(
                validate_client_executable("trae_cn", &link_app).is_err(),
                "指向非 .app 目标的符号链接必须被拒绝"
            );
        }

        // 3. Info.plist 指定 CFBundleExecutable 时指纹应命中该可执行文件
        #[cfg(target_os = "macos")]
        {
            let plist_app = dir.join("Trae CN.app");
            let _ = std::fs::remove_file(&plist_app);
            let _ = std::fs::create_dir_all(plist_app.join("Contents/MacOS"));
            let _ = std::fs::write(plist_app.join("Contents/MacOS/Trae CN"), b"default-bin");
            let _ = std::fs::write(
                plist_app.join("Contents/MacOS/custom-launcher.sh"),
                b"plist-bin",
            );
            let _ = std::fs::write(
                plist_app.join("Contents/Info.plist"),
                r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>custom-launcher.sh</string>
</dict></plist>"#,
            );
            let target = super::client_fingerprint_target(&plist_app).expect("fingerprint target");
            assert_eq!(
                target.file_name().and_then(|n| n.to_str()),
                Some("custom-launcher.sh")
            );

            // 4. 已信任路径在批准后若二进制被篡改，validate_client_executable 必须拒绝
            let canon_app = std::fs::canonicalize(&plist_app).expect("canonical");
            let fp_v1 = super::client_executable_fingerprint(&canon_app).expect("fp v1");
            super::sync_trusted_client_paths(&std::collections::HashMap::from([(
                "trae_cn".to_string(),
                canon_app.to_string_lossy().to_string(),
            )]));
            super::sync_trusted_client_path_hashes(&std::collections::HashMap::from([(
                "trae_cn".to_string(),
                fp_v1,
            )]));
            assert!(validate_client_executable("trae_cn", &canon_app).is_ok());

            let _ = std::fs::write(
                canon_app.join("Contents/MacOS/custom-launcher.sh"),
                b"tampered-bin",
            );
            let err = validate_client_executable("trae_cn", &canon_app).unwrap_err();
            assert!(err.starts_with("ERR_CLIENT_PATH_TRUST_CHANGED|"), "{err}");
        }

        // Windows 上同样验证「已信任路径被篡改后拒绝」
        #[cfg(target_os = "windows")]
        {
            let exe = dir.join("Trae CN.exe");
            std::fs::write(&exe, b"v1").expect("write fake exe");
            let canon_exe = std::fs::canonicalize(&exe).expect("canonical");
            let fp_v1 = super::client_executable_fingerprint(&canon_exe).expect("fp v1");
            super::sync_trusted_client_paths(&std::collections::HashMap::from([(
                "trae_cn".to_string(),
                canon_exe.to_string_lossy().to_string(),
            )]));
            super::sync_trusted_client_path_hashes(&std::collections::HashMap::from([(
                "trae_cn".to_string(),
                fp_v1,
            )]));
            assert!(validate_client_executable("trae_cn", &canon_exe).is_ok());

            std::fs::write(&canon_exe, b"tampered").expect("tamper fake exe");
            let err = validate_client_executable("trae_cn", &canon_exe).unwrap_err();
            assert!(err.starts_with("ERR_CLIENT_PATH_TRUST_CHANGED|"), "{err}");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn client_config_dir_rejects_path_traversal_tool_id() {
        let host = super::NativePlatformHost;
        assert!(super::PlatformHost::client_config_dir(&host, "../evil").is_err());
        assert!(super::PlatformHost::client_config_dir(&host, "a/b").is_err());
        assert!(super::PlatformHost::client_config_dir(&host, "a\\b").is_err());
    }

    #[test]
    fn accepts_real_installed_clients_when_present() {
        let _guard = lock_trusted_cache();
        // 白名单不得过严：本机真实安装的客户端必须通过校验
        let cases: &[(&str, &str)] = &[
            ("trae_cn", "/Applications/Trae CN.app"),
            ("workbuddy", "/Applications/WorkBuddy.app"),
            ("workbuddy_ai", "/Applications/WorkBuddy AI.app"),
            ("qoder_cn", "/Applications/Qoder CN.app"),
            ("minimax_code_cn", "/Applications/MiniMax Code.app"),
            ("lobsterai", "/Applications/LobsterAI.app"),
            ("doubaowork", "/Applications/DoubaoWork.app"),
        ];
        let mut checked = 0usize;
        for (tool, path) in cases {
            let p = PathBuf::from(path);
            if !p.exists() {
                continue;
            }
            checked += 1;
            validate_client_executable(tool, &p)
                .unwrap_or_else(|e| panic!("真实客户端 {path} 应通过校验，实际被拒: {e}"));
        }
        if checked == 0 {
            eprintln!("跳过：本机未安装任何受支持客户端");
        }
    }

    #[test]
    fn parse_app_exec_link_target_extracts_windowsapps_exe_path() {
        use super::{parse_app_exec_link_target, IO_REPARSE_TAG_APPEXECLINK};

        let expected =
            r"C:\Program Files\WindowsApps\Claude_4.16336.0.0_x64__pzs8sxrjxfjjc\app\Claude.exe";
        let mut data = Vec::new();
        data.extend_from_slice(&IO_REPARSE_TAG_APPEXECLINK.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&3u32.to_le_bytes());
        for field in [
            "Claude_pzs8sxrjxfjjc",
            "Claude_pzs8sxrjxfjjc!Claude",
            expected,
            "0",
        ] {
            for unit in field.encode_utf16() {
                data.extend_from_slice(&unit.to_le_bytes());
            }
            data.extend_from_slice(&0u16.to_le_bytes());
        }
        assert_eq!(
            parse_app_exec_link_target(&data),
            Some(PathBuf::from(expected))
        );

        // 非 APPEXECLINK 标签（如普通符号链接 0xA000000C）不得解析
        let mut symlink_like = data.clone();
        symlink_like[..4].copy_from_slice(&0xA000_000Cu32.to_le_bytes());
        assert_eq!(parse_app_exec_link_target(&symlink_like), None);
        assert_eq!(parse_app_exec_link_target(&[0u8; 4]), None);
    }

    #[test]
    fn find_windows_store_alias_matches_resolved_target_exe_name() {
        use super::find_windows_store_alias;
        let dir = std::env::temp_dir().join(format!("qwitch_alias_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("claude-desktop.exe"), b"").unwrap();
        std::fs::write(dir.join("other-tool.exe"), b"").unwrap();
        std::fs::write(dir.join("notes.txt"), b"").unwrap();
        let alias_dir = dir.clone();
        // 目标路径统一用 `/` 作为分隔符：Windows 与 Unix 的 Path 都按分隔符解析，
        // 若在测试里写反斜杠，macOS 上反斜杠只是普通文件名字符，file_name() 会取不到 exe 名。
        let found = find_windows_store_alias(&alias_dir, &["Claude.exe"], |alias| {
            match alias.file_name().and_then(|n| n.to_str()) {
                Some("claude-desktop.exe") => Some(PathBuf::from(
                    "C:/Program Files/WindowsApps/Claude_pkg/app/Claude.exe",
                )),
                Some("other-tool.exe") => Some(PathBuf::from(
                    "C:/Program Files/WindowsApps/Other_pkg/app/Other.exe",
                )),
                _ => None,
            }
        });
        assert_eq!(found, Some(dir.join("claude-desktop.exe")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_path_prefix_compare_is_case_and_separator_insensitive() {
        use super::{windows_path_eq_ci, windows_path_starts_with_ci};
        assert!(windows_path_eq_ci(
            Path::new(r"C:\Users\Demo\AppData\Local\Microsoft\WindowsApps"),
            Path::new("c:/users/demo/appdata/local/Microsoft/WindowsApps/"),
        ));
        assert!(windows_path_starts_with_ci(
            Path::new(r"C:\Program Files\WindowsApps\Claude_pkg\app\Claude.exe"),
            Path::new(r"c:\program files\windowsapps"),
        ));
        // 必须按路径段边界匹配：WindowsApps2 不属于 WindowsApps 之下
        assert!(!windows_path_starts_with_ci(
            Path::new(r"C:\Program Files\WindowsApps2\Evil.exe"),
            Path::new(r"C:\Program Files\WindowsApps"),
        ));
    }

    #[test]
    fn workbuddy_process_names_cover_launcher_runtime_split() {
        use super::client_spec;
        let spec = client_spec("workbuddy").expect("workbuddy spec");
        assert!(spec
            .win_exe_names
            .iter()
            .any(|name| name.eq_ignore_ascii_case("WorkBuddy.exe")));
        assert!(spec
            .win_process_names
            .iter()
            .any(|name| name.eq_ignore_ascii_case("WorkBuddy-app.exe")));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_process_detection_tests {
    use super::{NativePlatformHost, PlatformHost, RunningState};

    /// 复刻线上误判场景：Qoder 官方客户端注册的 Chrome Native Messaging Host
    /// 命令行形如 `<主二进制> <Resources>/native-messaging-host/qoder-app-host.cjs`。
    /// 该进程在 Chrome 运行期间常驻，曾被误判为「客户端正在运行」。
    #[test]
    fn native_messaging_host_is_treated_as_helper_not_main_process() {
        let rest = "/Applications/Qoder CN.app/Contents/Resources/native-messaging-host/qoder-app-host.cjs";
        assert!(
            NativePlatformHost::is_macos_helper_argv(rest),
            "Native Messaging Host 必须被识别为辅助进程"
        );
    }

    #[test]
    fn electron_renderer_and_gpu_helpers_are_excluded() {
        for rest in [
            "--type=renderer --enable-sandbox",
            "--type=gpu-process",
            "--type=utility --utility-sub-type=network.mojom.NetworkService",
            "/Applications/X.app/Contents/Frameworks/X Helper.app/Contents/MacOS/X Helper",
            "--product-version=1.2.3 --type=crashpad-handler",
        ] {
            assert!(
                NativePlatformHost::is_macos_helper_argv(rest),
                "辅助进程参数应被排除：{rest}"
            );
        }
    }

    #[test]
    fn main_process_argv_forms_are_not_excluded() {
        // 无额外参数：标准主进程
        assert!(!NativePlatformHost::is_macos_helper_argv(""));
        // 常见 Electron 启动参数，仍属主进程
        assert!(!NativePlatformHost::is_macos_helper_argv("--no-sandbox"));
        // 打开工程路径（Trae/Qoder 常见），仍属主进程
        assert!(!NativePlatformHost::is_macos_helper_argv(
            "/Users/me/project"
        ));
        assert!(!NativePlatformHost::is_macos_helper_argv(
            "--no-sandbox /Users/me/my-workspace"
        ));
    }

    /// `ps` 不可用时退回复用 `pgrep -fl` 的输出。它的格式是
    /// 「pid + 完整命令行」，与 `ps -axo pid=,command=` 同构，
    /// 因此必须走同一套判定：残留的 native-messaging-host 不能被当成主进程。
    #[test]
    fn pgrep_fl_output_is_judged_like_ps_output() {
        let pgrep_fl = "22324 /Applications/Qoder CN.app/Contents/MacOS/Qoder CN /Applications/Qoder CN.app/Contents/Resources/native-messaging-host/qoder-app-host.cjs";
        assert!(
            !NativePlatformHost::parse_macos_ps_has_main_process(pgrep_fl, "Qoder CN.app"),
            "仅剩 Native Messaging Host 时必须判定为未运行"
        );

        let pgrep_main = "22325 /Applications/Qoder CN.app/Contents/MacOS/Qoder CN";
        assert!(
            NativePlatformHost::parse_macos_ps_has_main_process(pgrep_main, "Qoder CN.app"),
            "主进程存在时应判定为运行中"
        );
    }

    #[test]
    fn parse_ps_output_handles_install_root_prefix_and_spaces() {
        // 标准 /Applications 与 ~/Applications 安装路径应能正确识别主进程
        let ps_main = "\
  101 /Applications/Trae CN.app/Contents/MacOS/Trae CN
  102 /Applications/Qoder CN.app/Contents/MacOS/Qoder CN --type=renderer
";
        assert!(NativePlatformHost::parse_macos_ps_has_main_process(
            ps_main,
            "Trae CN.app"
        ));
        assert!(!NativePlatformHost::parse_macos_ps_has_main_process(
            ps_main,
            "Qoder CN.app"
        ));

        let ps_custom = "\
  201 /Users/alice/Applications/Qoder CN.app/Contents/MacOS/Qoder CN --no-sandbox
";
        assert!(NativePlatformHost::parse_macos_ps_has_main_process(
            ps_custom,
            "Qoder CN.app"
        ));

        let ps_helper_only = "\
  301 /Applications/Qoder CN.app/Contents/MacOS/Qoder CN /Applications/Qoder CN.app/Contents/Resources/native-messaging-host/qoder-app-host.cjs
  302 /Applications/Qoder CN.app/Contents/Frameworks/Qoder CN Helper.app/Contents/MacOS/Qoder CN Helper --type=gpu-process
";
        assert!(!NativePlatformHost::parse_macos_ps_has_main_process(
            ps_helper_only,
            "Qoder CN.app"
        ));

        // 含空格可执行文件路径不得在空格处误判：主进程仍命中，扩展宿主仍排除
        // （原先这里断言 strip_macos_argv0 的剥离结果，现统一由
        //   line_matches_main_process 承担，断言其最终结论）
        assert!(NativePlatformHost::line_matches_main_process(
            "/Applications/Qoder CN.app/Contents/MacOS/Qoder CN",
            &["Qoder CN.app".to_string()],
            &["Qoder CN".to_string()],
        ));
        assert!(!NativePlatformHost::line_matches_main_process(
            "/Applications/Qoder CN.app/Contents/MacOS/Qoder CN /Applications/Qoder CN.app/Contents/Resources/native-messaging-host/qoder-app-host.cjs",
            &["Qoder CN.app".to_string()],
            &["Qoder CN".to_string()],
        ));
    }

    /// 回归：Electron 打包客户端的主二进制名为 `Electron`，与 `.app` 同名假设不成立。
    ///
    /// WorkBuddy / Trae CN 的主进程形如
    /// `/Applications/WorkBuddy.app/Contents/MacOS/Electron`。
    /// 历史实现要求 argv[0] 严格等于 `/<App>.app/Contents/MacOS/<App>`，
    /// 对这类客户端永远匹配不到 → 误判「客户端未运行」→ 切号后卡死在「重启桌面端」。
    #[test]
    fn electron_named_main_binary_is_detected() {
        let ps_workbuddy = "\
26126 /Applications/WorkBuddy.app/Contents/MacOS/Electron
27365 /Applications/WorkBuddy.app/Contents/MacOS/Electron --disable-warning=ExperimentalWarning /Applications/WorkBuddy.app/Contents/Resources/app.asar/main/daemon-app-server-entry.js --stdio
26758 /Applications/WorkBuddy.app/Contents/Frameworks/WorkBuddy Helper.app/Contents/MacOS/WorkBuddy Helper --type=gpu-process
";
        assert!(
            NativePlatformHost::parse_macos_ps_has_main_process(ps_workbuddy, "WorkBuddy.app"),
            "主二进制名为 Electron 时也必须判定为运行中"
        );

        let ps_trae = "101 /Applications/Trae CN.app/Contents/MacOS/Electron\n";
        assert!(NativePlatformHost::parse_macos_ps_has_main_process(
            ps_trae,
            "Trae CN.app"
        ));
    }

    /// 放宽主二进制名匹配后，辅助进程仍不得被误判为主进程。
    #[test]
    fn helper_only_processes_are_still_excluded() {
        let ps_helpers = "\
301 /Applications/WorkBuddy.app/Contents/Frameworks/WorkBuddy Helper.app/Contents/MacOS/WorkBuddy Helper --type=gpu-process
302 /Applications/Trae CN.app/Contents/Frameworks/Trae CN Helper.app/Contents/MacOS/Trae CN Helper --type=renderer
303 /Applications/Qoder CN.app/Contents/MacOS/Qoder CN /Applications/Qoder CN.app/Contents/Resources/native-messaging-host/qoder-app-host.cjs
";
        assert!(!NativePlatformHost::parse_macos_ps_has_main_process(
            ps_helpers,
            "WorkBuddy.app"
        ));
        assert!(!NativePlatformHost::parse_macos_ps_has_main_process(
            ps_helpers,
            "Trae CN.app"
        ));
        assert!(!NativePlatformHost::parse_macos_ps_has_main_process(
            ps_helpers,
            "Qoder CN.app"
        ));
    }

    /// 防复发：单账号探测（`is_macos_proc_running`）与批量快照（`parse_*`）必须
    /// 对同一行命令行给出同一结论。此前两条路径各写一套解析，Qoder 的扩展宿主
    /// 在批量路径被判为运行中、单账号路径判为未运行。
    #[test]
    fn both_detection_paths_agree_on_the_same_command_line() {
        let proc = "Qoder CN".to_string();
        let app = "Qoder CN.app".to_string();
        let cases = [
            // 主进程：两条路径都应命中
            ("718 /Applications/Qoder CN.app/Contents/MacOS/Qoder CN", true),
            (
                "719 /Applications/Qoder CN.app/Contents/MacOS/Qoder CN --no-sandbox",
                true,
            ),
            // 扩展宿主 / 渲染进程：两条路径都应排除
            (
                "720 /Applications/Qoder CN.app/Contents/MacOS/Qoder CN /Applications/Qoder CN.app/Contents/Resources/native-messaging-host/qoder-app-host.cjs",
                false,
            ),
            (
                "721 /Applications/Qoder CN.app/Contents/Frameworks/Qoder CN Helper.app/Contents/MacOS/Qoder CN Helper --type=renderer",
                false,
            ),
            // 无关进程
            ("722 /usr/bin/login", false),
        ];
        for (line, expect) in cases {
            let by_proc = NativePlatformHost::parse_macos_ps_has_proc(line, &proc);
            let by_app = NativePlatformHost::parse_macos_ps_has_main_process(line, &app);
            let unified = NativePlatformHost::line_matches_main_process(
                line.split_once(' ').map(|(_, c)| c).unwrap_or(line),
                std::slice::from_ref(&app),
                std::slice::from_ref(&proc),
            );
            assert_eq!(by_proc, expect, "批量(proc)路径判定不一致: {line}");
            assert_eq!(unified, expect, "统一匹配器判定不一致: {line}");
            // app 规则只认 bundle 路径，辅助进程同样必须排除
            if expect {
                assert!(by_app, "批量(app)路径漏判: {line}");
            } else {
                assert!(!by_app, "批量(app)路径误判: {line}");
            }
        }
    }

    #[test]
    fn aggregate_running_states_prefers_running_then_unknown() {
        use super::{aggregate_running_states as agg, RunningState::*};
        assert_eq!(agg([Stopped, Stopped]), Stopped);
        assert_eq!(agg([Stopped, Running]), Running);
        assert_eq!(agg([Unknown, Stopped]), Unknown);
        assert_eq!(agg([Unknown, Running]), Running);
        assert_eq!(agg(Vec::new()), Stopped);
    }

    /// 现场复现（本机 2026-12-06）：Qoder 客户端已退出，只剩 Chrome 扩展的
    /// Native Messaging Host 常驻，命令行形如
    /// `<主二进制> <Resources>/native-messaging-host/qoder-app-host.cjs`。
    ///
    /// `qoder_cn` 的 `mac_process_names` 同时包含 `Qoder CN` 与短别名 `Qoder`，
    /// 而批量探测的第二段判定只看 argv[0] 的 basename（且没复核 argv 辅助标记），
    /// 于是这个扩展宿主被当成主进程 → 界面永远显示「桌面端运行中」。
    #[test]
    fn native_messaging_host_with_short_alias_is_not_running() {
        // 带空格的应用名：split_whitespace 会把 argv[0] 截成 "/Applications/Qoder"
        let spaced =
            "718 /Applications/Qoder CN.app/Contents/MacOS/Qoder CN /Applications/Qoder CN.app/Contents/Resources/native-messaging-host/qoder-app-host.cjs";
        for proc in ["Qoder CN", "Qoder"] {
            assert!(
                !NativePlatformHost::parse_macos_ps_has_proc(spaced, proc),
                "proc={proc}"
            );
        }

        // 不带空格的 Qoder.app：argv[0] basename 恰好等于短别名
        let plain =
            "719 /Applications/Qoder.app/Contents/MacOS/Qoder /Applications/Qoder.app/Contents/Resources/native-messaging-host/qoder-app-host.cjs";
        assert!(!NativePlatformHost::parse_macos_ps_has_proc(plain, "Qoder"));

        // 真主进程必须仍然判为运行中（含带空格路径与附加启动参数两种形态）
        for (line, proc) in [
            (
                "718 /Applications/Qoder CN.app/Contents/MacOS/Qoder CN",
                "Qoder CN",
            ),
            (
                "718 /Applications/Qoder CN.app/Contents/MacOS/Qoder CN --no-sandbox /Users/me/proj",
                "Qoder",
            ),
            (
                "719 /Applications/Qoder.app/Contents/MacOS/Qoder --no-sandbox",
                "Qoder",
            ),
        ] {
            assert!(
                NativePlatformHost::parse_macos_ps_has_proc(line, proc),
                "proc={proc} line={line}"
            );
        }
    }

    #[test]
    fn batch_snapshot_matches_proc_names_and_excludes_helpers() {
        let ps_main = "\
101 /Applications/Qoder CN.app/Contents/MacOS/Qoder CN
102 /Applications/WorkBuddy.app/Contents/MacOS/Electron
";
        assert!(NativePlatformHost::parse_macos_ps_has_proc(
            ps_main, "Qoder CN"
        ));
        // Electron 打包客户端的 argv[0] 不是应用名，但 bundle 路径可命中
        assert!(NativePlatformHost::parse_macos_ps_has_proc(
            ps_main, "Electron"
        ));
        assert!(!NativePlatformHost::parse_macos_ps_has_proc(
            ps_main, "Trae CN"
        ));

        let helper_only = "301 /Applications/Qoder CN.app/Contents/MacOS/Qoder CN /Applications/Qoder CN.app/Contents/Resources/native-messaging-host/qoder-app-host.cjs\n";
        assert!(
            !NativePlatformHost::parse_macos_ps_has_proc(helper_only, "Qoder CN"),
            "仅剩 Native Messaging Host 时批量探测也必须判为未运行"
        );
    }

    /// 端到端：本机若真的跑着 WorkBuddy，必须判定为运行中。
    ///
    /// 这条断言直接覆盖用户遇到的现场：客户端明明在运行，
    /// 却被判为未运行 → 切号跳过优雅关闭 → 拉起后存活确认必然超时。
    #[test]
    fn detection_reports_running_for_live_electron_client() {
        let ps_out = std::process::Command::new("ps")
            .args(["-axo", "command="])
            .output();
        let Ok(o) = ps_out else { return };
        let s = String::from_utf8_lossy(&o.stdout);
        if s.lines()
            .any(|l| l.contains("/WorkBuddy.app/Contents/MacOS/"))
        {
            let host = NativePlatformHost;
            assert!(
                host.is_client_running("workbuddy").expect("检测不应失败"),
                "WorkBuddy 正在运行时必须判定为运行中"
            );
        }
    }

    /// 端到端：真实探测本机 Qoder 主进程。
    ///
    /// 该断言只验证「不 panic 且结果稳定」，因为 CI 环境未必安装 Qoder；
    /// 关键在于当仅有 Native Messaging Host 存活时必须返回 false。
    /// 取本机全部命令行：`ps` 不可用（沙箱 / TCC 拒绝）时退回 `pgrep -fl`，
    /// 让这条实机回归在受限环境里也真正执行，而不是静默跳过。
    fn local_command_lines() -> Option<String> {
        if let Ok(out) = std::process::Command::new("ps")
            .args(["-axo", "command="])
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            if !text.trim().is_empty() {
                return Some(text);
            }
        }
        let out = std::process::Command::new("pgrep")
            .args(["-fl", "."])
            .output()
            .ok()?;
        if out.status.success() {
            Some(String::from_utf8_lossy(&out.stdout).to_string())
        } else {
            None
        }
    }

    /// 去掉 `ps`/`pgrep` 输出的 pid 前缀，得到纯命令行。
    fn strip_pid(line: &str) -> &str {
        let line = line.trim();
        match line.split_once(char::is_whitespace) {
            Some((head, rest)) if head.chars().all(|c| c.is_ascii_digit()) => rest.trim(),
            _ => line,
        }
    }

    /// 实机回归：本机只剩 Chrome 扩展的 Native Messaging Host、没有 Qoder 主进程时，
    /// **单账号与批量两条探测路径**都必须判为未运行（批量路径曾误报「运行中」）。
    #[test]
    fn detection_does_not_report_running_for_helper_only_state() {
        let Some(lines) = local_command_lines() else {
            return; // 连 pgrep 都不可用，跳过
        };
        if !lines.contains("native-messaging-host") {
            return; // 本机没有该扩展宿主，无法构造场景
        }
        let has_real_main = lines.lines().map(strip_pid).any(|cmd| {
            cmd.starts_with("/Applications/Qoder CN.app/Contents/MacOS/Qoder CN")
                && !cmd.contains("native-messaging-host")
                && !cmd.contains("--type=")
        });
        if has_real_main {
            return; // 客户端确实在运行，不适用
        }

        let host = NativePlatformHost;
        let single = host
            .is_client_running("qoder_cn")
            .expect("单账号探测不应报错");
        assert!(!single, "仅剩 Native Messaging Host 时不得判定为运行中");

        let batch = host
            .running_client_states(&["qoder_cn".to_string()])
            .expect("批量探测不应报错");
        assert_eq!(
            batch.get("qoder_cn"),
            Some(&RunningState::Stopped),
            "批量快照与单账号探测结论必须一致"
        );
    }
}

/// 跨平台尽力投递原生 OS 系统通知（零新增 crate，参数严格走 argv/环境变量防止脚本注入）。
#[allow(unused_variables)]
pub fn send_os_notification(title: &str, body: &str) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    const MAX_CONCURRENT_NOTIFICATIONS: usize = 4;
    static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

    loop {
        let cur = IN_FLIGHT.load(Ordering::Relaxed);
        if cur >= MAX_CONCURRENT_NOTIFICATIONS {
            return;
        }
        if IN_FLIGHT
            .compare_exchange_weak(cur, cur + 1, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            break;
        }
    }

    struct NotifyGuard;
    impl Drop for NotifyGuard {
        fn drop(&mut self) {
            IN_FLIGHT.fetch_sub(1, Ordering::Relaxed);
        }
    }

    let title = title.to_string();
    let body = body.to_string();
    std::thread::spawn(move || {
        let _guard = NotifyGuard;
        #[cfg(target_os = "macos")]
        {
            let mut cmd = Command::new("osascript");
            cmd.args([
                "-e",
                "on run argv",
                "-e",
                "display notification (item 2 of argv) with title (item 1 of argv)",
                "-e",
                "end run",
                "--",
                &title,
                &body,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
            let _ = run_command_with_timeout(cmd, Duration::from_secs(5));
        }
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            // 未在开始菜单注册 AppUserModelID 的 unpackaged 进程调用 WinRT Toast 可能抛错或
            // 静默不显示；失败时退回 NotifyIcon 气泡，至少保证提醒可见（不静默丢通知）。
            let script = r#"
$title = $env:QWITCH_NOTIFY_TITLE
$body = $env:QWITCH_NOTIFY_BODY
$shown = $false
try {
  [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
  [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] | Out-Null
  $t = [System.Security.SecurityElement]::Escape($title)
  $b = [System.Security.SecurityElement]::Escape($body)
  $xml = New-Object Windows.Data.Xml.Dom.XmlDocument
  $xml.LoadXml("<toast><visual><binding template='ToastGeneric'><text>$t</text><text>$b</text></binding></visual></toast>")
  $toast = [Windows.UI.Notifications.ToastNotification]::new($xml)
  [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('Qwitch').Show($toast)
  $shown = $true
} catch { }
if (-not $shown) {
  try {
    Add-Type -AssemblyName System.Windows.Forms
    Add-Type -AssemblyName System.Drawing
    $icon = New-Object System.Windows.Forms.NotifyIcon
    $icon.Icon = [System.Drawing.SystemIcons]::Information
    $icon.Visible = $true
    $icon.ShowBalloonTip(6000, $title, $body, [System.Windows.Forms.ToolTipIcon]::Info)
    Start-Sleep -Milliseconds 6500
    $icon.Visible = $false
    $icon.Dispose()
  } catch { }
}
"#;
            let mut cmd = Command::new("powershell");
            cmd.args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", script])
                .env("QWITCH_NOTIFY_TITLE", &title)
                .env("QWITCH_NOTIFY_BODY", &body)
                .creation_flags(CREATE_NO_WINDOW)
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let _ = run_command_with_timeout(cmd, Duration::from_secs(15));
        }
    });
}
