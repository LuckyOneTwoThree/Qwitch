//! 原生层轻量本地化：托盘菜单、托盘 tooltip 与插件信任对话框。
//!
//! 前端词典集中在 `src/i18n/locales`；这里只维护无法由 WebView 渲染的
//! 原生 UI 文案，避免为了几个字符串引入完整的 i18n 运行时。
//!
//! 语言解析规则与前端 `resolveLocale` 保持一致：
//! - 显式 `zh-CN` / `zh-TW` / `en` 直接生效；
//! - `system`（或未知值）先读平台区域设置，再读 POSIX 环境变量；
//! - `zh-TW` / `zh-HK` / `zh-MO` / `zh-Hant*` -> 繁中，其余 `zh*` -> 简中，其他 -> 英文。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedLocale {
    ZhCn,
    ZhTw,
    En,
}

impl ResolvedLocale {
    pub fn tag(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::ZhTw => "zh-TW",
            Self::En => "en",
        }
    }
}

/// 将任意 BCP-47 / POSIX locale 标签归一化为三语之一。
///
/// 容忍 `zh_TW.UTF-8`、`zh-Hant-TW`、`en_US@modifier` 等常见形式。
pub fn resolve_locale_tag(tag: &str) -> ResolvedLocale {
    let normalized = tag
        .trim()
        .split(['.', '@'])
        .next()
        .unwrap_or("")
        .replace('_', "-")
        .to_ascii_lowercase();
    if normalized.starts_with("zh-tw")
        || normalized.starts_with("zh-hk")
        || normalized.starts_with("zh-mo")
        || normalized.contains("hant")
    {
        return ResolvedLocale::ZhTw;
    }
    if normalized.starts_with("zh") {
        return ResolvedLocale::ZhCn;
    }
    if normalized.is_empty() {
        // 与前端一致：拿不到系统语言时保持简中，而不是把既有用户切成英文。
        return ResolvedLocale::ZhCn;
    }
    ResolvedLocale::En
}

pub fn resolve_locale(preference: &str) -> ResolvedLocale {
    match preference.trim() {
        "zh-CN" => ResolvedLocale::ZhCn,
        "zh-TW" => ResolvedLocale::ZhTw,
        "en" => ResolvedLocale::En,
        _ => resolve_locale_tag(&system_locale_tag()),
    }
}

fn usable_env_tag(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("c")
        || trimmed.eq_ignore_ascii_case("posix")
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn env_locale_tag() -> Option<String> {
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(value) = std::env::var(key) {
            if let Some(tag) = usable_env_tag(&value) {
                return Some(tag);
            }
        }
    }
    None
}

/// 解析 `defaults read -g AppleLanguages` 输出的首个首选语言标签。
///
/// 典型输出形如：
/// ```text
/// (
///     "en-CN",
///     "zh-Hans-CN"
/// )
/// ```
pub fn parse_apple_languages_output(raw: &str) -> Option<String> {
    for line in raw.lines() {
        let trimmed = line.trim().trim_end_matches(',');
        if trimmed.is_empty() || trimmed == "(" || trimmed == ")" {
            continue;
        }
        let unquoted = trimmed.trim_matches('"').trim();
        if let Some(tag) = usable_env_tag(unquoted) {
            return Some(tag);
        }
    }
    None
}

/// 平台区域设置。macOS 的 GUI 进程通常没有 `LANG`，
/// 因此必须优先读 `AppleLanguages`（系统首选界面语言），再回退 `AppleLocale`（地区格式）；
/// Windows 则读控制面板的 `LocaleName`。
fn platform_locale_tag() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        use std::process::Command;

        // `defaults` 在少数环境（被 MDM/安全软件挂起）会阻塞；本函数在启动路径上，
        // 无超时会让窗口永远不出现。
        let lang_cmd = {
            let mut c = Command::new("defaults");
            c.args(["read", "-g", "AppleLanguages"]);
            c
        };
        if let Ok(output) =
            crate::platform::run_command_with_timeout(lang_cmd, std::time::Duration::from_secs(5))
        {
            if output.status.success() {
                let raw = String::from_utf8_lossy(&output.stdout);
                if let Some(tag) = parse_apple_languages_output(&raw) {
                    return Some(tag);
                }
            }
        }

        let locale_cmd = {
            let mut c = Command::new("defaults");
            c.args(["read", "-g", "AppleLocale"]);
            c
        };
        let output = crate::platform::run_command_with_timeout(
            locale_cmd,
            std::time::Duration::from_secs(5),
        )
        .ok()?;
        if !output.status.success() {
            return None;
        }
        let raw = String::from_utf8_lossy(&output.stdout);
        usable_env_tag(&raw)
    }

    #[cfg(target_os = "windows")]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let key = hkcu.open_subkey("Control Panel\\International").ok()?;
        if let Ok(name) = key.get_value::<String, _>("LocaleName") {
            if let Some(tag) = usable_env_tag(&name) {
                return Some(tag);
            }
        }
        // 旧系统可能只有三位语言代码（CHS / CHT / ENU …）。
        if let Ok(lang) = key.get_value::<String, _>("sLanguage") {
            return match lang.trim().to_ascii_lowercase().as_str() {
                "cht" => Some("zh-TW".to_string()),
                "chs" => Some("zh-CN".to_string()),
                _ => Some("en".to_string()),
            };
        }
        None
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

/// 系统语言探测缓存 TTL。
///
/// macOS 上要 fork 一次 `defaults read -g AppleLanguages`，而 `get_app_settings`
/// 这类命令在每次前后端同步时都会调用 `resolve_locale`；不缓存就等于每次同步都
/// 起一个进程。系统语言几乎不会在同一会话里变，60 秒足够新鲜。
const SYSTEM_LOCALE_TTL: std::time::Duration = std::time::Duration::from_secs(60);

pub fn system_locale_tag() -> String {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<(std::time::Instant, String)>>> =
        std::sync::OnceLock::new();
    let cell = CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(guard) = cell.lock() {
        if let Some((at, ref tag)) = *guard {
            if at.elapsed() < SYSTEM_LOCALE_TTL {
                return tag.clone();
            }
        }
    }
    let tag = platform_locale_tag()
        .or_else(env_locale_tag)
        .unwrap_or_else(|| "zh-CN".to_string());
    if let Ok(mut guard) = cell.lock() {
        *guard = Some((std::time::Instant::now(), tag.clone()));
    }
    tag
}

pub struct TrayStrings {
    pub show_main: &'static str,
    pub open_agents: &'static str,
    pub toggle_capsule: &'static str,
    pub toggle_gateway: &'static str,
    pub quit: &'static str,
    pub tooltip: &'static str,
}

