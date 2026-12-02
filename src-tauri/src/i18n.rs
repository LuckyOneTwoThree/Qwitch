//! 原生层轻量本地化：托盘菜单、托盘 tooltip 与插件信任对话框。
//!
//! 前端词典集中在 `src/i18n/locales`；这里只维护无法由 WebView 渲染的
//! 原生 UI 文案，避免为了几个字符串引入完整的 i18n 运行时。
//!
//! 语言解析规则与前端 `resolveLocale` 保持一致：
//! - 显式 `zh-CN` / `zh-TW` / `en` 直接生效；
//! - `system`（或未知值）先读平台区域设置，再读 POSIX 环境变量；
//! - `zh-TW` / `zh-HK` / `zh-MO` / `zh-Hant*` -> 繁中，其余 `zh*` -> 简中，其他 -> 英文。

use std::process::Command;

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

/// 平台区域设置。macOS 的 GUI 进程通常没有 `LANG`，
/// 因此必须优先读 `AppleLocale`；Windows 则读控制面板的 `LocaleName`。
fn platform_locale_tag() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let output = Command::new("defaults")
            .args(["read", "-g", "AppleLocale"])
            .output()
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
        return None;
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

pub fn system_locale_tag() -> String {
    platform_locale_tag()
        .or_else(env_locale_tag)
        .unwrap_or_else(|| "zh-CN".to_string())
}

pub struct TrayStrings {
    pub show_main: &'static str,
    pub open_agents: &'static str,
    pub toggle_gateway: &'static str,
    pub quit: &'static str,
    pub tooltip: &'static str,
}

pub fn tray_strings(locale: ResolvedLocale) -> TrayStrings {
    match locale {
        ResolvedLocale::ZhCn => TrayStrings {
            show_main: "打开 Qwitch 主面板",
            open_agents: "Agent 接入与调度",
            toggle_gateway: "启动 / 停止本地网关",
            quit: "退出 Qwitch",
            tooltip: "Qwitch - AI 多账号与 Agent 网关",
        },
        ResolvedLocale::ZhTw => TrayStrings {
            show_main: "開啟 Qwitch 主面板",
            open_agents: "Agent 接入與排程",
            toggle_gateway: "啟動 / 停止本機閘道",
            quit: "結束 Qwitch",
            tooltip: "Qwitch - AI 多帳號與 Agent 閘道",
        },
        ResolvedLocale::En => TrayStrings {
            show_main: "Open Qwitch",
            open_agents: "Agent Integrations",
            toggle_gateway: "Start / Stop Local Gateway",
            quit: "Quit Qwitch",
            tooltip: "Qwitch - AI Accounts & Agent Gateway",
        },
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
        }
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
}
