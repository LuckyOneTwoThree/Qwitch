use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use crate::adapter::write_private_file_atomic;
use crate::domain::{
    compute_agent_exposed_models, AccountPool, AgentBinding, AgentBindingOptions,
    AgentBindingStatus, AgentExposedModel, AgentId, TargetAgentId, WireProtocolKind,
};
use crate::storage::pools::StoredAgentBinding;
use crate::storage::QwitchDatabase;

use super::claude_desktop::ClaudeDesktopPlugin;
use super::codex_desktop::CodexDesktopPlugin;
use super::dsh::DshPlugin;
use super::hermes::HermesPlugin;
use super::mimo::MimoPlugin;
use super::opencode::OpencodePlugin;
use super::zcode::ZcodePlugin;
use super::IngressPlugin;

/// 转义双引号 YAML 字符串中的控制字符与引号，防止池名称/模型名破坏配置。
pub(crate) fn escape_yaml_double_quoted(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// 转义 TOML 基础字符串中的控制字符与引号。
pub(crate) fn escape_toml_basic_string(raw: &str) -> String {
    escape_yaml_double_quoted(raw)
}

/// Checks whether a CLI binary exists on `PATH` without spawning a shell.
pub(crate) fn has_cli_binary_on_path(bin_name: &str) -> bool {
    let Some(path_os) = std::env::var_os("PATH") else {
        return false;
    };
    #[cfg(target_os = "windows")]
    let candidates = [
        bin_name.to_string(),
        format!("{bin_name}.exe"),
        format!("{bin_name}.cmd"),
        format!("{bin_name}.bat"),
    ];
    #[cfg(not(target_os = "windows"))]
    let candidates = [bin_name.to_string()];

    std::env::split_paths(&path_os).any(|dir| {
        candidates.iter().any(|name| {
            let full = dir.join(name);
            full.is_file()
        })
    })
}

/// DSH 客户端可选思考档：声明给 `dsh-llm-pi-ai` 的 `reasoningEfforts`。
///
/// 只在该模型真实支持思考时返回；Trae/豆包按实时声明裁剪，其余工具给统一正向档位。
/// 客户端自行选择档位，网关负责把统一档位翻译成上游字段。
pub(crate) fn client_reasoning_levels(m: &AgentExposedModel) -> Vec<&'static str> {
    if !m.supports_reasoning {
        return Vec::new();
    }
    if let Some((tool_id, bare_model)) = m.model_id.split_once('/') {
        if matches!(tool_id, "trae_cn" | "doubaowork") {
            let declared =
                crate::domain::live_reasoning_levels(tool_id, bare_model).unwrap_or_default();
            let has = |names: &[&str]| {
                declared
                    .iter()
                    .any(|level| names.iter().any(|n| level.eq_ignore_ascii_case(n)))
            };
            let mut levels = Vec::new();
            if has(&["light", "low"]) {
                levels.push("low");
            }
            if has(&["medium"]) {
                levels.push("medium");
            }
            if has(&["high"]) {
                levels.push("high");
            }
            if has(&["xhigh", "x_high", "extra_high"]) {
                levels.push("xhigh");
            }
            if has(&["max", "ultra"]) {
                levels.push("max");
            }
            return levels;
        }
        // 外部插件若在 manifest 中声明了 reasoningEfforts，按声明收敛档位。
        if let Some(declared) = crate::plugins::global_registry_snapshot()
            .and_then(|s| s.record(tool_id).cloned())
            .filter(|r| r.source == crate::plugins::manifest::PluginSource::External)
            .and_then(|r| r.manifest.reasoning_efforts)
        {
            return declared
                .into_iter()
                .filter_map(|lvl| match lvl.trim().to_ascii_lowercase().as_str() {
                    "low" | "light" => Some("low"),
                    "medium" => Some("medium"),
                    "high" => Some("high"),
                    "xhigh" | "x_high" | "extra_high" => Some("xhigh"),
                    "max" | "ultra" => Some("max"),
                    _ => None,
                })
                .collect();
        }
    }
    vec!["low", "medium", "high", "xhigh", "max"]
}

/// 判断对外暴露模型是否真实支持视觉（图片输入）模态。
///
/// 私有协议且上游序列化器会丢弃 `IrPart::Image` 的出口（`trae_cn` / `qoder_cn` / `doubaowork`）
/// 诚实声明为纯文本；内置标准协议与 `api_*` 出口默认支持图片输入；
/// 外部插件按 manifest 声明的 `provides.vision` 判定。
pub(crate) fn exposed_model_supports_vision(m: &AgentExposedModel) -> bool {
    let tool_id = crate::domain::split_scoped_model_id(&m.wire_model_id)
        .0
        .or_else(|| m.model_id.split_once('/').map(|(tid, _)| tid));
    if let Some(tid) = tool_id {
        let canonical = crate::providers::canonical_id(tid);
        if matches!(canonical, "trae_cn" | "qoder_cn" | "doubaowork") {
            return false;
        }
        let is_builtin_or_api =
            tid.starts_with("api_") || crate::providers::all().iter().any(|p| p.id == canonical);
        if !is_builtin_or_api {
            if let Some(profile) = crate::plugins::registry::global_egress_profile(tid) {
                return profile.provides.vision;
            }
        }
    }
    true
}

/// 每装机随机网关绑定令牌后缀。由启动期以主密钥派生后注入；未注入时（单元测试/开发）
/// 回退为 `dev`，并额外接受旧的静态常量令牌以保持测试与旧配置可用。
static GATEWAY_TOKEN_SUFFIX: std::sync::OnceLock<String> = std::sync::OnceLock::new();

pub fn init_gateway_token_suffix(suffix: String) {
    let _ = GATEWAY_TOKEN_SUFFIX.set(suffix);
}

fn token_suffix() -> &'static str {
    GATEWAY_TOKEN_SUFFIX
        .get()
        .map(String::as_str)
        .unwrap_or("dev")
}

fn agent_slug(agent_id: TargetAgentId) -> &'static str {
    match agent_id {
        TargetAgentId::ClaudeDesktop => "claude-desktop",
        TargetAgentId::CodexDesktop => "codex-desktop",
        TargetAgentId::Dsh => "dsh",
        TargetAgentId::Opencode => "opencode",
        TargetAgentId::Mimo => "mimo",
        TargetAgentId::Zcode => "zcode",
        TargetAgentId::Hermes => "hermes",
    }
}

/// 返回该 Agent 的网关绑定令牌。生产环境为 `qwitch-bind-<slug>-<每装机随机后缀>`，
/// 不可由公开信息猜测；开发/测试环境后缀为 `dev`。
pub fn agent_token(agent_id: TargetAgentId) -> String {
    format!("qwitch-bind-{}-{}", agent_slug(agent_id), token_suffix())
}

/// 返回任意入口插件 ID 的网关绑定令牌（内置 ID 与 `agent_token` 完全一致）。
pub fn agent_token_for_id(agent_id: &str) -> String {
    if let Some(builtin) = TargetAgentId::from_id(agent_id) {
        return agent_token(builtin);
    }
    let slug = agent_id.replace('_', "-");
    format!("qwitch-bind-{slug}-{}", token_suffix())
}

/// 在任意候选入口插件 ID 集合中以常量时间比对匹配网关绑定令牌。
pub fn agent_id_str_from_token(token: &str, candidate_ids: &[String]) -> Option<String> {
    if let Some(builtin) = agent_id_from_token(token) {
        return Some(builtin.as_str().to_string());
    }
    let trimmed = token.trim();
    for id in candidate_ids {
        let expected = agent_token_for_id(id);
        if ct_eq(trimmed, &expected) {
            return Some(id.clone());
        }
    }
    None
}

fn ct_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

pub fn agent_id_from_token(token: &str) -> Option<TargetAgentId> {
    let token = token.trim();
    for agent in [
        TargetAgentId::ClaudeDesktop,
        TargetAgentId::CodexDesktop,
        TargetAgentId::Dsh,
        TargetAgentId::Opencode,
        TargetAgentId::Mimo,
        TargetAgentId::Zcode,
        TargetAgentId::Hermes,
    ] {
        if ct_eq(token, &agent_token(agent)) {
            return Some(agent);
        }
    }
    // 未注入后缀（单元测试/开发）时兼容旧的静态常量令牌
    if GATEWAY_TOKEN_SUFFIX.get().is_none() {
        return match token {
            "qwitch-bind-claude-desktop" => Some(TargetAgentId::ClaudeDesktop),
            "qwitch-bind-codex-desktop" => Some(TargetAgentId::CodexDesktop),
            "qwitch-bind-dsh" => Some(TargetAgentId::Dsh),
            "qwitch-bind-opencode" => Some(TargetAgentId::Opencode),
            "qwitch-bind-hermes" => Some(TargetAgentId::Hermes),
            _ => None,
        };
    }
    None
}

const PROBE_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(20);
type BridgeProbeCache = std::sync::Mutex<Option<(std::time::Instant, (String, String))>>;

pub fn detect_bridge_runtime() -> (String, String) {
    static CACHE: std::sync::OnceLock<BridgeProbeCache> = std::sync::OnceLock::new();
    let cell = CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(guard) = cell.lock() {
        if let Some((at, ref val)) = *guard {
            if at.elapsed() < PROBE_CACHE_TTL {
                return val.clone();
            }
        }
    }
    let res = detect_bridge_runtime_uncached();
    if let Ok(mut guard) = cell.lock() {
        *guard = Some((std::time::Instant::now(), res.clone()));
    }
    res
}

fn detect_bridge_runtime_uncached() -> (String, String) {
    let bun_candidates = [
        "bun".to_string(),
        std::env::var("HOME")
            .map(|h| format!("{h}/.bun/bin/bun"))
            .unwrap_or_default(),
        "/opt/homebrew/bin/bun".to_string(),
        "/usr/local/bin/bun".to_string(),
    ];
    for bin in bun_candidates {
        if bin.is_empty() {
            continue;
        }
        let mut cmd = Command::new(&bin);
        cmd.arg("--version");
        // 探测型子进程：Windows 下不能弹控制台黑框（release 构建无父控制台可继承）
        crate::platform::hide_console_std(&mut cmd);
        // 探测型子进程必须限时：本函数在启动路径与 `runtime_state()` 上被调用，
        // 子进程挂死会永久占住工作线程（TTL 缓存只在探测返回后才写入）。
        if let Ok(out) = crate::platform::run_command_with_timeout(cmd, PROBE_TIMEOUT) {
            if out.status.success() {
                let ver = String::from_utf8_lossy(&out.stdout).trim().to_string();
                return ("bun_ready".into(), format!("Bun {ver}"));
            }
        }
    }

    let node_candidates = [
        "node".to_string(),
        "/opt/homebrew/bin/node".to_string(),
        "/usr/local/bin/node".to_string(),
    ];
    for bin in node_candidates {
        let mut cmd = Command::new(&bin);
        cmd.arg("--version");
        crate::platform::hide_console_std(&mut cmd);
        if let Ok(out) = crate::platform::run_command_with_timeout(cmd, PROBE_TIMEOUT) {
            if out.status.success() {
                let ver = String::from_utf8_lossy(&out.stdout).trim().to_string();
                return (
                    "node_ready".into(),
                    format!("ERR_INGRESS_RUNTIME_NODE_FALLBACK|{ver}"),
                );
            }
        }
    }

    ("missing".into(), "ERR_INGRESS_RUNTIME_MISSING".into())
}