pub fn tray_strings(locale: ResolvedLocale) -> TrayStrings {
    match locale {
        ResolvedLocale::ZhCn => TrayStrings {
            show_main: "打开 Qwitch 主面板",
            open_agents: "Agent 接入与调度",
            toggle_capsule: "显示 / 隐藏悬浮胶囊",
            toggle_gateway: "启动 / 停止本地网关",
            quit: "退出 Qwitch",
            tooltip: "Qwitch - AI 多账号与 Agent 网关",
        },
        ResolvedLocale::ZhTw => TrayStrings {
            show_main: "開啟 Qwitch 主面板",
            open_agents: "Agent 接入與排程",
            toggle_capsule: "顯示 / 隱藏懸浮膠囊",
            toggle_gateway: "啟動 / 停止本機閘道",
            quit: "結束 Qwitch",
            tooltip: "Qwitch - AI 多帳號與 Agent 閘道",
        },
        ResolvedLocale::En => TrayStrings {
            show_main: "Open Qwitch",
            open_agents: "Agent Integrations",
            toggle_capsule: "Show / Hide Floating Capsule",
            toggle_gateway: "Start / Stop Local Gateway",
            quit: "Quit Qwitch",
            tooltip: "Qwitch - AI Accounts & Agent Gateway",
        },
    }
}

/// 低额度原生通知文案（避免在业务模块硬编码中文）。
pub fn cockpit_low_quota_notification(
    locale: ResolvedLocale,
    account_label: &str,
    quota_text: &str,
    bucket_label: Option<&str>,
    recommended_label: Option<&str>,
) -> (String, String) {
    let bucket_part = bucket_label
        .filter(|s| !s.trim().is_empty())
        .map(|b| format!(" [{b}]"))
        .unwrap_or_default();
    match locale {
        ResolvedLocale::ZhCn => {
            let title = "Qwitch 低额度提醒".to_string();
            let rec = recommended_label
                .map(|r| format!("；可一键切到同模型备用出口 {r}"))
                .unwrap_or_default();
            (
                title,
                format!("{account_label}{bucket_part} 剩余 {quota_text}{rec}"),
            )
        }
        ResolvedLocale::ZhTw => {
            let title = "Qwitch 低額度提醒".to_string();
            let rec = recommended_label
                .map(|r| format!("；可一鍵切到同模型備用出口 {r}"))
                .unwrap_or_default();
            (
                title,
                format!("{account_label}{bucket_part} 剩餘 {quota_text}{rec}"),
            )
        }
        ResolvedLocale::En => {
            let title = "Qwitch Low Quota Alert".to_string();
            let rec = recommended_label
                .map(|r| format!("; switch to backup {r} (same model)"))
                .unwrap_or_default();
            (
                title,
                format!("{account_label}{bucket_part} has {quota_text} left{rec}"),
            )
        }
    }
}

/// 恢复回切原生通知文案。
pub fn cockpit_recovery_notification(
    locale: ResolvedLocale,
    previous_label: &str,
    model_id: &str,
    reason: &str,
) -> (String, String) {
    match locale {
        ResolvedLocale::ZhCn => {
            let title = "Qwitch 原账号已恢复".to_string();
            let body = if reason == "window_elapsed" {
                format!("{previous_label}（{model_id}）配额窗口已过重置时间，可刷新并切回")
            } else {
                format!("{previous_label}（{model_id}）已恢复可用，可一键切回")
            };
            (title, body)
        }
        ResolvedLocale::ZhTw => {
            let title = "Qwitch 原帳號已恢復".to_string();
            let body = if reason == "window_elapsed" {
                format!("{previous_label}（{model_id}）配額視窗已過重設時間，可重新整理並切回")
            } else {
                format!("{previous_label}（{model_id}）已恢復可用，可一鍵切回")
            };
            (title, body)
        }
        ResolvedLocale::En => {
            let title = "Qwitch Account Recovered".to_string();
            let body = if reason == "window_elapsed" {
                format!(
                    "{previous_label} ({model_id}) reset window elapsed; refresh and switch back"
                )
            } else {
                format!("{previous_label} ({model_id}) is available again; ready to switch back")
            };
            (title, body)
        }
    }
}

/// 连续上游故障原生通知文案。
pub fn cockpit_error_notification(
    locale: ResolvedLocale,
    account_label: &str,
    failure_count: u32,
    recommended_label: Option<&str>,
) -> (String, String) {
    match locale {
        ResolvedLocale::ZhCn => {
            let rec = recommended_label
                .map(|r| format!("；建议切到备用出口 {r}"))
                .unwrap_or_default();
            (
                "Qwitch 上游连续异常".to_string(),
                format!("{account_label} 已连续失败 {failure_count} 次{rec}"),
            )
        }
        ResolvedLocale::ZhTw => {
            let rec = recommended_label
                .map(|r| format!("；建議切到備用出口 {r}"))
                .unwrap_or_default();
            (
                "Qwitch 上游連續異常".to_string(),
                format!("{account_label} 已連續失敗 {failure_count} 次{rec}"),
            )
        }
        ResolvedLocale::En => {
            let rec = recommended_label
                .map(|r| format!("; consider switching to {r}"))
                .unwrap_or_default();
            (
                "Qwitch Upstream Failures".to_string(),
                format!("{account_label} failed {failure_count} times in a row{rec}"),
            )
        }
    }
}

/// 插件信任确认对话框的标题与正文。
pub fn plugin_trust_dialog(
    locale: ResolvedLocale,
    already_trusted: bool,
    display: &str,
    adapter_id: &str,
    entry_summary: &str,
    hash_preview: &str,
) -> (String, String) {
    match locale {
        ResolvedLocale::ZhCn => {
            let title = if already_trusted {
                "确认重新信任已变更的外部插件"
            } else {
                "确认信任外部插件"
            };
            let detail = if already_trusted {
                format!(
                    "插件：{display}\nID：{adapter_id}\n入口：{entry_summary}\n内容校验：{hash_preview}…\n\n\
                     检测到该插件的内容哈希已发生变更（或尚未固定校验哈希）。\
                     重新信任后，系统将固定新的内容哈希，并在随 Qwitch 启动时允许其读取本机客户端凭据与当前用户目录下的文件。\n\n\
                     仅在你确认该变更是安全升级或来源可信时继续。"
                )
            } else {
                format!(
                    "插件：{display}\nID：{adapter_id}\n入口：{entry_summary}\n内容校验：{hash_preview}…\n\n\
                     信任后，该插件将随 Qwitch 启动并被授予访问本机客户端凭据的能力，\
                     可读取当前用户目录下的文件。\n\n\
                     仅在你确认该插件来源可信时继续。"
                )
            };
            (title.to_string(), detail)
        }
        ResolvedLocale::ZhTw => {
            let title = if already_trusted {
                "確認重新信任已變更的外部外掛"
            } else {
                "確認信任外部外掛"
            };
            let detail = if already_trusted {
                format!(
                    "外掛：{display}\nID：{adapter_id}\n入口：{entry_summary}\n內容校驗：{hash_preview}…\n\n\
                     偵測到此外掛的內容雜湊已變更（或尚未固定校驗雜湊）。\
                     重新信任後，系統將固定新的內容雜湊，並在 Qwitch 啟動時允許其讀取本機客戶端憑證與目前使用者目錄下的檔案。\n\n\
                     僅在你確認此變更為安全升級或來源可信時繼續。"
                )
            } else {
                format!(
                    "外掛：{display}\nID：{adapter_id}\n入口：{entry_summary}\n內容校驗：{hash_preview}…\n\n\
                     信任後，此外掛將隨 Qwitch 啟動並被授予存取本機客戶端憑證的能力，\
                     可讀取目前使用者目錄下的檔案。\n\n\
                     僅在你確認此外掛來源可信時繼續。"
                )
            };
            (title.to_string(), detail)
        }
        ResolvedLocale::En => {
            let title = if already_trusted {
                "Re-trust changed external plugin"
            } else {
                "Trust external plugin"
            };
            let detail = if already_trusted {
                format!(
                    "Plugin: {display}\nID: {adapter_id}\nEntry: {entry_summary}\nContent hash: {hash_preview}…\n\n\
                     The content hash of this plugin has changed (or was not pinned yet). \
                     Re-trusting pins the new hash and allows the plugin to read local client credentials and files under your home directory when Qwitch starts.\n\n\
                     Continue only if you trust this change (for example, a verified upgrade)."
                )
            } else {
                format!(
                    "Plugin: {display}\nID: {adapter_id}\nEntry: {entry_summary}\nContent hash: {hash_preview}…\n\n\
                     After trusting, this plugin will start with Qwitch and be granted access to local client credentials \
                     and files under your home directory.\n\n\
                     Continue only if you trust the source of this plugin."
                )
            };
            (title.to_string(), detail)
        }
    }
}

