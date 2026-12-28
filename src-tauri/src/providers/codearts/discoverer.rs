use serde_json::Value;
use std::collections::HashSet;
use std::path::PathBuf;

use crate::domain::{
    dedup_model_options, normalize_upstream_model, CredentialEnvelope, UpstreamModelOption,
};
use crate::providers::probe::is_noise_variant_id;
use crate::providers::ProbeFuture;

/// 码道 CodeArts 的模型清单：从本机客户端内核日志里读取。
///
/// 码道没有对外可用的模型目录接口（本地内核 `/cag/model` 需要 IDE 私有的
/// `auth_token`，云端 inferhub 路径未公开），但 IDE 每次启动都会把完整配置
/// POST 给内核，其中 `multimodalModels` 就是该账号当前可用的模型列表。
/// 这份日志是本机明文、只读的，取模型名不涉及任何凭据。
pub(crate) fn probe_codearts_client_models() -> Result<Vec<UpstreamModelOption>, String> {
    let mut logs: Vec<PathBuf> = Vec::new();
    for dir in codearts_log_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("txt") {
                logs.push(path);
            }
        }
    }
    if logs.is_empty() {
        return Err("ERR_CODEARTS_LOG_MISSING".into());
    }
    // 新日志优先：配置在每次启动时写入
    logs.sort_by_key(|p| {
        std::fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .map(std::cmp::Reverse)
    });

    for path in logs.iter().take(5) {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        if let Some(models) = codearts_models_from_kernel_log(&text) {
            return Ok(models);
        }
    }
    Err("ERR_CODEARTS_CATALOG_MISSING".into())
}

fn codearts_log_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        dirs.push(
            PathBuf::from(home).join("Library/Application Support/codearts/app-logs/logs/kernel"),
        );
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        dirs.push(PathBuf::from(appdata).join("codearts/app-logs/logs/kernel"));
    }
    dirs
}

/// 从内核日志里抽出模型清单（纯函数，便于单测）。
///
/// 日志行形如：`[init_post] config: {"multimodalModels":[...], ...}`。
/// 取最后一次出现的那行，解析失败则视为没有。
pub(crate) fn codearts_models_from_kernel_log(text: &str) -> Option<Vec<UpstreamModelOption>> {
    const MARKER: &str = "[init_post] config: ";
    let start = text.rfind(MARKER)? + MARKER.len();
    let rest = &text[start..];
    let line_end = rest.find('\n').unwrap_or(rest.len());
    let cfg: Value = serde_json::from_str(rest[..line_end].trim_end()).ok()?;

    let mut raw_ids: Vec<String> = Vec::new();
    if let Some(list) = cfg.get("multimodalModels").and_then(Value::as_array) {
        raw_ids.extend(
            list.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
        );
    }
    // 部分版本会把模型放在 provider.models（map 或数组）
    if let Some(models) = cfg.get("provider").and_then(|p| p.get("models")) {
        match models {
            Value::Array(items) => {
                for item in items {
                    if let Some(id) = item
                        .get("id")
                        .and_then(Value::as_str)
                        .or_else(|| item.as_str())
                    {
                        raw_ids.push(id.trim().to_string());
                    }
                }
            }
            Value::Object(map) => raw_ids.extend(map.keys().map(|k| k.trim().to_string())),
            _ => {}
        }
    }

    let mut seen = HashSet::new();
    let models: Vec<UpstreamModelOption> = raw_ids
        .into_iter()
        .filter(|id| !is_noise_variant_id(id) && seen.insert(id.clone()))
        .map(|id| normalize_upstream_model("codearts", &id, None, None, false, "client"))
        .collect();
    let models = dedup_model_options(models);
    if models.is_empty() {
        None
    } else {
        Some(models)
    }
}

pub fn probe_models(_cred: &CredentialEnvelope) -> ProbeFuture<'_> {
    Box::pin(async { probe_codearts_client_models() })
}