pub fn detect_global_proxy_active() -> bool {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<(std::time::Instant, bool)>>> =
        std::sync::OnceLock::new();
    let cell = CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(guard) = cell.lock() {
        if let Some((at, val)) = *guard {
            if at.elapsed() < PROBE_CACHE_TTL {
                return val;
            }
        }
    }
    let res = detect_global_proxy_active_uncached();
    if let Ok(mut guard) = cell.lock() {
        *guard = Some((std::time::Instant::now(), res));
    }
    res
}

fn detect_global_proxy_active_uncached() -> bool {
    let has_env_proxy = [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ]
    .iter()
    .any(|k| std::env::var(k).is_ok_and(|v| !v.trim().is_empty()));
    let no_proxy = std::env::var("NO_PROXY")
        .or_else(|_| std::env::var("no_proxy"))
        .unwrap_or_default();
    let loopback_bypassed = no_proxy.contains("127.0.0.1") && no_proxy.contains("localhost");
    let env_proxy_active = has_env_proxy && !loopback_bypassed;

    #[cfg(target_os = "macos")]
    {
        if env_proxy_active {
            return true;
        }
        if let Ok(out) = crate::platform::run_command_with_timeout(
            {
                let mut c = Command::new("scutil");
                c.arg("--proxy");
                c
            },
            PROBE_TIMEOUT,
        ) {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                let http_on = text.contains("HTTPEnable : 1") || text.contains("HTTPSEnable : 1");
                if http_on && !text.contains("127.0.0.1") {
                    return true;
                }
            }
        }
        false
    }
    #[cfg(not(target_os = "macos"))]
    {
        env_proxy_active
    }
}

/// 探测型子进程（bun/node/scutil/opencode --version 等）的统一超时。
///
/// 这些探测出现在启动迁移路径与 `runtime_state()` 上，后者被号池命令以
/// `spawn_blocking` 调用 14 处；子进程挂死会永久占住工作线程，而结果缓存只在
/// 探测返回后才写入，等于每次调用都再挂死一次。
pub(crate) const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

pub(crate) use super::paths::{home_dir, AgentPaths};

/// 单次读写的写入上下文：已计算的暴露模型、默认 wire、网关地址与令牌。
pub(crate) struct WriteCtx<'a> {
    pub(crate) exposed: &'a [AgentExposedModel],
    pub(crate) default_wire: &'a str,
    pub(crate) base_url: &'a str,
    pub(crate) token: &'a str,
    pub(crate) options: &'a mut AgentBindingOptions,
}

/// 内置入口插件的逐 Agent 行为契约。
///
/// 公共编排（stash/事务回滚/状态落库/DTO）在 `common` 里只写一次，6 个 Agent 只实现
/// 各自的路径解析、片段渲染、写入、校验、还原与重启。
pub(crate) trait BuiltinAgentLogic: Send + Sync {
    fn agent(&self) -> TargetAgentId;
    fn display_name(&self) -> &'static str;
    fn subtitle(&self) -> &'static str;
    fn protocol(&self) -> WireProtocolKind;
    fn default_options(&self) -> AgentBindingOptions;
    fn resolve_paths(
        &self,
        options: &AgentBindingOptions,
        base_dir_override: Option<&Path>,
    ) -> AgentPaths;
    #[allow(clippy::too_many_arguments)]
    fn build_snippets(
        &self,
        exposed: &[AgentExposedModel],
        default_wire: &str,
        base_url: &str,
        token: &str,
        options: &AgentBindingOptions,
        is_drifted: bool,
    ) -> (String, String);
    fn check_drift(
        &self,
        mounted_pool_ids: &[String],
        paths: &AgentPaths,
        port: u16,
        options: &AgentBindingOptions,
    ) -> Option<String>;
    fn write_config(&self, paths: &AgentPaths, ctx: &mut WriteCtx<'_>) -> Result<(), String>;
    fn verify_written(
        &self,
        paths: &AgentPaths,
        options: &AgentBindingOptions,
    ) -> Result<(), String>;
    fn remove_qwitch(&self, paths: &AgentPaths) -> Result<(), String>;
    #[cfg(target_os = "macos")]
    fn running_patterns(&self) -> &'static [&'static str];
    #[cfg(not(target_os = "macos"))]
    fn running_exe_names(&self) -> &'static [&'static str];
    fn requires_restart_on_gateway_change(&self) -> bool;
    fn restart_on_apply(&self) -> bool;
    fn restart_hint(&self) -> &'static str {
        "ERR_INGRESS_RESTART_HINT"
    }
    fn proxy_warning(&self, _global_proxy: bool) -> Option<String> {
        None
    }
    fn dsh_creds_written(&self, _paths: &AgentPaths) -> Option<bool> {
        None
    }
    /// 还原 stash 时由 Agent 自行处理的文件（返回 true 表示已处理并继续）。
    fn restore_stashed(
        &self,
        _path: &Path,
        _original_existed: bool,
        _original_content: Option<&[u8]>,
    ) -> Result<bool, String> {
        Ok(false)
    }
    fn restart_process(&self, options: &AgentBindingOptions) -> Result<(), String>;
}

/// 内置入口插件的通用 `IngressPlugin` 包装：把 7 个 Agent 共用的编排样板收口到一处。
pub(crate) struct BuiltinIngress<T: BuiltinAgentLogic>(pub(crate) T);

impl<T: BuiltinAgentLogic> std::ops::Deref for BuiltinIngress<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T: BuiltinAgentLogic> IngressPlugin for BuiltinIngress<T> {
    fn id(&self) -> &str {
        self.0.agent().as_str()
    }

    fn display_name(&self) -> &str {
        self.0.display_name()
    }

    fn subtitle(&self) -> &str {
        self.0.subtitle()
    }

    fn protocol(&self) -> WireProtocolKind {
        self.0.protocol()
    }

    fn default_options(&self) -> AgentBindingOptions {
        self.0.default_options()
    }

    #[allow(clippy::too_many_arguments)]
    fn build_snippets(
        &self,
        mounted_pool_ids: &[String],
        default_model_key: Option<&str>,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        options: &AgentBindingOptions,
        is_drifted: bool,
    ) -> (String, String) {
        build_agent_config_snippets(
            self.0.agent(),
            mounted_pool_ids,
            default_model_key,
            all_pools,
            host,
            port,
            options,
            is_drifted,
        )
    }

    fn is_running_in_snapshot(&self, snapshot: &str) -> bool {
        agent_running_in_snapshot(self.0.agent(), snapshot)
    }

    fn pids_in_snapshot(&self, snapshot: &str) -> Vec<u32> {
        agent_pids_in_snapshot(self.0.agent(), snapshot)
    }