pub fn plugin_trust_cancelled(locale: ResolvedLocale) -> &'static str {
    match locale {
        ResolvedLocale::ZhCn => "已取消：未授予该插件的信任",
        ResolvedLocale::ZhTw => "已取消：未授予此外掛的信任",
        ResolvedLocale::En => "Cancelled: plugin trust was not granted",
    }
}

/// 自定义客户端路径信任确认对话框的标题与正文。
pub fn client_path_trust_dialog(
    locale: ResolvedLocale,
    display: &str,
    canonical_path: &str,
    hash_preview: &str,
) -> (String, String) {
    match locale {
        ResolvedLocale::ZhCn => (
            "确认信任自定义客户端路径".to_string(),
            format!(
                "客户端：{display}\n路径：{canonical_path}\n文件校验：{hash_preview}…\n\n\
                 该路径不在默认安装位置内。确认后，Qwitch 将在冷切、重启客户端时启动该文件。\n\n\
                 仅在你确认该文件来源可信、且所在目录未被他人可写时继续。"
            ),
        ),
        ResolvedLocale::ZhTw => (
            "確認信任自訂用戶端路徑".to_string(),
            format!(
                "用戶端：{display}\n路徑：{canonical_path}\n檔案校驗：{hash_preview}…\n\n\
                 此路徑不在預設安裝位置內。確認後，Qwitch 將在冷切、重新啟動用戶端時啟動該檔案。\n\n\
                 僅在你確認該檔案來源可信、且所在目錄未被他人可寫時繼續。"
            ),
        ),
        ResolvedLocale::En => (
            "Trust custom client path".to_string(),
            format!(
                "Client: {display}\nPath: {canonical_path}\nFile checksum: {hash_preview}…\n\n\
                 This path is outside the default install locations. After you confirm, Qwitch will launch this file when switching or restarting the client.\n\n\
                 Continue only if you trust this file and the directory is not writable by other users."
            ),
        ),
    }
}

pub fn client_path_trust_cancelled(locale: ResolvedLocale) -> &'static str {
    match locale {
        ResolvedLocale::ZhCn => "已取消：未信任该客户端路径",
        ResolvedLocale::ZhTw => "已取消：未信任該用戶端路徑",
        ResolvedLocale::En => "Cancelled: client path trust was not granted",
    }
}

/// 外部插件安装/覆盖确认对话框的标题与正文。
#[allow(clippy::too_many_arguments)]
pub fn plugin_install_dialog(
    locale: ResolvedLocale,
    overrides_builtin: bool,
    name: &str,
    id: &str,
    version: &str,
    kind: &str,
    transport: &str,
    hash_preview: &str,
    entry_command: Option<&str>,
    base_url: Option<&str>,
    unknown_fields: &[String],
) -> (String, String) {
    // 入口命令与 base_url 是这份插件「真正会执行什么 / 会把凭据发到哪里」的直接证据，
    // 确认框必须列出来，否则用户只能凭名字判断来源可信度。
    //
    // 标签必须随 locale 走：这两行原本硬编码简体中文，语义是「安全证据」，
    // 繁体/英文界面里混入简体标签反而降低可信度提示的作用。
    let (cmd_label, url_label, sep) = match locale {
        ResolvedLocale::ZhCn => ("入口命令", "上游地址", "："),
        ResolvedLocale::ZhTw => ("入口指令", "上游位址", "："),
        ResolvedLocale::En => ("Entry command", "Base URL", ": "),
    };
    let extra = {
        let mut s = String::new();
        if let Some(cmd) = entry_command.filter(|c| !c.trim().is_empty()) {
            s.push_str(&format!("{cmd_label}{sep}{cmd}\n"));
        }
        if let Some(url) = base_url.filter(|u| !u.trim().is_empty()) {
            s.push_str(&format!("{url_label}{sep}{url}\n"));
        }
        s
    };
    match locale {
        ResolvedLocale::ZhCn => {
            let title = if overrides_builtin {
                "确认安装并覆盖官方内置插件"
            } else {
                "确认安装外部插件"
            };
            let override_notice = if overrides_builtin {
                "\n⚠️ 注意：该插件 ID 与 Qwitch 内置默认插件相同，安装后将覆盖官方内置实现（卸载后可恢复）。\n"
            } else {
                ""
            };
            let unknown_notice = if unknown_fields.is_empty() {
                String::new()
            } else {
                format!(
                    "\n⚠️ 注意：清单含未识别字段（将按未知字段忽略，可能是拼写错误）：{}\n",
                    unknown_fields.join(", ")
                )
            };
            let detail = format!(
                "插件名称：{name}\n插件 ID：{id}\n版本：{version}\n类型：{kind} / {transport}\n{extra}SHA-256 指纹：{hash_preview}…{override_notice}{unknown_notice}\n\n仅在你确认该插件来源可信时继续安装。"
            );
            (title.to_string(), detail)
        }
        ResolvedLocale::ZhTw => {
            let title = if overrides_builtin {
                "確認安裝並覆蓋官方內建外掛"
            } else {
                "確認安裝外部外掛"
            };
            let override_notice = if overrides_builtin {
                "\n⚠️ 注意：此外掛 ID 與 Qwitch 內建預設外掛相同，安裝後將覆蓋官方內建實作（解除安裝後可恢復）。\n"
            } else {
                ""
            };
            let unknown_notice = if unknown_fields.is_empty() {
                String::new()
            } else {
                format!(
                    "\n⚠️ 注意：清單含未識別欄位（將按未知欄位忽略，可能是拼寫錯誤）：{}\n",
                    unknown_fields.join(", ")
                )
            };
            let detail = format!(
                "外掛名稱：{name}\n外掛 ID：{id}\n版本：{version}\n類型：{kind} / {transport}\n{extra}SHA-256 指紋：{hash_preview}…{override_notice}{unknown_notice}\n\n僅在你確認此外掛來源可信時繼續安裝。"
            );
            (title.to_string(), detail)
        }
        ResolvedLocale::En => {
            let title = if overrides_builtin {
                "Install and override built-in plugin"
            } else {
                "Install external plugin"
            };
            let override_notice = if overrides_builtin {
                "\nWarning: This plugin ID matches a built-in Qwitch plugin and will override it until uninstalled.\n"
            } else {
                ""
            };
            let unknown_notice = if unknown_fields.is_empty() {
                String::new()
            } else {
                format!(
                    "\nWarning: The manifest contains unrecognized fields (ignored as unknown fields; possibly typos): {}\n",
                    unknown_fields.join(", ")
                )
            };
            let detail = format!(
                "Plugin: {name}\nID: {id}\nVersion: {version}\nType: {kind} / {transport}\n{extra}SHA-256: {hash_preview}…{override_notice}{unknown_notice}\n\nContinue only if you trust the source of this plugin."
            );
            (title.to_string(), detail)
        }
    }
}

