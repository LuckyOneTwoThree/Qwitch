/// WorkBuddy 国行版与国际版的差异参数。
///
/// 两个版本共用同一套协议、解密与切号实现，仅端点、登录入口、账号文件与
/// 运行时白名单不同；所有差异都收敛在这里，避免在适配器里散落分支。
#[derive(Debug, Clone, Copy)]
pub struct WorkBuddyEdition {
    pub tool_id: &'static str,
    pub display_name: &'static str,
    pub auth_filename: &'static str,
    pub migrated_marker_filename: &'static str,
    pub logout_marker_filename: &'static str,
    pub config_dir_env: &'static str,
    pub home_dir_name: &'static str,
    pub default_endpoint: &'static str,
    pub web_auth_origin: &'static str,
    pub oauth_platform: &'static str,
    pub accounts_path: &'static str,
    pub default_domain: &'static str,
    /// 允许的端点主机：精确主机名，或以 `.` 开头的后缀通配。
    pub allowed_hosts: &'static [&'static str],
    /// macOS `.app/Contents/MacOS` 下允许作为 Electron 运行时的可执行文件名。
    pub runtime_binary_names: &'static [&'static str],
    /// 兜底 UID 哈希前缀，用于区分国行与国际版手填令牌。
    pub fallback_uid_oauth_prefix: &'static str,
    pub fallback_uid_manual_prefix: &'static str,
}

impl WorkBuddyEdition {
    pub const CN: Self = Self {
        tool_id: "workbuddy",
        display_name: "WorkBuddy",
        auth_filename: "workbuddy-desktop.info",
        migrated_marker_filename: "workbuddy-desktop.info.migrated",
        logout_marker_filename: "workbuddy-desktop.info.logged-out",
        config_dir_env: "WORKBUDDY_CONFIG_DIR",
        home_dir_name: ".workbuddy",
        default_endpoint: "https://copilot.tencent.com",
        web_auth_origin: "https://www.workbuddy.cn",
        oauth_platform: "workbuddy",
        accounts_path: "/console/accounts",
        default_domain: "copilot.tencent.com",
        allowed_hosts: &[
            "copilot.tencent.com",
            "www.workbuddy.cn",
            "workbuddy.cn",
            ".workbuddy.cn",
            ".copilot.tencent.com",
        ],
        runtime_binary_names: &["WorkBuddy", "Electron"],
        fallback_uid_oauth_prefix: "wb_oauth",
        fallback_uid_manual_prefix: "wb_manual",
    };

    pub const AI: Self = Self {
        tool_id: "workbuddy_ai",
        display_name: "WorkBuddy AI",
        auth_filename: "workbuddy-desktop-ai.info",
        migrated_marker_filename: "workbuddy-desktop-ai.info.migrated",
        logout_marker_filename: "workbuddy-desktop-ai.info.logged-out",
        config_dir_env: "WORKBUDDY_AI_CONFIG_DIR",
        home_dir_name: ".workbuddy-ai",
        default_endpoint: "https://www.workbuddy.ai",
        web_auth_origin: "https://www.workbuddy.ai",
        oauth_platform: "workbuddy-ai",
        accounts_path: "/v2/plugin/accounts",
        default_domain: "www.workbuddy.ai",
        allowed_hosts: &["www.workbuddy.ai", "workbuddy.ai", ".workbuddy.ai"],
        runtime_binary_names: &["WorkBuddy AI", "Electron"],
        fallback_uid_oauth_prefix: "wb_ai_oauth",
        fallback_uid_manual_prefix: "wb_ai_manual",
    };

    pub fn host_allowed(&self, host: &str) -> bool {
        self.allowed_hosts.iter().any(|pattern| {
            if let Some(suffix) = pattern.strip_prefix('.') {
                host == suffix || host.ends_with(pattern)
            } else {
                host == *pattern
            }
        })
    }
}
