use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::adapter::write_private_file_atomic;
use crate::domain::{AgentBindingOptions, AgentExposedModel, TargetAgentId, WireProtocolKind};

use super::common::{
    client_reasoning_levels, effective_agent_limits, exposed_model_supports_vision, has_port_ref,
    parse_jsonc_lenient, remove_qwitch_from_opencode_like, verify_opencode_like_provider,
    AgentPaths, BuiltinAgentLogic, WriteCtx,
};
use super::paths;
use super::IngressPlugin;

pub struct OpencodePlugin;

const OPENCODE_VERSION_CACHE_TTL: Duration = Duration::from_secs(300);

#[derive(Default)]
struct VersionCache {
    cached: Option<(Instant, String)>,
}

impl VersionCache {
    fn get(&mut self, now: Instant, ttl: Duration, probe: impl FnOnce() -> String) -> String {
        if let Some((at, version)) = &self.cached {
            if now.duration_since(*at) < ttl {
                return version.clone();
            }
        }
        let version = probe();
        self.cached = Some((now, version.clone()));
        version
    }
}

static OPENCODE_VERSION_CACHE: OnceLock<Mutex<VersionCache>> = OnceLock::new();

fn detect_opencode_version() -> String {
    let mut version_cmd = Command::new("opencode");
    version_cmd.arg("--version");
    crate::platform::hide_console_std(&mut version_cmd);
    crate::platform::run_command_with_timeout(version_cmd, Duration::from_secs(5))
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "2.x".into())
}

fn cached_opencode_version() -> String {
    let cache = OPENCODE_VERSION_CACHE.get_or_init(|| Mutex::new(VersionCache::default()));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    guard.get(
        Instant::now(),
        OPENCODE_VERSION_CACHE_TTL,
        detect_opencode_version,
    )
}

/// OpenCode 的 provider 配置形状在 2.x 换代过一次：
/// - 1.x：`provider.<id>.{npm, options}`（2.x 起标记 deprecated，但仍被兼容读取）
/// - 2.x：`providers.<id>.{package, settings}`（1.x 完全不认，写了会被静默忽略）
///
/// 因此不能只依赖用户手选项：未显式指定时按探测到的 CLI 版本推断，避免把 2.x 形状写进 1.x
/// 安装（provider 不出现、模型选不到，且没有任何报错），反之亦然。
pub(crate) fn opencode_uses_legacy_provider_section(
    explicit: Option<&str>,
    detected_version: &str,
) -> bool {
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

/// OpenCode v2 的模型变体：客户端可在模型选择器里切换，`body` 会合并进请求体。
pub(crate) fn opencode_reasoning_variants(m: &AgentExposedModel) -> Option<Value> {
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

/// OpenCode 类客户端的 provider id：按厂商拆分后每个厂商一个 provider。
///
/// 拆分不是为了路由（所有 provider 都指向同一个本机网关），而是让客户端的模型选择器
/// 以 provider 名作为分组标题，呈现「厂商 → 模型」两级结构。
pub(crate) fn opencode_provider_id(vendor: Option<&str>) -> String {
    match vendor {
        Some(tid) => {
            let slug: String = tid
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                        c
                    } else {
                        '-'
                    }
                })
                .collect();
            if slug == tid {
                format!("qwitch-{slug}")
            } else {
                // 厂商 id 含特殊字符时 slug 会丢信息，两个不同厂商可能撞成同一个 id
                // （写入时后者静默覆盖前者，其中一个厂商的模型就消失了）；
                // 追加稳定哈希后缀保证不同厂商的 provider id 互不相同。
                format!("qwitch-{slug}-{:08x}", fnv1a_32(tid))
            }
        }
        None => "qwitch".to_string(),
    }
}