pub fn plugin_install_cancelled(locale: ResolvedLocale) -> &'static str {
    match locale {
        ResolvedLocale::ZhCn => "已取消安装外部插件",
        ResolvedLocale::ZhTw => "已取消安裝外部外掛",
        ResolvedLocale::En => "Cancelled external plugin installation",
    }
}

pub fn file_dialog_filter_plugin(locale: ResolvedLocale) -> &'static str {
    match locale {
        ResolvedLocale::ZhCn => "插件包或文件",
        ResolvedLocale::ZhTw => "外掛套件或檔案",
        ResolvedLocale::En => "Plugin package or file",
    }
}

pub fn file_dialog_filter_trae_export(locale: ResolvedLocale) -> &'static str {
    match locale {
        ResolvedLocale::ZhCn => "Trae CN 导出包",
        ResolvedLocale::ZhTw => "Trae CN 匯出套件",
        ResolvedLocale::En => "Trae CN export archive",
    }
}

pub fn startup_security_warning_dialog(locale: ResolvedLocale, detail: &str) -> (String, String) {
    match locale {
        ResolvedLocale::ZhCn => (
            "Qwitch 安全升级未完全生效".to_string(),
            format!(
                "以下安全升级未能完成，应用仍可正常使用，但对应防护处于降级状态：\n\n{detail}"
            ),
        ),
        ResolvedLocale::ZhTw => (
            "Qwitch 安全升級未完全生效".to_string(),
            format!(
                "以下安全升級未能完成，應用程式仍可正常使用，但對應防護處於降級狀態：\n\n{detail}"
            ),
        ),
        ResolvedLocale::En => (
            "Qwitch security upgrade incomplete".to_string(),
            format!(
                "The following security upgrade could not be completed. Qwitch can still run, but the corresponding protection is degraded:\n\n{detail}"
            ),
        ),
    }
}

fn pick_locale(locale: ResolvedLocale, zh: &str, tw: &str, en: &str) -> String {
    match locale {
        ResolvedLocale::ZhCn => zh,
        ResolvedLocale::ZhTw => tw,
        ResolvedLocale::En => en,
    }
    .to_string()
}

fn localize_startup_error(locale: ResolvedLocale, err: &str) -> String {
    let (code, detail) = match err.split_once('|') {
        Some((c, d)) => (c.trim(), d.trim()),
        None => (err.trim(), ""),
    };
    match code {
        "ERR_PLATFORM_MASTER_KEY_FINGERPRINT_CONFLICT" => pick_locale(
            locale,
            "检测到主密钥可以解密数据库凭据，但与本地 key_id 指纹文件冲突（可能是部分备份恢复遗留了旧 key_id）。已保留全部密钥与数据文件并拒绝启动，请核对后清理错误的 key_id 或恢复一致的备份。",
            "偵測到主金鑰可以解密資料庫憑證，但與本機 key_id 指紋檔案衝突（可能是部分備份還原遺留了舊 key_id）。已保留全部金鑰與資料檔案並拒絕啟動，請核對後清理錯誤的 key_id 或還原一致的備份。",
            "The master key can decrypt database credentials but conflicts with the local key_id fingerprint file (a partial backup restore may have left an old key_id). All keys and data files were preserved and startup was refused; verify and remove the wrong key_id or restore a consistent backup.",
        ),
        "ERR_PLATFORM_MASTER_KEY_SAMPLE_DECRYPT_FAILED" => pick_locale(
            locale,
            "检测到 key_id 指纹与候选主密钥匹配，但无法解密数据库中的抽样凭据（数据库可能与密钥备份来自不同时期或凭据已损坏）。已保留全部文件并拒绝启动，请恢复对应时期的钥匙串条目或 master.key 备份。",
            "偵測到 key_id 指紋與候選主金鑰相符，但無法解密資料庫中的抽樣憑證（資料庫可能與金鑰備份來自不同時期或憑證已損壞）。已保留全部檔案並拒絕啟動，請還原對應時期的鑰匙圈項目或 master.key 備份。",
            "The key_id fingerprint matches a candidate master key, but the sampled database credentials cannot be decrypted (the database and key backup may be from different periods, or the credentials are corrupted). All files were preserved and startup was refused; restore the keychain entry or master.key backup from the matching period.",
        ),
        "ERR_PLATFORM_MASTER_KEY_MISSING" => pick_locale(
            locale,
            "检测到已有 Qwitch 加密数据，但没有可验证匹配的主密钥（系统钥匙串、历史钥匙串及 master.key 均缺失或与数据库不匹配）。已保留全部现有密钥文件并拒绝启动，请恢复正确的钥匙串条目或 master.key 备份后重试。",
            "偵測到已有 Qwitch 加密資料，但沒有可驗證相符的主金鑰（系統鑰匙圈、歷史鑰匙圈及 master.key 均缺失或與資料庫不符）。已保留全部現有金鑰檔案並拒絕啟動，請還原正確的鑰匙圈項目或 master.key 備份後重試。",
            "Existing encrypted Qwitch data was found, but no verifiable matching master key is available (the system keychain, legacy keychain, and master.key are all missing or do not match the database). All existing key files were preserved and startup was refused; restore the correct keychain entry or master.key backup and try again.",
        ),
        "ERR_PLATFORM_MASTER_KEY_PERSIST_FAILED" => pick_locale(
            locale,
            "无法持久化主密钥到钥匙串或数据目录",
            "無法持久化主金鑰到鑰匙圈或資料目錄",
            "Could not persist the master key to the keychain or data directory",
        ),
        "ERR_STORAGE_SCHEMA_TOO_NEW" => match locale {
            ResolvedLocale::ZhCn => format!(
                "数据库由更高版本的 Qwitch 创建（schema v{detail}）。已保留全部数据文件且未做任何修改，请升级应用后再打开。"
            ),
            ResolvedLocale::ZhTw => format!(
                "資料庫由更高版本的 Qwitch 建立（schema v{detail}）。已保留全部資料檔案且未做任何修改，請升級應用程式後再開啟。"
            ),
            ResolvedLocale::En => format!(
                "Database was created by a newer Qwitch (schema v{detail}). All data files were preserved untouched; upgrade the app before opening it."
            ),
        },
        "ERR_STORAGE_KEY_FINGERPRINT_WRITE_FAILED" => match locale {
            ResolvedLocale::ZhCn => format!("写入密钥指纹临时文件失败: {detail}"),
            ResolvedLocale::ZhTw => format!("寫入金鑰指紋暫存檔案失敗: {detail}"),
            ResolvedLocale::En => format!("Failed to write the key fingerprint temp file: {detail}"),
        },
        "ERR_STORAGE_KEY_FINGERPRINT_REPLACE_FAILED" => match locale {
            ResolvedLocale::ZhCn => format!("替换密钥指纹文件失败：{detail}"),
            ResolvedLocale::ZhTw => format!("替換密鑰指紋檔案失敗：{detail}"),
            ResolvedLocale::En => format!("Failed to replace the key fingerprint file: {detail}"),
        },
        "ERR_STORAGE_KEY_FINGERPRINT_DECRYPT_MISMATCH" => match locale {
            ResolvedLocale::ZhCn => format!(
                "key_id 指纹匹配但当前主密钥无法解密任何抽样账号凭据（指纹与数据不一致）。已拒绝启动，请检查 {detail}/key_id、{detail}/master.key 或系统钥匙串后恢复完整备份。"
            ),
            ResolvedLocale::ZhTw => format!(
                "key_id 指紋相符但目前主金鑰無法解密任何抽樣帳號憑證（指紋與資料不符）。已拒絕啟動，請檢查 {detail}/key_id、{detail}/master.key 或系統鑰匙圈後還原完整備份。"
            ),
            ResolvedLocale::En => format!(
                "The key_id fingerprint matches, but the current master key cannot decrypt any sampled account credentials (fingerprint and data disagree). Startup was refused; check {detail}/key_id, {detail}/master.key, or the system keychain and restore a complete backup."
            ),
        },
        "ERR_STORAGE_KEY_FINGERPRINT_CONFLICT" => match locale {
            ResolvedLocale::ZhCn => format!(
                "当前主密钥可以解密既有凭据，但与本地指纹文件冲突：{detail}/key_id。已拒绝启动；若刚从备份重建数据库且确认主密钥正确，请清理该 key_id 文件后重试。"
            ),
            ResolvedLocale::ZhTw => format!(
                "目前主金鑰可以解密既有憑證，但與本機指紋檔案衝突：{detail}/key_id。已拒絕啟動；若剛從備份重建資料庫且確認主金鑰正確，請清理該 key_id 檔案後重試。"
            ),
            ResolvedLocale::En => format!(
                "The current master key can decrypt existing credentials but conflicts with the local fingerprint file: {detail}/key_id. Startup was refused; if the database was just rebuilt from a backup and the master key is confirmed correct, remove that key_id file and try again."
            ),
        },
        "ERR_STORAGE_MASTER_KEY_MISMATCH" => match locale {
            ResolvedLocale::ZhCn => format!(
                "主密钥与本地密钥指纹 (key_id) 及数据库凭据均不匹配。已拒绝启动，请从系统钥匙串或 {detail}/master.key 备份恢复原密钥。"
            ),
            ResolvedLocale::ZhTw => format!(
                "主金鑰與本機金鑰指紋 (key_id) 及資料庫憑證均不符。已拒絕啟動，請從系統鑰匙圈或 {detail}/master.key 備份還原原金鑰。"
            ),
            ResolvedLocale::En => format!(
                "The master key matches neither the local key fingerprint (key_id) nor the database credentials. Startup was refused; restore the original key from the system keychain or the {detail}/master.key backup."
            ),
        },
        "ERR_STORAGE_MASTER_KEY_NO_FINGERPRINT" => match locale {
            ResolvedLocale::ZhCn => format!(
                "主密钥无法解密既有账号凭据且缺少密钥指纹记录。已拒绝启动，请恢复原系统钥匙串条目或 {detail}/master.key 备份。"
            ),
            ResolvedLocale::ZhTw => format!(
                "主金鑰無法解密既有帳號憑證且缺少金鑰指紋記錄。已拒絕啟動，請還原原系統鑰匙圈項目或 {detail}/master.key 備份。"
            ),
            ResolvedLocale::En => format!(
                "The master key cannot decrypt existing account credentials and no key fingerprint record exists. Startup was refused; restore the original system keychain entry or the {detail}/master.key backup."
            ),
        },
        _ => err.to_string(),
    }
}

