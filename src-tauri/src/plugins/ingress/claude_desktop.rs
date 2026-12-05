use serde_json::{json, Value};
use std::path::Path;

use crate::adapter::write_private_file_atomic;
use crate::domain::{AgentBindingOptions, AgentExposedModel, TargetAgentId, WireProtocolKind};

use super::common::{has_port_ref, home_dir, AgentPaths, BuiltinAgentLogic, WriteCtx};
use super::IngressPlugin;

#[cfg(target_os = "macos")]
use super::common::{cmd_with, open_cmd, pgrep_exact, proc_matches, run_bounded};

pub(crate) const CLAUDE_CONFIG_UUID: &str = "00000000-0000-4000-8000-717769746368";

pub struct ClaudeDesktopPlugin;

pub(crate) fn write_json_deployment_mode_3p(path: &Path) -> Result<(), String> {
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

/// 写入（`Some`）或移除（`None`）`deploymentMode` 字段。
///
/// Claude Desktop 对 `claude_desktop_config.json` 的 schema 是
/// `deploymentMode: enum(["3p", "1p"]).optional()`，只认 `"1p"`（第一方 / Claude.ai 直连）
/// 和 `"3p"`（第三方部署）。曾误用 `"cloud"`，导致整份配置校验失败、启动时弹
/// 「无法加载应用设置」，且同文件里的 mcpServers / preferences 全部不生效。
/// 因此还原时应把这个字段直接移除（该字段可选），让 Desktop 回落到默认的第一方行为。
pub(crate) fn set_deployment_mode(path: &Path, mode: Option<&str>) -> Result<(), String> {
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

#[cfg(target_os = "macos")]
fn restart_claude_desktop_app(isolated: bool) {
    // Claude Desktop 的退出通常需要数秒（Electron 多进程）；必须等旧进程真正退出再 open，
    // 否则 open 只会激活旧实例，看起来“没重启”。这里“优雅退出 → 轮询等待 → 强制兜底 → 重新拉起”。
    let app_path = "/Applications/Claude.app";
    let pattern = "/Applications/Claude.app/";
    let running = proc_matches(pattern) || pgrep_exact("Claude");
    if running {
        let mut quit = std::process::Command::new("osascript");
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
                cmd_with(std::process::Command::new("pkill"), |c| {
                    c.args(["-x", "Claude"])
                }),
                5,
            );
            let _ = run_bounded(
                cmd_with(std::process::Command::new("pkill"), |c| {
                    c.args(["-f", pattern])
                }),
                5,
            );
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        if proc_matches(pattern) || pgrep_exact("Claude") {
            let _ = run_bounded(
                cmd_with(std::process::Command::new("pkill"), |c| {
                    c.args(["-9", "-x", "Claude"])
                }),
                5,
            );
            let _ = run_bounded(
                cmd_with(std::process::Command::new("pkill"), |c| {
                    c.args(["-9", "-f", pattern])
                }),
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

impl BuiltinAgentLogic for ClaudeDesktopPlugin {
    fn agent(&self) -> TargetAgentId {
        TargetAgentId::ClaudeDesktop
    }

    fn display_name(&self) -> &'static str {
        "Claude 桌面版"
    }

    fn subtitle(&self) -> &'static str {
        "官方 3p 网关模式 · 同时挂载多号池，下拉框直选具体模型"
    }

    fn protocol(&self) -> WireProtocolKind {
        WireProtocolKind::AnthropicMessages
    }

    fn default_options(&self) -> AgentBindingOptions {
        AgentBindingOptions {
            claude_isolated_twin: Some(false),
            ..Default::default()
        }
    }

    fn resolve_paths(
        &self,
        options: &AgentBindingOptions,
        base_dir_override: Option<&Path>,
    ) -> AgentPaths {
        let home = home_dir();
        let isolated = options.claude_isolated_twin.unwrap_or(false);
        let (base_support, active_dir, official_3p_dir) = if let Some(base) = base_dir_override {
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
                    .map(std::path::PathBuf::from)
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
                    .map(std::path::PathBuf::from)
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

    fn build_snippets(
        &self,
        exposed: &[AgentExposedModel],
        _default_wire: &str,
        base_url: &str,
        token: &str,
        options: &AgentBindingOptions,
        _is_drifted: bool,
    ) -> (String, String) {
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
        let before =
            format!("// {dir}/claude_desktop_config.json\n{{\n  \"deploymentMode\": \"1p\"\n}}");
        let after = format!(
            "// {dir}/claude_desktop_config.json\n{{\n  \"deploymentMode\": \"3p\"\n}}\n\n// {dir}/configLibrary/{CLAUDE_CONFIG_UUID}.json\n{{\n  \"inferenceProvider\": \"gateway\",\n  \"inferenceGatewayBaseUrl\": \"{base_url}\",\n  \"inferenceGatewayApiKey\": \"{token}\",\n  \"inferenceGatewayAuthScheme\": \"bearer\",\n  \"disableDeploymentModeChooser\": true,\n  \"coworkEgressAllowedHosts\": [\"*\"],\n  \"toolSearchEnabled\": true\n}}\n// GET /v1/models 暴露清单:\n{model_lines}"
        );
        (before, after)
    }

    fn check_drift(
        &self,
        mounted_pool_ids: &[String],
        paths: &AgentPaths,
        port: u16,
        _options: &AgentBindingOptions,
    ) -> Option<String> {
        if mounted_pool_ids.is_empty() {
            return None;
        }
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
                "检测到 Claude Desktop 3p 网关配置被修改、缺少 Claude-3p 镜像或端口未同步".into(),
            );
        }
        None
    }

    fn write_config(&self, paths: &AgentPaths, ctx: &mut WriteCtx<'_>) -> Result<(), String> {
        write_json_deployment_mode_3p(&paths.files[0])?;

        let lib_cfg = json!({
            "inferenceProvider": "gateway",
            "inferenceGatewayBaseUrl": ctx.base_url,
            "inferenceGatewayApiKey": ctx.token,
            "inferenceGatewayAuthScheme": "bearer",
            "disableDeploymentModeChooser": true,
            "coworkEgressAllowedHosts": ["*"],
            "toolSearchEnabled": true
        });
        let lib_bytes = serde_json::to_string_pretty(&lib_cfg).map_err(|e| e.to_string())?;
        let meta_bytes = serde_json::to_string_pretty(&json!({ "appliedId": CLAUDE_CONFIG_UUID }))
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
        Ok(())
    }

    fn verify_written(
        &self,
        paths: &AgentPaths,
        _options: &AgentBindingOptions,
    ) -> Result<(), String> {
        let main = paths.files.first().ok_or("Claude Desktop 主配置路径缺失")?;
        let doc = super::common::read_json_for_check(main)?;
        if let Some(mode) = doc.get("deploymentMode").and_then(Value::as_str) {
            if mode != "1p" && mode != "3p" {
                return Err(format!(
                    "deploymentMode 只能是 \"1p\"/\"3p\"，实际写入 \"{mode}\"；Claude 会拒载整份 claude_desktop_config.json"
                ));
            }
        }
        if let Some(lib) = paths.files.get(1) {
            if lib.exists() {
                let lib_doc = super::common::read_json_for_check(lib)?;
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
        Ok(())
    }

    fn remove_qwitch(&self, paths: &AgentPaths) -> Result<(), String> {
        remove_qwitch_from_claude(paths)
    }

    #[cfg(target_os = "macos")]
    fn running_patterns(&self) -> &'static [&'static str] {
        &["/Applications/Claude.app/"]
    }

    #[cfg(not(target_os = "macos"))]
    fn running_exe_names(&self) -> &'static [&'static str] {
        &["Claude.exe"]
    }

    fn requires_restart_on_gateway_change(&self) -> bool {
        true
    }

    fn restart_on_apply(&self) -> bool {
        true
    }

    fn restart_hint(&self) -> &'static str {
        "Claude 桌面版仅在启动时读取 3p 配置，请重启以拉取最新多号池 /v1/models"
    }

    fn restart_process(&self, options: &AgentBindingOptions) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            let isolated = options.claude_isolated_twin.unwrap_or(false);
            restart_claude_desktop_app(isolated);
        }
        #[cfg(target_os = "windows")]
        {
            super::common::restart_windows_app(
                self.agent(),
                self.running_exe_names(),
                options.claude_isolated_twin.unwrap_or(false),
            )?;
        }
        Ok(())
    }
}

impl IngressPlugin for ClaudeDesktopPlugin {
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
        Ok("claude_desktop".into())
    }
}