fn fnv1a_32(input: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in input.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// 分组内的模型名：分组标题已经写明厂商，条目里去掉重复的「厂商 · 」前缀。
fn opencode_model_label(m: &AgentExposedModel, vendor_label: &str) -> String {
    let prefix = format!("{vendor_label} · ");
    m.display_name
        .strip_prefix(&prefix)
        .map(str::to_string)
        .unwrap_or_else(|| m.display_name.clone())
}

fn opencode_model_entry(m: &AgentExposedModel, vendor_label: &str, v1: bool) -> Value {
    let (ctx_win, out) = effective_agent_limits(m, 200_000, 64_000);
    let name = opencode_model_label(m, vendor_label);
    let input_modalities = if exposed_model_supports_vision(m) {
        json!(["text", "image"])
    } else {
        json!(["text"])
    };
    if v1 {
        json!({
            "name": name,
            "limit": { "context": ctx_win, "output": out },
            "modalities": { "input": input_modalities, "output": ["text"] },
            "tool_call": true
        })
    } else {
        let mut entry = json!({
            "name": name,
            "capabilities": { "tools": true, "input": input_modalities, "output": ["text"] },
            "limit": { "context": ctx_win, "output": out }
        });
        if let Some(variants) = opencode_reasoning_variants(m) {
            entry["variants"] = variants;
        }
        entry
    }
}

/// 生成按厂商分组的 provider 表（provider id → provider 对象）。
pub(crate) fn opencode_qwitch_providers(
    exposed: &[AgentExposedModel],
    base_url: &str,
    token: &str,
    v1: bool,
) -> Vec<(String, Value)> {
    super::common::group_exposed_models_by_vendor(exposed)
        .into_iter()
        .map(|(vendor, models)| {
            let label = super::common::exposed_model_vendor_label(vendor);
            let mut models_map = serde_json::Map::new();
            for m in models {
                models_map.insert(m.wire_model_id.clone(), opencode_model_entry(m, &label, v1));
            }
            let entry = if v1 {
                json!({
                    "npm": "@ai-sdk/openai-compatible",
                    "name": label,
                    "options": {
                        "baseURL": format!("{base_url}/v1"),
                        "apiKey": token
                    },
                    "models": models_map
                })
            } else {
                json!({
                    "name": label,
                    "package": "aisdk:@ai-sdk/openai-compatible",
                    "settings": {
                        "baseURL": format!("{base_url}/v1"),
                        "apiKey": token
                    },
                    "models": models_map
                })
            };
            (opencode_provider_id(vendor), entry)
        })
        .collect()
}

/// 顶层默认模型的完整引用 `<provider>/<wire_model_id>`（模型 id 本身可含 `/`）。
pub(crate) fn opencode_model_ref(exposed: &[AgentExposedModel], default_wire: &str) -> String {
    let vendor = exposed
        .iter()
        .find(|m| m.wire_model_id == default_wire)
        .and_then(super::common::exposed_model_vendor);
    format!("{}/{}", opencode_provider_id(vendor), default_wire)
}

/// 清掉上一轮写入的 provider（旧的单 `qwitch` 形状，以及已下线厂商的 `qwitch-*` 分组）。
///
/// 只清本应用写出来的条目（id 前缀 + baseURL 指向本机网关），用户自建的 `qwitch-*` provider 不动。
pub(crate) fn clear_opencode_qwitch_providers(obj: &mut serde_json::Map<String, Value>) {
    for key in ["provider", "providers"] {
        if let Some(pm) = obj.get_mut(key).and_then(Value::as_object_mut) {
            pm.retain(|id, entry| !super::common::is_qwitch_opencode_provider_entry(id, entry));
        }
    }
}

impl BuiltinAgentLogic for OpencodePlugin {
    fn agent(&self) -> TargetAgentId {
        TargetAgentId::Opencode
    }

    fn display_name(&self) -> &'static str {
        "OpenCode"
    }

    fn subtitle(&self) -> &'static str {
        "CLI / TUI / OpenChamber coding agent · switch between multiple pools in one list"
    }

    fn protocol(&self) -> WireProtocolKind {
        WireProtocolKind::OpenaiChat
    }

    fn default_options(&self) -> AgentBindingOptions {
        AgentBindingOptions {
            opencode_schema_version: Some("v2".into()),
            ..Default::default()
        }
    }

    fn resolve_paths(
        &self,
        _options: &AgentBindingOptions,
        base_dir_override: Option<&Path>,
    ) -> AgentPaths {
        let (dir, files) = paths::OPENCODE.resolve_files(base_dir_override);
        let version = cached_opencode_version();
        let installed = paths::dir_installed(base_dir_override, &dir);
        AgentPaths {
            primary_display: paths::OPENCODE.display.into(),
            files,
            installed,
            version,
        }
    }

    fn build_snippets(
        &self,
        exposed: &[AgentExposedModel],
        default_wire: &str,
        base_url: &str,
        token: &str,
        options: &AgentBindingOptions,
        _is_drifted: bool,
    ) -> (String, String) {
        let schema_v1 = options.opencode_schema_version.as_deref() == Some("v1");
        let before =
            "// ~/.config/opencode/opencode.jsonc\n{\n  \"model\": \"deepseek/deepseek-chat\"\n}"
                .to_string();
        let section = if schema_v1 { "provider" } else { "providers" };
        let mut providers = serde_json::Map::new();
        for (id, entry) in opencode_qwitch_providers(exposed, base_url, token, schema_v1) {
            providers.insert(id, entry);
        }
        let mut doc = serde_json::Map::new();
        doc.insert(
            "model".into(),
            Value::String(opencode_model_ref(exposed, default_wire)),
        );
        doc.insert(section.into(), Value::Object(providers));
        let after_json = Value::Object(doc);
        let after = format!(
            "// ~/.config/opencode/opencode.jsonc\n{}",
            serde_json::to_string_pretty(&after_json).unwrap_or_default()
        );
        (before, after)
    }

    fn check_drift(
        &self,
        mounted_pool_ids: &[String],
        paths: &AgentPaths,
        port: u16,
        options: &AgentBindingOptions,
    ) -> Option<String> {
        if mounted_pool_ids.is_empty() {
            return None;
        }
        let content = std::fs::read_to_string(&paths.files[0]).unwrap_or_default();
        // 与写入路径保持一致：options 未显式指定版本时按探测到的客户端版本回退。
        let wants_v1 = opencode_uses_legacy_provider_section(
            options.opencode_schema_version.as_deref(),
            &paths.version,
        );
        let has_key = if wants_v1 {
            content.contains("\"provider\"")
        } else {
            content.contains("\"providers\"")
        };
        // 按厂商拆分组后 provider id 是 `qwitch-<vendor>`，不能再匹配带引号的 `"qwitch"`。
        if !has_key || !content.contains("\"qwitch") || !has_port_ref(&content, port) {
            return Some("ERR_OPENCODE_CONFIG_DRIFT".into());
        }
        None
    }

    fn write_config(&self, paths: &AgentPaths, ctx: &mut WriteCtx<'_>) -> Result<(), String> {
        let mut doc: Value = match std::fs::read_to_string(&paths.files[0]) {
            Ok(s) if !s.trim().is_empty() => parse_jsonc_lenient(&s)?,
            _ => json!({}),
        };
        let is_v1 = opencode_uses_legacy_provider_section(
            ctx.options.opencode_schema_version.as_deref(),
            &paths.version,
        );
        if let Some(obj) = doc.as_object_mut() {
            obj.insert(
                "model".into(),
                Value::String(opencode_model_ref(ctx.exposed, ctx.default_wire)),
            );
            // 先清掉上一轮写入（含旧的单 provider 形状与已下线厂商的分组），再按当前厂商重建，
            // 否则解绑某厂商后它的 provider 会一直残留在选择器里。
            clear_opencode_qwitch_providers(obj);
            let section = if is_v1 { "provider" } else { "providers" };
            let providers = opencode_qwitch_providers(ctx.exposed, ctx.base_url, ctx.token, is_v1);
            let pm = obj.entry(section).or_insert_with(|| json!({}));
            if let Some(pm) = pm.as_object_mut() {
                for (id, entry) in providers {
                    pm.insert(id, entry);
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
        Ok(())
    }

    fn verify_written(
        &self,
        paths: &AgentPaths,
        options: &AgentBindingOptions,
    ) -> Result<(), String> {
        let path = paths
            .files
            .first()
            .ok_or("ERR_OPENCODE_CONFIG_PATH_MISSING")?;
        let doc = super::common::read_jsonc_for_check(path)?;
        let legacy = opencode_uses_legacy_provider_section(
            options.opencode_schema_version.as_deref(),
            &paths.version,
        );
        verify_opencode_like_provider(&doc, legacy, "OpenCode", path)
    }

    fn remove_qwitch(&self, paths: &AgentPaths) -> Result<(), String> {
        remove_qwitch_from_opencode_like(&paths.files[0])
    }

    #[cfg(target_os = "macos")]
    fn running_patterns(&self) -> &'static [&'static str] {
        &["/opencode"]
    }

    #[cfg(not(target_os = "macos"))]
    fn running_exe_names(&self) -> &'static [&'static str] {
        &["opencode.exe"]
    }

    fn requires_restart_on_gateway_change(&self) -> bool {
        false
    }

    fn restart_on_apply(&self) -> bool {
        false
    }

    fn restart_process(&self, _options: &AgentBindingOptions) -> Result<(), String> {
        #[cfg(target_os = "windows")]
        {
            super::common::restart_windows_app(self.agent(), self.running_exe_names(), false)?;
        }
        Ok(())
    }
}