pub fn startup_fatal_dialog(locale: ResolvedLocale, err: &str, is_macos: bool) -> (String, String) {
    let err = localize_startup_error(locale, err);
    match (locale, is_macos) {
        (ResolvedLocale::ZhCn, true) => (
            "Qwitch 启动失败".to_string(),
            format!(
                "{err}\n\n若你在覆盖升级 Qwitch.app 后看到过 macOS 钥匙串授权弹窗（例如 dev.qwitch.app），请重新打开 Qwitch 并点击「始终允许」；若误点了拒绝，也可在系统「钥匙串访问」中授权 Qwitch 或恢复 master.key 备份。数据目录中的密钥文件与数据库均已被保留。"
            ),
        ),
        (ResolvedLocale::ZhCn, false) => (
            "Qwitch 启动失败".to_string(),
            format!(
                "{err}\n\n若为密钥相关错误，请恢复正确的系统钥匙串条目或 master.key 备份后重试；数据目录中的密钥文件与数据库均已被保留。"
            ),
        ),
        (ResolvedLocale::ZhTw, true) => (
            "Qwitch 啟動失敗".to_string(),
            format!(
                "{err}\n\n若你在覆蓋升級 Qwitch.app 後看過 macOS 鑰匙圈授權彈窗（例如 dev.qwitch.app），請重新開啟 Qwitch 並點擊「永遠允許」；若誤點拒絕，也可在系統「鑰匙圈存取」中授權 Qwitch 或還原 master.key 備份。資料目錄中的金鑰檔案與資料庫均已保留。"
            ),
        ),
        (ResolvedLocale::ZhTw, false) => (
            "Qwitch 啟動失敗".to_string(),
            format!(
                "{err}\n\n若為金鑰相關錯誤，請還原正確的系統憑證項目或 master.key 備份後重試；資料目錄中的金鑰檔案與資料庫均已保留。"
            ),
        ),
        (ResolvedLocale::En, true) => (
            "Qwitch failed to start".to_string(),
            format!(
                "{err}\n\nIf you saw a macOS Keychain prompt after upgrading Qwitch.app (e.g. dev.qwitch.app), reopen Qwitch and choose \"Always Allow\"; if you clicked Deny, authorize Qwitch in Keychain Access or restore your master.key backup. Your key files and database in the data directory have been preserved."
            ),
        ),
        (ResolvedLocale::En, false) => (
            "Qwitch failed to start".to_string(),
            format!(
                "{err}\n\nIf this is a key-related error, restore the system credential entry or master.key backup and retry. Your key files and database in the data directory have been preserved."
            ),
        ),
    }
}