    #[allow(clippy::too_many_arguments)]
    fn binding_dto(
        &self,
        stored: &StoredAgentBinding,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> AgentBinding {
        build_agent_binding_dto(
            self.0.agent(),
            stored,
            all_pools,
            host,
            port,
            global_proxy_detected,
            base_dir_override,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn binding_dto_with_snapshot(
        &self,
        stored: &StoredAgentBinding,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
        running_snapshot: Option<&str>,
    ) -> AgentBinding {
        build_agent_binding_dto(
            self.0.agent(),
            stored,
            all_pools,
            host,
            port,
            global_proxy_detected,
            base_dir_override,
            running_snapshot,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_wiring(
        &self,
        db: &QwitchDatabase,
        master_key: &[u8; 32],
        mounted_pool_ids: &[String],
        default_model_key: Option<&str>,
        options: &AgentBindingOptions,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<AgentBinding, String> {
        apply_agent_wiring(
            db,
            master_key,
            self.0.agent(),
            mounted_pool_ids,
            default_model_key,
            options,
            all_pools,
            host,
            port,
            global_proxy_detected,
            base_dir_override,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn clear_wiring(
        &self,
        db: &QwitchDatabase,
        master_key: &[u8; 32],
        mode: &str,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<AgentBinding, String> {
        clear_agent_wiring(
            db,
            master_key,
            self.0.agent(),
            all_pools,
            host,
            port,
            global_proxy_detected,
            base_dir_override,
            mode,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn unbind_and_restore(
        &self,
        db: &QwitchDatabase,
        master_key: &[u8; 32],
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<AgentBinding, String> {
        unbind_and_restore_agent(
            db,
            master_key,
            self.0.agent(),
            all_pools,
            host,
            port,
            global_proxy_detected,
            base_dir_override,
        )
    }

    fn restart_client(&self, options: &AgentBindingOptions) -> Result<String, String> {
        self.0.restart_process(options)?;
        Ok(self.id().to_string())
    }
}

fn builtin(agent_id: TargetAgentId) -> &'static dyn BuiltinAgentLogic {
    static CLAUDE: ClaudeDesktopPlugin = ClaudeDesktopPlugin;
    static CODEX: CodexDesktopPlugin = CodexDesktopPlugin;
    static DSH: DshPlugin = DshPlugin;
    static OPENCODE: OpencodePlugin = OpencodePlugin;
    static MIMO: MimoPlugin = MimoPlugin;
    static ZCODE: ZcodePlugin = ZcodePlugin;
    static HERMES: HermesPlugin = HermesPlugin;
    match agent_id {
        TargetAgentId::ClaudeDesktop => &CLAUDE,
        TargetAgentId::CodexDesktop => &CODEX,
        TargetAgentId::Dsh => &DSH,
        TargetAgentId::Opencode => &OPENCODE,
        TargetAgentId::Mimo => &MIMO,
        TargetAgentId::Zcode => &ZCODE,
        TargetAgentId::Hermes => &HERMES,
    }
}

/// 清理 Qwitch 自己遗留的原子写入临时文件（`.{文件名}.qwitch-tmp-{uuid}`）。
///
/// 正常路径下 `write_private_file_atomic` 会在 rename 失败时自行删除临时文件，但进程在写入
/// 与 rename 之间被杀（崩溃、强杀、关机）就会留下完整副本。对 `.credentials.yaml` 这类目标，
/// 留下的是一份 0600 的明文凭据副本，会长期留在用户目录里。
/// 这里只删自己命名空间内、且超过 60 秒的条目，避免误伤正在进行的写入。
pub(crate) fn sweep_stale_qwitch_tmp_files(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().contains(".qwitch-tmp-") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let Ok(age) = now.duration_since(modified) else {
            continue;
        };
        if age.as_secs() >= 60 {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

pub(crate) fn effective_agent_limits(
    m: &AgentExposedModel,
    default_ctx: u64,
    default_out: u64,
) -> (u64, u64) {
    let ctx = m.context_window.filter(|&n| n > 0).unwrap_or(default_ctx);
    let out = m
        .max_output_tokens
        .filter(|&n| n > 0)
        .unwrap_or(default_out)
        .min(ctx);
    (ctx, out)
}

/// 暴露模型所属的上游厂商（策略 id 未带厂商作用域时返回 `None`，即按池暴露的模型）。
pub(crate) fn exposed_model_vendor(m: &AgentExposedModel) -> Option<&str> {
    crate::domain::split_scoped_model_id(&m.model_id).0
}

/// 厂商分组标题：内置/外部厂商用其展示名，未带厂商作用域的模型归入网关自身。
pub(crate) fn exposed_model_vendor_label(vendor: Option<&str>) -> String {
    match vendor {
        Some(tid) => crate::domain::tool_display_name(tid),
        None => "Qwitch Pool Gateway".to_string(),
    }
}

/// 按首次出现顺序把暴露模型聚成厂商分组，组内保持池/策略原有顺序。
pub(crate) fn group_exposed_models_by_vendor(
    exposed: &[AgentExposedModel],
) -> Vec<(Option<&str>, Vec<&AgentExposedModel>)> {
    let mut groups: Vec<(Option<&str>, Vec<&AgentExposedModel>)> = Vec::new();
    for m in exposed {
        let vendor = exposed_model_vendor(m);
        match groups.iter_mut().find(|(seen, _)| *seen == vendor) {
            Some((_, list)) => list.push(m),
            None => groups.push((vendor, vec![m])),
        }
    }
    groups
}

/// 把暴露模型按厂商聚簇（组间按首次出现顺序，组内保持原顺序）。
///
/// Codex / DSH / ZCode / MiniMax Code 的模型选择器不支持 provider 分组，只能靠列表顺序
/// 配合 `display_name` 里的厂商前缀，让同一厂商的模型相邻，而不是 A 厂/B 厂交替出现。
pub(crate) fn cluster_exposed_models_by_vendor(
    exposed: &[AgentExposedModel],
) -> Vec<AgentExposedModel> {
    group_exposed_models_by_vendor(exposed)
        .into_iter()
        .flat_map(|(_, list)| list.into_iter().cloned())
        .collect()
}

pub(crate) fn has_port_ref(content: &str, port: u16) -> bool {
    let needle = format!(":{port}");
    let bytes = content.as_bytes();
    let mut start = 0;
    while let Some(pos) = content[start..].find(&needle) {
        let end = start + pos + needle.len();
        let next = bytes.get(end).copied();
        if matches!(
            next,
            None | Some(b'/')
                | Some(b'"')
                | Some(b'\'')
                | Some(b' ')
                | Some(b'\t')
                | Some(b'\r')
                | Some(b'\n')
        ) {
            return true;
        }
        start += pos + 1;
    }
    false
}

/// 单次命令行匹配（重启流程等单点判断使用；批量场景走 `process_snapshot`）。
#[cfg(target_os = "macos")]
pub(crate) fn proc_matches(pattern: &str) -> bool {
    let mut cmd = Command::new("pgrep");
    cmd.args(["-f", pattern]);
    crate::platform::run_command_with_timeout(cmd, std::time::Duration::from_secs(5))
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// 采集一次全量进程命令行快照。
///
/// 历史实现在每个 Agent 上各跑一次 `pgrep -f`（6 个 Agent 合计 7 个子进程），
/// 而快照构建一次就要做一轮：本机实测 75.7ms → 12.1ms。这里统一成**一次**外部调用，
/// 由 `agent_running_in_snapshot` 在内存里做匹配。
///
/// 返回 `None` 表示**采集失败**（子进程超时 / 异常 / 输出为空）。调用方必须按「未知」
/// 保守处理，绝不能与「本机没有任何进程」混为一谈：后者会误清「待重启」状态、
/// 把「配置已写但客户端仍在跑旧配置」误记成「已生效」，并让终止流程提前判定进程已退出。
pub(crate) fn process_snapshot() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        // `pgrep -fl .` 输出「pid commandline」，一条命令拿到全部进程；
        // 失败时退回 ps，保证极端环境（pgrep 被限制）仍有结论。
        // 两个探测都限时：该函数被前端每 6s 轮询一次，子进程挂死会永久占住工作线程。
        let mut pgrep = Command::new("pgrep");
        pgrep.args(["-fl", "."]);
        let out =
            crate::platform::run_command_with_timeout(pgrep, std::time::Duration::from_secs(5));
        if let Ok(o) = out {
            if o.status.success() {
                let text = String::from_utf8_lossy(&o.stdout).into_owned();
                if !text.trim().is_empty() {
                    return Some(text);
                }
            }
        }
        let mut ps = Command::new("ps");
        ps.args(["-Ao", "pid=,command="]);
        crate::platform::run_command_with_timeout(ps, std::time::Duration::from_secs(5))
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .filter(|s| !s.trim().is_empty())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut cmd = Command::new("tasklist");
        cmd.args(["/FO", "CSV", "/NH"]);
        // 该函数被前端每 6s 轮询一次；Windows 上若弹控制台黑框会形成周期性闪烁
        crate::platform::hide_console_std(&mut cmd);
        crate::platform::run_command_with_timeout(cmd, std::time::Duration::from_secs(5))
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .filter(|s| !s.trim().is_empty())
    }
}

/// ASCII 大小写不敏感的子串查找（零分配）。
///
/// Windows 的 `tasklist` 输出的进程名大小写取决于磁盘上的实际文件名，未必与
/// `running_exe_name` 的常量写法一致（例如安装包落地为 `zcode.exe`，常量为
/// `ZCode.exe`）。Windows 文件系统本身大小写不敏感，判定也必须一致，否则会漏报
/// 「未运行」，进而跳过重启。
#[cfg(not(target_os = "macos"))]
pub(crate) fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    let n = needle.as_bytes();
    if n.is_empty() || haystack.len() < n.len() {
        return false;
    }
    haystack
        .as_bytes()
        .windows(n.len())
        .any(|w| w.eq_ignore_ascii_case(n))
}

/// 在给定快照里判定某 Agent 是否在运行（纯函数，便于单测）。
pub fn agent_running_in_snapshot(agent_id: TargetAgentId, snapshot: &str) -> bool {
    if snapshot.is_empty() {
        return false;
    }
    let plugin = builtin(agent_id);
    #[cfg(target_os = "macos")]
    {
        plugin
            .running_patterns()
            .iter()
            .any(|p| snapshot.contains(p))
    }
    #[cfg(not(target_os = "macos"))]
    {
        plugin.running_exe_names().iter().any(|exe| {
            snapshot.lines().any(|line| {
                let trimmed = line.trim();
                if trimmed.starts_with('"') {
                    trimmed
                        .split(',')
                        .next()
                        .map(|col| col.trim_matches('"').eq_ignore_ascii_case(exe))
                        .unwrap_or(false)
                } else {
                    contains_ignore_ascii_case(trimmed, exe)
                }
            })
        })
    }
}

fn is_agent_app_running(agent_id: TargetAgentId) -> bool {
    process_snapshot().is_some_and(|s| agent_running_in_snapshot(agent_id, &s))
}

/// 内置 ID 是否存在外部插件覆盖记录（含已停用的覆盖，避免停用后复活内置实现）。
fn has_external_override(agent_id: &AgentId) -> bool {
    crate::plugins::global_registry_snapshot()
        .is_some_and(|snapshot| snapshot.has_external_override(agent_id.as_str()))
}

/// 检查入口插件是否处于启用态（注册表快照尚未初始化时默认放行，兼容单测与启动早期）。
fn ensure_ingress_enabled(agent_id: &AgentId) -> Result<(), String> {
    if let Some(snapshot) = crate::plugins::global_registry_snapshot() {
        if !snapshot.is_enabled(agent_id.as_str()) {
            return Err(format!("ERR_PLUGIN_DISABLED|{agent_id}"));
        }
    }
    Ok(())
}

/// 解析「对账/进程探测」应使用的入口插件。
///
/// 返回 `None` 表示内置 Agent（内置进程模式由调用方直接使用），或外部插件
/// 已从注册表消失（无法判断进程形态，调用方应跳过而不是误判为已重启）。
fn registry_ingress_for(agent_id: &AgentId) -> Option<Arc<dyn IngressPlugin>> {
    let snapshot = crate::plugins::global_registry_snapshot()?;
    if agent_id.builtin().is_some() && !snapshot.has_external_override(agent_id.as_str()) {
        return None;
    }
    snapshot.ingress_plugins.get(agent_id.as_str()).cloned()
}

/// 按开放 ID 在进程快照中判定运行状态：外部入口/外部覆盖使用插件自己的进程模式。
pub fn ingress_running_in_snapshot(agent_id: &AgentId, snapshot: &str) -> bool {
    if let Some(plugin) = registry_ingress_for(agent_id) {
        return plugin.is_running_in_snapshot(snapshot);
    }
    agent_id
        .builtin()
        .is_some_and(|builtin| agent_running_in_snapshot(builtin, snapshot))
}

/// 按开放 ID 提取当前运行 PID：外部入口/外部覆盖使用插件自己的进程模式。
pub fn ingress_pids_in_snapshot(agent_id: &AgentId, snapshot: &str) -> Vec<u32> {
    if let Some(plugin) = registry_ingress_for(agent_id) {
        return plugin.pids_in_snapshot(snapshot);
    }
    agent_id
        .builtin()
        .map(|builtin| agent_pids_in_snapshot(builtin, snapshot))
        .unwrap_or_default()
}

/// 从进程快照中提取指定 Agent 当前正在运行的主进程 PID 列表（升序去重）。
pub fn agent_pids_in_snapshot(agent_id: TargetAgentId, snapshot: &str) -> Vec<u32> {
    if snapshot.is_empty() {
        return Vec::new();
    }
    let plugin = builtin(agent_id);
    let mut pids = Vec::new();
    #[cfg(target_os = "macos")]
    {
        let patterns = plugin.running_patterns();
        for line in snapshot.lines() {
            let trimmed = line.trim_start();
            if trimmed.is_empty() {
                continue;
            }
            if !patterns.iter().any(|p| trimmed.contains(p)) {
                continue;
            }
            if let Some(pid_token) = trimmed.split_whitespace().next() {
                if let Ok(pid) = pid_token.parse::<u32>() {
                    pids.push(pid);
                }
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let exes = plugin.running_exe_names();
        for line in snapshot.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.starts_with('"') {
                let mut cols = trimmed.split(',');
                let img = cols.next().map(|c| c.trim_matches('"')).unwrap_or("");
                if exes.iter().any(|exe| img.eq_ignore_ascii_case(exe)) {
                    if let Some(pid_col) = cols.next() {
                        if let Ok(pid) = pid_col.trim_matches('"').trim().parse::<u32>() {
                            pids.push(pid);
                        }
                    }
                }
            }
        }
    }
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// 判定「待重启生效」是否已被满足：
/// - 若当前无任何进程运行（用户已退出客户端，下次启动自然读取新配置），返回 true；
/// - 若有写入前记录的 `stale_pids` 且当前运行进程中已无任何旧 PID（用户已完成手动重启），返回 true。
pub fn is_pending_restart_satisfied(stale_pids: Option<&[u32]>, current_pids: &[u32]) -> bool {
    if current_pids.is_empty() {
        return true;
    }
    if let Some(stale) = stale_pids {
        if !stale.is_empty() && !current_pids.iter().any(|pid| stale.contains(pid)) {
            return true;
        }
    }
    false
}

/// 根据给定进程快照自动对账所有 `NeedsRestart` 绑定：
/// 若进程已关闭或已更换为新 PID，自动恢复为 `Bound` 并写回数据库。
/// 返回本次被自动清除「待重启」状态的 Agent 列表。
///
/// **空快照一律视为采集失败并直接返回**：`ps` / `tasklist` 成功时至少会列出自身进程，
/// 因此空输出只可能来自子进程超时或异常。若把空快照当成「本机没有任何进程」，
/// `is_pending_restart_satisfied` 会判定全部 `NeedsRestart` 已满足，把它们误改写成
/// `Bound` 并落库 —— 用户会永久丢失「需要重启客户端」提示，而客户端仍在跑旧配置。
/// 调用方已通过 `process_snapshot() -> Option<String>` 区分失败，这里是第二道防线。
pub fn reconcile_pending_restarts_with_snapshot(
    db: &QwitchDatabase,
    snapshot: &str,
) -> Vec<AgentId> {
    if snapshot.trim().is_empty() {
        return Vec::new();
    }
    let Ok(stored_list) = db.get_stored_agent_bindings() else {
        return Vec::new();
    };
    let mut cleared = Vec::new();
    for mut stored in stored_list {
        if stored.status != AgentBindingStatus::NeedsRestart {
            continue;
        }
        let agent_id = stored.agent_id.clone();
        // 外部入口必须仍存在于注册表才能判断进程形态；已被移除时保持原状，
        // 避免把「插件都卸载了」误判成「用户已完成重启」。
        if agent_id.builtin().is_none() && registry_ingress_for(&agent_id).is_none() {
            continue;
        }
        if stored.mounted_pool_ids.is_empty() {
            stored.status = AgentBindingStatus::Unbound;
            stored.options.pending_restart_pids = None;
            let _ = db.upsert_agent_binding(&stored);
            cleared.push(agent_id);
            continue;
        }
        let current_pids = ingress_pids_in_snapshot(&agent_id, snapshot);
        if is_pending_restart_satisfied(
            stored.options.pending_restart_pids.as_deref(),
            &current_pids,
        ) {
            stored.status = AgentBindingStatus::Bound;
            stored.options.pending_restart_pids = None;
            if db.upsert_agent_binding(&stored).is_ok() {
                cleared.push(agent_id);
            }
        } else if stored.options.pending_restart_pids.is_none() && !current_pids.is_empty() {
            // 兼容旧版本落盘的 NeedsRestart 记录：首次补录当前 PID，之后用户手动重启即可自动识别清除
            stored.options.pending_restart_pids = Some(current_pids);
            let _ = db.upsert_agent_binding(&stored);
        }
    }
    cleared
}

/// 获取一次进程快照，并对账「待重启」状态后返回所有 Agent 的 `(agent_id, running, cleared_pending_restart)`。
///
/// 快照采集失败时**跳过对账**：空快照会被 `is_pending_restart_satisfied` 判成「进程已关闭」，
/// 从而把全部 `NeedsRestart` 绑定误改写为 `Bound` 并落库。
pub fn collect_agent_running_states_and_reconcile(
    db: &QwitchDatabase,
) -> Vec<(AgentId, bool, bool)> {
    let snapshot = process_snapshot();
    let cleared = match snapshot.as_deref() {
        Some(s) => reconcile_pending_restarts_with_snapshot(db, s),
        None => Vec::new(),
    };
    list_ingress_agent_ids()
        .into_iter()
        .map(|id| {
            (
                id.clone(),
                snapshot
                    .as_deref()
                    .is_some_and(|s| ingress_running_in_snapshot(&id, s)),
                cleared.iter().any(|agent| agent == &id),
            )
        })
        .collect()
}

/// 获取一次进程快照（供前端轻量轮询）；`None` 表示采集失败。
pub fn take_process_snapshot() -> Option<String> {
    process_snapshot()
}

/// 一次性返回所有 Agent 的运行状态，供前端轻量轮询使用（不构建整份工作区快照）。
pub fn collect_agent_running_states() -> Vec<(AgentId, bool)> {
    let snapshot = process_snapshot();
    list_ingress_agent_ids()
        .into_iter()
        .map(|id| {
            let running = snapshot
                .as_deref()
                .is_some_and(|s| ingress_running_in_snapshot(&id, s));
            (id, running)
        })
        .collect()
}

pub(crate) fn default_options_for_agent(agent_id: TargetAgentId) -> AgentBindingOptions {
    builtin(agent_id).default_options()
}

#[cfg(test)]
pub(crate) fn resolve_agent_paths(
    agent_id: TargetAgentId,
    options: &AgentBindingOptions,
    base_dir_override: Option<&Path>,
) -> AgentPaths {
    builtin(agent_id).resolve_paths(options, base_dir_override)
}

#[cfg(test)]
pub(crate) fn verify_agent_written_config(
    agent_id: TargetAgentId,
    paths: &AgentPaths,
    options: &AgentBindingOptions,
) -> Result<(), String> {
    builtin(agent_id).verify_written(paths, options)
}

fn stash_original_files(
    db: &QwitchDatabase,
    master_key: &[u8; 32],
    agent_id: TargetAgentId,
    paths: &[PathBuf],
) -> Result<(), String> {
    for p in paths {
        let path_str = p.to_string_lossy().to_string();
        match std::fs::read(p) {
            Ok(bytes) => db
                .save_agent_stash(master_key, agent_id.as_str(), &path_str, true, Some(&bytes))
                .map_err(|e| e.to_string())?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => db
                .save_agent_stash(master_key, agent_id.as_str(), &path_str, false, None)
                .map_err(|e| e.to_string())?,
            Err(e) => {
                return Err(format!(
                    "ERR_INGRESS_ORIGINAL_CONFIG_READ_FAILED|{} / {e}",
                    p.display()
                ))
            }
        }
    }
    Ok(())
}

pub(crate) fn upsert_toml_key_line(content: &str, key: &str, new_line: &str) -> String {
    let mut replaced = false;
    let mut lines: Vec<String> = Vec::new();
    let mut in_section = false;
    let mut bracket_depth: i32 = 0;
    for line in content.lines() {
        let trimmed = line.trim();
        if bracket_depth == 0 && trimmed.starts_with('[') {
            in_section = true;
        }
        let is_top_level_key = !in_section
            && bracket_depth == 0
            && trimmed
                .split_once('=')
                .is_some_and(|(lhs, _)| lhs.trim() == key);
        if is_top_level_key && !replaced {
            lines.push(new_line.to_string());
            replaced = true;
        } else {
            lines.push(line.to_string());
        }
        // 更新括号嵌套深度（跳过引号内字符），避免多行数组里的 `[` 被误判为 section 头。
        let mut in_single = false;
        let mut in_double = false;
        let mut escaped = false;
        for ch in line.chars() {
            if escaped {
                escaped = false;
                continue;
            }
            if in_double {
                if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_double = false;
                }
                continue;
            }
            if in_single {
                if ch == '\'' {
                    in_single = false;
                }
                continue;
            }
            match ch {
                '#' => break,
                '"' => in_double = true,
                '\'' => in_single = true,
                '[' => bracket_depth += 1,
                ']' => bracket_depth = (bracket_depth - 1).max(0),
                _ => {}
            }
        }
    }
    if !replaced {
        lines.insert(0, new_line.to_string());
    }
    lines.join("\n") + "\n"
}

fn is_matching_toml_section_or_subtable(trimmed: &str, section_header: &str) -> bool {
    if trimmed == section_header {
        return true;
    }
    if let (Some(base), Some(rest)) = (section_header.strip_suffix(']'), trimmed.strip_suffix(']'))
    {
        return rest
            .strip_prefix(base)
            .is_some_and(|suffix| suffix.starts_with('.'));
    }
    false
}

pub(crate) fn strip_toml_section(content: &str, section_header: &str) -> String {
    let mut out = Vec::new();
    let mut skipping = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            skipping = is_matching_toml_section_or_subtable(trimmed, section_header);
        }
        if !skipping {
            out.push(line);
        }
    }
    out.join("\n")
}

pub(crate) fn extract_toml_section_block(content: &str, section_header: &str) -> Option<String> {
    let mut lines = Vec::new();
    let mut capturing = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            if is_matching_toml_section_or_subtable(trimmed, section_header) {
                capturing = true;
            } else if capturing {
                break;
            }
        }
        if capturing {
            lines.push(line);
        }
    }
    if lines.is_empty() {
        None
    } else {
        let mut out = lines.join("\n");
        out.push('\n');
        Some(out)
    }
}

/// 去除 JSONC 中位于 `}` / `]` 之前的尾随逗号（字符状态机，尊重字符串）。
fn strip_trailing_commas(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut in_str = false;
    let mut escaped = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == ',' {
            // 向后看是否只剩空白后跟 } 或 ]
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j < chars.len() && (chars[j] == '}' || chars[j] == ']') {
                i += 1; // 跳过该逗号
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// 宽松解析 JSONC（去注释 + 去尾随逗号）。解析失败返回错误而**绝不**回退为空文档。
pub(crate) fn parse_jsonc_lenient(raw: &str) -> Result<Value, String> {
    let cleaned = crate::plugins::declarative::strip_jsonc_comments(raw);
    if let Ok(v) = serde_json::from_str::<Value>(&cleaned) {
        return Ok(v);
    }
    let no_trailing = strip_trailing_commas(&cleaned);
    serde_json::from_str::<Value>(&no_trailing)
        .map_err(|e| format!("ERR_INGRESS_JSONC_PARSE_FAILED|{e}"))
}

pub(crate) fn read_json_for_check(path: &Path) -> Result<Value, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("ERR_INGRESS_CONFIG_READ_FAILED|{} / {e}", path.display()))?;
    serde_json::from_str(&raw)
        .map_err(|e| format!("ERR_INGRESS_CONFIG_INVALID_JSON|{} / {e}", path.display()))
}

pub(crate) fn read_jsonc_for_check(path: &Path) -> Result<Value, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("ERR_INGRESS_CONFIG_READ_FAILED|{} / {e}", path.display()))?;
    parse_jsonc_lenient(&raw)
        .map_err(|e| format!("ERR_INGRESS_CONFIG_INVALID_JSONC|{} / {e}", path.display()))
}

fn read_or(path: &Path, default: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|_| default.to_string())
}

/// 是否为本应用写入 OpenCode 类客户端的 provider id。
///
/// 按厂商拆分组后 id 为 `qwitch-<vendor>`；未带厂商作用域的模型仍落在 `qwitch`。
pub(crate) fn is_qwitch_opencode_provider_id(id: &str) -> bool {
    id == "qwitch" || id.starts_with("qwitch-")
}

/// provider 条目是否确实是本应用写出来的。
///
/// 只看 id 前缀会误伤用户自建的 `qwitch-*` provider（解绑/重写时被静默删掉），因此：
/// - 条目写了 `baseURL` 时，必须指向本机网关（我们只会写 `http://127.0.0.1:<port>/v1`）才算我们的；
/// - 条目没有 `baseURL`（历史/精简形状）时无法判定，按「我们写的」处理，
///   否则会留下再也清不掉的残留分组。
pub(crate) fn is_qwitch_opencode_provider_entry(id: &str, entry: &Value) -> bool {
    if !is_qwitch_opencode_provider_id(id) {
        return false;
    }
    match provider_base_url(entry) {
        Some(base) => is_local_gateway_base_url(base),
        None => true,
    }
}

fn provider_base_url(entry: &Value) -> Option<&str> {
    ["options", "settings"].iter().find_map(|group| {
        entry
            .get(group)
            .and_then(|v| v.get("baseURL"))
            .and_then(Value::as_str)
    })
}

fn is_local_gateway_base_url(base: &str) -> bool {
    let lowered = base.trim().to_ascii_lowercase();
    let rest = lowered
        .strip_prefix("http://")
        .or_else(|| lowered.strip_prefix("https://"))
        .unwrap_or(&lowered);
    let authority = rest.split('/').next().unwrap_or("");
    let host = if authority.starts_with('[') {
        authority
            .split(']')
            .next()
            .unwrap_or("")
            .trim_start_matches('[')
    } else {
        authority
            .rsplit_once(':')
            .map(|(h, _)| h)
            .unwrap_or(authority)
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// 两个 provider 段里都找不到该 id（引用已悬空）。
fn provider_entry_missing(doc: &serde_json::Map<String, Value>, provider_id: &str) -> bool {
    !["provider", "providers"].iter().any(|section| {
        doc.get(*section)
            .and_then(Value::as_object)
            .is_some_and(|pm| pm.contains_key(provider_id))
    })
}

pub(crate) fn remove_qwitch_from_opencode_like(path: &Path) -> Result<(), String> {
    // 文件不存在时直接跳过：解绑不应凭空创建一份空的 "{}" 配置。
    if !path.exists() {
        return Ok(());
    }
    let raw = read_or(path, "{}");
    if raw.trim().is_empty() {
        return Ok(());
    }
    let mut doc: Value = parse_jsonc_lenient(&raw)?;
    if let Some(obj) = doc.as_object_mut() {
        // 先记下哪些 provider 是我们写的，再删：删完之后引用就查不到了。
        let mut ours: Vec<String> = Vec::new();
        for key in ["provider", "providers"] {
            if let Some(pm) = obj.get(key).and_then(Value::as_object) {
                for (id, entry) in pm {
                    if is_qwitch_opencode_provider_entry(id, entry) {
                        ours.push(id.clone());
                    }
                }
            }
        }
        for key in ["provider", "providers"] {
            if let Some(pm) = obj.get_mut(key).and_then(|v| v.as_object_mut()) {
                pm.retain(|id, entry| !is_qwitch_opencode_provider_entry(id, entry));
            }
        }
        for key in ["model", "small_model"] {
            let stale = obj.get(key).and_then(Value::as_str).is_some_and(|s| {
                s.split_once('/').is_some_and(|(pid, _)| {
                    // 我们写过的 provider，或指向一个已不存在的 provider（悬空引用，
                    // 留着只会让客户端默认模型指向空分组）。
                    ours.iter().any(|o| o == pid) || provider_entry_missing(obj, pid)
                })
            });
            if stale {
                obj.remove(key);
            }
        }
    }
    write_private_file_atomic(
        path,
        serde_json::to_string_pretty(&doc)
            .map_err(|e| e.to_string())?
            .as_bytes(),
    )
    .map_err(|e| e.to_string())
}

/// OpenCode / MiMo 共用的 provider 段校验：段位置、baseURL、模型非空、默认模型指向。
///
/// 按厂商拆分组后一个客户端会有多个 `qwitch*` provider，这里逐个校验；
/// 一个都不存在说明 provider 段代际（v1 `provider` / v2 `providers`）选错或写入缺失。
pub(crate) fn verify_opencode_like_provider(
    doc: &Value,
    legacy: bool,
    label: &str,
    path: &Path,
) -> Result<(), String> {
    let section = if legacy { "provider" } else { "providers" };
    let missing = || {
        format!(
            "ERR_INGRESS_CONFIG_MISSING_QWITCH|{label} / {section}.qwitch / {}",
            path.display()
        )
    };
    let providers = doc
        .get(section)
        .and_then(Value::as_object)
        .ok_or_else(missing)?;
    let (group, base_key) = if legacy {
        ("options", "baseURL")
    } else {
        ("settings", "baseURL")
    };
    let mut checked = 0usize;
    let mut our_ids: Vec<&str> = Vec::new();
    for (id, entry) in providers {
        if !is_qwitch_opencode_provider_entry(id, entry) {
            continue;
        }
        checked += 1;
        our_ids.push(id.as_str());
        if entry
            .get(group)
            .and_then(|v| v.get(base_key))
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
        {
            return Err(format!(
                "ERR_INGRESS_CONFIG_MISSING_BASE_URL|{label} / {section}.{id}.{group}"
            ));
        }
        let empty_models = match entry.get("models").and_then(Value::as_object) {
            Some(m) => m.is_empty(),
            None => true,
        };
        if empty_models {
            return Err(format!(
                "ERR_INGRESS_CONFIG_EMPTY_MODELS|{label} / {section}.{id}"
            ));
        }
    }
    if checked == 0 {
        return Err(missing());
    }
    let points_to_qwitch = doc
        .get("model")
        .and_then(Value::as_str)
        .and_then(|m| m.split_once('/'))
        .is_some_and(|(pid, _)| our_ids.contains(&pid));
    if !points_to_qwitch {
        return Err(format!("ERR_INGRESS_CONFIG_MODEL_NOT_QWITCH|{label}"));
    }
    Ok(())
}

pub(crate) fn stored_agent_options(
    db: &QwitchDatabase,
    agent_id: &str,
) -> Option<AgentBindingOptions> {
    db.get_stored_agent_bindings().ok().and_then(|list| {
        list.into_iter()
            .find(|b| b.agent_id.as_str() == agent_id)
            .map(|b| b.options)
    })
}

pub(crate) fn ingress_plan_is_empty(
    agent_id: &AgentId,
    stored: &StoredAgentBinding,
    all_pools: &[AccountPool],
) -> bool {
    !stored.mounted_pool_ids.is_empty()
        && stored
            .mounted_pool_ids
            .iter()
            .any(|pid| all_pools.iter().any(|p| p.id == *pid))
        && crate::domain::compute_ingress_exposed_models(
            Some(agent_id),
            &stored.mounted_pool_ids,
            stored.default_model_key.as_deref(),
            all_pools,
            chrono::Utc::now().timestamp_millis(),
        )
        .is_empty()
}

pub(crate) fn resolve_binding_status(
    stored: &StoredAgentBinding,
    plan_empty: bool,
    drift_reason: Option<String>,
) -> (AgentBindingStatus, Option<String>) {
    if stored.mounted_pool_ids.is_empty() {
        (AgentBindingStatus::Unbound, None)
    } else if plan_empty {
        (AgentBindingStatus::PausedEmptyPlan, None)
    } else if drift_reason.is_some() {
        (AgentBindingStatus::Drifted, drift_reason)
    } else {
        (stored.status, None)
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn write_wiring_file_with_rollback(
    db: &QwitchDatabase,
    master_key: &[u8; 32],
    agent_id: &str,
    config_path: &Path,
    existed: bool,
    original: Option<&[u8]>,
    patched: &[u8],
    base_dir_override: Option<&Path>,
    verify: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let had_existing_stash = db
        .get_agent_stashes(master_key, agent_id)
        .map(|list| !list.is_empty())
        .unwrap_or(false);
    db.save_agent_stash(
        master_key,
        agent_id,
        &config_path.to_string_lossy(),
        existed,
        original,
    )
    .map_err(|e| e.to_string())?;
    verify_no_symlink_components(base_dir_override, config_path)?;
    write_private_file_atomic(config_path, patched).map_err(|e| e.to_string())?;
    if let Err(err) = verify() {
        if let Some(orig) = original {
            let _ = write_private_file_atomic(config_path, orig);
        } else {
            let _ = std::fs::remove_file(config_path);
        }
        if !had_existing_stash {
            let _ = db.delete_agent_stashes(agent_id);
        }
        return Err(err);
    }
    Ok(())
}

pub(crate) fn restore_stashed_files(
    db: &QwitchDatabase,
    master_key: &[u8; 32],
    agent_id: &str,
    base_dir_override: Option<&Path>,
    mut merge: impl FnMut(&str, Option<&[u8]>) -> Option<Option<Vec<u8>>>,
) -> Result<(), String> {
    let stashes = db
        .get_agent_stashes(master_key, agent_id)
        .map_err(|e| e.to_string())?;
    for item in &stashes {
        let p = PathBuf::from(&item.file_path);
        verify_no_symlink_components(base_dir_override, &p)?;
        let orig_opt = if item.original_existed {
            item.original_content.as_deref()
        } else {
            None
        };
        if let Ok(cur_raw) = std::fs::read_to_string(&p) {
            if let Some(merged) = merge(&cur_raw, orig_opt) {
                match merged {
                    Some(bytes) => {
                        write_private_file_atomic(&p, &bytes).map_err(|e| e.to_string())?;
                    }
                    None => {
                        let _ = std::fs::remove_file(&p);
                    }
                }
                continue;
            }
        }
        if item.original_existed {
            if let Some(bytes) = &item.original_content {
                write_private_file_atomic(&p, bytes).map_err(|e| e.to_string())?;
            }
        } else {
            let _ = std::fs::remove_file(&p);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn build_agent_config_snippets(
    agent_id: TargetAgentId,
    mounted_pool_ids: &[String],
    default_model_key: Option<&str>,
    all_pools: &[AccountPool],
    host: &str,
    port: u16,
    options: &AgentBindingOptions,
    is_drifted: bool,
) -> (String, String) {
    let base_url = format!("http://{host}:{port}");
    let exposed = compute_agent_exposed_models(
        agent_id,
        mounted_pool_ids,
        default_model_key,
        all_pools,
        chrono::Utc::now().timestamp_millis(),
    );
    let default_wire = exposed
        .iter()
        .find(|m| m.is_default)
        .or_else(|| exposed.first())
        .map(|m| m.wire_model_id.clone())
        .unwrap_or_else(|| "coding-main/deepseek-v4-pro".to_string());
    // 与真实写入保持同一顺序：不支持 provider 分组的客户端靠厂商聚簇做视觉分组。
    let clustered = cluster_exposed_models_by_vendor(&exposed);
    let token = agent_token(agent_id);
    builtin(agent_id).build_snippets(
        &clustered,
        &default_wire,
        &base_url,
        &token,
        options,
        is_drifted,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_agent_binding_dto(
    agent_id: TargetAgentId,
    stored: &StoredAgentBinding,
    all_pools: &[AccountPool],
    host: &str,
    port: u16,
    global_proxy: bool,
    base_dir_override: Option<&Path>,
    // 批量构建时传入的一次性进程快照；单条构建传 None 由本函数自行探测
    running_snapshot: Option<&str>,
) -> AgentBinding {
    let plugin = builtin(agent_id);
    let paths = plugin.resolve_paths(&stored.options, base_dir_override);
    let mut options = stored.options.clone();
    // 方案为空（绑定仍在、但没有任何可用模型）时，配置是被我们自己主动还原掉的，
    // 不能按「漂移」处理：否则用户只会看到红标 + 一个点了也没用的「修复漂移」。
    let paused_empty_plan = !stored.mounted_pool_ids.is_empty()
        && compute_agent_exposed_models(
            agent_id,
            &stored.mounted_pool_ids,
            stored.default_model_key.as_deref(),
            all_pools,
            chrono::Utc::now().timestamp_millis(),
        )
        .is_empty();
    let drift_reason = if paused_empty_plan {
        None
    } else {
        plugin.check_drift(&stored.mounted_pool_ids, &paths, port, &options)
    };
    if let Some(creds_written) = plugin.dsh_creds_written(&paths) {
        options.dsh_dual_creds_written = Some(creds_written);
    }

    let status = if stored.mounted_pool_ids.is_empty() {
        AgentBindingStatus::Unbound
    } else if paused_empty_plan {
        AgentBindingStatus::PausedEmptyPlan
    } else if drift_reason.is_some() {
        AgentBindingStatus::Drifted
    } else if stored.status == AgentBindingStatus::NeedsRestart {
        AgentBindingStatus::NeedsRestart
    } else {
        AgentBindingStatus::Bound
    };

    let (before_snippet, after_snippet) = build_agent_config_snippets(
        agent_id,
        &stored.mounted_pool_ids,
        stored.default_model_key.as_deref(),
        all_pools,
        host,
        port,
        &options,
        status == AgentBindingStatus::Drifted,
    );

    let proxy_warning = plugin.proxy_warning(global_proxy);

    let restart_hint = if status == AgentBindingStatus::NeedsRestart {
        Some(plugin.restart_hint().into())
    } else {
        None
    };

    AgentBinding {
        agent_id: agent_id.into(),
        name: plugin.display_name().into(),
        subtitle: plugin.subtitle().into(),
        protocol: plugin.protocol(),
        config_path: paths.primary_display,
        installed: paths.installed,
        running: match running_snapshot {
            Some(snapshot) => agent_running_in_snapshot(agent_id, snapshot),
            None => is_agent_app_running(agent_id),
        },
        version: paths.version,
        status,
        mounted_pool_ids: stored.mounted_pool_ids.clone(),
        default_model_key: stored.default_model_key.clone(),
        drift_reason,
        proxy_warning,
        restart_hint,
        last_hit_at: stored.last_hit_at.clone(),
        options,
        gateway_token: Some(agent_token(agent_id)),
        requires_restart_on_gateway_change: plugin.requires_restart_on_gateway_change(),
        before_snippet,
        after_snippet,
    }
}

pub fn inspect_all_agent_bindings(
    db: &QwitchDatabase,
    all_pools: &[AccountPool],
    host: &str,
    port: u16,
    global_proxy: bool,
    base_dir_override: Option<&Path>,
) -> Result<Vec<AgentBinding>, String> {
    // 单个快照服务全部 6 个 Agent：避免每个 Agent 各起一个 pgrep（本机实测省下约 64ms）。
    let snapshot = process_snapshot();
    if base_dir_override.is_none() {
        // 采集失败时不对账：空快照会被当成「进程已关闭」从而误清全部「待重启」状态
        if let Some(s) = snapshot.as_deref() {
            let _ = reconcile_pending_restarts_with_snapshot(db, s);
        }
    }
    let stored_list = db.get_stored_agent_bindings().map_err(|e| e.to_string())?;
    let registry_snapshot = crate::plugins::global_registry_snapshot();
    // 外部插件覆盖同 ID 内置入口时，列表必须展示外部入口；内置 DTO 会让用户
    // 看到一份与实际生效插件不一致的配置。
    let overridden_builtins: HashSet<String> = registry_snapshot
        .as_ref()
        .map(|snapshot| {
            snapshot
                .records
                .keys()
                .filter(|id| snapshot.has_external_override(id))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut out = Vec::with_capacity(TargetAgentId::all().len());
    for agent_id in TargetAgentId::all() {
        if overridden_builtins.contains(agent_id.as_str()) {
            continue;
        }
        if registry_snapshot
            .as_ref()
            .is_some_and(|s| !s.is_enabled(agent_id.as_str()))
        {
            continue;
        }
        let stored = stored_list
            .iter()
            .find(|b| b.agent_id == AgentId::from(agent_id))
            .cloned()
            .unwrap_or_else(|| StoredAgentBinding {
                agent_id: agent_id.into(),
                mounted_pool_ids: Vec::new(),
                default_model_key: None,
                options: default_options_for_agent(agent_id),
                status: AgentBindingStatus::Unbound,
                last_hit_at: None,
            });
        out.push(build_agent_binding_dto(
            agent_id,
            &stored,
            all_pools,
            host,
            port,
            global_proxy,
            base_dir_override,
            snapshot.as_deref(),
        ));
    }

    // T2.5：外部声明式入口也来自注册表快照，列表不再只服务 6 个内置 Agent。
    if let Some(registry_snapshot) = registry_snapshot {
        let mut external_ids: Vec<String> = registry_snapshot
            .ingress_plugins
            .keys()
            .filter(|id| {
                registry_snapshot.is_enabled(id)
                    && (TargetAgentId::from_id(id).is_none()
                        || registry_snapshot.is_external_override(id))
            })
            .cloned()
            .collect();
        external_ids.sort();
        for id in external_ids {
            let Some(plugin) = registry_snapshot.ingress_plugins.get(&id) else {
                continue;
            };
            let Ok(agent_id) = AgentId::new(&id) else {
                continue;
            };
            let stored = stored_list
                .iter()
                .find(|b| b.agent_id == agent_id)
                .cloned()
                .unwrap_or_else(|| StoredAgentBinding {
                    agent_id: agent_id.clone(),
                    mounted_pool_ids: Vec::new(),
                    default_model_key: None,
                    options: plugin.default_options(),
                    status: AgentBindingStatus::Unbound,
                    last_hit_at: None,
                });
            out.push(plugin.binding_dto_with_snapshot(
                &stored,
                all_pools,
                host,
                port,
                global_proxy,
                base_dir_override,
                snapshot.as_deref(),
            ));
        }
    }
    // 应用插件中心保存的入口排序：已排序的入口按位次在前，未出现在
    // 排序表中的入口（新添加/内置）保持默认相对顺序追加。
    let ingress_order = db.list_plugin_orders("ingress").unwrap_or_default();
    if !ingress_order.is_empty() {
        out.sort_by(|a, b| {
            let rank = |binding: &AgentBinding| {
                ingress_order
                    .iter()
                    .position(|id| id == binding.agent_id.as_str())
            };
            match (rank(a), rank(b)) {
                (Some(x), Some(y)) => x.cmp(&y),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
        });
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
pub fn apply_agent_wiring(
    db: &QwitchDatabase,
    master_key: &[u8; 32],
    agent_id: TargetAgentId,
    mounted_pool_ids: &[String],
    default_model_key: Option<&str>,
    options: &AgentBindingOptions,
    all_pools: &[AccountPool],
    host: &str,
    port: u16,
    global_proxy: bool,
    base_dir_override: Option<&Path>,
) -> Result<AgentBinding, String> {
    if mounted_pool_ids.is_empty() {
        return unbind_and_restore_agent(
            db,
            master_key,
            agent_id,
            all_pools,
            host,
            port,
            global_proxy,
            base_dir_override,
        );
    }

    let plugin = builtin(agent_id);
    let mut clean_opts = options.clone();
    let paths = plugin.resolve_paths(&clean_opts, base_dir_override);
    // 顺手清掉上一次异常退出（进程在 rename 前被杀）遗留的 Qwitch 临时文件：
    // 对 `.credentials.yaml` 这类目标，残留临时文件就是一份长期躺着的明文凭据副本。
    for p in &paths.files {
        if let Some(dir) = p.parent() {
            sweep_stale_qwitch_tmp_files(dir);
        }
    }
    let had_existing_stash = db
        .get_agent_stashes(master_key, agent_id.as_str())
        .map(|list| !list.is_empty())
        .unwrap_or(false);
    stash_original_files(db, master_key, agent_id, &paths.files)?;

    let exposed = compute_agent_exposed_models(
        agent_id,
        mounted_pool_ids,
        default_model_key,
        all_pools,
        chrono::Utc::now().timestamp_millis(),
    );
    let default_item = exposed
        .iter()
        .find(|m| m.is_default)
        .or_else(|| exposed.first());
    let effective_default_key = default_item.map(|m| m.key.clone());
    let default_wire = default_item
        .map(|m| m.wire_model_id.clone())
        .unwrap_or_else(|| "coding-main/deepseek-v4-pro".into());
    // 写入前按厂商聚簇：Codex / DSH / ZCode / MiniMax Code 的模型选择器只按列表顺序展示，
    // 同厂商模型必须相邻才能看出「厂商 → 模型」的层级。
    let exposed = cluster_exposed_models_by_vendor(&exposed);
    let base_url = format!("http://{host}:{port}");
    let token = agent_token(agent_id);

    // 写盘前拍内存「操作前快照」：严格区分「文件不存在」与「读取失败」，
    // 防止权限/占锁错误被误记成 None 而在回滚时 remove_file 删掉用户原有配置文件。
    let mut pre_op_snapshot: Vec<(PathBuf, Option<Vec<u8>>)> =
        Vec::with_capacity(paths.files.len());
    for p in &paths.files {
        match std::fs::read(p) {
            Ok(bytes) => pre_op_snapshot.push((p.clone(), Some(bytes))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                pre_op_snapshot.push((p.clone(), None));
            }
            Err(e) => {
                return Err(format!(
                    "ERR_WIRING_PRE_OP_READ_FAILED|{} / {e}",
                    p.display()
                ));
            }
        }
    }

    // 将整套多文件写入包成一次逻辑事务：任一文件失败即按操作前快照回滚已写文件，
    // 避免留下“半新半旧”的 Agent 配置。
    let write_result: Result<(), String> = (|| {
        {
            let mut ctx = WriteCtx {
                exposed: &exposed,
                default_wire: &default_wire,
                base_url: &base_url,
                token: &token,
                options: &mut clean_opts,
            };
            plugin.write_config(&paths, &mut ctx)?;
        }
        // 落盘自检：写成功 ≠ 写对了。校验不过就按操作前快照回滚，别留一份上游读不了的配置。
        plugin.verify_written(&paths, &clean_opts)?;
        Ok(())
    })();
    if let Err(e) = write_result {
        for (p, prev_bytes) in &pre_op_snapshot {
            match prev_bytes {
                Some(bytes) => {
                    let _ = write_private_file_atomic(p, bytes);
                }
                None => {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
        if !had_existing_stash {
            let _ = db.delete_agent_stashes(agent_id.as_str());
        }
        return Err(format!("ERR_INGRESS_WRITE_CONFIG_ROLLED_BACK|{e}"));
    }

    let (next_status, running_snapshot) = if plugin.restart_on_apply() {
        if base_dir_override.is_none() {
            match process_snapshot() {
                Some(snapshot) => {
                    let pids = agent_pids_in_snapshot(agent_id, &snapshot);
                    if pids.is_empty() {
                        clean_opts.pending_restart_pids = None;
                        (AgentBindingStatus::Bound, Some(snapshot))
                    } else {
                        clean_opts.pending_restart_pids = Some(pids);
                        (AgentBindingStatus::NeedsRestart, Some(snapshot))
                    }
                }
                None => {
                    // 快照采集失败：无法确认客户端是否仍在运行，保守标记「待重启」。
                    // 误报「待重启」只是多一次提示；误记「已生效」会让客户端一直跑旧配置
                    // 而界面显示已生效，用户无从察觉。pending_restart_pids 留空，
                    // 下次快照成功时由 reconcile 的兼容分支补录当前 PID。
                    clean_opts.pending_restart_pids = None;
                    (AgentBindingStatus::NeedsRestart, None)
                }
            }
        } else {
            clean_opts.pending_restart_pids = None;
            (AgentBindingStatus::NeedsRestart, None)
        }
    } else {
        clean_opts.pending_restart_pids = None;
        (AgentBindingStatus::Bound, None)
    };

    let stored = StoredAgentBinding {
        agent_id: agent_id.into(),
        mounted_pool_ids: mounted_pool_ids.to_vec(),
        default_model_key: effective_default_key,
        options: clean_opts,
        status: next_status,
        last_hit_at: None,
    };
    db.upsert_agent_binding(&stored)
        .map_err(|e| e.to_string())?;

    Ok(build_agent_binding_dto(
        agent_id,
        &stored,
        all_pools,
        host,
        port,
        global_proxy,
        base_dir_override,
        running_snapshot.as_deref(),
    ))
}

/// 清除单个 Agent 的 Qwitch 配置。
/// - `mode == "restore"`：有 stash 则精确还原，否则回退为强制清除；
/// - `mode == "force"`：忽略 stash，仅删除 Qwitch 写入。
#[allow(clippy::too_many_arguments)]
pub fn clear_agent_wiring(
    db: &QwitchDatabase,
    master_key: &[u8; 32],
    agent_id: TargetAgentId,
    all_pools: &[AccountPool],
    host: &str,
    port: u16,
    global_proxy: bool,
    base_dir_override: Option<&Path>,
    mode: &str,
) -> Result<AgentBinding, String> {
    let plugin = builtin(agent_id);
    let stashes = db
        .get_agent_stashes(master_key, agent_id.as_str())
        .map_err(|e| e.to_string())?;
    if mode != "force" && !stashes.is_empty() {
        return unbind_and_restore_agent(
            db,
            master_key,
            agent_id,
            all_pools,
            host,
            port,
            global_proxy,
            base_dir_override,
        );
    }
    let existing_opts = stored_agent_options(db, agent_id.as_str())
        .unwrap_or_else(|| default_options_for_agent(agent_id));
    let paths = plugin.resolve_paths(&existing_opts, base_dir_override);
    plugin.remove_qwitch(&paths)?;
    let _ = db.delete_agent_stashes(agent_id.as_str());
    let mut existing_opts = existing_opts;
    existing_opts.pending_restart_pids = None;
    let stored = StoredAgentBinding {
        agent_id: agent_id.into(),
        mounted_pool_ids: Vec::new(),
        default_model_key: None,
        options: existing_opts,
        status: AgentBindingStatus::Unbound,
        last_hit_at: None,
    };
    db.upsert_agent_binding(&stored)
        .map_err(|e| e.to_string())?;
    Ok(build_agent_binding_dto(
        agent_id,
        &stored,
        all_pools,
        host,
        port,
        global_proxy,
        base_dir_override,
        None,
    ))
}

/// 沿受控锚点之下逐段检查 `target` 及其父目录，拒绝任何符号链接（防止目录被替换后跳出写入/删除）。
///
/// 锚点选择优先使用调用方显式传入的 `anchor`；否则若位于用户主目录或系统临时目录下，
/// 只校验锚点**之下**的相对路径段，避免误拦 macOS 系统级 `/var -> /private/var`、`/tmp -> /private/tmp`。
pub(crate) fn verify_no_symlink_components(
    anchor: Option<&Path>,
    target: &Path,
) -> Result<(), String> {
    let resolved_anchor: Option<PathBuf> = anchor.map(PathBuf::from).or_else(|| {
        let mut candidates = Vec::new();
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            candidates.push(PathBuf::from(home));
        }
        candidates.push(std::env::temp_dir());
        candidates.into_iter().find(|base| target.starts_with(base))
    });

    if let Some(base) = resolved_anchor {
        if let Ok(rel) = target.strip_prefix(&base) {
            let mut probe = base;
            for comp in rel.components() {
                probe.push(comp);
                if let Ok(meta) = std::fs::symlink_metadata(&probe) {
                    if meta.file_type().is_symlink() {
                        return Err(format!("ERR_WIRING_SYMLINK_FORBIDDEN|{}", probe.display()));
                    }
                }
            }
            return Ok(());
        }
    }

    // 兜底：无匹配锚点时，逐段检查 target，跳过 macOS 系统根符号链接。
    let mut probe = PathBuf::new();
    for comp in target.components() {
        probe.push(comp);
        #[cfg(target_os = "macos")]
        if matches!(probe.to_str(), Some("/var") | Some("/tmp") | Some("/etc")) {
            continue;
        }
        if let Ok(meta) = std::fs::symlink_metadata(&probe) {
            if meta.file_type().is_symlink() {
                return Err(format!("ERR_WIRING_SYMLINK_FORBIDDEN|{}", probe.display()));
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn unbind_and_restore_agent(
    db: &QwitchDatabase,
    master_key: &[u8; 32],
    agent_id: TargetAgentId,
    all_pools: &[AccountPool],
    host: &str,
    port: u16,
    global_proxy: bool,
    base_dir_override: Option<&Path>,
) -> Result<AgentBinding, String> {
    let plugin = builtin(agent_id);
    let stashes = db
        .get_agent_stashes(master_key, agent_id.as_str())
        .map_err(|e| e.to_string())?;

    let existing_opts = stored_agent_options(db, agent_id.as_str())
        .unwrap_or_else(|| default_options_for_agent(agent_id));

    if stashes.is_empty() {
        let paths = plugin.resolve_paths(&existing_opts, base_dir_override);
        plugin.remove_qwitch(&paths)?;
    } else {
        for item in &stashes {
            let p = PathBuf::from(&item.file_path);
            verify_no_symlink_components(base_dir_override, &p)?;
            if plugin.restore_stashed(
                &p,
                item.original_existed,
                item.original_content.as_deref(),
            )? {
                continue;
            }

            if item.original_existed {
                if let Some(bytes) = &item.original_content {
                    write_private_file_atomic(&p, bytes).map_err(|e| e.to_string())?;
                }
            } else {
                let _ = std::fs::remove_file(&p);
            }
        }
    }

    let _ = db.delete_agent_stashes(agent_id.as_str());

    let mut existing_opts = existing_opts;
    existing_opts.pending_restart_pids = None;
    let stored = StoredAgentBinding {
        agent_id: agent_id.into(),
        mounted_pool_ids: Vec::new(),
        default_model_key: None,
        options: existing_opts,
        status: AgentBindingStatus::Unbound,
        last_hit_at: None,
    };
    db.upsert_agent_binding(&stored)
        .map_err(|e| e.to_string())?;

    Ok(build_agent_binding_dto(
        agent_id,
        &stored,
        all_pools,
        host,
        port,
        global_proxy,
        base_dir_override,
        None,
    ))
}

#[cfg(target_os = "macos")]
pub(crate) fn open_cmd() -> Command {
    // 关键：dev/宿主进程可能带有 ELECTRON_RUN_AS_NODE=1，`open` 会把它传给被拉起的
    // Electron 应用（ZCode/MiMo/Codex 等），使其以 Node 模式启动后立刻退出。这里显式清除。
    let mut c = Command::new("open");
    c.env_remove("ELECTRON_RUN_AS_NODE");
    c
}

/// 限时执行一个外部命令：`osascript` / `open` / `pkill` 都可能被应用自身的模态框
/// （未保存文档、更新提示）或 LaunchServices 卡住，裸等会让整条「接入 Agent」命令
/// 永远不返回。超时按「未成功」处理，由调用方走既有的兜底分支。
#[cfg(target_os = "macos")]
pub(crate) fn run_bounded(cmd: Command, secs: u64) -> Option<std::process::Output> {
    crate::platform::run_command_with_timeout(cmd, std::time::Duration::from_secs(secs)).ok()
}

/// `Command::args/arg` 返回 `&mut Command`，而限时执行需要按值拿走；这里收敛成一行。
#[cfg(target_os = "macos")]
pub(crate) fn cmd_with(mut cmd: Command, f: impl FnOnce(&mut Command) -> &mut Command) -> Command {
    f(&mut cmd);
    cmd
}

#[cfg(target_os = "macos")]
pub(crate) fn pgrep_exact(name: &str) -> bool {
    run_bounded(cmd_with(Command::new("pgrep"), |c| c.args(["-x", name])), 5)
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "macos")]
pub(crate) fn restart_macos_app(app_name: &str, bundle_id: &str, app_path: &str) {
    let running = proc_matches(app_path);
    if running {
        // 优雅退出（若在运行）：osascript quit → 等待 → 杀掉该 bundle 的残留辅助进程
        let mut quit = Command::new("osascript");
        quit.args(["-e", &format!("tell application \"{app_name}\" to quit")]);
        let _ = run_bounded(quit, 5);
        for _ in 0..24 {
            std::thread::sleep(std::time::Duration::from_millis(250));
            if !proc_matches(app_path) {
                break;
            }
        }
        let _ = run_bounded(
            cmd_with(Command::new("pkill"), |c| c.args(["-f", app_path])),
            5,
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    // 优先按 bundle id 打开（对已退出/未运行都可靠），失败再用 .app 路径
    let opened = run_bounded(cmd_with(open_cmd(), |c| c.args(["-b", bundle_id])), 10)
        .is_some_and(|o| o.status.success());
    if !opened {
        let _ = run_bounded(cmd_with(open_cmd(), |c| c.arg(app_path)), 10);
    }
}

/// 查询 Windows 进程的可执行文件路径。
///
/// `tasklist` 只给进程名，不给路径；要"重启"就必须先拿到原 exe 路径，否则无法拉起。
/// 仅在用户点「重启客户端」这类低频操作时调用，单次约 300~800ms，可接受。
#[cfg(target_os = "windows")]
fn windows_process_exe_path(exe_name: &str) -> Option<PathBuf> {
    // Get-Process 的 -Name 不带 .exe 后缀（大小写不敏感剥离）
    let stem = if exe_name.len() > 4 && exe_name[exe_name.len() - 4..].eq_ignore_ascii_case(".exe")
    {
        &exe_name[..exe_name.len() - 4]
    } else {
        exe_name
    };
    // exe 名来自内置常量表（running_exe_name），不含引号，可安全内插；
    // 仍用单引号包裹，避免名称中的空格/括号破坏 PowerShell 语法。
    let script = format!(
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
         Get-Process -Name '{stem}' -ErrorAction SilentlyContinue | \
         Where-Object {{ $_.Path }} | Select-Object -First 1 -ExpandProperty Path"
    );
    // 优先用绝对路径的 powershell.exe：GUI 进程的 PATH 未必包含 System32
    let ps = std::env::var_os("SystemRoot")
        .map(|root| {
            PathBuf::from(root)
                .join("System32")
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe")
        })
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("powershell"));
    let mut cmd = Command::new(ps);
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
    crate::platform::hide_console_std(&mut cmd);
    let out =
        crate::platform::run_command_with_timeout(cmd, std::time::Duration::from_secs(15)).ok()?;
    if !out.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    }
}

/// 结束指定进程名的全部实例：先优雅关闭，等待退出，超时后强制结束。
#[cfg(target_os = "windows")]
fn terminate_windows_process(exe_name: &str) {
    let mut graceful = Command::new("taskkill");
    graceful.args(["/IM", exe_name]);
    crate::platform::hide_console_std(&mut graceful);
    // 进程不存在时 taskkill 返回非 0，属正常情况，无需区分；限时执行避免被挂死
    let _ = crate::platform::run_command_with_timeout(graceful, std::time::Duration::from_secs(5));
    // 优雅结束轮询。快照采集失败时**不能**当作「进程已退出」（否则会在进程仍存活时
    // 提前返回，随后 restart 拉起第二个实例），但也不能无上限重试 —— 每次失败都要
    // 白等一个 5s 超时，24 轮最坏可达 126s。连续 2 次失败即转强杀（taskkill /F /T 幂等）。
    let mut consecutive_snapshot_failures = 0u32;
    for _ in 0..24 {
        match process_snapshot() {
            Some(snap) => {
                consecutive_snapshot_failures = 0;
                if !contains_ignore_ascii_case(&snap, exe_name) {
                    return;
                }
            }
            None => {
                consecutive_snapshot_failures += 1;
                if consecutive_snapshot_failures >= 2 {
                    break;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let mut force = Command::new("taskkill");
    force.args(["/F", "/T", "/IM", exe_name]);
    crate::platform::hide_console_std(&mut force);
    let _ = crate::platform::run_command_with_timeout(force, std::time::Duration::from_secs(5));
    std::thread::sleep(std::time::Duration::from_millis(300));
}

/// Windows 下重启桌面客户端：取原 exe 路径 → 结束旧实例 → 用同一路径重新拉起。
///
/// 与 macOS 的差异：Windows 没有 `open -a <bundle-id>` 这种按应用标识启动的机制，
/// 只能依赖进程自身的可执行文件路径；因此**仅在客户端正在运行时**才能完成重启。
/// 若取不到路径或拉起失败，返回 `Err` 以免前端误以为已重启生效。
#[cfg(target_os = "windows")]
pub(crate) fn restart_windows_exes(
    exe_names: &[&'static str],
    extra_args: &[String],
) -> Result<(), String> {
    let snap = process_snapshot();
    let Some(exe_name) = exe_names.iter().copied().find(|exe| {
        snap.as_deref().is_some_and(|s| {
            s.lines().any(|line| {
                let trimmed = line.trim();
                if trimmed.starts_with('"') {
                    trimmed
                        .split(',')
                        .next()
                        .map(|col| col.trim_matches('"').eq_ignore_ascii_case(exe))
                        .unwrap_or(false)
                } else {
                    contains_ignore_ascii_case(trimmed, exe)
                }
            })
        })
    }) else {
        return Ok(());
    };
    let exe_path = windows_process_exe_path(exe_name).filter(|p| p.is_file());
    let Some(path) = exe_path else {
        return Err(format!("ERR_INGRESS_RESTART_EXE_NOT_FOUND|{exe_name}"));
    };
    terminate_windows_process(exe_name);
    let mut cmd = Command::new(path);
    cmd.env_remove("ELECTRON_RUN_AS_NODE")
        .env_remove("NODE_OPTIONS");
    for arg in extra_args {
        cmd.arg(arg);
    }
    cmd.spawn()
        .map_err(|e| format!("ERR_INGRESS_RESTART_FAILED|{exe_name} / {e}"))?;
    Ok(())
}

#[cfg(target_os = "windows")]
pub(crate) fn restart_windows_app(
    agent_id: TargetAgentId,
    exe_names: &[&'static str],
    claude_isolated: bool,
) -> Result<(), String> {
    let mut extra_args = Vec::new();
    if agent_id == TargetAgentId::ClaudeDesktop && claude_isolated {
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            let isolated_dir = PathBuf::from(local_app_data).join("Claude-Qwitch-3p");
            extra_args.push(format!("--user-data-dir={}", isolated_dir.display()));
        }
    }
    restart_windows_exes(exe_names, &extra_args)
}

pub fn restart_agent_process(
    db: &QwitchDatabase,
    agent_id: TargetAgentId,
    all_pools: &[AccountPool],
    host: &str,
    port: u16,
    global_proxy: bool,
    base_dir_override: Option<&Path>,
) -> Result<AgentBinding, String> {
    let plugin = builtin(agent_id);
    let stored_list = db.get_stored_agent_bindings().map_err(|e| e.to_string())?;
    let mut stored = stored_list
        .into_iter()
        .find(|b| b.agent_id == AgentId::from(agent_id))
        .unwrap_or_else(|| StoredAgentBinding {
            agent_id: agent_id.into(),
            mounted_pool_ids: Vec::new(),
            default_model_key: None,
            options: default_options_for_agent(agent_id),
            status: AgentBindingStatus::Unbound,
            last_hit_at: None,
        });

    if base_dir_override.is_none() {
        plugin.restart_process(&stored.options)?;
    }

    stored.options.pending_restart_pids = None;
    stored.status = if stored.mounted_pool_ids.is_empty() {
        AgentBindingStatus::Unbound
    } else {
        AgentBindingStatus::Bound
    };
    db.upsert_agent_binding(&stored)
        .map_err(|e| e.to_string())?;

    Ok(build_agent_binding_dto(
        agent_id,
        &stored,
        all_pools,
        host,
        port,
        global_proxy,
        base_dir_override,
        None,
    ))
}

/// 按开放 `AgentId` 解析入口插件。
///
/// 内置 Agent 直接走既有的内置接线函数；外部 Agent 必须存在于当前注册表快照
/// 且未被停用，否则返回明确错误，避免 UI 上的绑定操作静默失败。
fn resolve_ingress_plugin(agent_id: &AgentId) -> Result<Arc<dyn IngressPlugin>, String> {
    crate::plugins::snapshot::global_ingress_plugin(agent_id.as_str())
        .ok_or_else(|| format!("ERR_INGRESS_PLUGIN_NOT_FOUND|{agent_id}"))
}

/// 解绑/清理用入口插件解析：即使插件已被停用，仍允许读取已注册实例完成配置还原。
fn resolve_ingress_plugin_for_cleanup(
    agent_id: &AgentId,
) -> Result<Arc<dyn IngressPlugin>, String> {
    if let Some(snapshot) = crate::plugins::global_registry_snapshot() {
        if let Some(plugin) = snapshot.ingress_plugins.get(agent_id.as_str()) {
            return Ok(Arc::clone(plugin));
        }
    }
    Err(format!("ERR_INGRESS_PLUGIN_NOT_FOUND|{agent_id}"))
}

/// [`apply_agent_wiring`] 的开放 ID 版本：外部声明式 Ingress 复用同一条挂载路径。
///
/// `mounted_pool_ids` 为空时与内置语义一致——解绑并还原原配置，不写入空绑定。
#[allow(clippy::too_many_arguments)]
pub fn apply_agent_wiring_for(
    db: &QwitchDatabase,
    master_key: &[u8; 32],
    agent_id: &AgentId,
    mounted_pool_ids: &[String],
    default_model_key: Option<&str>,
    options: &AgentBindingOptions,
    all_pools: &[AccountPool],
    host: &str,
    port: u16,
    global_proxy: bool,
    base_dir_override: Option<&Path>,
) -> Result<AgentBinding, String> {
    if mounted_pool_ids.is_empty() {
        return unbind_and_restore_agent_for(
            db,
            master_key,
            agent_id,
            all_pools,
            host,
            port,
            global_proxy,
            base_dir_override,
        );
    }
    ensure_ingress_enabled(agent_id)?;
    if !has_external_override(agent_id) {
        if let Some(builtin) = agent_id.builtin() {
            return apply_agent_wiring(
                db,
                master_key,
                builtin,
                mounted_pool_ids,
                default_model_key,
                options,
                all_pools,
                host,
                port,
                global_proxy,
                base_dir_override,
            );
        }
    }
    resolve_ingress_plugin(agent_id)?.apply_wiring(
        db,
        master_key,
        mounted_pool_ids,
        default_model_key,
        options,
        all_pools,
        host,
        port,
        global_proxy,
        base_dir_override,
    )
}

/// [`clear_agent_wiring`] 的开放 ID 版本。
#[allow(clippy::too_many_arguments)]
pub fn clear_agent_wiring_for(
    db: &QwitchDatabase,
    master_key: &[u8; 32],
    agent_id: &AgentId,
    all_pools: &[AccountPool],
    host: &str,
    port: u16,
    global_proxy: bool,
    base_dir_override: Option<&Path>,
    mode: &str,
) -> Result<AgentBinding, String> {
    if !has_external_override(agent_id) {
        if let Some(builtin) = agent_id.builtin() {
            return clear_agent_wiring(
                db,
                master_key,
                builtin,
                all_pools,
                host,
                port,
                global_proxy,
                base_dir_override,
                mode,
            );
        }
    }
    let binding = resolve_ingress_plugin_for_cleanup(agent_id)?.clear_wiring(
        db,
        master_key,
        mode,
        all_pools,
        host,
        port,
        global_proxy,
        base_dir_override,
    )?;
    Ok(binding)
}

/// [`unbind_and_restore_agent`] 的开放 ID 版本。
#[allow(clippy::too_many_arguments)]
pub fn unbind_and_restore_agent_for(
    db: &QwitchDatabase,
    master_key: &[u8; 32],
    agent_id: &AgentId,
    all_pools: &[AccountPool],
    host: &str,
    port: u16,
    global_proxy: bool,
    base_dir_override: Option<&Path>,
) -> Result<AgentBinding, String> {
    if !has_external_override(agent_id) {
        if let Some(builtin) = agent_id.builtin() {
            return unbind_and_restore_agent(
                db,
                master_key,
                builtin,
                all_pools,
                host,
                port,
                global_proxy,
                base_dir_override,
            );
        }
    }
    let binding = resolve_ingress_plugin_for_cleanup(agent_id)?.unbind_and_restore(
        db,
        master_key,
        all_pools,
        host,
        port,
        global_proxy,
        base_dir_override,
    )?;
    Ok(binding)
}

/// [`restart_agent_process`] 的开放 ID 版本。
///
/// 内置 Agent 仍调用真实的重启流程；外部插件通过 `restart_client` 自行决定
/// 是否支持自动重启（声明式入口目前只提示用户手动重启）。
#[allow(clippy::too_many_arguments)]
pub fn restart_agent_process_for(
    db: &QwitchDatabase,
    agent_id: &AgentId,
    all_pools: &[AccountPool],
    host: &str,
    port: u16,
    global_proxy: bool,
    base_dir_override: Option<&Path>,
) -> Result<AgentBinding, String> {
    ensure_ingress_enabled(agent_id)?;
    if !has_external_override(agent_id) {
        if let Some(builtin) = agent_id.builtin() {
            return restart_agent_process(
                db,
                builtin,
                all_pools,
                host,
                port,
                global_proxy,
                base_dir_override,
            );
        }
    }

    let plugin = resolve_ingress_plugin(agent_id)?;
    let mut stored = db
        .get_stored_agent_bindings()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|b| b.agent_id == *agent_id)
        .unwrap_or_else(|| StoredAgentBinding {
            agent_id: agent_id.clone(),
            mounted_pool_ids: Vec::new(),
            default_model_key: None,
            options: plugin.default_options(),
            status: AgentBindingStatus::Unbound,
            last_hit_at: None,
        });

    if base_dir_override.is_none() {
        plugin.restart_client(&stored.options)?;
    }

    stored.options.pending_restart_pids = None;
    stored.status = if stored.mounted_pool_ids.is_empty() {
        AgentBindingStatus::Unbound
    } else {
        AgentBindingStatus::Bound
    };
    db.upsert_agent_binding(&stored)
        .map_err(|e| e.to_string())?;

    Ok(plugin.binding_dto(
        &stored,
        all_pools,
        host,
        port,
        global_proxy,
        base_dir_override,
    ))
}

/// 当前可操作的入口 Agent：6 个内置 Agent + 已启用的外部声明式入口。
///
/// 供「断开全部 Agent」这类批量命令使用，避免只清理内置 Agent 而漏掉外部入口。
pub fn list_ingress_agent_ids() -> Vec<AgentId> {
    let snapshot = crate::plugins::global_registry_snapshot();
    let mut ids: Vec<AgentId> = TargetAgentId::all()
        .into_iter()
        .filter(|agent| {
            snapshot
                .as_ref()
                .is_none_or(|s| s.is_enabled(agent.as_str()))
        })
        .map(AgentId::from)
        .collect();
    if let Some(snapshot) = snapshot {
        let mut external: Vec<String> = snapshot
            .ingress_plugins
            .keys()
            .filter(|id| TargetAgentId::from_id(id).is_none() && snapshot.is_enabled(id))
            .cloned()
            .collect();
        external.sort();
        ids.extend(external.iter().filter_map(|id| AgentId::new(id).ok()));
    }
    ids
}

#[cfg(test)]
#[path = "common_tests.rs"]
mod tests;