impl IngressPlugin for OpencodePlugin {
    fn id(&self) -> &str {
        self.agent().as_str()
    }

    fn display_name(&self) -> &str {
        <Self as BuiltinAgentLogic>::display_name(self)
    }

    fn subtitle(&self) -> &str {
        <Self as BuiltinAgentLogic>::subtitle(self)
    }

    fn protocol(&self) -> WireProtocolKind {
        <Self as BuiltinAgentLogic>::protocol(self)
    }

    fn default_options(&self) -> AgentBindingOptions {
        <Self as BuiltinAgentLogic>::default_options(self)
    }

    #[allow(clippy::too_many_arguments)]
    fn build_snippets(
        &self,
        mounted_pool_ids: &[String],
        default_model_key: Option<&str>,
        all_pools: &[crate::domain::AccountPool],
        host: &str,
        port: u16,
        options: &AgentBindingOptions,
        is_drifted: bool,
    ) -> (String, String) {
        crate::plugins::ingress::common::build_agent_config_snippets(
            self.agent(),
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
        crate::plugins::ingress::common::agent_running_in_snapshot(self.agent(), snapshot)
    }

    fn pids_in_snapshot(&self, snapshot: &str) -> Vec<u32> {
        crate::plugins::ingress::common::agent_pids_in_snapshot(self.agent(), snapshot)
    }

    #[allow(clippy::too_many_arguments)]
    fn binding_dto(
        &self,
        stored: &crate::storage::pools::StoredAgentBinding,
        all_pools: &[crate::domain::AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> crate::domain::AgentBinding {
        crate::plugins::ingress::common::build_agent_binding_dto(
            self.agent(),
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
    fn apply_wiring(
        &self,
        db: &crate::storage::QwitchDatabase,
        master_key: &[u8; 32],
        mounted_pool_ids: &[String],
        default_model_key: Option<&str>,
        options: &AgentBindingOptions,
        all_pools: &[crate::domain::AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<crate::domain::AgentBinding, String> {
        crate::plugins::ingress::common::apply_agent_wiring(
            db,
            master_key,
            self.agent(),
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
        db: &crate::storage::QwitchDatabase,
        master_key: &[u8; 32],
        mode: &str,
        all_pools: &[crate::domain::AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<crate::domain::AgentBinding, String> {
        crate::plugins::ingress::common::clear_agent_wiring(
            db,
            master_key,
            self.agent(),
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
        db: &crate::storage::QwitchDatabase,
        master_key: &[u8; 32],
        all_pools: &[crate::domain::AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<crate::domain::AgentBinding, String> {
        crate::plugins::ingress::common::unbind_and_restore_agent(
            db,
            master_key,
            self.agent(),
            all_pools,
            host,
            port,
            global_proxy_detected,
            base_dir_override,
        )
    }

    fn restart_client(&self, options: &AgentBindingOptions) -> Result<String, String> {
        self.restart_process(options)?;
        Ok(self.id().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_ids_stay_stable_for_ascii_vendors_and_differ_on_slug_collision() {
        assert_eq!(opencode_provider_id(Some("workbuddy")), "qwitch-workbuddy");
        assert_eq!(opencode_provider_id(None), "qwitch");
        // 两个不同厂商 id 经 slug 化后会撞成同一个字符串，必须靠哈希后缀区分，
        // 否则写入配置时后者会静默覆盖前者，其中一个厂商的模型直接消失。
        let a = opencode_provider_id(Some("vendor.a"));
        let b = opencode_provider_id(Some("vendor-a"));
        assert_ne!(a, b);
        assert!(a.starts_with("qwitch-vendor-a-"), "unexpected id: {a}");
        assert_eq!(b, "qwitch-vendor-a");
    }

    #[test]
    fn version_cache_reuses_probe_within_ttl_and_refreshes_after() {
        let mut cache = VersionCache::default();
        let start = Instant::now();
        let probes = std::cell::Cell::new(0u32);
        let probe = || {
            let n = probes.get() + 1;
            probes.set(n);
            format!("2.{n}.0")
        };
        assert_eq!(
            cache.get(start, Duration::from_secs(300), &probe),
            "2.1.0"
        );
        assert_eq!(
            cache.get(
                start + Duration::from_secs(10),
                Duration::from_secs(300),
                &probe
            ),
            "2.1.0"
        );
        assert_eq!(probes.get(), 1);
        assert_eq!(
            cache.get(
                start + Duration::from_secs(301),
                Duration::from_secs(300),
                &probe
            ),
            "2.2.0"
        );
        assert_eq!(probes.get(), 2);
    }

    #[test]
    fn clearing_providers_keeps_user_defined_qwitch_prefixed_entries() {
        let mut obj = serde_json::Map::new();
        let mut providers = serde_json::Map::new();
        providers.insert(
            "qwitch-workbuddy".into(),
            json!({
                "name": "WorkBuddy",
                "settings": { "baseURL": "http://127.0.0.1:8787/v1" },
                "models": { "workbuddy/deepseek-v4-pro": {} }
            }),
        );
        providers.insert(
            "qwitch-mine".into(),
            json!({
                "name": "自建",
                "settings": { "baseURL": "https://api.example.com/v1" },
                "models": { "foo": {} }
            }),
        );
        obj.insert("providers".into(), Value::Object(providers));

        clear_opencode_qwitch_providers(&mut obj);

        let providers = obj.get("providers").and_then(Value::as_object).unwrap();
        assert!(!providers.contains_key("qwitch-workbuddy"));
        assert!(providers.contains_key("qwitch-mine"));
    }
}