pub fn localize_launch_at_login_warning(
    locale: ResolvedLocale,
    warning: Option<String>,
) -> Option<String> {
    let raw = warning?;
    let code = raw.split('|').next().unwrap_or(&raw).trim();
    let translated = match code {
        "ERR_PLATFORM_AUTOSTART_DEV_MODE_HINT" => pick_locale(
            locale,
            "当前为开发模式运行，开机自启仅对打包后的 Qwitch.app 生效。",
            "目前為開發模式執行，開機自動啟動僅對打包後的 Qwitch.app 生效。",
            "Running in development mode; launch at login only applies to the packaged Qwitch.app.",
        ),
        "ERR_PLATFORM_MACOS_AUTOSTART_MISSING" => pick_locale(
            locale,
            "未找到 macOS 开机自启配置（LaunchAgents），建议关闭后重新开启此开关。",
            "找不到 macOS 開機自啟設定（LaunchAgents），建議關閉後重新開啟此開關。",
            "macOS LaunchAgents login item not found. Try toggling Launch at Login off and on again.",
        ),
        "ERR_PLATFORM_MACOS_LOGIN_ITEM_DISABLED_HINT" => pick_locale(
            locale,
            "macOS 系统设置已禁用 Qwitch 的登录项，请前往「系统设置 → 通用 → 登录项与扩展」重新允许，或关闭后再开启此开关。",
            "macOS 系統設定已停用 Qwitch 的登入項目，請前往「系統設定 → 一般 → 登入項目與延伸功能」重新允許，或關閉後再開啟此開關。",
            "Qwitch's login item is disabled in macOS System Settings. Re-enable it in System Settings → General → Login Items & Extensions, or toggle this switch.",
        ),
        "ERR_PLATFORM_AUTOSTART_PATH_MISMATCH" => pick_locale(
            locale,
            "系统开机自启配置与当前应用路径不一致，建议关闭后重新开启此开关以更新。",
            "系統開機自啟設定與目前應用程式路徑不一致，建議關閉後重新開啟此開關以更新。",
            "The login item path does not match the current app location. Toggle Launch at Login off and on again to update it.",
        ),
        "ERR_PLATFORM_LINUX_AUTOSTART_MISSING" => pick_locale(
            locale,
            "未找到 Linux 开机自启配置（autostart），建议关闭后重新开启此开关。",
            "找不到 Linux 開機自啟設定（autostart），建議關閉後重新開啟此開關。",
            "Linux autostart entry not found. Try toggling Launch at Login off and on again.",
        ),
        _ if raw.contains("开发模式运行") => match locale {
            ResolvedLocale::ZhCn => raw.clone(),
            ResolvedLocale::ZhTw => "目前為開發模式執行，開機自動啟動僅對打包後的 Qwitch.app 生效。".to_string(),
            ResolvedLocale::En => "Running in development mode; launch at login only applies to the packaged Qwitch.app.".to_string(),
        },
        _ if raw.contains("LaunchAgents") => match locale {
            ResolvedLocale::ZhCn => raw.clone(),
            ResolvedLocale::ZhTw => "找不到 macOS 開機自啟設定（LaunchAgents），建議關閉後重新開啟此開關。".to_string(),
            ResolvedLocale::En => "macOS LaunchAgents login item not found. Try toggling Launch at Login off and on again.".to_string(),
        },
        _ if raw.contains("登录项与扩展") => match locale {
            ResolvedLocale::ZhCn => raw.clone(),
            ResolvedLocale::ZhTw => "macOS 系統設定已停用 Qwitch 的登入項目，請前往「系統設定 → 一般 → 登入項目與延伸功能」重新允許，或關閉後再開啟此開關。".to_string(),
            ResolvedLocale::En => "Qwitch's login item is disabled in macOS System Settings. Re-enable it in System Settings → General → Login Items & Extensions, or toggle this switch.".to_string(),
        },
        _ if raw.contains("当前应用路径不一致") => match locale {
            ResolvedLocale::ZhCn => raw.clone(),
            ResolvedLocale::ZhTw => "系統開機自啟設定與目前應用程式路徑不一致，建議關閉後重新開啟此開關以更新。".to_string(),
            ResolvedLocale::En => "The login item path does not match the current app location. Toggle Launch at Login off and on again to update it.".to_string(),
        },
        _ if raw.contains("autostart") => match locale {
            ResolvedLocale::ZhCn => raw.clone(),
            ResolvedLocale::ZhTw => "找不到 Linux 開機自啟設定（autostart），建議關閉後重新開啟此開關。".to_string(),
            ResolvedLocale::En => "Linux autostart entry not found. Try toggling Launch at Login off and on again.".to_string(),
        },
        _ => return Some(raw),
    };
    Some(translated)
}

/// 启动安全迁移告警的结构化形态。
///
/// 这四条告警最终由 `rfd` 原生弹窗呈现（不在 WebView 内），前端词典渲染不到，
/// 因此必须在原生层按 locale 出文案——与托盘菜单、插件信任弹窗同一套机制。
/// 早期版本把中文正文直接拼进 `detail` 透传，导致英文界面里夹着中文安全告警；
/// 安全提示读不懂就等于没提示，这里改为「结构化事实 + 按语种渲染」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationWarning {
    /// 凭据指纹加盐升级未完成，负载为底层错误原因
    CredentialSaltUpgrade(String),
    /// 凭据 AAD 绑定升级未完成，负载为底层错误原因
    CredentialAadUpgrade(String),
    /// 仍有账号停留在无 AAD 的旧格式，负载为账号数
    LegacyAadRows(usize),
    /// 历史 PII 脱敏未完成，负载为底层错误原因
    LegacyPiiRedaction(String),
    /// 启动扫描外部插件时被跳过的目录（每条为「目录名：原因」）
    ExternalPluginsSkipped(Vec<String>),
    /// 启动扫描外部插件时清单含未识别顶层字段（每条为「插件 ID：字段列表」）
    ExternalPluginsUnknownFields(Vec<String>),
}

