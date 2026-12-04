use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::adapter::write_private_file_atomic;
use crate::domain::{
    compute_agent_exposed_models, AccountPool, AgentBinding, AgentBindingOptions,
    AgentBindingStatus, AgentExposedModel, AgentId, TargetAgentId, WireProtocolKind,
};
use crate::storage::pools::StoredAgentBinding;
use crate::storage::QwitchDatabase;

const CLAUDE_CONFIG_UUID: &str = "00000000-0000-4000-8000-717769746368";

/// 转义双引号 YAML 字符串中的控制字符与引号，防止池名称/模型名破坏配置。
fn escape_yaml_double_quoted(raw: &str) -> String {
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
fn escape_toml_basic_string(raw: &str) -> String {
    escape_yaml_double_quoted(raw)
}

/// DSH 客户端可选思考档：声明给 `dsh-llm-pi-ai` 的 `reasoningEfforts`。
///
/// 只在该模型真实支持思考时返回；Trae/豆包按实时声明裁剪，其余工具给统一正向档位。
/// 客户端自行选择档位，网关负责把统一档位翻译成上游字段。
fn client_reasoning_levels(m: &AgentExposedModel) -> Vec<&'static str> {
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
            if has(&["xhigh", "x_high", "extra_high"]) || (tool_id == "doubaowork" && has(&["max"]))
            {
                levels.push("xhigh");
            }
            return levels;
        }
    }
    vec!["low", "medium", "high", "xhigh"]
}

fn dsh_reasoning_yaml(m: &AgentExposedModel) -> String {
    let levels = client_reasoning_levels(m);
    if levels.is_empty() {
        return String::new();
    }
    let mut out = String::from("\n            reasoningEfforts:");
    for level in levels {
        out.push_str(&format!("\n              {level}: \"{level}\""));
    }
    out
}

/// OpenCode v2 的模型变体：客户端可在模型选择器里切换，`body` 会合并进请求体。
fn opencode_reasoning_variants(m: &AgentExposedModel) -> Option<Value> {
    let levels = client_reasoning_levels(m);
    if levels.is_empty() {
        return None;
    }
    Some(Value::Array(
        levels
            .iter()
            .map(|level| json!({ "id": level, "body": { "reasoning_effort": level } }))
            .collect(),
    ))
}

fn build_dsh_models_yaml(exposed: &[AgentExposedModel], default_wire: &str) -> String {
    if exposed.is_empty() {
        format!(
            "          - id: \"{}\"\n            name: \"Qwitch Default\"\n            contextWindow: 200000\n            maxTokens: 64000\n            input: [text, image]",
            escape_yaml_double_quoted(default_wire)
        )
    } else {
        exposed
            .iter()
            .map(|m| {
                let (ctx, out) = effective_agent_limits(m, 200_000, 64_000);
                format!(
                    "          - id: \"{}\"\n            name: \"{}\"\n            contextWindow: {ctx}\n            maxTokens: {out}\n            input: [text, image]{}",
                    escape_yaml_double_quoted(&m.wire_model_id),
                    escape_yaml_double_quoted(&m.display_name),
                    dsh_reasoning_yaml(m)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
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
                return ("node_ready".into(), format!("Node {ver} (回退)"));
            }
        }
    }

    ("missing".into(), "未检测到 Bun/Node".into())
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
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
}

struct AgentPaths {
    primary_display: String,
    files: Vec<PathBuf>,
    installed: bool,
    version: String,
}

fn resolve_agent_paths(
    agent_id: TargetAgentId,
    options: &AgentBindingOptions,
    base_dir_override: Option<&Path>,
) -> AgentPaths {
    let home = home_dir();
    match agent_id {
        TargetAgentId::ClaudeDesktop => {
            let isolated = options.claude_isolated_twin.unwrap_or(false);
            let (base_support, active_dir, official_3p_dir) = if let Some(base) = base_dir_override
            {
                (
                    base.to_path_buf(),
                    base.join(if isolated {
                        "Claude-Qwitch-3p"
                    } else {
                        "Claude-3p"
                    }),
                    base.join("Claude-3p"),
                )
            } else {
                #[cfg(target_os = "macos")]
                {
                    let app_sup = home.join("Library/Application Support");
                    let active = app_sup.join(if isolated {
                        "Claude-Qwitch-3p"
                    } else {
                        "Claude-3p"
                    });
                    (app_sup.clone(), active, app_sup.join("Claude-3p"))
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let app_sup = std::env::var_os("LOCALAPPDATA")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| home.join("AppData/Local"));
                    let active = app_sup.join(if isolated {
                        "Claude-Qwitch-3p"
                    } else {
                        "Claude-3p"
                    });
                    (app_sup.clone(), active, app_sup.join("Claude-3p"))
                }
            };
            let main_cfg = if base_dir_override.is_some() {
                base_support.join("Claude/claude_desktop_config.json")
            } else {
                #[cfg(target_os = "macos")]
                {
                    base_support.join("Claude/claude_desktop_config.json")
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let roaming = std::env::var_os("APPDATA")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| home.join("AppData/Roaming"));
                    roaming.join("Claude/claude_desktop_config.json")
                }
            };
            let lib_dir = active_dir.join("configLibrary");
            let official_3p_lib = official_3p_dir.join("configLibrary");
            let installed = base_dir_override.is_some()
                || main_cfg.parent().is_some_and(|p| p.exists())
                || active_dir.exists()
                || official_3p_dir.exists();
            let mut files = vec![
                main_cfg,
                lib_dir.join(format!("{CLAUDE_CONFIG_UUID}.json")),
                lib_dir.join("_meta.json"),
                official_3p_dir.join("claude_desktop_config.json"),
            ];
            if official_3p_dir != active_dir {
                files.push(official_3p_lib.join(format!("{CLAUDE_CONFIG_UUID}.json")));
                files.push(official_3p_lib.join("_meta.json"));
                files.push(active_dir.join("claude_desktop_config.json"));
            }
            AgentPaths {
                primary_display: if isolated {
                    "~/Library/Application Support/Claude-Qwitch-3p & Claude-3p/".into()
                } else {
                    "~/Library/Application Support/Claude-3p/configLibrary/".into()
                },
                files,
                installed,
                version: "2.x 3p".into(),
            }
        }
        TargetAgentId::Opencode => {
            let dir = if let Some(base) = base_dir_override {
                base.join("opencode")
            } else if let Ok(custom) = std::env::var("OPENCODE_CONFIG_DIR") {
                PathBuf::from(custom)
            } else {
                home.join(".config/opencode")
            };
            let cfg_file = ["opencode.jsonc", "opencode.json", "config.json"]
                .iter()
                .map(|name| dir.join(name))
                .find(|p| p.exists())
                .unwrap_or_else(|| dir.join("opencode.jsonc"));
            let mut version_cmd = Command::new("opencode");
            version_cmd.arg("--version");
            crate::platform::hide_console_std(&mut version_cmd);
            let version = crate::platform::run_command_with_timeout(version_cmd, PROBE_TIMEOUT)
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "2.x".into());
            let installed = base_dir_override.is_some() || dir.exists();
            AgentPaths {
                primary_display: "~/.config/opencode/opencode.jsonc".into(),
                files: vec![cfg_file],
                installed,
                version,
            }
        }
        TargetAgentId::Dsh => {
            let dsh_home = if let Some(base) = base_dir_override {
                base.join("dsh")
            } else if let Ok(custom) = std::env::var("DSH_HOME") {
                PathBuf::from(custom)
            } else {
                home.join(".dsh")
            };
            let installed = base_dir_override.is_some() || dsh_home.exists();
            AgentPaths {
                primary_display: "~/.dsh/profiles/desktop/cordis.patch.yml".into(),
                files: vec![
                    dsh_home.join("profiles/desktop/cordis.patch.yml"),
                    dsh_home.join(".env"),
                    dsh_home.join(".credentials.yaml"),
                ],
                installed,
                version: "0.2.x".into(),
            }
        }
        TargetAgentId::CodexDesktop => {
            let codex_home = if let Some(base) = base_dir_override {
                base.join("codex")
            } else if let Ok(custom) = std::env::var("CODEX_HOME") {
                PathBuf::from(custom)
            } else {
                home.join(".codex")
            };
            let installed = base_dir_override.is_some() || codex_home.exists();
            AgentPaths {
                primary_display: "~/.codex/config.toml".into(),
                files: vec![
                    codex_home.join("config.toml"),
                    codex_home.join("qwitch_models.json"),
                ],
                installed,
                version: "Responses".into(),
            }
        }
        TargetAgentId::Mimo => {
            let dir = if let Some(base) = base_dir_override {
                base.join("mimocode")
            } else if let Ok(custom) = std::env::var("MIMOCODE_CONFIG_DIR") {
                PathBuf::from(custom)
            } else {
                home.join(".config/mimocode")
            };
            let cfg_file = ["mimocode.jsonc", "mimocode.json", "config.json"]
                .iter()
                .map(|n| dir.join(n))
                .find(|p| p.exists())
                .unwrap_or_else(|| dir.join("mimocode.jsonc"));
            let installed = base_dir_override.is_some() || dir.exists();
            AgentPaths {
                primary_display: "~/.config/mimocode/mimocode.jsonc".into(),
                files: vec![cfg_file],
                installed,
                version: "MiMo Code".into(),
            }
        }
        TargetAgentId::Zcode => {
            let dir = if let Some(base) = base_dir_override {
                base.join("zcode")
            } else {
                home.join(".zcode")
            };
            let installed = base_dir_override.is_some() || dir.exists();
            AgentPaths {
                primary_display: "~/.zcode/v2/config.json".into(),
                files: vec![
                    dir.join("v2/config.json"),
                    dir.join("v2/provider_config.json"),
                ],
                installed,
                version: "ZCode".into(),
            }
        }
    }
}

/// OpenCode 的 provider 配置形状在 2.x 换代过一次：
/// - 1.x：`provider.<id>.{npm, options}`（2.x 起标记 deprecated，但仍被兼容读取）
/// - 2.x：`providers.<id>.{package, settings}`（1.x 完全不认，写了会被静默忽略）
///
/// 因此不能只依赖用户手选项：未显式指定时按探测到的 CLI 版本推断，避免把 2.x 形状写进 1.x
/// 安装（provider 不出现、模型选不到，且没有任何报错），反之亦然。
fn opencode_uses_legacy_provider_section(explicit: Option<&str>, detected_version: &str) -> bool {
    match explicit {
        Some("v1") => return true,
        Some("v2") => return false,
        _ => {}
    }
    match opencode_major_version(detected_version) {
        Some(major) => major < 2,
        // 版本拿不到（CLI 未安装/输出异常）时按当前主线 2.x 处理
        None => false,
    }
}