/// 把结构化告警渲染成弹窗正文（多条之间空行分隔）。
pub fn migration_warning_detail(locale: ResolvedLocale, warnings: &[MigrationWarning]) -> String {
    warnings
        .iter()
        .map(|warning| migration_warning_line(locale, warning))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn migration_warning_line(locale: ResolvedLocale, warning: &MigrationWarning) -> String {
    match (locale, warning) {
        (ResolvedLocale::ZhCn, MigrationWarning::CredentialSaltUpgrade(e)) => {
            format!("凭据指纹加盐升级未完成：{e}")
        }
        (ResolvedLocale::ZhCn, MigrationWarning::CredentialAadUpgrade(e)) => {
            format!("凭据 AAD 绑定升级未完成：{e}")
        }
        (ResolvedLocale::ZhCn, MigrationWarning::LegacyAadRows(count)) => format!(
            "有 {count} 个账号的凭据仍为旧格式（未绑定 AAD），跨账号密文替换防护未生效；\
             建议重新导入这些账号以完成升级"
        ),
        (ResolvedLocale::ZhCn, MigrationWarning::LegacyPiiRedaction(e)) => {
            format!("历史数据脱敏未完成：{e}")
        }
        (ResolvedLocale::ZhCn, MigrationWarning::ExternalPluginsSkipped(list)) => format!(
            "有 {} 个外部插件目录在启动时被跳过（可能因 schema 版本不兼容或清单校验失败）：\n{}",
            list.len(),
            list.join("\n")
        ),
        (ResolvedLocale::ZhCn, MigrationWarning::ExternalPluginsUnknownFields(list)) => format!(
            "有 {} 个外部插件清单含未识别字段（将按未知字段忽略，可能是拼写错误）：\n{}",
            list.len(),
            list.join("\n")
        ),

        (ResolvedLocale::ZhTw, MigrationWarning::CredentialSaltUpgrade(e)) => {
            format!("憑證指紋加鹽升級未完成：{e}")
        }
        (ResolvedLocale::ZhTw, MigrationWarning::CredentialAadUpgrade(e)) => {
            format!("憑證 AAD 綁定升級未完成：{e}")
        }
        (ResolvedLocale::ZhTw, MigrationWarning::LegacyAadRows(count)) => format!(
            "有 {count} 個帳號的憑證仍為舊格式（未綁定 AAD），跨帳號密文替換防護未生效；\
             建議重新匯入這些帳號以完成升級"
        ),
        (ResolvedLocale::ZhTw, MigrationWarning::LegacyPiiRedaction(e)) => {
            format!("歷史資料脫敏未完成：{e}")
        }
        (ResolvedLocale::ZhTw, MigrationWarning::ExternalPluginsSkipped(list)) => format!(
            "有 {} 個外部外掛目錄在啟動時被跳過（可能因 schema 版本不相容或清單校驗失敗）：\n{}",
            list.len(),
            list.join("\n")
        ),
        (ResolvedLocale::ZhTw, MigrationWarning::ExternalPluginsUnknownFields(list)) => format!(
            "有 {} 個外部外掛清單含未識別欄位（將按未知欄位忽略，可能是拼寫錯誤）：\n{}",
            list.len(),
            list.join("\n")
        ),

        (ResolvedLocale::En, MigrationWarning::CredentialSaltUpgrade(e)) => {
            format!("Credential fingerprint salt upgrade did not finish: {e}")
        }
        (ResolvedLocale::En, MigrationWarning::CredentialAadUpgrade(e)) => {
            format!("Credential AAD binding upgrade did not finish: {e}")
        }
        (ResolvedLocale::En, MigrationWarning::LegacyAadRows(count)) => format!(
            "{count} account(s) still store credentials in the legacy format (AAD not bound); \
             cross-account ciphertext replacement protection is inactive. \
             Re-import these accounts to complete the upgrade"
        ),
        (ResolvedLocale::En, MigrationWarning::LegacyPiiRedaction(e)) => {
            format!("Historical data redaction did not finish: {e}")
        }
        (ResolvedLocale::En, MigrationWarning::ExternalPluginsSkipped(list)) => format!(
            "{} external plugin folder(s) were skipped on startup (possibly due to schema version mismatch or manifest validation failure):\n{}",
            list.len(),
            list.join("\n")
        ),
        (ResolvedLocale::En, MigrationWarning::ExternalPluginsUnknownFields(list)) => format!(
            "{} external plugin manifest(s) contain unrecognized fields (ignored as unknown fields; possibly typos):\n{}",
            list.len(),
            list.join("\n")
        ),
    }
}

pub fn oauth_window_title(locale: ResolvedLocale, tool_name: &str) -> String {
    match locale {
        ResolvedLocale::ZhCn => format!("Qwitch 内置授权登录 - {tool_name}"),
        ResolvedLocale::ZhTw => format!("Qwitch 內建授權登入 - {tool_name}"),
        ResolvedLocale::En => format!("Qwitch OAuth Sign-In - {tool_name}"),
    }
}

pub fn oauth_copilot_window_title(
    locale: ResolvedLocale,
    tool_name: &str,
    user_code: &str,
) -> String {
    match locale {
        ResolvedLocale::ZhCn => format!("Qwitch 内置授权登录 - {tool_name}（设备码: {user_code}）"),
        ResolvedLocale::ZhTw => format!("Qwitch 內建授權登入 - {tool_name}（裝置碼: {user_code}）"),
        ResolvedLocale::En => format!("Qwitch OAuth Sign-In - {tool_name} (Code: {user_code})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_preferences_map_directly() {
        assert_eq!(resolve_locale("zh-CN"), ResolvedLocale::ZhCn);
        assert_eq!(resolve_locale("zh-TW"), ResolvedLocale::ZhTw);
        assert_eq!(resolve_locale("en"), ResolvedLocale::En);
        // 未知值按 system 处理，不应 panic
        assert!(matches!(
            resolve_locale("not-a-locale"),
            ResolvedLocale::ZhCn | ResolvedLocale::ZhTw | ResolvedLocale::En
        ));
    }

    #[test]
    fn locale_tags_cover_traditional_and_posix_forms() {
        assert_eq!(resolve_locale_tag("zh-TW"), ResolvedLocale::ZhTw);
        assert_eq!(resolve_locale_tag("zh_HK.UTF-8"), ResolvedLocale::ZhTw);
        assert_eq!(resolve_locale_tag("zh-MO"), ResolvedLocale::ZhTw);
        assert_eq!(resolve_locale_tag("zh-Hant-TW"), ResolvedLocale::ZhTw);
        assert_eq!(resolve_locale_tag("zh-CN"), ResolvedLocale::ZhCn);
        assert_eq!(resolve_locale_tag("zh_SG.UTF-8"), ResolvedLocale::ZhCn);
        assert_eq!(resolve_locale_tag("en_US.UTF-8"), ResolvedLocale::En);
        assert_eq!(resolve_locale_tag("ja-JP"), ResolvedLocale::En);
        assert_eq!(resolve_locale_tag(""), ResolvedLocale::ZhCn);
    }

    #[test]
    fn system_locale_always_resolves_to_known_tag() {
        let tag = system_locale_tag();
        assert!(!tag.trim().is_empty());
        assert!(matches!(
            resolve_locale_tag(&tag),
            ResolvedLocale::ZhCn | ResolvedLocale::ZhTw | ResolvedLocale::En
        ));
    }

    #[test]
    fn tray_strings_are_non_empty_for_all_locales() {
        for locale in [
            ResolvedLocale::ZhCn,
            ResolvedLocale::ZhTw,
            ResolvedLocale::En,
        ] {
            let s = tray_strings(locale);
            for value in [
                s.show_main,
                s.open_agents,
                s.toggle_gateway,
                s.quit,
                s.tooltip,
            ] {
                assert!(
                    !value.trim().is_empty(),
                    "{:?} has empty tray string",
                    locale
                );
            }
            assert!(!plugin_trust_cancelled(locale).trim().is_empty());
            assert!(!client_path_trust_cancelled(locale).trim().is_empty());
        }
    }

    #[test]
    fn client_path_trust_dialog_embeds_path_and_checksum_in_every_locale() {
        for locale in [
            ResolvedLocale::ZhCn,
            ResolvedLocale::ZhTw,
            ResolvedLocale::En,
        ] {
            let (title, detail) = client_path_trust_dialog(
                locale,
                "WorkBuddy",
                r"D:\Apps\WorkBuddy\WorkBuddy.exe",
                "abcdef123456",
            );
            assert!(!title.trim().is_empty());
            assert!(detail.contains("WorkBuddy"));
            assert!(detail.contains(r"D:\Apps\WorkBuddy\WorkBuddy.exe"));
            assert!(detail.contains("abcdef123456"));
        }
    }

    #[test]
    fn migration_warnings_render_in_the_requested_locale() {
        let warnings = vec![
            MigrationWarning::CredentialSaltUpgrade("disk full".to_string()),
            MigrationWarning::LegacyAadRows(3),
            MigrationWarning::ExternalPluginsUnknownFields(vec![
                "demo_plugin: wireProtocol".to_string()
            ]),
        ];
        let detail = migration_warning_detail(ResolvedLocale::En, &warnings);
        assert!(detail.contains("disk full"));
        assert!(detail.contains("3 account(s)"));
        assert!(detail.contains("unrecognized fields"));
        assert!(detail.contains("demo_plugin: wireProtocol"));
        // 英文正文里不允许残留中文安全告警字样
        assert!(!detail.contains("未完成"));
        assert!(!detail.contains("账号"));

        let zh = migration_warning_detail(ResolvedLocale::ZhCn, &warnings);
        assert!(zh.contains("凭据指纹加盐升级未完成：disk full"));
        assert!(zh.contains("有 3 个账号"));
        assert!(zh.contains("未识别字段"));
        assert!(zh.contains("demo_plugin: wireProtocol"));

        let tw = migration_warning_detail(ResolvedLocale::ZhTw, &warnings);
        assert!(tw.contains("憑證指紋加鹽升級未完成"));
        assert!(tw.contains("個帳號"));
        assert!(tw.contains("未識別欄位"));

        // 多条之间空行分隔，且顺序保持
        assert!(zh.contains("\n\n"));
        assert!(zh.find("加盐").unwrap() < zh.find("个账号").unwrap());

        // 空列表渲染为空串（调用方据此跳过弹窗）
        assert!(migration_warning_detail(ResolvedLocale::En, &[]).is_empty());
    }

    #[test]
    fn plugin_trust_dialog_embeds_plugin_details_in_every_locale() {
        for locale in [
            ResolvedLocale::ZhCn,
            ResolvedLocale::ZhTw,
            ResolvedLocale::En,
        ] {
            for already_trusted in [false, true] {
                let (title, detail) = plugin_trust_dialog(
                    locale,
                    already_trusted,
                    "Demo Plugin (1.2.3)",
                    "demo_plugin",
                    "/usr/local/bin/demo --stdio",
                    "abcdef123456",
                );
                assert!(!title.trim().is_empty());
                assert!(detail.contains("Demo Plugin (1.2.3)"));
                assert!(detail.contains("demo_plugin"));
                assert!(detail.contains("abcdef123456"));
                if already_trusted {
                    assert!(
                        detail.contains("hash")
                            || detail.contains("雜湊")
                            || detail.contains("哈希")
                    );
                }
            }
        }
    }

    #[test]
    fn apple_languages_plist_parses_first_usable_tag() {
        let raw = "(\n    \"en-CN\",\n    \"zh-Hans-CN\"\n)\n";
        assert_eq!(parse_apple_languages_output(raw).as_deref(), Some("en-CN"));
        let zh_tw = "(\n    \"zh-Hant-TW\",\n    \"en-US\"\n)\n";
        assert_eq!(
            parse_apple_languages_output(zh_tw).as_deref(),
            Some("zh-Hant-TW")
        );
        assert_eq!(
            resolve_locale_tag(&parse_apple_languages_output(raw).unwrap()),
            ResolvedLocale::En
        );
        assert_eq!(
            resolve_locale_tag(&parse_apple_languages_output(zh_tw).unwrap()),
            ResolvedLocale::ZhTw
        );
    }

    #[test]
    fn install_and_startup_dialogs_are_non_empty_in_all_locales() {
        for locale in [
            ResolvedLocale::ZhCn,
            ResolvedLocale::ZhTw,
            ResolvedLocale::En,
        ] {
            let (title, detail) = plugin_install_dialog(
                locale,
                true,
                "MyPlugin",
                "my_plugin",
                "1.0.0",
                "Egress",
                "Subprocess",
                "abcdef123456",
                Some("node index.js --serve"),
                Some("https://api.example.com"),
                &["wireProtocol".to_string()],
            );
            assert!(!title.is_empty());
            assert!(detail.contains("my_plugin"));
            assert!(detail.contains("wireProtocol"), "{detail}");
            // 入口命令与上游地址必须出现在确认框里，否则用户无法判断插件真正会做什么
            assert!(detail.contains("node index.js --serve"), "{detail}");
            assert!(detail.contains("https://api.example.com"), "{detail}");
            // 回归：这两行标签曾硬编码简体中文，繁中/英文弹窗会混入简体字
            match locale {
                ResolvedLocale::ZhCn => {
                    assert!(detail.contains("入口命令"), "{detail}");
                    assert!(detail.contains("上游地址"), "{detail}");
                }
                ResolvedLocale::ZhTw => {
                    assert!(detail.contains("入口指令"), "{detail}");
                    assert!(detail.contains("上游位址"), "{detail}");
                    assert!(
                        !detail.contains("入口命令"),
                        "繁中弹窗不得混入简体: {detail}"
                    );
                    assert!(
                        !detail.contains("上游地址"),
                        "繁中弹窗不得混入简体: {detail}"
                    );
                }
                ResolvedLocale::En => {
                    assert!(detail.contains("Entry command"), "{detail}");
                    assert!(detail.contains("Base URL"), "{detail}");
                    assert!(
                        !detail.contains("入口命令"),
                        "英文弹窗不得混入中文: {detail}"
                    );
                    assert!(
                        !detail.contains("上游地址"),
                        "英文弹窗不得混入中文: {detail}"
                    );
                }
            }
            assert!(!plugin_install_cancelled(locale).is_empty());
            assert!(!file_dialog_filter_plugin(locale).is_empty());
            assert!(!file_dialog_filter_trae_export(locale).is_empty());
            let (w_title, w_desc) = startup_security_warning_dialog(locale, "detail");
            assert!(!w_title.is_empty() && w_desc.contains("detail"));
            let (f_title, f_desc) = startup_fatal_dialog(locale, "boom", true);
            assert!(!f_title.is_empty() && f_desc.contains("boom"));
            assert!(localize_launch_at_login_warning(
                locale,
                Some("当前为开发模式运行，开机自启仅对打包后的 Qwitch.app 生效。".into())
            )
            .is_some());
        }
    }

    #[test]
    fn startup_errors_and_autostart_warnings_resolve_error_codes() {
        for locale in [
            ResolvedLocale::ZhCn,
            ResolvedLocale::ZhTw,
            ResolvedLocale::En,
        ] {
            let (_, desc) =
                startup_fatal_dialog(locale, "ERR_PLATFORM_MASTER_KEY_FINGERPRINT_CONFLICT", true);
            assert!(!desc.contains("ERR_PLATFORM_MASTER_KEY_FINGERPRINT_CONFLICT"));
            assert!(desc.contains("key_id"));

            let (_, desc) =
                startup_fatal_dialog(locale, "ERR_STORAGE_SCHEMA_TOO_NEW|999 > 6", false);
            assert!(!desc.contains("ERR_STORAGE_SCHEMA_TOO_NEW"));
            assert!(desc.contains("999 > 6"));

            let warning = localize_launch_at_login_warning(
                locale,
                Some("ERR_PLATFORM_MACOS_LOGIN_ITEM_DISABLED_HINT".into()),
            )
            .expect("warning");
            assert!(!warning.contains("ERR_PLATFORM_MACOS_LOGIN_ITEM_DISABLED_HINT"));
            assert!(!warning.trim().is_empty());
        }
    }
}