/// 从 `opencode --version` 输出里取主版本号（容忍 `v` 前缀、`2.x` 这类占位值）
fn opencode_major_version(version: &str) -> Option<u32> {
    let digits: String = version
        .trim()
        .trim_start_matches('v')
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// 清理 Qwitch 自己遗留的原子写入临时文件（`.{文件名}.qwitch-tmp-{uuid}`）。
///
/// 正常路径下 `write_private_file_atomic` 会在 rename 失败时自行删除临时文件，但进程在写入
/// 与 rename 之间被杀（崩溃、强杀、关机）就会留下完整副本。对 `.credentials.yaml` 这类目标，
/// 留下的是一份 0600 的明文凭据副本，会长期留在用户目录里。
/// 这里只删自己命名空间内、且超过 60 秒的条目，避免误伤正在进行的写入。
fn sweep_stale_qwitch_tmp_files(dir: &Path) {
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

fn effective_agent_limits(m: &AgentExposedModel, default_ctx: u64, default_out: u64) -> (u64, u64) {
    let ctx = m.context_window.filter(|&n| n > 0).unwrap_or(default_ctx);
    let out = m
        .max_output_tokens
        .filter(|&n| n > 0)
        .unwrap_or(default_out)
        .min(ctx);
    (ctx, out)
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

    match agent_id {
        TargetAgentId::ClaudeDesktop => {
            let dir = if options.claude_isolated_twin.unwrap_or(false) {
                "~/Library/Application Support/Claude-Qwitch-3p"
            } else {
                "~/Library/Application Support/Claude-3p"
            };
            let model_lines = if exposed.is_empty() {
                "//   （当前未挂载号池）".to_string()
            } else {
                exposed
                    .iter()
                    .map(|m| {
                        format!(
                            "//   {}{} -> display_name: \"{}\" ({})",
                            if m.is_default { "★ " } else { "" },
                            m.wire_model_id,
                            m.display_name,
                            m.tier_summary
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let before = format!(
                "// {dir}/claude_desktop_config.json\n{{\n  \"deploymentMode\": \"1p\"\n}}"
            );
            let after = format!(
                "// {dir}/claude_desktop_config.json\n{{\n  \"deploymentMode\": \"3p\"\n}}\n\n// {dir}/configLibrary/{CLAUDE_CONFIG_UUID}.json\n{{\n  \"inferenceProvider\": \"gateway\",\n  \"inferenceGatewayBaseUrl\": \"{base_url}\",\n  \"inferenceGatewayApiKey\": \"{}\",\n  \"inferenceGatewayAuthScheme\": \"bearer\",\n  \"disableDeploymentModeChooser\": true,\n  \"coworkEgressAllowedHosts\": [\"*\"],\n  \"toolSearchEnabled\": true\n}}\n// GET /v1/models 暴露清单:\n{model_lines}",
                agent_token(agent_id)
            );
            (before, after)
        }
        TargetAgentId::CodexDesktop => {
            let catalog_lines = if exposed.is_empty() {
                "#   - (未挂载号池)".to_string()
            } else {
                exposed
                    .iter()
                    .map(|m| {
                        format!(
                            "#   - {} ({}, {})",
                            m.wire_model_id, m.display_name, m.tier_summary
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let before =
                "# ~/.codex/config.toml\nmodel = \"gpt-5.4\"\n# 未写入 Qwitch provider".to_string();
            let default_wire_escaped = escape_toml_basic_string(&default_wire);
            let after = format!(
                "# ~/.codex/config.toml\n# qwitch:managed-start\nmodel_provider = \"qwitch\"\nmodel = \"{default_wire_escaped}\"\nmodel_catalog_json = \"~/.codex/qwitch_models.json\"\n# qwitch:managed-end\n\n[model_providers.qwitch]\nname = \"Qwitch Multi-Pool Gateway\"\nbase_url = \"{base_url}/v1\"\nwire_api = \"responses\"\nexperimental_bearer_token = \"{}\"\nhttp_headers = {{ \"x-openai-actor-authorization\" = \"qwitch\" }}\nrequires_openai_auth = true\n# Catalog 模型清单:\n{catalog_lines}",
                agent_token(agent_id)
            );
            (before, after)
        }
        TargetAgentId::Dsh => {
            let before_creds = if is_drifted {
                "# ~/.dsh/.credentials.yaml  [⚠️ 检测缺失 QWITCH_GATEWAY_KEY]\nrefs:\n  DEEPSEEK_API_KEY: \"sk-orig-***\""
            } else {
                "# ~/.dsh/.credentials.yaml\nrefs:\n  DEEPSEEK_API_KEY: \"sk-orig-***\""
            };
            let models_yaml = build_dsh_models_yaml(&exposed, &default_wire);
            let before = format!(
                "# ~/.dsh/profiles/desktop/cordis.patch.yml\n- id: llm-deepseek\n  config:\n    model: deepseek-chat\n\n{before_creds}"
            );
            let after = format!(
                "# ~/.dsh/profiles/desktop/cordis.patch.yml\n- id: llm-pi-ai\n  name: \"@deepseek-ai/dsh-llm-pi-ai\"\n  config:\n    providers:\n      qwitch:\n        displayName: Qwitch\n        apiKeyEnv: QWITCH_GATEWAY_KEY\n        api: openai-completions\n        baseURL: \"{base_url}/v1\"\n        models:\n{models_yaml}\n        streamIdleTimeoutMs: 600000\n\n# ~/.dsh/.env & ~/.dsh/.credentials.yaml\nversion: 1\nrefs:\n  QWITCH_GATEWAY_KEY: \"{}\"",
                agent_token(agent_id)
            );
            (before, after)
        }
        TargetAgentId::Opencode => {
            let schema_v1 = options.opencode_schema_version.as_deref() == Some("v1");
            let before = "// ~/.config/opencode/opencode.jsonc\n{\n  \"model\": \"deepseek/deepseek-chat\"\n}".to_string();
            let after_json = if schema_v1 {
                let mut map = serde_json::Map::new();
                for m in &exposed {
                    let (ctx, out) = effective_agent_limits(m, 200_000, 64_000);
                    map.insert(
                        m.wire_model_id.clone(),
                        json!({
                            "name": m.display_name,
                            "limit": { "context": ctx, "output": out },
                            "modalities": { "input": ["text", "image"], "output": ["text"] },
                            "tool_call": true
                        }),
                    );
                }
                json!({
                    "model": format!("qwitch/{default_wire}"),
                    "provider": {
                        "qwitch": {
                            "npm": "@ai-sdk/openai-compatible",
                            "name": "Qwitch 号池网关",
                            "options": {
                                "baseURL": format!("{base_url}/v1"),
                                "apiKey": agent_token(agent_id)
                            },
                            "models": map
                        }
                    }
                })
            } else {
                let mut map = serde_json::Map::new();
                for m in &exposed {
                    let (ctx, out) = effective_agent_limits(m, 200_000, 64_000);
                    map.insert(
                        m.wire_model_id.clone(),
                        json!({
                            "name": m.display_name,
                            "capabilities": {
                                "tools": true,
                                "input": ["text", "image"],
                                "output": ["text"]
                            },
                            "limit": { "context": ctx, "output": out }
                        }),
                    );
                }
                json!({
                    "model": format!("qwitch/{default_wire}"),
                    "providers": {
                        "qwitch": {
                            "name": "Qwitch 号池网关",
                            "package": "aisdk:@ai-sdk/openai-compatible",
                            "settings": {
                                "baseURL": format!("{base_url}/v1"),
                                "apiKey": agent_token(agent_id)
                            },
                            "models": map
                        }
                    }
                })
            };
            let after = format!(
                "// ~/.config/opencode/opencode.jsonc\n{}",
                serde_json::to_string_pretty(&after_json).unwrap_or_default()
            );
            (before, after)
        }
        TargetAgentId::Mimo => {
            let mut map = serde_json::Map::new();
            for m in &exposed {
                let (ctx, out) = effective_agent_limits(m, 200_000, 64_000);
                map.insert(
                    m.wire_model_id.clone(),
                    json!({"name": m.display_name, "limit": {"context": ctx, "output": out}, "modalities": {"input": ["text", "image"], "output": ["text"]}, "tool_call": true}),
                );
            }
            let after_json = json!({
                "model": format!("qwitch/{default_wire}"),
                "provider": {"qwitch": {"npm": "@ai-sdk/openai-compatible", "name": "Qwitch 号池网关", "options": {"baseURL": format!("{base_url}/v1"), "apiKey": agent_token(agent_id)}, "models": map}}
            });
            (
                "// ~/.config/mimocode/mimocode.jsonc".to_string(),
                format!(
                    "// ~/.config/mimocode/mimocode.jsonc\n{}",
                    serde_json::to_string_pretty(&after_json).unwrap_or_default()
                ),
            )
        }
        TargetAgentId::Zcode => {
            let after_json = json!({
                "provider": {"qwitch": {"name": "Qwitch 号池网关", "kind": "anthropic", "options": {"apiKey": agent_token(agent_id), "baseURL": base_url}, "enabled": true, "source": "custom"}}
            });
            (
                "// ~/.zcode/v2/config.json".to_string(),
                format!(
                    "// ~/.zcode/v2/config.json\n{}",
                    serde_json::to_string_pretty(&after_json).unwrap_or_default()
                ),
            )
        }
    }
}

fn has_port_ref(content: &str, port: u16) -> bool {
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

fn check_disk_drift(
    agent_id: TargetAgentId,
    mounted_pool_ids: &[String],
    paths: &AgentPaths,
    port: u16,
    options: &AgentBindingOptions,
) -> Option<String> {
    if mounted_pool_ids.is_empty() {
        return None;
    }
    match agent_id {
        TargetAgentId::Dsh => {
            let patch_content = std::fs::read_to_string(&paths.files[0]).unwrap_or_default();
            let patch_ok = patch_content.contains("qwitch:")
                && patch_content.contains("baseURL:")
                && has_port_ref(&patch_content, port);
            let creds_text = std::fs::read_to_string(&paths.files[2]).unwrap_or_default();
            let creds_ok = creds_text.contains("QWITCH_GATEWAY_KEY")
                && !creds_text.contains("refs: {}\n  QWITCH_GATEWAY_KEY")
                && !creds_text.contains("refs:{}\n  QWITCH_GATEWAY_KEY");
            if !creds_ok {
                return Some(
                    "检测到 ~/.dsh/.credentials.yaml 缺失 QWITCH_GATEWAY_KEY 或 YAML 缩进异常（将导致 dsh 桌面端启动失败）"
                        .into(),
                );
            }
            if !patch_ok {
                return Some("检测到 ~/.dsh/profiles/desktop/cordis.patch.yml 未同步最新 Qwitch 网关地址或 Schema".into());
            }
            None
        }
        TargetAgentId::Opencode => {
            let content = std::fs::read_to_string(&paths.files[0]).unwrap_or_default();
            let wants_v1 = options.opencode_schema_version.as_deref() == Some("v1");
            let has_key = if wants_v1 {
                content.contains("\"provider\"")
            } else {
                content.contains("\"providers\"")
            };
            if !has_key || !content.contains("\"qwitch\"") || !has_port_ref(&content, port) {
                return Some(
                    "检测到 opencode 配置与当前 Schema / 端口不一致，建议重新同步写入".into(),
                );
            }
            None
        }
        TargetAgentId::ClaudeDesktop => {
            let main_ok = std::fs::read_to_string(&paths.files[0])
                .map(|c| c.contains("\"3p\""))
                .unwrap_or(false);
            let lib_ok = std::fs::read_to_string(&paths.files[1])
                .map(|c| has_port_ref(&c, port))
                .unwrap_or(false);
            let official_3p_cfg_ok = paths.files.get(3).is_none_or(|p| {
                std::fs::read_to_string(p)
                    .map(|c| c.contains("\"3p\""))
                    .unwrap_or(false)
            });
            let official_3p_lib_ok = paths.files.get(4).is_none_or(|p| {
                std::fs::read_to_string(p)
                    .map(|c| has_port_ref(&c, port))
                    .unwrap_or(false)
            });
            if !main_ok || !lib_ok || !official_3p_cfg_ok || !official_3p_lib_ok {
                return Some(
                    "检测到 Claude Desktop 3p 网关配置被修改、缺少 Claude-3p 镜像或端口未同步"
                        .into(),
                );
            }
            None
        }
        TargetAgentId::CodexDesktop => {
            let toml_ok = std::fs::read_to_string(&paths.files[0])
                .map(|c| {
                    c.contains("[model_providers.qwitch]")
                        && c.contains("model_provider = \"qwitch\"")
                        && c.contains("model_catalog_json")
                        && c.contains("requires_openai_auth = true")
                        && has_port_ref(&c, port)
                })
                .unwrap_or(false);
            let catalog_ok = paths.files[1].is_file();
            if !toml_ok || !catalog_ok {
                return Some(
                    "检测到 ~/.codex/config.toml 或 qwitch_models.json 目录配置已漂移".into(),
                );
            }
            None
        }
        TargetAgentId::Mimo => {
            let content = std::fs::read_to_string(&paths.files[0]).unwrap_or_default();
            if !content.contains("\"qwitch\"") || !has_port_ref(&content, port) {
                return Some("检测到 MiMo Code 配置未同步 Qwitch provider 或端口".into());
            }
            None
        }
        TargetAgentId::Zcode => {
            let cfg = std::fs::read_to_string(&paths.files[0]).unwrap_or_default();
            let rules = paths
                .files
                .get(1)
                .map(|p| std::fs::read_to_string(p).unwrap_or_default())
                .unwrap_or_default();
            let cfg_ok = cfg.contains("qwitch") && has_port_ref(&cfg, port);
            let rules_ok = rules.contains("qwitch") && has_port_ref(&rules, port);
            if !cfg_ok || (!rules.trim().is_empty() && !rules_ok) {
                return Some("检测到 ZCode 配置未同步 Qwitch provider 或端口".into());
            }
            None
        }
    }
}

fn default_options_for_agent(agent_id: TargetAgentId) -> AgentBindingOptions {
    match agent_id {
        TargetAgentId::ClaudeDesktop => AgentBindingOptions {
            claude_isolated_twin: Some(false),
            ..Default::default()
        },
        TargetAgentId::CodexDesktop => AgentBindingOptions {
            codex_preserve_table: Some(true),
            ..Default::default()
        },
        TargetAgentId::Dsh => AgentBindingOptions {
            dsh_dual_creds_written: Some(false),
            ..Default::default()
        },
        TargetAgentId::Opencode => AgentBindingOptions {
            opencode_schema_version: Some("v2".into()),
            ..Default::default()
        },
        TargetAgentId::Mimo => AgentBindingOptions {
            opencode_schema_version: Some("v1".into()),
            ..Default::default()
        },
        TargetAgentId::Zcode => AgentBindingOptions::default(),
    }
}

/// 一次快照内判定某 Agent 是否在运行所需的命令行特征（macOS）。
#[cfg(target_os = "macos")]
fn running_patterns(agent_id: TargetAgentId) -> &'static [&'static str] {
    match agent_id {
        TargetAgentId::CodexDesktop => &["/Applications/ChatGPT.app/", "/Applications/Codex.app/"],
        TargetAgentId::ClaudeDesktop => &["/Applications/Claude.app/"],
        TargetAgentId::Dsh => &["/Applications/DeepSeek Harness.app/"],
        TargetAgentId::Mimo => &["/Applications/Xiaomi MiMo.app/"],
        TargetAgentId::Zcode => &["/Applications/ZCode.app/"],
        TargetAgentId::Opencode => &["/opencode"],
    }
}

/// 一次快照内判定某 Agent 是否在运行所需的进程名（Windows）。
#[cfg(not(target_os = "macos"))]
fn running_exe_names(agent_id: TargetAgentId) -> &'static [&'static str] {
    match agent_id {
        TargetAgentId::CodexDesktop => &["Codex.exe", "ChatGPT.exe"],
        TargetAgentId::ClaudeDesktop => &["Claude.exe"],
        TargetAgentId::Dsh => &["DeepSeek Harness.exe"],
        TargetAgentId::Mimo => &["Xiaomi MiMo.exe"],
        TargetAgentId::Zcode => &["ZCode.exe"],
        TargetAgentId::Opencode => &["opencode.exe"],
    }
}

/// 单次命令行匹配（重启流程等单点判断使用；批量场景走 `process_snapshot`）。
#[cfg(target_os = "macos")]
fn proc_matches(pattern: &str) -> bool {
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
fn process_snapshot() -> Option<String> {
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
fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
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
    #[cfg(target_os = "macos")]
    {
        running_patterns(agent_id)
            .iter()
            .any(|p| snapshot.contains(p))
    }
    #[cfg(not(target_os = "macos"))]
    {
        running_exe_names(agent_id).iter().any(|exe| {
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

fn is_restartable_desktop_agent(agent_id: TargetAgentId) -> bool {
    matches!(
        agent_id,
        TargetAgentId::ClaudeDesktop
            | TargetAgentId::CodexDesktop
            | TargetAgentId::Mimo
            | TargetAgentId::Zcode
    )
}

/// 从进程快照中提取指定 Agent 当前正在运行的主进程 PID 列表（升序去重）。
pub fn agent_pids_in_snapshot(agent_id: TargetAgentId, snapshot: &str) -> Vec<u32> {
    if snapshot.is_empty() {
        return Vec::new();
    }
    let mut pids = Vec::new();
    #[cfg(target_os = "macos")]
    {
        let patterns = running_patterns(agent_id);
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
        let exes = running_exe_names(agent_id);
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
) -> Vec<TargetAgentId> {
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
        // 内置 Agent 才参与「待重启」对账；外部声明式 Ingress 由插件自行处理。
        let Some(agent_id) = stored.agent_id.builtin().map(TargetAgentId::from) else {
            continue;
        };
        if stored.mounted_pool_ids.is_empty() {
            stored.status = AgentBindingStatus::Unbound;
            stored.options.pending_restart_pids = None;
            let _ = db.upsert_agent_binding(&stored);
            cleared.push(agent_id);
            continue;
        }
        let current_pids = agent_pids_in_snapshot(agent_id, snapshot);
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
) -> Vec<(TargetAgentId, bool, bool)> {
    let snapshot = process_snapshot();
    let cleared = match snapshot.as_deref() {
        Some(s) => reconcile_pending_restarts_with_snapshot(db, s),
        None => Vec::new(),
    };
    TargetAgentId::all()
        .into_iter()
        .map(|id| {
            (
                id,
                snapshot
                    .as_deref()
                    .is_some_and(|s| agent_running_in_snapshot(id, s)),
                cleared.contains(&id),
            )
        })
        .collect()
}

/// 获取一次进程快照（供前端轻量轮询）；`None` 表示采集失败。
pub fn take_process_snapshot() -> Option<String> {
    process_snapshot()
}

/// 一次性返回所有 Agent 的运行状态，供前端轻量轮询使用（不构建整份工作区快照）。
pub fn collect_agent_running_states() -> Vec<(TargetAgentId, bool)> {
    let snapshot = process_snapshot();
    TargetAgentId::all()
        .into_iter()
        .map(|id| {
            (
                id,
                snapshot
                    .as_deref()
                    .is_some_and(|s| agent_running_in_snapshot(id, s)),
            )
        })
        .collect()
}

fn agent_meta(agent_id: TargetAgentId) -> (&'static str, &'static str, WireProtocolKind) {
    match agent_id {
        TargetAgentId::ClaudeDesktop => (
            "Claude 桌面版",
            "官方 3p 网关模式 · 同时挂载多号池，下拉框直选具体模型",
            WireProtocolKind::AnthropicMessages,
        ),
        TargetAgentId::Opencode => (
            "OpenCode",
            "CLI / TUI / OpenChamber 编码代理 · 支持多号池同列切换",
            WireProtocolKind::OpenaiChat,
        ),
        TargetAgentId::Dsh => (
            "DeepSeek Harness",
            "dsh 桌面端与 Web 代理 · 写入 llm-pi-ai 自定义路由",
            WireProtocolKind::OpenaiChat,
        ),
        TargetAgentId::CodexDesktop => (
            "Codex 桌面版",
            "ChatGPT / Codex App · 独立 [model_providers.qwitch] Responses 端点",
            WireProtocolKind::OpenaiResponses,
        ),
        TargetAgentId::Mimo => (
            "MiMo Code",
            "小米 MiMo / MiMo Code · OpenCode 兼容 provider，直连本地网关",
            WireProtocolKind::OpenaiChat,
        ),
        TargetAgentId::Zcode => (
            "ZCode",
            "ZCode 桌面版 · Anthropic Messages 自定义 provider",
            WireProtocolKind::AnthropicMessages,
        ),
    }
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
    let paths = resolve_agent_paths(agent_id, &stored.options, base_dir_override);
    let mut options = stored.options.clone();
    let drift_reason = check_disk_drift(agent_id, &stored.mounted_pool_ids, &paths, port, &options);
    if agent_id == TargetAgentId::Dsh {
        let creds_written = paths
            .files
            .get(2)
            .and_then(|p| std::fs::read_to_string(p).ok())
            .is_some_and(|c| c.contains("QWITCH_GATEWAY_KEY"));
        options.dsh_dual_creds_written = Some(creds_written);
    }

    let status = if stored.mounted_pool_ids.is_empty() {
        AgentBindingStatus::Unbound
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

    let (name, subtitle, protocol) = agent_meta(agent_id);
    let proxy_warning = if agent_id == TargetAgentId::CodexDesktop && global_proxy {
        Some(
            "检测到系统开启 HTTP 全局代理，Codex 内置 reqwest 默认不读系统忽略列表，直连 127.0.0.1 可能返回 502（建议设置 NO_PROXY=127.0.0.1,localhost）"
                .into(),
        )
    } else {
        None
    };

    let restart_hint = if status == AgentBindingStatus::NeedsRestart {
        Some(match agent_id {
            TargetAgentId::ClaudeDesktop => {
                "Claude 桌面版仅在启动时读取 3p 配置，请重启以拉取最新多号池 /v1/models".into()
            }
            TargetAgentId::CodexDesktop => {
                "已写入 ~/.codex/config.toml，请重启 app-server（无需关闭桌面窗口）".into()
            }
            _ => "配置已更新，重启后生效".into(),
        })
    } else {
        None
    };

    AgentBinding {
        agent_id: agent_id.into(),
        name: name.into(),
        subtitle: subtitle.into(),
        protocol,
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
        requires_restart_on_gateway_change: matches!(
            agent_id,
            TargetAgentId::ClaudeDesktop
                | TargetAgentId::CodexDesktop
                | TargetAgentId::Mimo
                | TargetAgentId::Zcode
        ),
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
    let mut out = Vec::with_capacity(TargetAgentId::all().len());
    for agent_id in TargetAgentId::all() {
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
    if let Some(registry_snapshot) = crate::plugins::global_registry_snapshot() {
        let mut external_ids: Vec<String> = registry_snapshot
            .ingress_plugins
            .keys()
            .filter(|id| TargetAgentId::from_id(id).is_none() && registry_snapshot.is_enabled(id))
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
            out.push(plugin.binding_dto(
                &stored,
                all_pools,
                host,
                port,
                global_proxy,
                base_dir_override,
            ));
        }
    }
    Ok(out)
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
            Err(e) => return Err(format!("读取原始配置 {} 失败: {e}", p.display())),
        }
    }
    Ok(())
}

fn upsert_toml_key_line(content: &str, key: &str, new_line: &str) -> String {
    let prefix = format!("{key} =");
    let prefix_tight = format!("{key}=");
    let mut replaced = false;
    let mut lines: Vec<String> = Vec::new();
    let mut in_section = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_section = true;
        }
        if !in_section
            && (trimmed.starts_with(&prefix) || trimmed.starts_with(&prefix_tight))
            && !replaced
        {
            lines.push(new_line.to_string());
            replaced = true;
        } else {
            lines.push(line.to_string());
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

fn strip_toml_section(content: &str, section_header: &str) -> String {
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

fn extract_toml_section_block(content: &str, section_header: &str) -> Option<String> {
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

fn strip_jsonc_comments(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    let mut in_str = false;
    let mut escaped = false;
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
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

fn write_json_deployment_mode_3p(path: &Path) -> Result<(), String> {
    let mut doc: Value = match std::fs::read_to_string(path) {
        Ok(s) if !s.trim().is_empty() => serde_json::from_str(&s).map_err(|e| {
            format!(
                "拒绝覆盖无法解析的 JSON 配置 {}：{e}（请先修复该文件语法，Qwitch 不会清空你的原有配置）",
                path.display()
            )
        })?,
        _ => json!({}),
    };
    if let Some(obj) = doc.as_object_mut() {
        obj.insert("deploymentMode".into(), Value::String("3p".into()));
    }
    write_private_file_atomic(
        path,
        serde_json::to_string_pretty(&doc)
            .map_err(|e| e.to_string())?
            .as_bytes(),
    )
    .map_err(|e| e.to_string())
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
fn parse_jsonc_lenient(raw: &str) -> Result<Value, String> {
    let cleaned = strip_jsonc_comments(raw);
    if let Ok(v) = serde_json::from_str::<Value>(&cleaned) {
        return Ok(v);
    }
    let no_trailing = strip_trailing_commas(&cleaned);
    serde_json::from_str::<Value>(&no_trailing).map_err(|e| {
        format!("无法解析 JSONC：{e}（请先修复该文件语法，Qwitch 不会清空你的原有配置）")
    })
}

fn upsert_env_key(existing: &str, key_name: &str, value: &str) -> String {
    let key_prefix = format!("{key_name}=");
    let export_prefix = format!("export {key_name}=");
    let mut replaced = false;
    let mut lines: Vec<String> = Vec::new();
    for line in existing.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with(&key_prefix) || trimmed.starts_with(&export_prefix) {
            if !replaced {
                lines.push(format!("{key_name}={value}"));
                replaced = true;
            }
        } else {
            lines.push(line.to_string());
        }
    }
    if !replaced {
        lines.push(format!("{key_name}={value}"));
    }
    let mut out = lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn upsert_dsh_credentials_yaml(existing: &str, key_name: &str, token: &str) -> String {
    let key_prefix = format!("{key_name}:");
    let mut replaced_existing = false;
    let mut lines: Vec<String> = Vec::new();

    for line in existing.lines() {
        if line.trim_start().starts_with(&key_prefix) {
            if !replaced_existing {
                lines.push(format!("  {key_name}: \"{token}\""));
                replaced_existing = true;
            }
        } else {
            lines.push(line.to_string());
        }
    }
    if replaced_existing {
        let mut repaired: Vec<String> = Vec::with_capacity(lines.len());
        for (idx, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if (trimmed == "refs: {}" || trimmed == "refs:{}")
                && lines
                    .get(idx + 1)
                    .is_some_and(|next| next.starts_with(' ') || next.starts_with('\t'))
            {
                repaired.push("refs:".to_string());
            } else {
                repaired.push(line.clone());
            }
        }
        let mut out = repaired.join("\n");
        if !out.ends_with('\n') {
            out.push('\n');
        }
        return out;
    }

    let mut out_lines: Vec<String> = Vec::new();
    let mut inserted_in_refs = false;
    for line in &lines {
        let trimmed = line.trim();
        if !inserted_in_refs
            && (trimmed == "refs:" || trimmed == "refs: {}" || trimmed == "refs:{}")
        {
            out_lines.push("refs:".to_string());
            out_lines.push(format!("  {key_name}: \"{token}\""));
            inserted_in_refs = true;
        } else {
            out_lines.push(line.clone());
        }
    }

    if !inserted_in_refs {
        let has_version = out_lines
            .iter()
            .any(|l| l.trim_start().starts_with("version:"));
        if !has_version {
            out_lines.insert(0, "version: 1".to_string());
        }
        out_lines.push("refs:".to_string());
        out_lines.push(format!("  {key_name}: \"{token}\""));
    }

    let mut out = out_lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn merge_dsh_cordis_patch(existing: &str, qwitch_entry: &str) -> String {
    let mut preserved: Vec<String> = Vec::new();
    let mut skipping_llm_pi_ai = false;

    for line in existing.lines() {
        let trimmed = line.trim();
        let is_top_list_item =
            !line.starts_with(' ') && !line.starts_with('\t') && trimmed.starts_with("- ");
        if is_top_list_item {
            if trimmed == "- id: llm-pi-ai" || trimmed == "- id: \"llm-pi-ai\"" {
                skipping_llm_pi_ai = true;
                continue;
            }
            skipping_llm_pi_ai = false;
        }
        if !skipping_llm_pi_ai && !trimmed.is_empty() && !trimmed.starts_with('#') {
            preserved.push(line.to_string());
        } else if !skipping_llm_pi_ai && trimmed.is_empty() && !preserved.is_empty() {
            preserved.push(String::new());
        }
    }

    let mut out = qwitch_entry.trim_end().to_string();
    let preserved_body = preserved.join("\n").trim().to_string();
    if !preserved_body.is_empty() {
        out.push('\n');
        out.push_str(&preserved_body);
    }
    out.push('\n');
    out
}

fn load_codex_builtin_models(codex_dir: &Path) -> Vec<Value> {
    for candidate in ["models_cache.json", "models_cache.codex_work_desktop.json"] {
        let path = codex_dir.join(candidate);
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if let Some(arr) = doc.get("models").and_then(Value::as_array) {
            if !arr.is_empty() {
                return arr.clone();
            }
        }
    }
    Vec::new()
}

fn merge_codex_model_catalog(builtin_models: Vec<Value>, qwitch_entries: Vec<Value>) -> Vec<Value> {
    let mut seen_slugs = std::collections::HashSet::new();
    let mut merged = Vec::with_capacity(builtin_models.len() + qwitch_entries.len());

    for item in builtin_models {
        if let Some(slug) = item.get("slug").and_then(Value::as_str) {
            if !slug.trim().is_empty() {
                seen_slugs.insert(slug.to_string());
            }
        }
        merged.push(item);
    }

    let builtin_count = merged.len();
    let mut appended_idx = 0usize;
    for mut item in qwitch_entries {
        let slug = item
            .get("slug")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !slug.is_empty() && !seen_slugs.insert(slug) {
            continue;
        }
        if let Some(obj) = item.as_object_mut() {
            obj.insert(
                "priority".into(),
                json!((builtin_count + appended_idx) as i64),
            );
        }
        appended_idx += 1;
        merged.push(item);
    }

    merged
}

#[allow(clippy::too_many_arguments)]
fn write_opencode_like_provider(
    path: &Path,
    base_url: &str,
    token: &str,
    exposed: &[AgentExposedModel],
    default_wire: &str,
    v1: bool,
) -> Result<(), String> {
    let mut doc: Value = match std::fs::read_to_string(path) {
        Ok(s) if !s.trim().is_empty() => parse_jsonc_lenient(&s)?,
        _ => json!({}),
    };
    if let Some(obj) = doc.as_object_mut() {
        obj.insert(
            "model".into(),
            Value::String(format!("qwitch/{default_wire}")),
        );
        let mut models_map = serde_json::Map::new();
        for m in exposed {
            let (ctx, out) = effective_agent_limits(m, 200_000, 64_000);
            let mut entry = if v1 {
                json!({"name": m.display_name, "limit": {"context": ctx, "output": out}, "modalities": {"input": ["text", "image"], "output": ["text"]}, "tool_call": true})
            } else {
                json!({"name": m.display_name, "capabilities": {"tools": true, "input": ["text", "image"], "output": ["text"]}, "limit": {"context": ctx, "output": out}})
            };
            if !v1 {
                if let Some(variants) = opencode_reasoning_variants(m) {
                    entry["variants"] = variants;
                }
            }
            models_map.insert(m.wire_model_id.clone(), entry);
        }
        if v1 {
            let pm = obj
                .entry("provider")
                .or_insert_with(|| json!({}))
                .as_object_mut();
            if let Some(pm) = pm {
                pm.insert(
                    "qwitch".into(),
                    json!({"npm": "@ai-sdk/openai-compatible", "name": "Qwitch 号池网关", "options": {"baseURL": format!("{base_url}/v1"), "apiKey": token}, "models": models_map}),
                );
            }
        } else {
            let pm = obj
                .entry("providers")
                .or_insert_with(|| json!({}))
                .as_object_mut();
            if let Some(pm) = pm {
                pm.insert(
                    "qwitch".into(),
                    json!({"name": "Qwitch 号池网关", "package": "aisdk:@ai-sdk/openai-compatible", "settings": {"baseURL": format!("{base_url}/v1"), "apiKey": token}, "models": models_map}),
                );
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

fn write_zcode_provider(
    config_path: &Path,
    rules_path: &Path,
    base_url: &str,
    token: &str,
    exposed: &[AgentExposedModel],
) -> Result<(), String> {
    // ZCode config.json：OpenCode 形状的 provider，kind=anthropic，baseURL 根地址
    let mut doc: Value = match std::fs::read_to_string(config_path) {
        Ok(s) if !s.trim().is_empty() => {
            serde_json::from_str(&s).map_err(|e| format!("ZCode config.json 解析失败：{e}"))?
        }
        _ => json!({}),
    };
    let mut models = serde_json::Map::new();
    for m in exposed {
        let (ctx, out) = effective_agent_limits(m, 200_000, 64_000);
        models.insert(
            m.wire_model_id.clone(),
            json!({"name": m.display_name, "limit": {"context": ctx, "output": out}, "modalities": {"input": ["text"], "output": ["text"]}}),
        );
    }
    if let Some(obj) = doc.as_object_mut() {
        let provider = obj
            .entry("provider")
            .or_insert_with(|| json!({}))
            .as_object_mut();
        if let Some(provider) = provider {
            provider.insert(
                "qwitch".into(),
                json!({"name": "Qwitch 号池网关", "kind": "anthropic", "options": {"apiKey": token, "baseURL": base_url}, "enabled": true, "source": "custom", "models": models}),
            );
        }
    }
    write_private_file_atomic(
        config_path,
        serde_json::to_string_pretty(&doc)
            .map_err(|e| e.to_string())?
            .as_bytes(),
    )
    .map_err(|e| e.to_string())?;

    // ZCode 3.14+ provider_config.json：rules 形式
    let mut rules: Value = match std::fs::read_to_string(rules_path) {
        Ok(s) if !s.trim().is_empty() => serde_json::from_str(&s)
            .map_err(|e| format!("ZCode provider_config.json 解析失败：{e}"))?,
        _ => json!({"schemaVersion": 1, "config": {}}),
    };
    let ids: Vec<Value> = exposed
        .iter()
        .map(|m| Value::String(m.wire_model_id.clone()))
        .collect();
    if let Some(root) = rules.as_object_mut() {
        root.entry("schemaVersion").or_insert_with(|| json!(1));
        let cfg = root
            .entry("config")
            .or_insert_with(|| json!({}))
            .as_object_mut();
        if let Some(cfg) = cfg {
            let pcr = cfg
                .entry("providerConfigRules")
                .or_insert_with(|| json!({}))
                .as_object_mut();
            if let Some(pcr) = pcr {
                let arr = pcr
                    .entry("providerRules")
                    .or_insert_with(|| json!([]))
                    .as_array_mut();
                if let Some(arr) = arr {
                    arr.retain(|v| v.get("providerId").and_then(Value::as_str) != Some("qwitch"));
                    arr.push(json!({
                        "providerId": "qwitch",
                        "providerName": "Qwitch 号池网关",
                        "enabled": true,
                        "config": {
                            "group": "standard-personal",
                            "access": {"type": "api-key", "apiKey": token},
                            "api": {"type": "anthropic-messages", "baseUrl": base_url},
                            "personalModelIds": ids.clone(),
                            "modelOrder": ids
                        }
                    }));
                }
            }
            let mcr = cfg
                .entry("modelConfigRules")
                .or_insert_with(|| json!({}))
                .as_object_mut();
            if let Some(mcr) = mcr {
                let arr = mcr
                    .entry("providerModelRules")
                    .or_insert_with(|| json!([]))
                    .as_array_mut();
                if let Some(arr) = arr {
                    arr.retain(|v| v.get("providerId").and_then(Value::as_str) != Some("qwitch"));
                    for m in exposed {
                        let mut config = json!({"enabled": true});
                        let levels = client_reasoning_levels(m);
                        if !levels.is_empty() {
                            // ZCode 内置 modelApiRules 会把 reasoningLevel 映射为
                            // Anthropic thinking / output_config.effort，网关已支持解析。
                            config["optionSpecs"] = json!({"reasoningLevel": {"values": levels}});
                        }
                        arr.push(json!({
                            "providerId": "qwitch",
                            "modelId": m.wire_model_id.clone(),
                            "config": config
                        }));
                    }
                }
                mcr.entry("manualProviderModelRules")
                    .or_insert_with(|| json!([]));
            }
        }
    }
    write_private_file_atomic(
        rules_path,
        serde_json::to_string_pretty(&rules)
            .map_err(|e| e.to_string())?
            .as_bytes(),
    )
    .map_err(|e| e.to_string())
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

    let mut clean_opts = options.clone();
    let paths = resolve_agent_paths(agent_id, &clean_opts, base_dir_override);
    // 顺手清掉上一次异常退出（进程在 rename 前被杀）遗留的 Qwitch 临时文件：
    // 对 `.credentials.yaml` 这类目标，残留临时文件就是一份长期躺着的明文凭据副本。
    for p in &paths.files {
        if let Some(dir) = p.parent() {
            sweep_stale_qwitch_tmp_files(dir);
        }
    }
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
    let base_url = format!("http://{host}:{port}");
    let token = agent_token(agent_id);

    // 将整套多文件写入包成一次逻辑事务：任一文件失败即按 stash 回滚已写文件，
    // 避免留下“半新半旧”的 Agent 配置。
    let write_result: Result<(), String> = (|| {
        match agent_id {
            TargetAgentId::ClaudeDesktop => {
                write_json_deployment_mode_3p(&paths.files[0])?;

                let lib_cfg = json!({
                    "inferenceProvider": "gateway",
                    "inferenceGatewayBaseUrl": base_url,
                    "inferenceGatewayApiKey": token,
                    "inferenceGatewayAuthScheme": "bearer",
                    "disableDeploymentModeChooser": true,
                    "coworkEgressAllowedHosts": ["*"],
                    "toolSearchEnabled": true
                });
                let lib_bytes =
                    serde_json::to_string_pretty(&lib_cfg).map_err(|e| e.to_string())?;
                let meta_bytes =
                    serde_json::to_string_pretty(&json!({ "appliedId": CLAUDE_CONFIG_UUID }))
                        .map_err(|e| e.to_string())?;

                write_private_file_atomic(&paths.files[1], lib_bytes.as_bytes())
                    .map_err(|e| e.to_string())?;
                write_private_file_atomic(&paths.files[2], meta_bytes.as_bytes())
                    .map_err(|e| e.to_string())?;

                if let Some(official_3p_cfg) = paths.files.get(3) {
                    write_json_deployment_mode_3p(official_3p_cfg)?;
                }
                if let Some(official_3p_lib) = paths.files.get(4) {
                    write_private_file_atomic(official_3p_lib, lib_bytes.as_bytes())
                        .map_err(|e| e.to_string())?;
                }
                if let Some(official_3p_meta) = paths.files.get(5) {
                    write_private_file_atomic(official_3p_meta, meta_bytes.as_bytes())
                        .map_err(|e| e.to_string())?;
                }
                if let Some(twin_cfg) = paths.files.get(6) {
                    write_json_deployment_mode_3p(twin_cfg)?;
                }
            }
            TargetAgentId::Opencode => {
                let mut doc: Value = match std::fs::read_to_string(&paths.files[0]) {
                    Ok(s) if !s.trim().is_empty() => parse_jsonc_lenient(&s)?,
                    _ => json!({}),
                };
                let is_v1 = opencode_uses_legacy_provider_section(
                    clean_opts.opencode_schema_version.as_deref(),
                    &paths.version,
                );
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert(
                        "model".into(),
                        Value::String(format!("qwitch/{default_wire}")),
                    );
                    if is_v1 {
                        if let Some(pm) = obj.get_mut("providers").and_then(Value::as_object_mut) {
                            pm.remove("qwitch");
                        }
                        let mut models_map = serde_json::Map::new();
                        for m in &exposed {
                            let (ctx, out) = effective_agent_limits(m, 200_000, 64_000);
                            models_map.insert(
                            m.wire_model_id.clone(),
                            json!({
                                "name": m.display_name,
                                "limit": { "context": ctx, "output": out },
                                "modalities": { "input": ["text", "image"], "output": ["text"] },
                                "tool_call": true
                            }),
                        );
                        }
                        let provider_map = obj
                            .entry("provider")
                            .or_insert_with(|| json!({}))
                            .as_object_mut();
                        if let Some(pm) = provider_map {
                            pm.insert(
                                "qwitch".into(),
                                json!({
                                    "npm": "@ai-sdk/openai-compatible",
                                    "name": "Qwitch 号池网关",
                                    "options": {
                                        "baseURL": format!("{base_url}/v1"),
                                        "apiKey": token
                                    },
                                    "models": models_map
                                }),
                            );
                        }
                    } else {
                        if let Some(pm) = obj.get_mut("provider").and_then(Value::as_object_mut) {
                            pm.remove("qwitch");
                        }
                        let mut models_map = serde_json::Map::new();
                        for m in &exposed {
                            let (ctx, out) = effective_agent_limits(m, 200_000, 64_000);
                            let mut entry = json!({
                                "name": m.display_name,
                                "capabilities": {
                                    "tools": true,
                                    "input": ["text", "image"],
                                    "output": ["text"]
                                },
                                "limit": { "context": ctx, "output": out }
                            });
                            if let Some(variants) = opencode_reasoning_variants(m) {
                                entry["variants"] = variants;
                            }
                            models_map.insert(m.wire_model_id.clone(), entry);
                        }
                        let providers_map = obj
                            .entry("providers")
                            .or_insert_with(|| json!({}))
                            .as_object_mut();
                        if let Some(pm) = providers_map {
                            pm.insert(
                                "qwitch".into(),
                                json!({
                                    "name": "Qwitch 号池网关",
                                    "package": "aisdk:@ai-sdk/openai-compatible",
                                    "settings": {
                                        "baseURL": format!("{base_url}/v1"),
                                        "apiKey": token
                                    },
                                    "models": models_map
                                }),
                            );
                        }
                    }
                }
                write_private_file_atomic(
                    &paths.files[0],
                    serde_json::to_string_pretty(&doc)
                        .map_err(|e| e.to_string())?
                        .as_bytes(),
                )
                .map_err(|e| e.to_string())?;
            }
            TargetAgentId::Mimo => {
                let v1 = clean_opts.opencode_schema_version.as_deref() != Some("v2");
                write_opencode_like_provider(
                    &paths.files[0],
                    &base_url,
                    &token,
                    &exposed,
                    &default_wire,
                    v1,
                )?;
            }
            TargetAgentId::Zcode => {
                let rules_path = paths
                    .files
                    .get(1)
                    .cloned()
                    .unwrap_or_else(|| paths.files[0].with_file_name("provider_config.json"));
                write_zcode_provider(&paths.files[0], &rules_path, &base_url, &token, &exposed)?;
            }
            TargetAgentId::Dsh => {
                let models_yaml = build_dsh_models_yaml(&exposed, &default_wire);
                let existing_patch = std::fs::read_to_string(&paths.files[0]).unwrap_or_default();
                let qwitch_entry = format!(
                "- id: llm-pi-ai\n  name: \"@deepseek-ai/dsh-llm-pi-ai\"\n  config:\n    providers:\n      qwitch:\n        displayName: Qwitch\n        apiKeyEnv: QWITCH_GATEWAY_KEY\n        api: openai-completions\n        baseURL: \"{base_url}/v1\"\n        models:\n{models_yaml}\n        streamIdleTimeoutMs: 600000\n"
            );
                let patch_content = merge_dsh_cordis_patch(&existing_patch, &qwitch_entry);
                write_private_file_atomic(&paths.files[0], patch_content.as_bytes())
                    .map_err(|e| e.to_string())?;

                // 双写 .env 与 .credentials.yaml（dsh 桌面版强依赖 .credentials.yaml）
                let existing_env = std::fs::read_to_string(&paths.files[1]).unwrap_or_default();
                let env_text = upsert_env_key(&existing_env, "QWITCH_GATEWAY_KEY", &token);
                write_private_file_atomic(&paths.files[1], env_text.as_bytes())
                    .map_err(|e| e.to_string())?;

                let creds_text = std::fs::read_to_string(&paths.files[2]).unwrap_or_default();
                let next_creds =
                    upsert_dsh_credentials_yaml(&creds_text, "QWITCH_GATEWAY_KEY", &token);
                write_private_file_atomic(&paths.files[2], next_creds.as_bytes())
                    .map_err(|e| e.to_string())?;
                clean_opts.dsh_dual_creds_written = Some(true);
            }
            TargetAgentId::CodexDesktop => {
                let catalog_entries: Vec<Value> = exposed
                .iter()
                .enumerate()
                .map(|(idx, m)| {
                    let (ctx, _) = effective_agent_limits(m, 272_000, 64_000);
                    let auto_compact = ((ctx as f64) * 0.90).round() as u64;
                    // 只为真实支持思考控制的上游声明档位，避免客户端“能选但不生效”
                    let reasoning_levels = if m.supports_reasoning {
                        json!([
                            { "effort": "low", "description": "Fast responses with light reasoning" },
                            { "effort": "medium", "description": "Balances speed and reasoning depth" },
                            { "effort": "high", "description": "Deep reasoning for complex coding tasks" }
                        ])
                    } else {
                        json!([])
                    };
                    let default_reasoning_level = if m.supports_reasoning {
                        json!("medium")
                    } else {
                        Value::Null
                    };
                    json!({
                        "slug": m.wire_model_id,
                        "display_name": m.display_name,
                        "description": format!("Qwitch {} ({})", m.pool_name, m.tier_summary),
                        "context_window": ctx,
                        "auto_compact_token_limit": auto_compact,
                        "base_instructions": "You are a helpful coding assistant.",
                        "default_reasoning_level": default_reasoning_level,
                        "supported_reasoning_levels": reasoning_levels,
                        "shell_type": "shell_command",
                        "visibility": "list",
                        "supported_in_api": true,
                        "priority": idx as i64,
                        "upgrade": Value::Null,
                        "supports_reasoning_summaries": false,
                        "default_reasoning_summary": "auto",
                        "support_verbosity": false,
                        "default_verbosity": Value::Null,
                        "apply_patch_tool_type": "freeform",
                        "truncation_policy": { "mode": "tokens", "limit": 10000 },
                        "supports_parallel_tool_calls": true,
                        "experimental_supported_tools": [],
                        "input_modalities": ["text", "image"],
                        "prefer_websockets": false
                    })
                })
                .collect();
                let codex_dir = paths.files[0].parent().unwrap_or_else(|| Path::new("."));
                let builtin_models = load_codex_builtin_models(codex_dir);
                let merged_entries = merge_codex_model_catalog(builtin_models, catalog_entries);
                let catalog = json!({ "models": merged_entries });
                write_private_file_atomic(
                    &paths.files[1],
                    serde_json::to_string_pretty(&catalog)
                        .map_err(|e| e.to_string())?
                        .as_bytes(),
                )
                .map_err(|e| e.to_string())?;

                let catalog_path_escaped = paths.files[1]
                    .to_string_lossy()
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"");
                let existing = std::fs::read_to_string(&paths.files[0]).unwrap_or_default();
                let stripped = strip_toml_section(&existing, "[model_providers.qwitch]");
                let with_provider = upsert_toml_key_line(
                    &stripped,
                    "model_provider",
                    "model_provider = \"qwitch\"",
                );
                let with_catalog = upsert_toml_key_line(
                    &with_provider,
                    "model_catalog_json",
                    &format!("model_catalog_json = \"{catalog_path_escaped}\""),
                );
                let default_wire_escaped = escape_toml_basic_string(&default_wire);
                let mut with_model = upsert_toml_key_line(
                    &with_catalog,
                    "model",
                    &format!("model = \"{default_wire_escaped}\""),
                );
                if !with_model.ends_with('\n') {
                    with_model.push('\n');
                }
                with_model.push_str(&format!(
                "\n[model_providers.qwitch]\nname = \"Qwitch Multi-Pool Gateway\"\nbase_url = \"{base_url}/v1\"\nwire_api = \"responses\"\nexperimental_bearer_token = \"{token}\"\nhttp_headers = {{ \"x-openai-actor-authorization\" = \"qwitch\" }}\nrequires_openai_auth = true\n"
            ));
                write_private_file_atomic(&paths.files[0], with_model.as_bytes())
                    .map_err(|e| e.to_string())?;
            }
        }
        // 落盘自检：写成功 ≠ 写对了。校验不过就按 stash 回滚，别留一份上游读不了的配置。
        verify_agent_written_config(agent_id, &paths, &clean_opts)?;
        Ok(())
    })();
    if let Err(e) = write_result {
        if let Ok(stashes) = db.get_agent_stashes(master_key, agent_id.as_str()) {
            for item in &stashes {
                let p = PathBuf::from(&item.file_path);
                if item.original_existed {
                    if let Some(bytes) = &item.original_content {
                        let _ = write_private_file_atomic(&p, bytes);
                    }
                } else {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
        return Err(format!("写入 Agent 配置失败，已回滚原有配置：{e}"));
    }

    let (next_status, running_snapshot) = if is_restartable_desktop_agent(agent_id) {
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

#[allow(clippy::too_many_arguments)]
/// 落盘自检：把「写对了没」从"看起来像"升级成"可断言"。
///
/// 只盯各 agent 上真正会致命的三类问题：
/// 1. 枚举值越界——Claude 的 `deploymentMode` 只认 `1p`/`3p`，写别的值会让**整份**配置被拒载；
/// 2. 必填/关键字段缺失——模型清单、baseURL、凭据环境变量；
/// 3. provider 段的代际错配——OpenCode 1.x 只认 `provider`，2.x 才认 `providers`，写错会被静默忽略。
///
/// 任一条不过就返回 Err，由调用方按 stash 回滚。目标是不再出现「写入成功、用户下次启动才炸」。
fn verify_agent_written_config(
    agent_id: TargetAgentId,
    paths: &AgentPaths,
    options: &AgentBindingOptions,
) -> Result<(), String> {
    match agent_id {
        TargetAgentId::ClaudeDesktop => {
            let main = paths.files.first().ok_or("Claude Desktop 主配置路径缺失")?;
            let doc = read_json_for_check(main)?;
            if let Some(mode) = doc.get("deploymentMode").and_then(Value::as_str) {
                if mode != "1p" && mode != "3p" {
                    return Err(format!(
                        "deploymentMode 只能是 \"1p\"/\"3p\"，实际写入 \"{mode}\"；Claude 会拒载整份 claude_desktop_config.json"
                    ));
                }
            }
            if let Some(lib) = paths.files.get(1) {
                if lib.exists() {
                    let lib_doc = read_json_for_check(lib)?;
                    if lib_doc.get("inferenceProvider").and_then(Value::as_str) != Some("gateway") {
                        return Err("configLibrary.inferenceProvider 必须为 \"gateway\"".into());
                    }
                    match lib_doc
                        .get("inferenceGatewayAuthScheme")
                        .and_then(Value::as_str)
                    {
                        Some("bearer") | Some("x-api-key") | None => {}
                        Some(other) => {
                            return Err(format!(
                            "inferenceGatewayAuthScheme 只能是 bearer/x-api-key，实际 \"{other}\""
                        ))
                        }
                    }
                    if lib_doc
                        .get("inferenceGatewayBaseUrl")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .is_empty()
                    {
                        return Err("configLibrary.inferenceGatewayBaseUrl 缺失".into());
                    }
                }
            }
        }
        TargetAgentId::Opencode => {
            let path = paths.files.first().ok_or("OpenCode 配置路径缺失")?;
            let doc = read_jsonc_for_check(path)?;
            let legacy = opencode_uses_legacy_provider_section(
                options.opencode_schema_version.as_deref(),
                &paths.version,
            );
            verify_opencode_like_provider(&doc, legacy, "OpenCode", path)?;
        }
        TargetAgentId::Mimo => {
            let path = paths.files.first().ok_or("MiMo 配置路径缺失")?;
            let doc = read_jsonc_for_check(path)?;
            let legacy = options.opencode_schema_version.as_deref() != Some("v2");
            verify_opencode_like_provider(&doc, legacy, "MiMo", path)?;
        }
        TargetAgentId::Zcode => {
            let cfg = paths.files.first().ok_or("ZCode 配置路径缺失")?;
            if cfg.exists() {
                let doc = read_json_for_check(cfg)?;
                let entry = doc
                    .get("provider")
                    .and_then(|v| v.get("qwitch"))
                    .ok_or("ZCode config.json 缺少 provider.qwitch")?;
                match entry.get("kind").and_then(Value::as_str) {
                    Some("anthropic") | Some("openai") | Some("openai-compatible") => {}
                    other => {
                        return Err(format!(
                            "ZCode provider.qwitch.kind 只能是 anthropic/openai/openai-compatible，实际 {other:?}"
                        ))
                    }
                }
            }
            if let Some(rules) = paths.files.get(1) {
                if rules.exists() {
                    let doc = read_json_for_check(rules)?;
                    if doc.get("schemaVersion").and_then(Value::as_u64) != Some(1) {
                        return Err("ZCode provider_config.json 的 schemaVersion 必须为 1".into());
                    }
                }
            }
        }
        TargetAgentId::Dsh => {
            let patch = paths.files.first().ok_or("DSH patch 路径缺失")?;
            let raw = std::fs::read_to_string(patch).unwrap_or_default();
            if !raw.contains("qwitch:") || !raw.contains("apiKeyEnv: QWITCH_GATEWAY_KEY") {
                return Err("DSH cordis.patch.yml 缺少 qwitch provider 或 apiKeyEnv".into());
            }
            if let Some(env) = paths.files.get(1) {
                let env_raw = std::fs::read_to_string(env).unwrap_or_default();
                if !env_raw.contains("QWITCH_GATEWAY_KEY=") {
                    return Err("DSH .env 缺少 QWITCH_GATEWAY_KEY".into());
                }
            }
            if let Some(creds) = paths.files.get(2) {
                let creds_raw = std::fs::read_to_string(creds).unwrap_or_default();
                if !creds_raw.is_empty() && !creds_raw.contains("QWITCH_GATEWAY_KEY") {
                    return Err("DSH .credentials.yaml 缺少 QWITCH_GATEWAY_KEY".into());
                }
            }
        }
        TargetAgentId::CodexDesktop => {
            let cfg = paths.files.first().ok_or("Codex 配置路径缺失")?;
            let raw = std::fs::read_to_string(cfg).unwrap_or_default();
            if !raw.contains("[model_providers.qwitch]") {
                return Err("Codex config.toml 缺少 [model_providers.qwitch]".into());
            }
            if !raw.lines().any(|l| {
                let t = l.trim();
                t == "wire_api = \"responses\"" || t == "wire_api = \"chat\""
            }) {
                return Err(
                    "Codex model_providers.qwitch.wire_api 只能为 \"responses\" 或 \"chat\"".into(),
                );
            }
            if !raw.contains("model_provider = \"qwitch\"") {
                return Err("Codex 顶层 model_provider 未指向 qwitch".into());
            }
            if let Some(catalog) = paths.files.get(1) {
                if catalog.exists() {
                    let doc = read_json_for_check(catalog)?;
                    let empty = match doc.get("models").and_then(Value::as_array) {
                        Some(arr) => arr.is_empty(),
                        None => true,
                    };
                    if empty {
                        return Err("Codex 模型清单 qwitch_models.json 的 models 为空".into());
                    }
                }
            }
        }
    }
    Ok(())
}

/// OpenCode / MiMo 共用的 provider 段校验：段位置、baseURL、模型非空、默认模型指向。
fn verify_opencode_like_provider(
    doc: &Value,
    legacy: bool,
    label: &str,
    path: &Path,
) -> Result<(), String> {
    let section = if legacy { "provider" } else { "providers" };
    let entry = doc
        .get(section)
        .and_then(|v| v.get("qwitch"))
        .ok_or_else(|| {
            format!(
                "{label} 配置缺少 {section}.qwitch（provider 段代际选错会被静默忽略）：{}",
                path.display()
            )
        })?;
    let (group, base_key) = if legacy {
        ("options", "baseURL")
    } else {
        ("settings", "baseURL")
    };
    if entry
        .get(group)
        .and_then(|v| v.get(base_key))
        .and_then(Value::as_str)
        .unwrap_or("")
        .is_empty()
    {
        return Err(format!("{label} {section}.qwitch.{group}.baseURL 缺失"));
    }
    let empty_models = match entry.get("models").and_then(Value::as_object) {
        Some(m) => m.is_empty(),
        None => true,
    };
    if empty_models {
        return Err(format!("{label} {section}.qwitch.models 为空"));
    }
    let points_to_qwitch = doc
        .get("model")
        .and_then(Value::as_str)
        .is_some_and(|m| m.starts_with("qwitch/"));
    if !points_to_qwitch {
        return Err(format!("{label} 顶层 model 未指向 qwitch/<model>"));
    }
    Ok(())
}

fn read_json_for_check(path: &Path) -> Result<Value, String> {
    let raw =
        std::fs::read_to_string(path).map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
    serde_json::from_str(&raw).map_err(|e| format!("{} 不是合法 JSON：{e}", path.display()))
}

fn read_jsonc_for_check(path: &Path) -> Result<Value, String> {
    let raw =
        std::fs::read_to_string(path).map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
    parse_jsonc_lenient(&raw).map_err(|e| format!("{} 不是合法 JSONC：{e}", path.display()))
}

fn read_or(path: &Path, default: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|_| default.to_string())
}

/// 写入（`Some`）或移除（`None`）`deploymentMode` 字段。
///
/// Claude Desktop 对 `claude_desktop_config.json` 的 schema 是
/// `deploymentMode: enum(["3p", "1p"]).optional()`，只认 `"1p"`（第一方 / Claude.ai 直连）
/// 和 `"3p"`（第三方部署）。曾误用 `"cloud"`，导致整份配置校验失败、启动时弹
/// 「无法加载应用设置」，且同文件里的 mcpServers / preferences 全部不生效。
/// 因此还原时应把这个字段直接移除（该字段可选），让 Desktop 回落到默认的第一方行为。
fn set_deployment_mode(path: &Path, mode: Option<&str>) -> Result<(), String> {
    let mut doc: Value = match std::fs::read_to_string(path) {
        Ok(s) if !s.trim().is_empty() => serde_json::from_str(&s).map_err(|e| e.to_string())?,
        _ => return Ok(()),
    };
    let changed = if let Some(obj) = doc.as_object_mut() {
        match mode {
            Some(m) => {
                obj.insert("deploymentMode".into(), Value::String(m.into()));
                true
            }
            None => obj.remove("deploymentMode").is_some(),
        }
    } else {
        false
    };
    if !changed {
        return Ok(());
    }
    write_private_file_atomic(
        path,
        serde_json::to_string_pretty(&doc)
            .map_err(|e| e.to_string())?
            .as_bytes(),
    )
    .map_err(|e| e.to_string())
}

fn remove_qwitch_from_opencode_like(path: &Path) -> Result<(), String> {
    let raw = read_or(path, "{}");
    if raw.trim().is_empty() {
        return Ok(());
    }
    let mut doc: Value = parse_jsonc_lenient(&raw)?;
    if let Some(obj) = doc.as_object_mut() {
        for key in ["provider", "providers"] {
            if let Some(pm) = obj.get_mut(key).and_then(|v| v.as_object_mut()) {
                pm.remove("qwitch");
            }
        }
        for key in ["model", "small_model"] {
            if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
                if s.starts_with("qwitch/") {
                    obj.remove(key);
                }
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

fn remove_qwitch_from_zcode(config_path: &Path, rules_path: &Path) -> Result<(), String> {
    if let Ok(raw) = std::fs::read_to_string(config_path) {
        if !raw.trim().is_empty() {
            if let Ok(mut doc) = serde_json::from_str::<Value>(&raw) {
                if let Some(pm) = doc.get_mut("provider").and_then(|v| v.as_object_mut()) {
                    pm.remove("qwitch");
                }
                write_private_file_atomic(
                    config_path,
                    serde_json::to_string_pretty(&doc)
                        .map_err(|e| e.to_string())?
                        .as_bytes(),
                )
                .map_err(|e| e.to_string())?;
            }
        }
    }
    if let Ok(raw) = std::fs::read_to_string(rules_path) {
        if !raw.trim().is_empty() {
            if let Ok(mut rules) = serde_json::from_str::<Value>(&raw) {
                if let Some(cfg) = rules.get_mut("config").and_then(|v| v.as_object_mut()) {
                    if let Some(pcr) = cfg
                        .get_mut("providerConfigRules")
                        .and_then(|v| v.as_object_mut())
                    {
                        if let Some(arr) =
                            pcr.get_mut("providerRules").and_then(|v| v.as_array_mut())
                        {
                            arr.retain(|v| {
                                v.get("providerId").and_then(Value::as_str) != Some("qwitch")
                            });
                        }
                    }
                    if let Some(mcr) = cfg
                        .get_mut("modelConfigRules")
                        .and_then(|v| v.as_object_mut())
                    {
                        for key in ["providerModelRules", "manualProviderModelRules"] {
                            if let Some(arr) = mcr.get_mut(key).and_then(|v| v.as_array_mut()) {
                                arr.retain(|v| {
                                    v.get("providerId").and_then(Value::as_str) != Some("qwitch")
                                });
                            }
                        }
                    }
                }
                write_private_file_atomic(
                    rules_path,
                    serde_json::to_string_pretty(&rules)
                        .map_err(|e| e.to_string())?
                        .as_bytes(),
                )
                .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

fn remove_qwitch_from_dsh(paths: &AgentPaths) -> Result<(), String> {
    // .env 与 .credentials.yaml 去掉 QWITCH_GATEWAY_KEY 行
    for idx in [1usize, 2usize] {
        if let Some(p) = paths.files.get(idx) {
            if let Ok(raw) = std::fs::read_to_string(p) {
                if raw.contains("QWITCH_GATEWAY_KEY") {
                    let kept: Vec<&str> = raw
                        .lines()
                        .filter(|l| !l.trim_start().starts_with("QWITCH_GATEWAY_KEY"))
                        .collect();
                    let mut next = kept.join("\n");
                    if !next.is_empty() && !next.ends_with('\n') {
                        next.push('\n');
                    }
                    write_private_file_atomic(p, next.as_bytes()).map_err(|e| e.to_string())?;
                }
            }
        }
    }
    // cordis.patch.yml 去掉包含 QWITCH_GATEWAY_KEY 的 `- id: llm-pi-ai` 段落
    if let Some(p) = paths.files.first() {
        if let Ok(raw) = std::fs::read_to_string(p) {
            if raw.contains("QWITCH_GATEWAY_KEY") {
                let lines: Vec<&str> = raw.lines().collect();
                let mut out: Vec<String> = Vec::new();
                let mut i = 0usize;
                while i < lines.len() {
                    if lines[i].trim_start().starts_with("- id: llm-pi-ai") {
                        let start = i;
                        let mut j = i + 1;
                        while j < lines.len() && !lines[j].starts_with("- id: ") {
                            j += 1;
                        }
                        let block = lines[start..j].join("\n");
                        if block.contains("QWITCH_GATEWAY_KEY") {
                            i = j;
                            continue;
                        }
                    }
                    out.push(lines[i].to_string());
                    i += 1;
                }
                write_private_file_atomic(p, out.join("\n").as_bytes())
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    // agent-default-model 若是 Qwitch 写/选进去的（provider: qwitch），必须一并摘掉。
    // 否则还原后 DSH 仍以 qwitch 作为默认 provider，而 provider 定义与 API Key 都没了，
    // 启动即落到一个不存在的 provider 上（悬空引用）。
    if let Some(p) = paths.files.first() {
        if let Ok(raw) = std::fs::read_to_string(p) {
            if raw.contains("qwitch") {
                let lines: Vec<&str> = raw.lines().collect();
                let mut out: Vec<String> = Vec::new();
                let mut removed = false;
                let mut i = 0usize;
                while i < lines.len() {
                    if is_dsh_default_model_block_start(lines[i]) {
                        let start = i;
                        let mut j = i + 1;
                        while j < lines.len() && !lines[j].starts_with("- id: ") {
                            j += 1;
                        }
                        let block = lines[start..j].join("\n");
                        if yaml_block_uses_provider(&block, "qwitch") {
                            removed = true;
                            i = j;
                            continue;
                        }
                    }
                    out.push(lines[i].to_string());
                    i += 1;
                }
                if removed {
                    let mut next = out.join("\n");
                    if !next.is_empty() && !next.ends_with('\n') {
                        next.push('\n');
                    }
                    write_private_file_atomic(p, next.as_bytes()).map_err(|e| e.to_string())?;
                }
            }
        }
    }
    Ok(())
}

/// `- id: agent-default-model`（允许行首空白与尾部注释）
fn is_dsh_default_model_block_start(line: &str) -> bool {
    let t = line.trim_start();
    t.strip_prefix("- id:").is_some_and(|rest| {
        let rest = rest.split('#').next().unwrap_or("").trim();
        rest.trim_matches(|c| c == '"' || c == '\'') == "agent-default-model"
    })
}

/// 该 YAML 段落的 `provider:` 是否等于给定值（忽略引号/行尾注释）
fn yaml_block_uses_provider(block: &str, provider: &str) -> bool {
    block.lines().any(|l| {
        let t = l.trim_start();
        let Some(rest) = t.strip_prefix("provider:") else {
            return false;
        };
        let v = rest.split('#').next().unwrap_or("").trim();
        v.trim_matches(|c| c == '"' || c == '\'') == provider
    })
}

fn remove_qwitch_from_codex(paths: &AgentPaths) -> Result<(), String> {
    if let Some(p) = paths.files.first() {
        if let Ok(raw) = std::fs::read_to_string(p) {
            let stripped = strip_toml_section(&raw, "[model_providers.qwitch]");
            let kept: Vec<&str> = stripped
                .lines()
                .filter(|l| {
                    let t = l.trim_start();
                    !(t.starts_with("model_provider = \"qwitch\"")
                        || (t.starts_with("model_catalog_json") && t.contains("qwitch_models")))
                })
                .collect();
            let mut next = kept.join("\n");
            if !next.is_empty() && !next.ends_with('\n') {
                next.push('\n');
            }
            write_private_file_atomic(p, next.as_bytes()).map_err(|e| e.to_string())?;
        }
    }
    if let Some(catalog) = paths.files.get(1) {
        let _ = std::fs::remove_file(catalog);
    }
    Ok(())
}

fn remove_qwitch_from_claude(paths: &AgentPaths) -> Result<(), String> {
    // 删除 Qwitch 写入的 configLibrary 与 _meta 条目
    for idx in [1usize, 2usize, 4usize, 5usize] {
        if let Some(p) = paths.files.get(idx) {
            let _ = std::fs::remove_file(p);
        }
    }
    // 主配置移除 Qwitch 写入的 deploymentMode 覆盖，回到 Claude 默认的第一方(1p)行为。
    // 不能写成 "cloud"：Claude Desktop 只接受 "1p"/"3p"，非法值会让整份配置加载失败。
    for idx in [0usize, 3usize, 6usize] {
        if let Some(p) = paths.files.get(idx) {
            let _ = set_deployment_mode(p, None);
        }
    }
    Ok(())
}

/// 强制删除某个 Agent 配置里所有 Qwitch 写入（不依赖 stash，保留用户其它配置）。
fn remove_qwitch_writes(
    agent_id: TargetAgentId,
    paths: &AgentPaths,
    _options: &AgentBindingOptions,
) -> Result<(), String> {
    match agent_id {
        TargetAgentId::Opencode | TargetAgentId::Mimo => {
            remove_qwitch_from_opencode_like(&paths.files[0])
        }
        TargetAgentId::Zcode => {
            let rules = paths
                .files
                .get(1)
                .cloned()
                .unwrap_or_else(|| paths.files[0].with_file_name("provider_config.json"));
            remove_qwitch_from_zcode(&paths.files[0], &rules)
        }
        TargetAgentId::Dsh => remove_qwitch_from_dsh(paths),
        TargetAgentId::CodexDesktop => remove_qwitch_from_codex(paths),
        TargetAgentId::ClaudeDesktop => remove_qwitch_from_claude(paths),
    }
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
    let existing_opts = db
        .get_stored_agent_bindings()
        .ok()
        .and_then(|list| {
            list.into_iter()
                .find(|b| b.agent_id == AgentId::from(agent_id))
        })
        .map(|b| b.options)
        .unwrap_or_else(|| default_options_for_agent(agent_id));
    let paths = resolve_agent_paths(agent_id, &existing_opts, base_dir_override);
    remove_qwitch_writes(agent_id, &paths, &existing_opts)?;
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
    let _ = db.clear_agent_dedicated_pool_models(agent_id);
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
    let stashes = db
        .get_agent_stashes(master_key, agent_id.as_str())
        .map_err(|e| e.to_string())?;

    for item in &stashes {
        let p = PathBuf::from(&item.file_path);
        if agent_id == TargetAgentId::CodexDesktop
            && p.file_name().and_then(|s| s.to_str()) == Some("config.toml")
        {
            // Codex 解绑保留 [model_providers.qwitch] 表，防止加载历史线程失败
            if let Ok(curr) = std::fs::read_to_string(&p) {
                let mut restored = String::new();
                if let Some(orig_bytes) = &item.original_content {
                    let orig_str = String::from_utf8_lossy(orig_bytes);
                    restored = orig_str.to_string();
                } else {
                    for line in curr.lines() {
                        let t = line.trim();
                        if !t.starts_with("model_provider = \"qwitch\"")
                            && !t.starts_with("model_catalog_json =")
                            && !t.starts_with("model_catalog_json=")
                        {
                            restored.push_str(line);
                            restored.push('\n');
                        }
                    }
                }
                if !restored.contains("[model_providers.qwitch]") {
                    if let Some(block) =
                        extract_toml_section_block(&curr, "[model_providers.qwitch]")
                    {
                        if !restored.is_empty() && !restored.ends_with('\n') {
                            restored.push('\n');
                        }
                        restored.push('\n');
                        restored.push_str(&block);
                    }
                }
                write_private_file_atomic(&p, restored.as_bytes()).map_err(|e| e.to_string())?;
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

    let _ = db.delete_agent_stashes(agent_id.as_str());

    let existing_opts = db
        .get_stored_agent_bindings()
        .ok()
        .and_then(|list| {
            list.into_iter()
                .find(|b| b.agent_id == AgentId::from(agent_id))
        })
        .map(|b| b.options)
        .unwrap_or_else(|| default_options_for_agent(agent_id));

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
    let _ = db.clear_agent_dedicated_pool_models(agent_id);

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
fn open_cmd() -> Command {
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
fn run_bounded(cmd: Command, secs: u64) -> Option<std::process::Output> {
    crate::platform::run_command_with_timeout(cmd, std::time::Duration::from_secs(secs)).ok()
}

/// `Command::args/arg` 返回 `&mut Command`，而限时执行需要按值拿走；这里收敛成一行。
#[cfg(target_os = "macos")]
fn cmd_with(mut cmd: Command, f: impl FnOnce(&mut Command) -> &mut Command) -> Command {
    f(&mut cmd);
    cmd
}

#[cfg(target_os = "macos")]
fn restart_codex_desktop_app() {
    // 真正退出并重新打开 GPT/Codex 桌面应用，确保它加载最新的 ~/.codex/config.toml
    // （仅 pkill app-server 会被桌面 supervisor 立即重新拉起，且 open -a 对已运行应用只是
    // 激活、不会重载配置，故必须“退出应用→重新打开”。）
    for name in ["ChatGPT", "Codex"] {
        let running = pgrep_exact(name);
        if !running {
            continue;
        }
        // 退出请求可能被应用自己的模态框（未保存文档、更新提示）挡住，
        // 无上限等待会把「接入 Agent」这条路径一起挂死；限时后下面还有轮询兜底。
        let mut quit_cmd = Command::new("osascript");
        quit_cmd.args(["-e", &format!("tell application \"{name}\" to quit")]);
        let _ =
            crate::platform::run_command_with_timeout(quit_cmd, std::time::Duration::from_secs(5));
        for _ in 0..24 {
            std::thread::sleep(std::time::Duration::from_millis(250));
            if !pgrep_exact(name) {
                break;
            }
        }
        if pgrep_exact(name) {
            let _ = run_bounded(cmd_with(Command::new("pkill"), |c| c.args(["-x", name])), 5);
        }
    }
    for app in ["/Applications/ChatGPT.app", "/Applications/Codex.app"] {
        if std::path::Path::new(app).exists() {
            let _ = run_bounded(cmd_with(open_cmd(), |c| c.arg(app)), 5);
            break;
        }
    }
}

#[cfg(target_os = "macos")]
fn pgrep_exact(name: &str) -> bool {
    run_bounded(cmd_with(Command::new("pgrep"), |c| c.args(["-x", name])), 5)
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "macos")]
fn restart_claude_desktop_app(isolated: bool) {
    // Claude Desktop 的退出通常需要数秒（Electron 多进程）；必须等旧进程真正退出再 open，
    // 否则 open 只会激活旧实例，看起来“没重启”。这里“优雅退出 → 轮询等待 → 强制兜底 → 重新拉起”。
    let app_path = "/Applications/Claude.app";
    let pattern = "/Applications/Claude.app/";
    let running = proc_matches(pattern) || pgrep_exact("Claude");
    if running {
        let mut quit = Command::new("osascript");
        quit.args([
            "-e",
            "tell application id \"com.anthropic.claudefordesktop\" to quit",
        ]);
        let _ = run_bounded(quit, 5);
        for _ in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(150));
            if !proc_matches(pattern) && !pgrep_exact("Claude") {
                break;
            }
        }
        if proc_matches(pattern) || pgrep_exact("Claude") {
            let _ = run_bounded(
                cmd_with(Command::new("pkill"), |c| c.args(["-x", "Claude"])),
                5,
            );
            let _ = run_bounded(
                cmd_with(Command::new("pkill"), |c| c.args(["-f", pattern])),
                5,
            );
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        if proc_matches(pattern) || pgrep_exact("Claude") {
            let _ = run_bounded(
                cmd_with(Command::new("pkill"), |c| c.args(["-9", "-x", "Claude"])),
                5,
            );
            let _ = run_bounded(
                cmd_with(Command::new("pkill"), |c| c.args(["-9", "-f", pattern])),
                5,
            );
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
    }
    if isolated {
        let data_dir = home_dir().join("Library/Application Support/Claude-Qwitch-3p");
        let arg = format!("--user-data-dir={}", data_dir.display());
        let status = run_bounded(
            cmd_with(open_cmd(), |c| {
                c.args(["-n", "-a", app_path, "--args", &arg])
            }),
            10,
        );
        if !status.is_some_and(|o| o.status.success()) {
            let _ = run_bounded(cmd_with(open_cmd(), |c| c.args(["-n", "-a", app_path])), 10);
        }
    } else {
        let opened = run_bounded(
            cmd_with(open_cmd(), |c| {
                c.args(["-n", "-b", "com.anthropic.claudefordesktop"])
            }),
            10,
        )
        .is_some_and(|o| o.status.success());
        if !opened {
            let _ = run_bounded(cmd_with(open_cmd(), |c| c.args(["-n", "-a", app_path])), 10);
        }
    }
}

#[cfg(target_os = "macos")]
fn restart_macos_app(app_name: &str, bundle_id: &str, app_path: &str) {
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
    // Get-Process 的 -Name 不带 .exe 后缀
    let stem = exe_name.strip_suffix(".exe").unwrap_or(exe_name);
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
fn restart_windows_app(agent_id: TargetAgentId, claude_isolated: bool) -> Result<(), String> {
    let snap = process_snapshot();
    let Some(exe_name) = running_exe_names(agent_id).iter().copied().find(|exe| {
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
        return Err(format!(
            "未能定位 {exe_name} 的可执行文件路径，已取消重启，请手动重启客户端"
        ));
    };
    terminate_windows_process(exe_name);
    let mut cmd = Command::new(path);
    cmd.env_remove("ELECTRON_RUN_AS_NODE")
        .env_remove("NODE_OPTIONS");
    if agent_id == TargetAgentId::ClaudeDesktop && claude_isolated {
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            let isolated_dir = PathBuf::from(local_app_data).join("Claude-Qwitch-3p");
            cmd.arg(format!("--user-data-dir={}", isolated_dir.display()));
        }
    }
    cmd.spawn()
        .map_err(|e| format!("重新启动 {exe_name} 失败: {e}"))?;
    Ok(())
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
        #[cfg(target_os = "macos")]
        match agent_id {
            TargetAgentId::CodexDesktop => {
                // 先杀掉后台 app-server，再真正重启 GPT/Codex 桌面应用（退出→重开）
                let _ = run_bounded(
                    cmd_with(Command::new("pkill"), |c| {
                        c.args(["-f", "codex.*app-server"])
                    }),
                    5,
                );
                restart_codex_desktop_app();
            }
            TargetAgentId::ClaudeDesktop => {
                let isolated = stored.options.claude_isolated_twin.unwrap_or(false);
                restart_claude_desktop_app(isolated);
            }
            TargetAgentId::Dsh => {
                restart_macos_app(
                    "DeepSeek Harness",
                    "com.deepseek.dsh",
                    "/Applications/DeepSeek Harness.app/",
                );
            }
            TargetAgentId::Mimo => {
                restart_macos_app(
                    "Xiaomi MiMo",
                    "com.xiaomi.mimo.desktop",
                    "/Applications/Xiaomi MiMo.app/",
                );
            }
            TargetAgentId::Zcode => {
                restart_macos_app("ZCode", "dev.zcode.app", "/Applications/ZCode.app/");
            }
            TargetAgentId::Opencode => {}
        }

        #[cfg(all(unix, not(target_os = "macos")))]
        if agent_id == TargetAgentId::CodexDesktop {
            let mut pkill = Command::new("pkill");
            pkill.args(["-f", "codex.*app-server"]);
            let _ = crate::platform::run_command_with_timeout(pkill, PROBE_TIMEOUT);
        }

        // Windows：此前完全没有分支，导致「重启客户端」只重写了配置文件、进程没重启，
        // UI 却返回成功 —— 用户误以为新端口/新号池已生效。
        #[cfg(target_os = "windows")]
        {
            let isolated = stored.options.claude_isolated_twin.unwrap_or(false);
            restart_windows_app(agent_id, isolated)?;
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        AffinityMode, CreatePoolInput, CreatePoolMemberInput, CredentialEnvelope,
        CredentialPayload, MemberTier, PoolMember, PoolModelPolicy, PoolStrategy, UpstreamChannel,
    };
    use std::collections::HashMap;
    use uuid::Uuid;

    #[test]
    fn pending_restart_satisfied_on_exit_or_pid_rotation() {
        assert!(is_pending_restart_satisfied(Some(&[101, 102]), &[]));
        assert!(!is_pending_restart_satisfied(
            Some(&[101, 102]),
            &[101, 205]
        ));
        assert!(is_pending_restart_satisfied(Some(&[101, 102]), &[301, 302]));
        assert!(!is_pending_restart_satisfied(None, &[301]));
        assert!(is_pending_restart_satisfied(None, &[]));
    }

    /// 回归：进程快照采集失败（子进程超时/异常）曾返回空串，而空快照会被
    /// `is_pending_restart_satisfied` 判成「进程已关闭」，导致全部 `NeedsRestart`
    /// 绑定被误改写为 `Bound` 并落库 —— 用户永久丢失「需要重启」提示。
    /// 空快照必须一律视为采集失败，不做任何对账。
    #[test]
    fn reconcile_never_clears_pending_restarts_on_empty_snapshot() {
        let root = std::env::temp_dir().join(format!("qwitch-reconcile-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let db = QwitchDatabase::open(&root.join("qwitch.db")).expect("open db");
        let mut options = default_options_for_agent(TargetAgentId::CodexDesktop);
        options.pending_restart_pids = Some(vec![4242]);
        db.upsert_agent_binding(&StoredAgentBinding {
            agent_id: TargetAgentId::CodexDesktop.into(),
            mounted_pool_ids: vec!["pool-x".into()],
            default_model_key: None,
            options,
            status: AgentBindingStatus::NeedsRestart,
            last_hit_at: None,
        })
        .expect("seed needs-restart binding");

        // 空快照 / 纯空白快照：必须原样保留 NeedsRestart，且不报告任何清除
        for snap in ["", "   \n\t "] {
            assert!(
                reconcile_pending_restarts_with_snapshot(&db, snap).is_empty(),
                "空快照不得对账（snap={snap:?}）"
            );
            let stored = db
                .get_stored_agent_bindings()
                .expect("read bindings")
                .into_iter()
                .find(|b| b.agent_id == AgentId::from(TargetAgentId::CodexDesktop))
                .expect("binding exists");
            assert_eq!(
                stored.status,
                AgentBindingStatus::NeedsRestart,
                "采集失败不得把 NeedsRestart 改写为 Bound（snap={snap:?}）"
            );
            assert_eq!(
                stored.options.pending_restart_pids.as_deref(),
                Some(&[4242u32][..]),
                "采集失败不得清空 pending_restart_pids（snap={snap:?}）"
            );
        }

        // 对照：非空快照必须仍然正常对账，证明守卫只拦「采集失败」而不误伤有效快照。
        // 快照里只有无关进程 → 目标 Agent 确实不在运行 → 待重启应被正常清除。
        let unrelated = "zzz-unrelated-process\n";
        assert_eq!(
            reconcile_pending_restarts_with_snapshot(&db, unrelated),
            vec![TargetAgentId::CodexDesktop],
            "有效快照必须照常对账（只拦空快照）"
        );
        let stored = db
            .get_stored_agent_bindings()
            .expect("read bindings")
            .into_iter()
            .find(|b| b.agent_id == AgentId::from(TargetAgentId::CodexDesktop))
            .expect("binding exists");
        assert_eq!(
            stored.status,
            AgentBindingStatus::Bound,
            "进程确实已退出时应恢复为 Bound"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn agent_pids_parsed_from_macos_snapshot() {
        let snap = "\
1234 /Applications/Codex.app/Contents/MacOS/Codex
5678 /Applications/Claude.app/Contents/MacOS/Claude
9999 /usr/bin/python3
";
        assert_eq!(
            agent_pids_in_snapshot(TargetAgentId::CodexDesktop, snap),
            vec![1234]
        );
        assert_eq!(
            agent_pids_in_snapshot(TargetAgentId::ClaudeDesktop, snap),
            vec![5678]
        );
        assert!(agent_pids_in_snapshot(TargetAgentId::Zcode, snap).is_empty());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn agent_pids_parsed_from_windows_csv_snapshot() {
        let snap = "\"Codex.exe\",\"4321\",\"Console\",\"1\",\"100,000 K\"\r\n\"zcode.exe\",\"8765\",\"Console\",\"1\",\"80,000 K\"\r\n";
        assert_eq!(
            agent_pids_in_snapshot(TargetAgentId::CodexDesktop, snap),
            vec![4321]
        );
        assert_eq!(
            agent_pids_in_snapshot(TargetAgentId::Zcode, snap),
            vec![8765]
        );
        assert!(agent_pids_in_snapshot(TargetAgentId::ClaudeDesktop, snap).is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn process_snapshot_matches_only_running_agents_on_macos() {
        // 回归：历史实现按 Agent 逐个 pgrep；改为单次快照后必须逐 Agent 仍然判准，
        // 且不能因为共享快照把只跑了一个客户端的机器判成「全在运行」。
        let snapshot =
            "501 /Applications/ChatGPT.app/Contents/MacOS/ChatGPT\n502 /usr/bin/tail -f log";
        assert!(agent_running_in_snapshot(
            TargetAgentId::CodexDesktop,
            snapshot
        ));
        assert!(!agent_running_in_snapshot(
            TargetAgentId::ClaudeDesktop,
            snapshot
        ));
        assert!(!agent_running_in_snapshot(TargetAgentId::Dsh, snapshot));
        assert!(!agent_running_in_snapshot(
            TargetAgentId::Opencode,
            snapshot
        ));
        // 空快照（命令失败）必须一律判为未运行，不能误报「已就绪」
        assert!(!agent_running_in_snapshot(TargetAgentId::CodexDesktop, ""));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn process_snapshot_matches_only_running_agents_on_windows() {
        let snapshot = "\"ChatGPT.exe\",\"501\",\"Console\",\"1\",\"120,000 K\"\r\n";
        assert!(agent_running_in_snapshot(
            TargetAgentId::CodexDesktop,
            snapshot
        ));
        assert!(!agent_running_in_snapshot(
            TargetAgentId::ClaudeDesktop,
            snapshot
        ));
        assert!(!agent_running_in_snapshot(TargetAgentId::Zcode, ""));
    }

    /// 回归：tasklist 输出的进程名大小写取决于磁盘实际文件名（安装包可能落地小写），
    /// 大小写敏感比较会漏判「已运行」，导致重启流程被跳过。
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn process_snapshot_match_is_case_insensitive() {
        let snapshot = "\"zcode.exe\",\"7\",\"Console\",\"1\",\"90,000 K\"\r\n";
        assert!(agent_running_in_snapshot(TargetAgentId::Zcode, snapshot));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn contains_ignore_ascii_case_handles_edges() {
        assert!(contains_ignore_ascii_case("ChatGPT.exe", "chatgpt.exe"));
        assert!(contains_ignore_ascii_case("a ZCode.exe b", "zcode.exe"));
        // 更长的必需串不能被子串误判
        assert!(!contains_ignore_ascii_case("Chat", "ChatGPT"));
        assert!(!contains_ignore_ascii_case("anything", ""));
    }

    #[test]
    fn jsonc_lenient_parses_trailing_comma_and_preserves_fields() {
        let v = parse_jsonc_lenient(
            "{\n  // user config\n  \"mcpServers\": { \"a\": {} },\n  \"theme\": \"dark\",\n}",
        )
        .expect("parse lenient");
        assert_eq!(v["mcpServers"]["a"], serde_json::json!({}));
        assert_eq!(v["theme"], "dark");
    }

    #[test]
    fn jsonc_lenient_rejects_unparseable_config_instead_of_emptying() {
        assert!(parse_jsonc_lenient("{ this is not json ").is_err());
    }

    fn setup_wiring_env() -> (QwitchDatabase, [u8; 32], PathBuf, PathBuf, Vec<AccountPool>) {
        let root = std::env::temp_dir().join(format!("qwitch-wiring-{}", Uuid::new_v4()));
        let db = QwitchDatabase::open(&root.join("qwitch.db")).expect("open db");
        let home_dir = root.join("agent-home");
        std::fs::create_dir_all(home_dir.join("codex")).unwrap();
        std::fs::create_dir_all(home_dir.join("dsh")).unwrap();
        std::fs::write(home_dir.join("codex/config.toml"), "model = \"gpt-5.4\"\n").unwrap();
        std::fs::write(home_dir.join("dsh/.env"), "DEEPSEEK_API_KEY=sk-orig\n").unwrap();
        std::fs::write(
            home_dir.join("dsh/.credentials.yaml"),
            "refs:\n  DEEPSEEK_API_KEY: \"sk-orig\"\n",
        )
        .unwrap();

        let key = [5u8; 32];
        let acc = db
            .upsert_account(
                &key,
                Some("WB"),
                &CredentialEnvelope {
                    tool_id: "workbuddy".into(),
                    uid: "wb_1".into(),
                    display_name: Some("WB".into()),
                    display_email: None,
                    payload: CredentialPayload::Token {
                        access_token: "tok".into(),
                        refresh_token: None,
                        expires_at: None,
                        extra: HashMap::new(),
                    },
                },
            )
            .unwrap();
        let pool = db
            .create_pool(
                &key,
                &CreatePoolInput {
                    id: None,
                    name: "Coding池".into(),
                    description: "".into(),
                    scene_tag: "Coding".into(),
                    strategy: PoolStrategy::QuotaFirst,
                    affinity_mode: AffinityMode::AutoCache,
                    skip_active_client_account: false,
                    cooldown_seconds: 60,
                    auto_refresh_on_401: true,
                    fallback_api_key_enabled: false,
                    members: vec![CreatePoolMemberInput {
                        account_id: acc.id,
                        supported_models: vec!["deepseek-v4-pro".into()],
                        tier: MemberTier::T1Primary,
                    }],
                    enabled_model_ids: None,
                },
            )
            .unwrap();
        (db, key, root, home_dir, vec![pool])
    }

    #[test]
    fn dsh_wiring_detects_missing_credentials_drift_and_restores_cleanly() {
        let (db, key, root, home_dir, pools) = setup_wiring_env();
        let pid = pools[0].id.clone();

        let wired = apply_agent_wiring(
            &db,
            &key,
            TargetAgentId::Dsh,
            std::slice::from_ref(&pid),
            None,
            &AgentBindingOptions::default(),
            &pools,
            "127.0.0.1",
            18425,
            false,
            Some(&home_dir),
        )
        .expect("wire dsh");
        assert_eq!(wired.status, AgentBindingStatus::Bound);
        assert!(
            std::fs::read_to_string(home_dir.join("dsh/.credentials.yaml"))
                .unwrap()
                .contains("QWITCH_GATEWAY_KEY")
        );

        // 模拟外部删掉 .credentials.yaml 中的 Qwitch key -> 必须报配置漂移
        std::fs::write(
            home_dir.join("dsh/.credentials.yaml"),
            "refs:\n  DEEPSEEK_API_KEY: \"sk-orig\"\n",
        )
        .unwrap();
        let inspected =
            inspect_all_agent_bindings(&db, &pools, "127.0.0.1", 18425, false, Some(&home_dir))
                .unwrap();
        let dsh = inspected
            .iter()
            .find(|b| b.agent_id == AgentId::from(TargetAgentId::Dsh))
            .unwrap();
        assert_eq!(dsh.status, AgentBindingStatus::Drifted);

        // 还原后恢复原始文件内容
        let unbound = unbind_and_restore_agent(
            &db,
            &key,
            TargetAgentId::Dsh,
            &pools,
            "127.0.0.1",
            18425,
            false,
            Some(&home_dir),
        )
        .expect("unbind");
        assert_eq!(unbound.status, AgentBindingStatus::Unbound);
        assert_eq!(
            std::fs::read_to_string(home_dir.join("dsh/.env")).unwrap(),
            "DEEPSEEK_API_KEY=sk-orig\n"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn codex_unbind_restores_top_model_while_preserving_qwitch_provider_table() {
        let (db, key, root, home_dir, pools) = setup_wiring_env();
        let pid = pools[0].id.clone();

        let wired = apply_agent_wiring(
            &db,
            &key,
            TargetAgentId::CodexDesktop,
            std::slice::from_ref(&pid),
            None,
            &AgentBindingOptions {
                codex_preserve_table: Some(true),
                ..Default::default()
            },
            &pools,
            "127.0.0.1",
            18425,
            false,
            Some(&home_dir),
        )
        .expect("wire codex");
        assert_eq!(wired.status, AgentBindingStatus::NeedsRestart);

        let wired_toml = std::fs::read_to_string(home_dir.join("codex/config.toml")).unwrap();
        assert!(wired_toml.contains("model_catalog_json = "));
        let catalog_json: Value = serde_json::from_str(
            &std::fs::read_to_string(home_dir.join("codex/qwitch_models.json")).unwrap(),
        )
        .unwrap();
        let first_model = &catalog_json["models"][0];
        assert_eq!(first_model["shell_type"], "shell_command");
        assert_eq!(first_model["visibility"], "list");
        assert!(first_model["base_instructions"].as_str().is_some());
        assert!(first_model["supported_reasoning_levels"].is_array());
        assert!(first_model["truncation_policy"].is_object());

        unbind_and_restore_agent(
            &db,
            &key,
            TargetAgentId::CodexDesktop,
            &pools,
            "127.0.0.1",
            18425,
            false,
            Some(&home_dir),
        )
        .expect("unbind codex");

        let restored = std::fs::read_to_string(home_dir.join("codex/config.toml")).unwrap();
        assert!(restored.contains("model = \"gpt-5.4\""));
        assert!(!restored.contains("model_provider = \"qwitch\""));
        assert!(!restored.contains("model_catalog_json ="));
        assert!(restored.contains("[model_providers.qwitch]"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn opencode_v2_writes_models_as_keyed_object_map() {
        let (db, key, root, home_dir, pools) = setup_wiring_env();
        let pid = pools[0].id.clone();
        std::fs::create_dir_all(home_dir.join("opencode")).unwrap();

        let wired = apply_agent_wiring(
            &db,
            &key,
            TargetAgentId::Opencode,
            std::slice::from_ref(&pid),
            None,
            &AgentBindingOptions {
                opencode_schema_version: Some("v2".into()),
                ..Default::default()
            },
            &pools,
            "127.0.0.1",
            18425,
            false,
            Some(&home_dir),
        )
        .expect("wire opencode");
        assert_eq!(wired.status, AgentBindingStatus::Bound);

        let cfg: Value = serde_json::from_str(
            &std::fs::read_to_string(home_dir.join("opencode/opencode.jsonc")).unwrap(),
        )
        .unwrap();
        let models = &cfg["providers"]["qwitch"]["models"];
        assert!(
            models.is_object(),
            "OpenCode v2 models must be an object map, got: {models}"
        );
        let expected_key = format!("{}/deepseek-v4-pro", pools[0].slug);
        let entry = models.get(&expected_key).expect("model key");
        assert_eq!(entry["capabilities"]["tools"], true);
        // deepseek-v4-pro 命中 models.dev 元数据，不再被写死成 200000
        assert_eq!(entry["limit"]["context"], 1048576);
        assert_eq!(entry["limit"]["output"], 393216);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn agent_wiring_uses_live_registered_limits_and_falls_back_to_defaults() {
        let mut live_opt = crate::domain::normalize_upstream_model(
            "trae_cn",
            "deepseek-v4.1-flash",
            None,
            None,
            false,
            "live",
        );
        crate::domain::apply_live_context_limits(
            &mut live_opt,
            Some(256_000),
            None,
            Vec::new(),
            "live",
        );
        crate::domain::register_live_wire_ids("trae_cn", std::slice::from_ref(&live_opt));

        let exposed_live = AgentExposedModel {
            key: "pool/trae_cn/deepseek-v4.1-flash".into(),
            pool_id: "pool".into(),
            pool_name: "Pool".into(),
            model_id: "trae_cn/deepseek-v4.1-flash".into(),
            display_name: "Trae CN · DeepSeek-V4.1-Flash".into(),
            wire_model_id: "trae_cn/deepseek-v4.1-flash".into(),
            is_claude_disguised: false,
            account_count: 1,
            healthy_account_count: 1,
            tier_summary: "T1×1".into(),
            is_default: true,
            collision: false,
            context_window: Some(256_000),
            max_output_tokens: None,
            supports_reasoning: true,
        };
        assert_eq!(
            effective_agent_limits(&exposed_live, 200_000, 64_000),
            (256_000, 64_000)
        );

        let exposed_unknown = AgentExposedModel {
            context_window: None,
            max_output_tokens: None,
            ..exposed_live
        };
        assert_eq!(
            effective_agent_limits(&exposed_unknown, 200_000, 64_000),
            (200_000, 64_000)
        );
    }

    #[test]
    fn dsh_models_yaml_declares_reasoning_levels_only_for_supported_models() {
        let supported = AgentExposedModel {
            key: "pool/codearts/deepseek-v4.1-flash".into(),
            pool_id: "pool".into(),
            pool_name: "Pool".into(),
            model_id: "codearts/deepseek-v4.1-flash".into(),
            display_name: "CodeArts · DeepSeek-V4.1-Flash".into(),
            wire_model_id: "codearts/deepseek-v4.1-flash".into(),
            is_claude_disguised: false,
            account_count: 1,
            healthy_account_count: 1,
            tier_summary: "T1×1".into(),
            is_default: true,
            collision: false,
            context_window: Some(200_000),
            max_output_tokens: None,
            supports_reasoning: true,
        };
        let yaml = build_dsh_models_yaml(std::slice::from_ref(&supported), "codearts/x");
        assert!(yaml.contains("reasoningEfforts:"), "got:\n{yaml}");
        for level in ["low", "medium", "high", "xhigh"] {
            assert!(
                yaml.contains(&format!("              {level}: \"{level}\"")),
                "missing {level} in:\n{yaml}"
            );
        }

        let variants = opencode_reasoning_variants(&supported).expect("variants");
        let variants = variants.as_array().expect("variant array");
        assert_eq!(variants.len(), 4);
        assert_eq!(variants[0]["id"], "low");
        assert_eq!(variants[0]["body"]["reasoning_effort"], "low");

        let unsupported = AgentExposedModel {
            supports_reasoning: false,
            ..supported
        };
        assert!(opencode_reasoning_variants(&unsupported).is_none());
        let plain = build_dsh_models_yaml(&[unsupported], "codearts/x");
        assert!(!plain.contains("reasoningEfforts"), "got:\n{plain}");
    }

    #[test]
    fn dsh_wiring_repairs_inline_empty_refs_and_preserves_ui_patches() {
        let repaired_existing = upsert_dsh_credentials_yaml(
            "version: 1\nrefs: {}\n  QWITCH_GATEWAY_KEY: \"old-token\"\n",
            "QWITCH_GATEWAY_KEY",
            "qwitch-bind-dsh",
        );
        assert!(
            !repaired_existing.contains("refs: {}"),
            "expected refs: {{}} to be repaired, got:\n{repaired_existing}"
        );
        assert!(repaired_existing.contains("refs:\n  QWITCH_GATEWAY_KEY: \"qwitch-bind-dsh\""));

        let (db, key, root, home_dir, pools) = setup_wiring_env();
        let pid = pools[0].id.clone();
        std::fs::create_dir_all(home_dir.join("dsh/profiles/desktop")).unwrap();
        std::fs::write(
            home_dir.join("dsh/.credentials.yaml"),
            "version: 1\nrecords:\n  deepseek/default/apiKey:\n    enc: \"abc\"\nrefs: {}\n",
        )
        .unwrap();
        std::fs::write(
            home_dir.join("dsh/profiles/desktop/cordis.patch.yml"),
            "- id: llm-pi-ai\n  config:\n    baseUrl: \"http://old\"\n- id: ui-settings-account\n  enabled: false\n- id: ui-chat\n  config:\n    showWelcomeTips: false\n",
        )
        .unwrap();

        let wired = apply_agent_wiring(
            &db,
            &key,
            TargetAgentId::Dsh,
            std::slice::from_ref(&pid),
            None,
            &AgentBindingOptions::default(),
            &pools,
            "127.0.0.1",
            18425,
            false,
            Some(&home_dir),
        )
        .expect("wire dsh");
        assert_eq!(wired.status, AgentBindingStatus::Bound);

        let creds = std::fs::read_to_string(home_dir.join("dsh/.credentials.yaml")).unwrap();
        assert!(!creds.contains("refs: {}"));
        assert!(creds.contains(&format!(
            "refs:\n  QWITCH_GATEWAY_KEY: \"{}\"",
            agent_token(TargetAgentId::Dsh)
        )));
        assert!(creds.contains("deepseek/default/apiKey:"));

        let patch = std::fs::read_to_string(home_dir.join("dsh/profiles/desktop/cordis.patch.yml"))
            .unwrap();
        assert!(patch.contains("baseURL: \"http://127.0.0.1:18425/v1\""));
        assert!(patch.contains("api: openai-completions"));
        assert!(patch.contains("displayName: Qwitch"));
        assert!(!patch.contains("baseUrl:"));
        assert!(!patch.contains("agent-default-model:"));
        assert!(patch.contains("- id: ui-settings-account"));
        assert!(patch.contains("- id: ui-chat"));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn codex_wiring_writes_openai_auth_and_actor_header() {
        let (db, key, root, home_dir, pools) = setup_wiring_env();
        let pid = pools[0].id.clone();

        let wired = apply_agent_wiring(
            &db,
            &key,
            TargetAgentId::CodexDesktop,
            std::slice::from_ref(&pid),
            None,
            &AgentBindingOptions::default(),
            &pools,
            "127.0.0.1",
            18425,
            false,
            Some(&home_dir),
        )
        .expect("wire codex");
        assert_eq!(wired.status, AgentBindingStatus::NeedsRestart);

        let toml = std::fs::read_to_string(home_dir.join("codex/config.toml")).unwrap();
        assert!(toml.contains("requires_openai_auth = true"));
        assert!(toml.contains("http_headers = { \"x-openai-actor-authorization\" = \"qwitch\" }"));
        assert!(toml.contains("wire_api = \"responses\""));
        assert!(toml.contains("base_url = \"http://127.0.0.1:18425/v1\""));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn claude_desktop_isolated_wiring_syncs_both_3p_and_twin_directories() {
        let (db, key, root, home_dir, pools) = setup_wiring_env();
        let pid = pools[0].id.clone();

        let wired = apply_agent_wiring(
            &db,
            &key,
            TargetAgentId::ClaudeDesktop,
            std::slice::from_ref(&pid),
            None,
            &AgentBindingOptions {
                claude_isolated_twin: Some(true),
                ..Default::default()
            },
            &pools,
            "127.0.0.1",
            18425,
            false,
            Some(&home_dir),
        )
        .expect("wire claude");
        assert_eq!(wired.status, AgentBindingStatus::NeedsRestart);
        assert!(wired.drift_reason.is_none());

        for dir_name in ["Claude-3p", "Claude-Qwitch-3p"] {
            let desktop_cfg: Value = serde_json::from_str(
                &std::fs::read_to_string(
                    home_dir.join(dir_name).join("claude_desktop_config.json"),
                )
                .unwrap(),
            )
            .unwrap();
            assert_eq!(desktop_cfg["deploymentMode"], "3p");

            let lib_dir = home_dir.join(dir_name).join("configLibrary");
            assert!(lib_dir.join("_meta.json").exists());
            let preset: Value = serde_json::from_str(
                &std::fs::read_to_string(lib_dir.join(format!("{CLAUDE_CONFIG_UUID}.json")))
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(preset["inferenceProvider"], "gateway");
            assert_eq!(preset["inferenceGatewayBaseUrl"], "http://127.0.0.1:18425");
        }

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn codex_wiring_preserves_builtin_models_from_cache_and_claude_defaults_to_3p() {
        assert_eq!(
            default_options_for_agent(TargetAgentId::ClaudeDesktop).claude_isolated_twin,
            Some(false)
        );
        let default_claude_paths = resolve_agent_paths(
            TargetAgentId::ClaudeDesktop,
            &default_options_for_agent(TargetAgentId::ClaudeDesktop),
            Some(Path::new("/tmp/qwitch-check")),
        );
        assert_eq!(
            default_claude_paths.primary_display,
            "~/Library/Application Support/Claude-3p/configLibrary/"
        );

        let (db, key, root, home_dir, pools) = setup_wiring_env();
        let pid = pools[0].id.clone();
        std::fs::create_dir_all(home_dir.join("codex")).unwrap();
        let builtin_cache = json!({
            "models": [
                {
                    "slug": "gpt-6-luna",
                    "display_name": "GPT-6-Luna",
                    "visibility": "list",
                    "priority": 2,
                    "supported_in_api": true
                },
                {
                    "slug": "codex-auto-review",
                    "display_name": "Codex Auto Review",
                    "visibility": "hide",
                    "priority": 5,
                    "supported_in_api": true
                }
            ]
        });
        std::fs::write(
            home_dir.join("codex/models_cache.json"),
            serde_json::to_string_pretty(&builtin_cache).unwrap(),
        )
        .unwrap();

        let wired = apply_agent_wiring(
            &db,
            &key,
            TargetAgentId::CodexDesktop,
            std::slice::from_ref(&pid),
            None,
            &AgentBindingOptions::default(),
            &pools,
            "127.0.0.1",
            18425,
            false,
            Some(&home_dir),
        )
        .expect("wire codex with cache");
        assert_eq!(wired.status, AgentBindingStatus::NeedsRestart);

        let catalog_json: Value = serde_json::from_str(
            &std::fs::read_to_string(home_dir.join("codex/qwitch_models.json")).unwrap(),
        )
        .unwrap();
        let models = catalog_json["models"].as_array().unwrap();
        assert!(models.len() >= 3);
        assert_eq!(models[0]["slug"], "gpt-6-luna");
        assert_eq!(models[1]["slug"], "codex-auto-review");
        assert_eq!(models[2]["priority"], 2);
        assert!(models[2]["slug"]
            .as_str()
            .unwrap()
            .contains("deepseek-v4-pro"));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn config_parse_failure_does_not_overwrite_user_file() {
        let dir = std::env::temp_dir().join(format!("qwitch-cfg-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("claude_desktop_config.json");
        let original = "{ /* not valid json */ broken ";
        std::fs::write(&path, original).unwrap();
        let res = write_json_deployment_mode_3p(&path);
        assert!(
            res.is_err(),
            "invalid config must be rejected, not overwritten"
        );
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(after, original, "user config must be preserved verbatim");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn restore_removes_deployment_mode_instead_of_writing_cloud() {
        // 回归：还原/强制清除曾写回 "cloud"，而 Claude Desktop 的 schema 只接受
        // "1p"/"3p"，非法值会导致整份 claude_desktop_config.json 校验失败，
        // 启动时弹「无法加载应用设置」且 mcpServers/preferences 全部不生效。
        let dir = std::env::temp_dir().join(format!("qwitch-cfg-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("claude_desktop_config.json");
        std::fs::write(&path, r#"{"deploymentMode":"3p","mcpServers":{}}"#).unwrap();

        set_deployment_mode(&path, None).unwrap();
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(
            doc.get("deploymentMode").is_none(),
            "还原后必须移除 deploymentMode，不能残留任何值"
        );
        assert!(doc.get("mcpServers").is_some(), "用户其它配置必须原样保留");

        // 字段已不存在时重复还原应是无操作、不报错
        set_deployment_mode(&path, None).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn dsh_force_clear_drops_default_model_pointing_at_qwitch() {
        // 回归：DSH 会把用户选的默认模型写进 cordis.patch.yml 的 `- id: agent-default-model`。
        // 强制清除只删 provider 段、不删这段时，配置文件里会留下 provider: qwitch 的悬空引用，
        // 而 qwitch 的 provider 定义与 QWITCH_GATEWAY_KEY 都已不存在。
        let (db, key, root, home_dir, pools) = setup_wiring_env();
        let pid = pools[0].id.clone();
        apply_agent_wiring(
            &db,
            &key,
            TargetAgentId::Dsh,
            std::slice::from_ref(&pid),
            None,
            &AgentBindingOptions::default(),
            &pools,
            "127.0.0.1",
            18425,
            false,
            Some(&home_dir),
        )
        .expect("wire dsh");

        let patch_path = home_dir.join("dsh/profiles/desktop/cordis.patch.yml");
        let mut patch = std::fs::read_to_string(&patch_path).unwrap();
        // 模拟 DSH 自己记下的默认模型选择
        patch.push_str("- id: agent-default-model\n  config:\n    provider: qwitch\n    model: codearts/glm-5.3-flash\n");
        // 一个必须保留的无关段落
        patch.push_str("- id: ui-skin-claude-style\n  config:\n    sodium: on\n");
        std::fs::write(&patch_path, patch).unwrap();

        clear_agent_wiring(
            &db,
            &key,
            TargetAgentId::Dsh,
            &pools,
            "127.0.0.1",
            18425,
            false,
            Some(&home_dir),
            "force",
        )
        .expect("force clear dsh");

        let after = std::fs::read_to_string(&patch_path).unwrap();
        assert!(!after.contains("QWITCH_GATEWAY_KEY"), "provider 段应被移除");
        assert!(
            !after.contains("provider: qwitch"),
            "指向 qwitch 的默认模型必须一并摘掉，否则留下悬空引用：\n{after}"
        );
        assert!(
            after.contains("ui-skin-claude-style"),
            "无关段落必须保留：\n{after}"
        );
        assert!(!std::fs::read_to_string(home_dir.join("dsh/.env"))
            .unwrap()
            .contains("QWITCH_GATEWAY_KEY"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn opencode_provider_shape_follows_explicit_option_or_detected_version() {
        // 显式选项优先
        assert!(opencode_uses_legacy_provider_section(Some("v1"), "2.4.1"));
        assert!(!opencode_uses_legacy_provider_section(Some("v2"), "1.9.0"));
        // 未设置时按版本推断：1.x 只认 provider，2.x 用 providers
        assert!(opencode_uses_legacy_provider_section(None, "1.9.0"));
        assert!(opencode_uses_legacy_provider_section(None, "v0.9.3"));
        assert!(!opencode_uses_legacy_provider_section(None, "2.4.1"));
        assert!(!opencode_uses_legacy_provider_section(None, "2.x"));
        // 版本未知：按当前主线 2.x，不要冒险写 1.x 形状
        assert!(!opencode_uses_legacy_provider_section(None, ""));
        assert!(!opencode_uses_legacy_provider_section(None, "unknown"));
    }

    #[test]
    fn sweeps_stale_qwitch_tmp_files_but_keeps_fresh_and_foreign_ones() {
        let dir = std::env::temp_dir().join(format!("qwitch-tmp-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let stale = dir.join("..credentials.yaml.qwitch-tmp-stale");
        let fresh = dir.join(".config.json.qwitch-tmp-fresh");
        let foreign = dir.join("notes.txt");
        for p in [&stale, &fresh, &foreign] {
            std::fs::write(p, "x").unwrap();
        }
        // 把 stale 的 mtime 拨到 120 秒前
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(&stale)
            .unwrap();
        f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(120))
            .unwrap();
        drop(f);

        sweep_stale_qwitch_tmp_files(&dir);

        assert!(!stale.exists(), "超过 60s 的自家临时文件应被清理");
        assert!(fresh.exists(), "刚创建的临时文件不能动（可能正在写入）");
        assert!(foreign.exists(), "非 Qwitch 命名的文件不能动");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn post_write_check_rejects_enum_values_the_target_would_refuse() {
        let dir = std::env::temp_dir().join(format!("qwitch-verify-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let main = dir.join("claude_desktop_config.json");
        let lib = dir.join("lib.json");
        let paths = AgentPaths {
            primary_display: "test".into(),
            files: vec![main.clone(), lib.clone()],
            installed: true,
            version: "2.x".into(),
        };
        let opts = AgentBindingOptions::default();
        std::fs::write(
            &lib,
            json!({
                "inferenceProvider": "gateway",
                "inferenceGatewayBaseUrl": "http://127.0.0.1:8187",
                "inferenceGatewayAuthScheme": "bearer"
            })
            .to_string(),
        )
        .unwrap();

        // 非法枚举值必须被拦下（就是这次 "cloud" 的同类问题）
        std::fs::write(&main, json!({ "deploymentMode": "cloud" }).to_string()).unwrap();
        let err = verify_agent_written_config(TargetAgentId::ClaudeDesktop, &paths, &opts)
            .expect_err("cloud 必须被自检拒掉");
        assert!(err.contains("deploymentMode"), "错误信息应指明字段：{err}");

        // 合法值放行
        std::fs::write(&main, json!({ "deploymentMode": "3p" }).to_string()).unwrap();
        assert!(verify_agent_written_config(TargetAgentId::ClaudeDesktop, &paths, &opts).is_ok());

        // configLibrary 的枚举/必填同样受检
        std::fs::write(
            &lib,
            json!({
                "inferenceProvider": "gateway",
                "inferenceGatewayBaseUrl": "http://127.0.0.1:8187",
                "inferenceGatewayAuthScheme": "apikey"
            })
            .to_string(),
        )
        .unwrap();
        assert!(
            verify_agent_written_config(TargetAgentId::ClaudeDesktop, &paths, &opts).is_err(),
            "authScheme 非法值必须被拦下"
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn post_write_check_rejects_wrong_opencode_provider_generation() {
        let dir = std::env::temp_dir().join(format!("qwitch-verify-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("opencode.jsonc");
        let paths = AgentPaths {
            primary_display: "test".into(),
            files: vec![cfg.clone()],
            installed: true,
            version: "2.4.1".into(),
        };
        // 2.x 形状的配置
        std::fs::write(
            &cfg,
            json!({
                "model": "qwitch/glm-5.3-flash",
                "providers": { "qwitch": { "settings": { "baseURL": "http://127.0.0.1:8187/v1" }, "models": { "glm-5.3-flash": {} } } }
            })
            .to_string(),
        )
        .unwrap();

        let v2 = AgentBindingOptions {
            opencode_schema_version: Some("v2".into()),
            ..Default::default()
        };
        assert!(verify_agent_written_config(TargetAgentId::Opencode, &paths, &v2).is_ok());

        // 若按 1.x 形状校验，同样这份文件必须被判为缺 provider 段
        let v1 = AgentBindingOptions {
            opencode_schema_version: Some("v1".into()),
            ..Default::default()
        };
        let err = verify_agent_written_config(TargetAgentId::Opencode, &paths, &v1)
            .expect_err("1.x 形状下 providers 段不算数");
        assert!(
            err.contains("provider.qwitch"),
            "错误信息应指明段位置：{err}"
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn wires_mimo_and_zcode_providers() {
        let (db, key, root, home_dir, pools) = setup_wiring_env();
        let pid = pools[0].id.clone();
        std::fs::create_dir_all(home_dir.join("mimocode")).unwrap();
        std::fs::create_dir_all(home_dir.join("zcode/v2")).unwrap();

        let mimo = apply_agent_wiring(
            &db,
            &key,
            TargetAgentId::Mimo,
            std::slice::from_ref(&pid),
            None,
            &AgentBindingOptions::default(),
            &pools,
            "127.0.0.1",
            18425,
            false,
            Some(&home_dir),
        )
        .expect("wire mimo");
        assert!(matches!(
            mimo.status,
            AgentBindingStatus::Bound | AgentBindingStatus::NeedsRestart
        ));
        let mimo_cfg = std::fs::read_to_string(home_dir.join("mimocode/mimocode.jsonc")).unwrap();
        assert!(mimo_cfg.contains("\"qwitch\""));
        assert!(mimo_cfg.contains("18425"));
        assert!(mimo_cfg.contains("@ai-sdk/openai-compatible"));

        let zcode = apply_agent_wiring(
            &db,
            &key,
            TargetAgentId::Zcode,
            std::slice::from_ref(&pid),
            None,
            &AgentBindingOptions::default(),
            &pools,
            "127.0.0.1",
            18425,
            false,
            Some(&home_dir),
        )
        .expect("wire zcode");
        assert!(matches!(
            zcode.status,
            AgentBindingStatus::Bound | AgentBindingStatus::NeedsRestart
        ));
        let zc_cfg = std::fs::read_to_string(home_dir.join("zcode/v2/config.json")).unwrap();
        assert!(zc_cfg.contains("qwitch"));
        assert!(zc_cfg.contains("18425"));
        assert!(zc_cfg.contains("anthropic"));
        let zc_rules =
            std::fs::read_to_string(home_dir.join("zcode/v2/provider_config.json")).unwrap();
        assert!(zc_rules.contains("qwitch"));
        assert!(zc_rules.contains("18425"));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn force_clear_removes_qwitch_but_keeps_other_providers() {
        let (db, key, root, home_dir, pools) = setup_wiring_env();
        std::fs::create_dir_all(home_dir.join("mimocode")).unwrap();
        std::fs::create_dir_all(home_dir.join("zcode/v2")).unwrap();
        std::fs::write(
            home_dir.join("mimocode/mimocode.jsonc"),
            r#"{"model":"qwitch/x","provider":{"qwitch":{"npm":"@ai-sdk/openai-compatible"},"other":{"npm":"keep"}}}"#,
        )
        .unwrap();
        std::fs::write(
            home_dir.join("zcode/v2/config.json"),
            r#"{"provider":{"qwitch":{"kind":"anthropic"},"other":{"kind":"anthropic"}}}"#,
        )
        .unwrap();
        std::fs::write(
            home_dir.join("zcode/v2/provider_config.json"),
            r#"{"schemaVersion":1,"config":{"providerConfigRules":{"providerRules":[{"providerId":"qwitch"},{"providerId":"other"}]},"modelConfigRules":{"providerModelRules":[{"providerId":"qwitch","modelId":"m"}],"manualProviderModelRules":[]}}}"#,
        )
        .unwrap();

        clear_agent_wiring(
            &db,
            &key,
            TargetAgentId::Mimo,
            &pools,
            "127.0.0.1",
            18425,
            false,
            Some(&home_dir),
            "force",
        )
        .expect("clear mimo");
        let mimo = std::fs::read_to_string(home_dir.join("mimocode/mimocode.jsonc")).unwrap();
        assert!(!mimo.contains("qwitch"));
        assert!(mimo.contains("other"));

        clear_agent_wiring(
            &db,
            &key,
            TargetAgentId::Zcode,
            &pools,
            "127.0.0.1",
            18425,
            false,
            Some(&home_dir),
            "force",
        )
        .expect("clear zcode");
        let zc = std::fs::read_to_string(home_dir.join("zcode/v2/config.json")).unwrap();
        assert!(!zc.contains("qwitch"));
        assert!(zc.contains("other"));
        let zr = std::fs::read_to_string(home_dir.join("zcode/v2/provider_config.json")).unwrap();
        assert!(!zr.contains("qwitch"));
        assert!(zr.contains("other"));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn yaml_and_toml_string_escaping_handles_quotes_backslashes_and_newlines() {
        let raw = "pool \"alpha\"\\beta\nline2\t";
        assert_eq!(
            escape_yaml_double_quoted(raw),
            "pool \\\"alpha\\\"\\\\beta\\nline2\\t"
        );
        assert_eq!(
            escape_toml_basic_string(raw),
            "pool \\\"alpha\\\"\\\\beta\\nline2\\t"
        );
    }

    /// Phase 0 回归基线：6 个内置 Agent 的挂载片段必须保持稳定。
    ///
    /// 首次生成/有意更新时设置 `PHASE0_UPDATE_GOLDEN=1`，其余情况按文本逐字节比对。
    /// 固定使用 `workbuddy` 的 `deepseek-v4-pro` 单成员池，避免依赖真实账号。
    fn phase0_baseline_pool() -> crate::domain::AccountPool {
        crate::domain::AccountPool {
            id: "pool-phase0".into(),
            slug: "pool-phase0".into(),
            name: "Phase 0 基线池".into(),
            description: String::new(),
            scene_tag: "Coding".into(),
            enabled: true,
            strategy: PoolStrategy::QuotaFirst,
            affinity_mode: AffinityMode::AutoCache,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: true,
            model_policies: vec![PoolModelPolicy {
                model_id: "deepseek-v4-pro".into(),
                enabled: true,
                fallback_model_id: None,
                claude_alias_id: None,
                default_thinking: None,
            }],
            members: vec![PoolMember {
                id: "member-phase0".into(),
                account_id: "account-phase0".into(),
                tool_id: "workbuddy".into(),
                label: "基线账号".into(),
                uid_masked: "phase0***".into(),
                supported_models: vec!["deepseek-v4-pro".into()],
                tier: MemberTier::T1Primary,
                channel: UpstreamChannel::RustNative,
                enabled: true,
                priority: 1,
                quota_percent: 80,
                quota_text: "80%".into(),
                quota_sort_value: 80.0,
                cooldown_until_ms: None,
                is_active_on_client: None,
                account_status: Some("active".into()),
                code_arts_mode: None,
                last_latency_ms: Some(100),
            }],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "2026-01-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn phase0_agent_wiring_snippets_match_golden() {
        let pools = vec![phase0_baseline_pool()];
        let mounted = vec!["pool-phase0".to_string()];
        for agent in TargetAgentId::all() {
            let options = default_options_for_agent(agent);
            let (before, after) = build_agent_config_snippets(
                agent,
                &mounted,
                Some("pool-phase0/deepseek-v4-pro"),
                &pools,
                "127.0.0.1",
                18425,
                &options,
                false,
            );
            let rendered = format!("=== BEFORE ===\n{before}\n=== AFTER ===\n{after}\n")
                .replace(&agent_token(agent), "qwitch-bind-phase0-FIXED");

            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/agent_wiring")
                .join(format!("{}.txt", agent.as_str()));
            if std::env::var_os("PHASE0_UPDATE_GOLDEN").is_some() {
                std::fs::create_dir_all(path.parent().expect("fixture dir"))
                    .expect("create fixture dir");
                std::fs::write(&path, &rendered).expect("write fixture");
                continue;
            }
            let expected = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("读取基线 {} 失败: {e}", path.display()));
            assert_eq!(
                rendered,
                expected,
                "Agent {} 的挂载片段与 Phase 0 基线不一致",
                agent.as_str()
            );
        }
    }
}
