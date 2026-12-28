use std::collections::HashSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use uuid::Uuid;

use crate::adapter::external::{adapter_content_hash, is_valid_entry_args, is_valid_entry_command};
use crate::domain::AuthMethod;
use crate::plugins::manifest::{is_valid_plugin_id, PluginKind, PluginManifest, PluginTransport};

pub const MAX_PLUGIN_FILES: usize = 500;
pub const MAX_PLUGIN_TOTAL_BYTES: u64 = 32 * 1024 * 1024; // 32 MiB
pub const MAX_PLUGIN_SINGLE_FILE_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB
pub const MAX_PLUGIN_DEPTH: usize = 4;
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone)]
pub struct StagedPlugin {
    pub manifest: PluginManifest,
    pub staging_dir: PathBuf,
    pub content_hash: String,
    pub overrides_builtin: bool,
    /// 清单顶层未识别字段（只告警不拒绝，安装确认框与前端提示据此展示）。
    pub unknown_fields: Vec<String>,
}

pub fn plugins_root_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("plugins")
}

pub fn validate_plugin_dir(dir: &Path) -> Result<(PluginManifest, String), String> {
    validate_plugin_dir_with_warnings(dir).map(|(manifest, hash, _)| (manifest, hash))
}

/// 与 [`validate_plugin_dir`] 相同，但额外返回清单顶层未识别字段列表。
///
/// 未知字段只告警不拒绝（保护前向兼容），调用方据此把告警送进用户可见通道：
/// 安装确认框、安装结果提示与启动期 `MigrationWarning`。
pub fn validate_plugin_dir_with_warnings(
    dir: &Path,
) -> Result<(PluginManifest, String, Vec<String>), String> {
    let manifest_path = dir.join("manifest.json");
    let meta = std::fs::symlink_metadata(&manifest_path)
        .map_err(|_| "ERR_PLUGIN_MANIFEST_MISSING".to_string())?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_MANIFEST_BYTES {
        return Err("ERR_MANIFEST_INVALID".into());
    }
    let bytes =
        std::fs::read(&manifest_path).map_err(|e| format!("ERR_PLUGIN_FILE_READ_FAILED|{e}"))?;
    let manifest: PluginManifest =
        serde_json::from_slice(&bytes).map_err(|e| format!("ERR_PLUGIN_JSON_PARSE_FAILED|{e}"))?;

    if !is_valid_plugin_id(&manifest.id) {
        return Err(format!("ERR_PLUGIN_ID_ILLEGAL|{}", manifest.id));
    }
    // 外部插件 ID 归一化（`_` → `-`）后不得与任何内置 Agent 的绑定令牌 slug 相同：
    // 令牌按 slug 生成，`claude-desktop` / `claude-code` / `minimax-code` 与内置 ID
    // 会得到同一令牌，网关会把该外部入口识别成内置 Agent，绕过「外部入口必须显式挂载」
    // 的跨池隔离。精确覆盖内置 ID（下划线形式）属于合法覆盖，不受影响。
    let builtin_ids: Vec<String> = crate::plugins::ingress::create_builtin_ingress_plugins()
        .into_keys()
        .collect();
    if !builtin_ids.iter().any(|id| id == &manifest.id) {
        let normalized = manifest.id.replace('_', "-");
        if builtin_ids
            .iter()
            .any(|id| id.replace('_', "-") == normalized)
        {
            return Err(format!("ERR_PLUGIN_ID_TOKEN_CONFLICT|{}", manifest.id));
        }
    }
    // 外部插件 ID 不得等于任何内置 Egress 厂商的历史别名（`trae` / `qoder` 等）。
    // 精确覆盖内置规范 ID（如 `trae_cn`）仍是受支持的覆盖特性，故这里只拦别名：
    // 别名会让 `providers::canonical_id` 把外部插件归一成内置 ID，权限读写键与
    // 调度/账号路径从此错位（用户被永久拒之门外且无从得知原因）。
    if crate::providers::all()
        .iter()
        .any(|p| p.aliases.contains(&manifest.id.as_str()))
    {
        return Err(format!("ERR_PLUGIN_ID_ALIAS_CONFLICT|{}", manifest.id));
    }
    if manifest.schema_version != crate::plugins::MANIFEST_SCHEMA_VERSION {
        return Err(format!(
            "ERR_PLUGIN_SCHEMA_UNSUPPORTED|{} (schemaVersion {} / required {})",
            manifest.id,
            manifest.schema_version,
            crate::plugins::MANIFEST_SCHEMA_VERSION
        ));
    }
    if manifest.transport == PluginTransport::Builtin {
        return Err(format!(
            "ERR_PLUGIN_BUILTIN_TRANSPORT_FORBIDDEN|{}",
            manifest.id
        ));
    }
    if crate::domain::is_api_provider_tool_id(&manifest.id) {
        return Err(format!("ERR_PLUGIN_ID_RESERVED|{}", manifest.id));
    }

    validate_min_qwitch_version(&manifest)?;
    validate_manifest_semantics(&manifest, dir)?;
    let unknown_fields = unknown_manifest_fields(&bytes);
    if !unknown_fields.is_empty() {
        crate::runtime_log::warn(
            "plugins",
            &format!(
                "ERR_PLUGIN_UNKNOWN_FIELD|{}: {}",
                manifest.id,
                unknown_fields.join(", ")
            ),
        );
    }

    if manifest.transport == PluginTransport::Subprocess {
        let entry = manifest
            .entry
            .as_ref()
            .ok_or_else(|| format!("ERR_PLUGIN_SUBPROCESS_ENTRY_MISSING|{}", manifest.id))?;
        if !is_valid_entry_command(dir, &entry.command)
            || !is_valid_entry_args(dir, &entry.command, &entry.args)
        {
            return Err(format!("ERR_PLUGIN_ENTRY_UNSAFE|{}", manifest.id));
        }
    }

    if let Some(ingress) = &manifest.ingress_profile {
        if let Some(wiring) = &ingress.declarative_wiring {
            for p in wiring
                .detect
                .macos_config_paths
                .iter()
                .chain(wiring.detect.windows_config_paths.iter())
            {
                crate::plugins::declarative::validate_declarative_config_path(p)?;
            }
        }
    }

    let hash = adapter_content_hash(dir)?;
    Ok((manifest, hash, unknown_fields))
}

/// 语义硬校验：与 `validate-manifests.mjs` 的规则对齐，补齐 Rust 运行时入口
/// 此前放宽（甚至不校验）的几项——它们是内核能否加载插件的硬前置条件。
fn validate_manifest_semantics(manifest: &PluginManifest, dir: &Path) -> Result<(), String> {
    if semver::Version::parse(&manifest.version).is_err() {
        return Err(format!(
            "ERR_PLUGIN_MANIFEST_INVALID|{}: version `{}` is not valid semver",
            manifest.id, manifest.version
        ));
    }
    match manifest.kind {
        PluginKind::Egress => {
            if manifest.egress_profile.is_none() {
                return Err(format!(
                    "ERR_PLUGIN_MANIFEST_INVALID|{}: egress plugin must declare egressProfile",
                    manifest.id
                ));
            }
        }
        PluginKind::Ingress => {
            if manifest.ingress_profile.is_none() {
                return Err(format!(
                    "ERR_PLUGIN_MANIFEST_INVALID|{}: ingress plugin must declare ingressProfile",
                    manifest.id
                ));
            }
        }
        PluginKind::Hybrid => {
            if manifest.egress_profile.is_none() || manifest.ingress_profile.is_none() {
                return Err(format!(
                    "ERR_PLUGIN_MANIFEST_INVALID|{}: hybrid plugin must declare both egressProfile and ingressProfile",
                    manifest.id
                ));
            }
        }
    }
    for platform in &manifest.platforms {
        if !matches!(platform.as_str(), "macos" | "windows" | "linux") {
            return Err(format!(
                "ERR_PLUGIN_MANIFEST_INVALID|{}: unknown platform `{platform}`",
                manifest.id
            ));
        }
    }
    if let Some(color) = manifest.brand.accent_color.as_deref() {
        let valid = color.len() == 7
            && color.starts_with('#')
            && color[1..].chars().all(|c| c.is_ascii_hexdigit());
        if !valid {
            return Err(format!(
                "ERR_PLUGIN_MANIFEST_INVALID|{}: brand.accentColor must be #RRGGBB (got `{color}`)",
                manifest.id
            ));
        }
    }
    if let Some(icon) = manifest.brand.icon.as_deref() {
        validate_brand_icon(dir, &manifest.id, icon)?;
    }
    if let Some(profile) = &manifest.egress_profile {
        if profile.wire_protocols.is_empty() {
            return Err(format!(
                "ERR_PLUGIN_MANIFEST_INVALID|{}: egressProfile.wireProtocols must not be empty",
                manifest.id
            ));
        }
        if let Some(http) = &profile.declarative_http {
            let valid = reqwest::Url::parse(http.base_url.trim())
                .ok()
                .is_some_and(|url| {
                    matches!(url.scheme(), "http" | "https")
                        && url.host_str().is_some_and(|host| !host.trim().is_empty())
                });
            if !valid {
                return Err(format!(
                    "ERR_PLUGIN_MANIFEST_INVALID|{}: egressProfile.declarativeHttp.baseUrl must be an absolute http(s) URL with a host (got `{}`)",
                    manifest.id, http.base_url
                ));
            }
        }
        if profile.auth_methods.contains(&AuthMethod::WebviewOauth) {
            return Err(format!(
                "ERR_PLUGIN_AUTH_METHOD_UNSUPPORTED|{}: webview_oauth",
                manifest.id
            ));
        }
    }
    if let Some(profile) = &manifest.ingress_profile {
        if profile.wire_protocols.is_empty() {
            return Err(format!(
                "ERR_PLUGIN_MANIFEST_INVALID|{}: ingressProfile.wireProtocols must not be empty",
                manifest.id
            ));
        }
        if let Some(wiring) = &profile.declarative_wiring {
            let format = wiring.patch.format.trim().to_ascii_lowercase();
            if !matches!(format.as_str(), "json" | "jsonc") {
                return Err(format!(
                    "ERR_PLUGIN_MANIFEST_INVALID|{}: ingressProfile.declarativeWiring.patch.format must be json or jsonc (got `{}`)",
                    manifest.id, wiring.patch.format
                ));
            }
            let idx = wiring.patch.target_file_index;
            let macos_len = wiring.detect.macos_config_paths.len();
            let windows_len = wiring.detect.windows_config_paths.len();
            if macos_len == 0 && windows_len == 0 {
                return Err(format!(
                    "ERR_PLUGIN_MANIFEST_INVALID|{}: ingressProfile.declarativeWiring.detect must declare at least one config path",
                    manifest.id
                ));
            }
            if (macos_len > 0 && idx >= macos_len) || (windows_len > 0 && idx >= windows_len) {
                return Err(format!(
                    "ERR_PLUGIN_MANIFEST_INVALID|{}: ingressProfile.declarativeWiring.patch.targetFileIndex {idx} is out of bounds",
                    manifest.id
                ));
            }
            if wiring
                .patch
                .drift_assert_contains
                .iter()
                .all(|s| s.trim().is_empty())
            {
                return Err(format!(
                    "ERR_PLUGIN_MANIFEST_INVALID|{}: ingressProfile.declarativeWiring.patch.driftAssertContains must not be empty",
                    manifest.id
                ));
            }
        }
    }
    Ok(())
}

/// 外部插件 `brand.icon` 校验：与 `validate-manifests.mjs` 的 `validateBrand` 对齐。
///
/// 允许安全图片 MIME 的 `data:image/...` 与 `https://` 内联图标（拒绝明文 `http://` 与非图片 `data:`），
/// 其余必须是插件目录内的相对路径，且文件存在、为普通文件、体积不超过 manifest 上限。
fn is_allowed_data_image_uri(icon: &str) -> bool {
    let lower = icon.to_ascii_lowercase();
    const ALLOWED_PREFIXES: &[&str] = &[
        "data:image/png;",
        "data:image/jpeg;",
        "data:image/webp;",
        "data:image/gif;",
        "data:image/svg+xml;",
        "data:image/x-icon;",
        "data:image/vnd.microsoft.icon;",
    ];
    ALLOWED_PREFIXES.iter().any(|p| lower.starts_with(p))
}

fn validate_brand_icon(dir: &Path, plugin_id: &str, icon: &str) -> Result<(), String> {
    if icon.trim().is_empty() {
        return Err(format!(
            "ERR_PLUGIN_MANIFEST_INVALID|{plugin_id}: brand.icon must be a non-empty string"
        ));
    }
    let lower = icon.to_ascii_lowercase();
    if lower.starts_with("data:") {
        if is_allowed_data_image_uri(icon) {
            return Ok(());
        }
        return Err(format!(
            "ERR_PLUGIN_MANIFEST_INVALID|{plugin_id}: brand.icon data URI must use a safe image MIME type"
        ));
    }
    if lower.starts_with("https://") {
        return Ok(());
    }
    if lower.starts_with("http://") {
        return Err(format!(
            "ERR_PLUGIN_MANIFEST_INVALID|{plugin_id}: brand.icon must use https://, data:image/, or a plugin-relative path (got cleartext http://)"
        ));
    }
    if icon.starts_with('/') || icon.starts_with('\\') || Path::new(icon).is_absolute() {
        return Err(format!(
            "ERR_PLUGIN_MANIFEST_INVALID|{plugin_id}: brand.icon must be a plugin-relative path, not an absolute path (got `{icon}`)"
        ));
    }
    let rel = Path::new(icon);
    if rel
        .components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(format!(
            "ERR_PLUGIN_MANIFEST_INVALID|{plugin_id}: brand.icon escapes the plugin directory (got `{icon}`)"
        ));
    }
    let abs = dir.join(rel);
    let meta = std::fs::symlink_metadata(&abs).map_err(|_| {
        format!("ERR_PLUGIN_MANIFEST_INVALID|{plugin_id}: brand.icon file not found (got `{icon}`)")
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(format!(
            "ERR_PLUGIN_MANIFEST_INVALID|{plugin_id}: brand.icon must be a regular file inside the plugin directory (got `{icon}`)"
        ));
    }
    if meta.len() > MAX_MANIFEST_BYTES {
        return Err(format!(
            "ERR_PLUGIN_MANIFEST_INVALID|{plugin_id}: brand.icon exceeds 256KB (got `{icon}`)"
        ));
    }
    Ok(())
}

/// 将外部插件清单中的相对路径 `brand.icon` 解析并内联为 `data:image/...;base64,...`，
/// 避免 WebView 按应用源路径请求造成 404。非相对路径或校验未通过时返回 `None`。
pub fn resolve_plugin_brand_icon(plugin_dir: &Path, icon: &str) -> Option<String> {
    let trimmed = icon.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("data:") || lower.starts_with("https://") || lower.starts_with("http://") {
        return None;
    }
    let rel = Path::new(trimmed);
    if rel.is_absolute()
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || rel
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    let abs = plugin_dir.join(rel);
    let meta = std::fs::symlink_metadata(&abs).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let mime = match abs
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("ico") => "image/x-icon",
        _ => return None,
    };
    let bytes = std::fs::read(&abs).ok()?;
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    Some(format!("data:{mime};base64,{encoded}"))
}

/// manifest 顶层已知字段集合（与 `PluginManifest` 的 camelCase 序列化名一致）。
const KNOWN_MANIFEST_KEYS: &[&str] = &[
    "schemaVersion",
    "id",
    "name",
    "version",
    "kind",
    "transport",
    "platforms",
    "brand",
    "minQwitchVersion",
    "reasoningEfforts",
    "entry",
    "egressProfile",
    "ingressProfile",
];

/// 字段拼写错误等未知顶层键：只告警不拒绝（保护前向兼容，旧版 Qwitch 不应拒收带新字段的插件）。
fn unknown_manifest_fields(bytes: &[u8]) -> Vec<String> {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return Vec::new();
    };
    let Some(obj) = value.as_object() else {
        return Vec::new();
    };
    let mut unknown: Vec<String> = obj
        .keys()
        .filter(|k| !KNOWN_MANIFEST_KEYS.contains(&k.as_str()))
        .cloned()
        .collect();
    unknown.sort();
    unknown
}

/// 校验插件声明的最低主程序版本（含）：不满足时在解包/落盘前拦截。
///
/// `minQwitchVersion` 是精确版本号（如 `0.9.14`），语义为「当前 Qwitch >= 该版本」。
/// 内置插件不声明该字段，永远通过。
fn validate_min_qwitch_version(manifest: &PluginManifest) -> Result<(), String> {
    let Some(raw) = manifest.min_qwitch_version.as_deref() else {
        return Ok(());
    };
    let min = semver::Version::parse(raw).map_err(|e| {
        format!(
            "ERR_PLUGIN_MIN_VERSION_INVALID|{} / {raw} / {e}",
            manifest.id
        )
    })?;
    let current = semver::Version::parse(env!("CARGO_PKG_VERSION"))
        .map_err(|e| format!("ERR_PLUGIN_CURRENT_VERSION_READ_FAILED|{e}"))?;
    if current < min {
        return Err(format!(
            "ERR_PLUGIN_MIN_VERSION|{} ({min} → {current})",
            manifest.id
        ));
    }
    Ok(())
}

fn create_staging_dir(data_dir: &Path) -> Result<PathBuf, String> {
    let root = plugins_root_dir(data_dir);
    std::fs::create_dir_all(&root).map_err(|e| format!("ERR_PLUGIN_DIR_CREATE_FAILED|{e}"))?;
    let staging = root.join(format!(".staging-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&staging).map_err(|e| format!("ERR_PLUGIN_DIR_CREATE_FAILED|{e}"))?;
    Ok(staging)
}

fn validate_relative_entry_path(rel: &Path) -> Result<usize, String> {
    let mut depth = 0usize;
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s.chars().any(|c| c.is_control()) {
                    return Err("ERR_ARCHIVE_PATH_CONTROL_CHARS".into());
                }
                depth += 1;
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("ERR_ARCHIVE_PATH_TRAVERSAL|{}", rel.display()));
            }
        }
    }
    if depth == 0 {
        return Err("ERR_ARCHIVE_EMPTY_ENTRY".into());
    }
    if depth > MAX_PLUGIN_DEPTH + 1 {
        return Err("ERR_PLUGIN_DIR_TOO_DEEP".into());
    }
    Ok(depth)
}

fn maybe_unwrap_single_root(staging_dir: &Path) -> Result<(), String> {
    if staging_dir.join("manifest.json").is_file() {
        return Ok(());
    }
    let entries: Vec<PathBuf> = std::fs::read_dir(staging_dir)
        .map_err(|e| format!("ERR_PLUGIN_STAGING_READ_FAILED|{e}"))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n != "__MACOSX" && !n.starts_with('.'))
        })
        .collect();

    if entries.len() == 1 && entries[0].is_dir() && entries[0].join("manifest.json").is_file() {
        let inner = &entries[0];
        let tmp_inner = staging_dir.join(format!(".unwrap-{}", Uuid::new_v4()));
        std::fs::rename(inner, &tmp_inner)
            .map_err(|e| format!("ERR_PLUGIN_STRIP_WRAPPER_FAILED|{e}"))?;
        for child in std::fs::read_dir(&tmp_inner)
            .map_err(|e| format!("ERR_PLUGIN_INNER_DIR_READ_FAILED|{e}"))?
        {
            let child = child.map_err(|e| format!("ERR_PLUGIN_INNER_DIR_ITER_FAILED|{e}"))?;
            let target = staging_dir.join(child.file_name());
            std::fs::rename(child.path(), target)
                .map_err(|e| format!("ERR_PLUGIN_INNER_FILE_PROMOTE_FAILED|{e}"))?;
        }
        let _ = std::fs::remove_dir_all(&tmp_inner);
    }
    Ok(())
}

fn check_installed_slug_collision(data_dir: &Path, plugin_id: &str) -> Result<(), String> {
    let plugins_dir = plugins_root_dir(data_dir);
    let Ok(entries) = std::fs::read_dir(&plugins_dir) else {
        return Ok(());
    };
    let normalized = plugin_id.replace('_', "-");
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let Some(existing_id) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if existing_id.starts_with('.') {
            continue;
        }
        if existing_id != plugin_id && existing_id.replace('_', "-") == normalized {
            return Err(format!("ERR_PLUGIN_ID_TOKEN_CONFLICT|{plugin_id}"));
        }
    }
    Ok(())
}

pub fn stage_zip_plugin(
    zip_path: &Path,
    data_dir: &Path,
    builtin_ids: &HashSet<String>,
) -> Result<StagedPlugin, String> {
    let staging_dir = create_staging_dir(data_dir)?;
    let res = (|| -> Result<StagedPlugin, String> {
        let file = std::fs::File::open(zip_path)
            .map_err(|e| format!("ERR_PLUGIN_ZIP_OPEN_FAILED|{} / {e}", zip_path.display()))?;
        let mut archive =
            zip::ZipArchive::new(file).map_err(|e| format!("ERR_PLUGIN_ZIP_INVALID|{e}"))?;

        const MAX_PLUGIN_ARCHIVE_ENTRIES: usize = MAX_PLUGIN_FILES * 4;
        if archive.len() > MAX_PLUGIN_ARCHIVE_ENTRIES {
            return Err(format!(
                "ERR_ZIP_TOO_MANY_ENTRIES|{MAX_PLUGIN_ARCHIVE_ENTRIES}"
            ));
        }

        let mut file_count = 0usize;
        let mut dir_count = 0usize;
        let mut total_bytes = 0u64;

        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| format!("ERR_PLUGIN_ZIP_ENTRY_READ_FAILED|{e}"))?;

            // 防线 1：Zip Slip 路径穿越防护
            let Some(rel_path) = entry.enclosed_name() else {
                return Err(format!(
                    "ERR_ZIP_TRAVERSAL|{}",
                    entry
                        .name()
                        .unwrap_or(std::borrow::Cow::Borrowed("<invalid>"))
                ));
            };
            // 跳过 macOS 资源派生目录
            if rel_path
                .components()
                .next()
                .is_some_and(|c| c.as_os_str() == "__MACOSX")
            {
                continue;
            }
            validate_relative_entry_path(&rel_path)?;

            // 防线 2：拒绝符号链接（Unix S_IFLNK = 0o120000）
            if entry
                .unix_mode()
                .is_some_and(|mode| (mode & 0o170000) == 0o120000)
            {
                return Err(format!("ERR_ZIP_SYMLINK|{}", rel_path.display()));
            }

            let dest = staging_dir.join(&rel_path);
            if entry.is_dir() {
                dir_count += 1;
                if dir_count > MAX_PLUGIN_FILES {
                    return Err(format!("ERR_ZIP_TOO_MANY_DIRS|{MAX_PLUGIN_FILES}"));
                }
                std::fs::create_dir_all(&dest).map_err(|e| {
                    format!("ERR_PLUGIN_DIR_CREATE_FAILED|{} / {e}", dest.display())
                })?;
                continue;
            }

            // 防线 3：文件数与解压配额限制（流式限流读取，不轻信头部声明大小）
            file_count += 1;
            if file_count > MAX_PLUGIN_FILES {
                return Err(format!("ERR_ZIP_TOO_MANY_FILES|{MAX_PLUGIN_FILES}"));
            }
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    format!("ERR_PLUGIN_DIR_CREATE_FAILED|{} / {e}", parent.display())
                })?;
            }

            let mut out_file = std::fs::File::create(&dest)
                .map_err(|e| format!("ERR_PLUGIN_EXTRACT_WRITE_FAILED|{} / {e}", dest.display()))?;
            let mut limited = (&mut entry).take(MAX_PLUGIN_SINGLE_FILE_BYTES + 1);
            let copied = std::io::copy(&mut limited, &mut out_file).map_err(|e| {
                format!(
                    "ERR_PLUGIN_EXTRACT_CONTENT_FAILED|{} / {e}",
                    rel_path.display()
                )
            })?;
            if copied > MAX_PLUGIN_SINGLE_FILE_BYTES {
                return Err(format!("ERR_ZIP_FILE_TOO_LARGE|{}", rel_path.display()));
            }
            total_bytes = total_bytes
                .checked_add(copied)
                .ok_or_else(|| "ERR_PLUGIN_ZIP_EXPAND_TOO_LARGE".to_string())?;
            if total_bytes > MAX_PLUGIN_TOTAL_BYTES {
                return Err("ERR_ZIP_TOTAL_TOO_LARGE".into());
            }
        }

        // 防线 4：智能单层根目录剥离
        maybe_unwrap_single_root(&staging_dir)?;

        // 防线 4.5：剥离后再按真实目录深度复核 MAX_PLUGIN_DEPTH，防止无包装目录的 zip 偷偷夹带第 5 层。
        let mut verify_depth_stack = vec![(staging_dir.clone(), 0usize)];
        while let Some((cur, depth)) = verify_depth_stack.pop() {
            if depth > MAX_PLUGIN_DEPTH {
                return Err("ERR_PLUGIN_DIR_TOO_DEEP".into());
            }
            for e in std::fs::read_dir(&cur)
                .map_err(|e| format!("ERR_PLUGIN_STAGING_READ_FAILED|{e}"))?
            {
                let e = e.map_err(|e| format!("ERR_PLUGIN_STAGING_READ_FAILED|{e}"))?;
                let meta = std::fs::symlink_metadata(e.path())
                    .map_err(|e| format!("ERR_PLUGIN_METADATA_READ_FAILED|{e}"))?;
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    verify_depth_stack.push((e.path(), depth + 1));
                }
            }
        }

        // 防线 5：完整清单与哈希校验
        let (manifest, content_hash, unknown_fields) =
            validate_plugin_dir_with_warnings(&staging_dir)?;
        check_installed_slug_collision(data_dir, &manifest.id)?;
        let overrides_builtin = builtin_ids.contains(&manifest.id);
        Ok(StagedPlugin {
            manifest,
            staging_dir: staging_dir.clone(),
            content_hash,
            overrides_builtin,
            unknown_fields,
        })
    })();

    if res.is_err() {
        let _ = std::fs::remove_dir_all(&staging_dir);
    }
    res
}

pub fn stage_json_plugin(
    json_path: &Path,
    data_dir: &Path,
    builtin_ids: &HashSet<String>,
) -> Result<StagedPlugin, String> {
    let meta = std::fs::symlink_metadata(json_path)
        .map_err(|e| format!("ERR_PLUGIN_FILE_READ_FAILED|{e}"))?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_MANIFEST_BYTES {
        return Err("ERR_SINGLE_FILE_PLUGIN_INVALID".into());
    }
    let bytes = std::fs::read(json_path).map_err(|e| format!("ERR_PLUGIN_FILE_READ_FAILED|{e}"))?;
    let manifest: PluginManifest =
        serde_json::from_slice(&bytes).map_err(|e| format!("ERR_PLUGIN_JSON_PARSE_FAILED|{e}"))?;
    if manifest.transport != PluginTransport::Declarative {
        return Err("ERR_SINGLE_JSON_DECLARATIVE_ONLY".into());
    }

    let staging_dir = create_staging_dir(data_dir)?;
    let res = (|| -> Result<StagedPlugin, String> {
        std::fs::write(staging_dir.join("manifest.json"), &bytes)
            .map_err(|e| format!("ERR_PLUGIN_STAGING_MANIFEST_WRITE_FAILED|{e}"))?;
        let (validated, content_hash, unknown_fields) =
            validate_plugin_dir_with_warnings(&staging_dir)?;
        check_installed_slug_collision(data_dir, &validated.id)?;
        let overrides_builtin = builtin_ids.contains(&validated.id);
        Ok(StagedPlugin {
            manifest: validated,
            staging_dir: staging_dir.clone(),
            content_hash,
            overrides_builtin,
            unknown_fields,
        })
    })();

    if res.is_err() {
        let _ = std::fs::remove_dir_all(&staging_dir);
    }
    res
}

fn copy_dir_bounded(
    src: &Path,
    dst: &Path,
    depth: usize,
    file_count: &mut usize,
    total_bytes: &mut u64,
) -> Result<(), String> {
    if depth > MAX_PLUGIN_DEPTH {
        return Err("ERR_PLUGIN_DIR_TOO_DEEP".into());
    }
    std::fs::create_dir_all(dst).map_err(|e| format!("ERR_PLUGIN_DIR_CREATE_FAILED|{e}"))?;
    for entry in std::fs::read_dir(src).map_err(|e| format!("ERR_PLUGIN_DIR_READ_FAILED|{e}"))? {
        let entry = entry.map_err(|e| format!("ERR_PLUGIN_DIR_ITER_FAILED|{e}"))?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|e| format!("ERR_PLUGIN_METADATA_READ_FAILED|{} / {e}", path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!("ERR_PLUGIN_DIR_SYMLINK|{}", path.display()));
        }
        let target = dst.join(entry.file_name());
        if meta.is_dir() {
            copy_dir_bounded(&path, &target, depth + 1, file_count, total_bytes)?;
        } else if meta.is_file() {
            *file_count += 1;
            if *file_count > MAX_PLUGIN_FILES {
                return Err(format!("ERR_PLUGIN_TOO_MANY_FILES|{MAX_PLUGIN_FILES}"));
            }
            let len = meta.len();
            if len > MAX_PLUGIN_SINGLE_FILE_BYTES {
                return Err(format!("ERR_PLUGIN_FILE_TOO_LARGE|{}", path.display()));
            }
            *total_bytes = total_bytes
                .checked_add(len)
                .ok_or_else(|| "ERR_PLUGIN_TOTAL_SIZE_OVERFLOW".to_string())?;
            if *total_bytes > MAX_PLUGIN_TOTAL_BYTES {
                return Err("ERR_PLUGIN_DIR_TOO_LARGE".into());
            }
            std::fs::copy(&path, &target)
                .map_err(|e| format!("ERR_PLUGIN_FILE_COPY_FAILED|{} / {e}", path.display()))?;
        }
    }
    Ok(())
}

pub fn stage_dir_plugin(
    src_dir: &Path,
    data_dir: &Path,
    builtin_ids: &HashSet<String>,
) -> Result<StagedPlugin, String> {
    let staging_dir = create_staging_dir(data_dir)?;
    let res = (|| -> Result<StagedPlugin, String> {
        let mut count = 0usize;
        let mut total = 0u64;
        copy_dir_bounded(src_dir, &staging_dir, 0, &mut count, &mut total)?;
        let (manifest, content_hash, unknown_fields) =
            validate_plugin_dir_with_warnings(&staging_dir)?;
        check_installed_slug_collision(data_dir, &manifest.id)?;
        let overrides_builtin = builtin_ids.contains(&manifest.id);
        Ok(StagedPlugin {
            manifest,
            staging_dir: staging_dir.clone(),
            content_hash,
            overrides_builtin,
            unknown_fields,
        })
    })();

    if res.is_err() {
        let _ = std::fs::remove_dir_all(&staging_dir);
    }
    res
}

/// 已落盘但尚未完成数据库与注册表提交的外部插件句柄。
/// 若后续 DB/Registry 提交失败，调用 [`restore_backup`] 可原子恢复旧版本目录；
/// 全部成功后调用 [`commit_cleanup`] 删除备份目录。
pub struct CommittedPlugin {
    pub final_dir: PathBuf,
    backup_dir: Option<PathBuf>,
}

impl CommittedPlugin {
    pub fn commit_cleanup(mut self) {
        if let Some(bak) = self.backup_dir.take() {
            let _ = std::fs::remove_dir_all(bak);
        }
    }

    pub fn restore_backup(mut self) {
        crate::adapter::external::invalidate_adapter_hash_cache(&self.final_dir);
        let _ = std::fs::remove_dir_all(&self.final_dir);
        if let Some(bak) = self.backup_dir.take() {
            if bak.exists() {
                let _ = std::fs::rename(&bak, &self.final_dir);
            }
        }
    }
}

pub fn commit_staged_plugin_guarded(
    staged: StagedPlugin,
    data_dir: &Path,
) -> Result<CommittedPlugin, String> {
    if let Err(err) = check_installed_slug_collision(data_dir, &staged.manifest.id) {
        let _ = std::fs::remove_dir_all(&staged.staging_dir);
        return Err(err);
    }
    let actual = adapter_content_hash(&staged.staging_dir)?;
    if !actual.eq_ignore_ascii_case(&staged.content_hash) {
        let _ = std::fs::remove_dir_all(&staged.staging_dir);
        return Err("ERR_PLUGIN_HASH_CHANGED".into());
    }
    let final_dir = plugins_root_dir(data_dir).join(&staged.manifest.id);
    let backup_dir = if final_dir.exists() {
        let bak = plugins_root_dir(data_dir).join(format!(
            ".backup-{}-{}",
            staged.manifest.id,
            Uuid::new_v4()
        ));
        std::fs::rename(&final_dir, &bak)
            .map_err(|e| format!("ERR_PLUGIN_BACKUP_OLD_DIR_FAILED|{e}"))?;
        Some(bak)
    } else {
        None
    };

    if let Err(e) = std::fs::rename(&staged.staging_dir, &final_dir) {
        if let Some(ref bak) = backup_dir {
            let _ = std::fs::rename(bak, &final_dir);
        }
        let _ = std::fs::remove_dir_all(&staged.staging_dir);
        return Err(format!("ERR_PLUGIN_STAGE_FAILED|{e}"));
    }

    // 覆盖安装后目录内容已变化，主动失效旧的内容哈希缓存。
    crate::adapter::external::invalidate_adapter_hash_cache(&final_dir);
    Ok(CommittedPlugin {
        final_dir,
        backup_dir,
    })
}

pub fn commit_staged_plugin(staged: StagedPlugin, data_dir: &Path) -> Result<PathBuf, String> {
    let committed = commit_staged_plugin_guarded(staged, data_dir)?;
    let final_dir = committed.final_dir.clone();
    committed.commit_cleanup();
    Ok(final_dir)
}

pub fn discard_staged_plugin(staged: &StagedPlugin) {
    let _ = std::fs::remove_dir_all(&staged.staging_dir);
}

pub fn remove_external_plugin_dir(data_dir: &Path, plugin_id: &str) -> Result<bool, String> {
    if !is_valid_plugin_id(plugin_id) {
        return Err(format!("ERR_PLUGIN_ID_ILLEGAL|{plugin_id}"));
    }
    let dir = plugins_root_dir(data_dir).join(plugin_id);
    crate::adapter::external::invalidate_adapter_hash_cache(&dir);
    if !dir.exists() {
        return Ok(false);
    }
    std::fs::remove_dir_all(&dir).map_err(|e| format!("ERR_PLUGIN_DIR_DELETE_FAILED|{e}"))?;
    Ok(true)
}

/// 扫描外部插件目录时被跳过的目录（供启动期告警通道提示用户，而不是只写 stderr）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedPluginDir {
    pub dir_name: String,
    pub reason: String,
}

/// 外部插件清单含未识别顶层字段的告警（只告警不拒绝，供启动期告警通道提示用户）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownFieldWarning {
    pub plugin_id: String,
    pub fields: Vec<String>,
}

/// 启动期外部插件扫描结果。
#[derive(Debug, Clone, Default)]
pub struct ExternalPluginScan {
    pub plugins: Vec<(PathBuf, PluginManifest, String)>,
    pub skipped: Vec<SkippedPluginDir>,
    pub unknown_fields: Vec<UnknownFieldWarning>,
}

pub fn scan_external_plugins_v2(data_dir: &Path) -> Vec<(PathBuf, PluginManifest, String)> {
    scan_external_plugins_v2_with_skips(data_dir).plugins
}

/// 与 [`scan_external_plugins_v2`] 相同，但额外返回被跳过的目录及原因、
/// 以及清单含未识别字段的告警。
///
/// 启动期调用方用这些结果走 `MigrationWarning` 告警通道：否则升级 schema 后
/// 旧插件会被静默跳过，用户只看到插件从列表消失、没有任何提示；清单字段拼写
/// 错误也只会被静默忽略。
pub fn scan_external_plugins_v2_with_skips(data_dir: &Path) -> ExternalPluginScan {
    let root = plugins_root_dir(data_dir);
    let Ok(entries) = std::fs::read_dir(&root) else {
        return ExternalPluginScan::default();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| !n.starts_with('.'))
                && std::fs::symlink_metadata(p)
                    .map(|m| m.is_dir() && !m.file_type().is_symlink())
                    .unwrap_or(false)
        })
        .collect();
    dirs.sort();

    let mut out = Vec::new();
    let mut skipped = Vec::new();
    let mut unknown_fields = Vec::new();
    let mut seen_slugs: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for dir in dirs {
        let Some(dir_name) = dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        match validate_plugin_dir_with_warnings(&dir) {
            Ok((manifest, hash, fields)) => {
                if manifest.id == dir_name {
                    let slug = manifest.id.replace('_', "-");
                    if let Some(existing_id) = seen_slugs.get(&slug) {
                        eprintln!(
                            "[Qwitch] 跳过外部插件目录 {dir:?}: 与 `{existing_id}` 令牌 slug 冲突"
                        );
                        skipped.push(SkippedPluginDir {
                            dir_name: dir_name.to_string(),
                            reason: format!(
                                "ERR_PLUGIN_ID_TOKEN_CONFLICT|{} / {existing_id}",
                                manifest.id
                            ),
                        });
                        continue;
                    }
                    seen_slugs.insert(slug, manifest.id.clone());
                    if !fields.is_empty() {
                        unknown_fields.push(UnknownFieldWarning {
                            plugin_id: manifest.id.clone(),
                            fields,
                        });
                    }
                    out.push((dir, manifest, hash));
                } else {
                    eprintln!(
                        "[Qwitch] 跳过外部插件目录 {dir:?}: manifest id `{}` 与目录名 `{dir_name}` 不一致",
                        manifest.id
                    );
                    skipped.push(SkippedPluginDir {
                        dir_name: dir_name.to_string(),
                        reason: format!(
                            "manifest id `{}` does not match directory name `{dir_name}`",
                            manifest.id
                        ),
                    });
                }
            }
            Err(err) => {
                eprintln!("[Qwitch] 跳过外部插件目录 {dir:?}: {err}");
                skipped.push(SkippedPluginDir {
                    dir_name: dir_name.to_string(),
                    reason: err,
                });
            }
        }
    }
    ExternalPluginScan {
        plugins: out,
        skipped,
        unknown_fields,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn make_zip(path: &Path, entries: Vec<(&str, &[u8], Option<u32>)>) {
        let file = std::fs::File::create(path).unwrap();
        let mut zw = zip::ZipWriter::new(file);
        for (name, data, mode) in entries {
            let mut opts = SimpleFileOptions::default();
            if let Some(m) = mode {
                opts = opts.unix_permissions(m);
            }
            zw.start_file(name, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        zw.finish().unwrap();
    }

    #[test]
    fn rejects_zip_slip_and_symlinks() {
        let root = std::env::temp_dir().join(format!("qwitch_zip_sec_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let builtins = HashSet::new();

        let slip_zip = root.join("slip.zip");
        make_zip(&slip_zip, vec![("../escape.txt", b"evil", None)]);
        let err = stage_zip_plugin(&slip_zip, &root, &builtins).unwrap_err();
        assert!(
            err.contains("ERR_ZIP_TRAVERSAL") || err.contains("ERR_ARCHIVE_PATH_TRAVERSAL"),
            "unexpected err: {err}"
        );

        let sym_zip = root.join("sym.zip");
        {
            let file = std::fs::File::create(&sym_zip).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            zw.add_symlink("manifest.json", "/etc/passwd", SimpleFileOptions::default())
                .unwrap();
            zw.finish().unwrap();
        }
        let err2 = stage_zip_plugin(&sym_zip, &root, &builtins).unwrap_err();
        assert!(err2.contains("ERR_ZIP_SYMLINK"), "actual err2: {err2}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unwraps_single_outer_folder_and_commits_cleanly() {
        let root = std::env::temp_dir().join(format!("qwitch_zip_ok_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let builtins = HashSet::from(["trae_cn".to_string()]);

        let manifest = serde_json::json!({
            "schemaVersion": 2,
            "id": "qoder_custom",
            "name": "Qoder Custom",
            "version": "1.0.0",
            "kind": "ingress",
            "transport": "declarative",
            "ingressProfile": {
                "wireProtocols": ["openai_chat"]
            }
        })
        .to_string();

        let zip_path = root.join("qoder.zip");
        make_zip(
            &zip_path,
            vec![("qoder-v1/manifest.json", manifest.as_bytes(), None)],
        );

        let staged = stage_zip_plugin(&zip_path, &root, &builtins).unwrap();
        assert_eq!(staged.manifest.id, "qoder_custom");
        assert!(!staged.overrides_builtin);

        let final_dir = commit_staged_plugin(staged, &root).unwrap();
        assert!(final_dir.join("manifest.json").is_file());
        let scanned = scan_external_plugins_v2(&root);
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].1.id, "qoder_custom");

        assert!(remove_external_plugin_dir(&root, "qoder_custom").unwrap());
        assert!(scan_external_plugins_v2(&root).is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_plugin_requiring_newer_qwitch() {
        let root = std::env::temp_dir().join(format!("qwitch_minver_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let manifest = |min_ver: &str| {
            serde_json::json!({
                "schemaVersion": 2,
                "id": "future_plugin",
                "name": "Future",
                "version": "0.1.0",
                "kind": "ingress",
                "transport": "declarative",
                "minQwitchVersion": min_ver,
                "ingressProfile": { "wireProtocols": ["openai_chat"] }
            })
            .to_string()
        };

        std::fs::write(root.join("manifest.json"), manifest("999.0.0")).unwrap();
        let err = validate_plugin_dir(&root).expect_err("未来版本插件必须被拦截");
        assert!(
            err.contains("ERR_PLUGIN_MIN_VERSION"),
            "unexpected err: {err}"
        );
        assert!(err.contains("999.0.0"), "错误信息应包含要求版本：{err}");

        std::fs::write(root.join("manifest.json"), manifest("0.0.1")).unwrap();
        assert!(validate_plugin_dir(&root).is_ok(), "旧版本要求应放行");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_unsupported_schema_builtin_transport_and_api_ids() {
        let root = std::env::temp_dir().join(format!("qwitch_manifest_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let write = |extra: serde_json::Value| {
            let mut base = serde_json::json!({
                "schemaVersion": 2,
                "id": "my_plugin",
                "name": "My Plugin",
                "version": "0.1.0",
                "kind": "ingress",
                "transport": "declarative",
                "ingressProfile": { "wireProtocols": ["openai_chat"] }
            });
            base.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            std::fs::write(root.join("manifest.json"), base.to_string()).unwrap();
        };

        write(serde_json::json!({ "schemaVersion": 1 }));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(
            err.contains("ERR_PLUGIN_SCHEMA_UNSUPPORTED"),
            "实际错误：{err}"
        );

        write(serde_json::json!({ "transport": "builtin" }));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(
            err.contains("ERR_PLUGIN_BUILTIN_TRANSPORT_FORBIDDEN"),
            "实际错误：{err}"
        );

        write(serde_json::json!({ "id": "api_my_provider" }));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(err.contains("ERR_PLUGIN_ID_RESERVED"), "实际错误：{err}");

        // 归一化后与内置入口令牌 slug 冲突的外部 ID 必须拒绝，否则网关会把它误认成
        // 内置 Agent，绕过外部入口的挂载隔离。
        write(serde_json::json!({ "id": "claude-desktop" }));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(
            err.contains("ERR_PLUGIN_ID_TOKEN_CONFLICT"),
            "实际错误：{err}"
        );

        // 精确覆盖内置 ID（下划线形式）属于合法覆盖，仍应放行。
        write(serde_json::json!({ "id": "claude_desktop" }));
        assert!(validate_plugin_dir(&root).is_ok());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_manifest_missing_runtime_prerequisites() {
        let root = std::env::temp_dir().join(format!("qwitch_semantic_pre_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let write = |extra: serde_json::Value| {
            let mut base = serde_json::json!({
                "schemaVersion": 2,
                "id": "pre_plugin",
                "name": "Prereq",
                "version": "0.1.0",
                "kind": "ingress",
                "transport": "declarative",
                "ingressProfile": { "wireProtocols": ["openai_chat"] }
            });
            base.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            std::fs::write(root.join("manifest.json"), base.to_string()).unwrap();
        };

        write(serde_json::json!({ "ingressProfile": { "wireProtocols": [] } }));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(err.contains("ingressProfile.wireProtocols"), "{err}");

        write(serde_json::json!({
            "kind": "egress",
            "ingressProfile": null,
            "egressProfile": { "wireProtocols": [] }
        }));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(err.contains("egressProfile.wireProtocols"), "{err}");

        write(serde_json::json!({
            "kind": "egress",
            "ingressProfile": null,
            "egressProfile": {
                "wireProtocols": ["openai_chat"],
                "declarativeHttp": { "baseUrl": "ftp://example.com" }
            }
        }));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(err.contains("declarativeHttp.baseUrl"), "{err}");

        write(serde_json::json!({
            "kind": "egress",
            "ingressProfile": null,
            "egressProfile": {
                "wireProtocols": ["openai_chat"],
                "declarativeHttp": { "baseUrl": "https://api.example.com" }
            }
        }));
        assert!(validate_plugin_dir(&root).is_ok());

        let wiring = |format: &str, index: u64, drift: serde_json::Value| {
            serde_json::json!({
                "ingressProfile": {
                    "wireProtocols": ["openai_chat"],
                    "declarativeWiring": {
                        "detect": {
                            "macosConfigPaths": ["~/.demo/config.json"],
                            "windowsConfigPaths": ["%USERPROFILE%\\.demo\\config.json"]
                        },
                        "patch": {
                            "format": format,
                            "targetFileIndex": index,
                            "setKeys": { "providers.qwitch.baseURL": "{{baseUrl}}/v1" },
                            "driftAssertContains": drift
                        }
                    }
                }
            })
        };

        write(wiring("yaml", 0, serde_json::json!(["qwitch"])));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(err.contains("patch.format"), "{err}");

        write(wiring("json", 1, serde_json::json!(["qwitch"])));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(err.contains("targetFileIndex"), "{err}");

        write(wiring("json", 0, serde_json::json!([])));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(err.contains("driftAssertContains"), "{err}");

        write(wiring("json", 0, serde_json::json!(["qwitch"])));
        assert!(validate_plugin_dir(&root).is_ok());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stage_json_allows_declarative_and_rejects_subprocess() {
        let root = std::env::temp_dir().join(format!("qwitch_json_stage_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let builtins = HashSet::new();

        let decl_path = root.join("decl.json");
        std::fs::write(
            &decl_path,
            serde_json::json!({
                "schemaVersion": 2,
                "id": "my_agent",
                "name": "My Agent",
                "version": "0.1.0",
                "kind": "ingress",
                "transport": "declarative",
                "ingressProfile": { "wireProtocols": ["openai_chat"] }
            })
            .to_string(),
        )
        .unwrap();
        let staged = stage_json_plugin(&decl_path, &root, &builtins).unwrap();
        assert_eq!(staged.manifest.id, "my_agent");
        commit_staged_plugin(staged, &root).unwrap();

        // 同 ID 升级允许
        let upgrade_staged = stage_json_plugin(&decl_path, &root, &builtins).unwrap();
        discard_staged_plugin(&upgrade_staged);

        // 外部插件之间归一化 slug 冲突（my-agent vs my_agent）必须拦截
        let peer_conflict_path = root.join("peer_conflict.json");
        std::fs::write(
            &peer_conflict_path,
            serde_json::json!({
                "schemaVersion": 2,
                "id": "my-agent",
                "name": "Peer Conflict",
                "version": "0.1.0",
                "kind": "ingress",
                "transport": "declarative",
                "ingressProfile": { "wireProtocols": ["openai_chat"] }
            })
            .to_string(),
        )
        .unwrap();
        let peer_err = stage_json_plugin(&peer_conflict_path, &root, &builtins).unwrap_err();
        assert!(peer_err.contains("ERR_PLUGIN_ID_TOKEN_CONFLICT"));

        let sub_path = root.join("sub.json");
        std::fs::write(
            &sub_path,
            serde_json::json!({
                "schemaVersion": 2,
                "id": "my_sub",
                "name": "My Sub",
                "version": "0.1.0",
                "kind": "egress",
                "transport": "subprocess",
                "entry": { "command": "node", "args": ["plugin.js"] }
            })
            .to_string(),
        )
        .unwrap();
        assert!(stage_json_plugin(&sub_path, &root, &builtins).is_err());

        for conflicting in ["claude-code", "minimax-code"] {
            let conflict_path = root.join(format!("{conflicting}.json"));
            std::fs::write(
                &conflict_path,
                serde_json::json!({
                    "schemaVersion": 2,
                    "id": conflicting,
                    "name": "Conflict",
                    "version": "0.1.0",
                    "kind": "ingress",
                    "transport": "declarative",
                    "ingressProfile": { "wireProtocols": ["openai_chat"] }
                })
                .to_string(),
            )
            .unwrap();
            let err = stage_json_plugin(&conflict_path, &root, &builtins).unwrap_err();
            assert!(
                err.contains("ERR_PLUGIN_ID_TOKEN_CONFLICT"),
                "expected ERR_PLUGIN_ID_TOKEN_CONFLICT for {conflicting}, got: {err}"
            );
        }

        // 外部插件 ID 不得等于内置 Egress 厂商的历史别名（trae / qoder）：
        // 别名会被 canonical_id 归一成内置 ID，导致权限读写键错位。
        for alias in ["trae", "qoder"] {
            let alias_path = root.join(format!("{alias}.json"));
            std::fs::write(
                &alias_path,
                serde_json::json!({
                    "schemaVersion": 2,
                    "id": alias,
                    "name": "Alias Conflict",
                    "version": "0.1.0",
                    "kind": "egress",
                    "transport": "declarative",
                    "egressProfile": { "wireProtocols": ["openai_chat"] }
                })
                .to_string(),
            )
            .unwrap();
            let err = stage_json_plugin(&alias_path, &root, &builtins).unwrap_err();
            assert!(
                err.contains("ERR_PLUGIN_ID_ALIAS_CONFLICT"),
                "expected ERR_PLUGIN_ID_ALIAS_CONFLICT for {alias}, got: {err}"
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn scan_with_skips_reports_invalid_external_plugin_dirs() {
        let root = std::env::temp_dir().join(format!("qwitch_scan_skip_{}", Uuid::new_v4()));
        let plugins_root = plugins_root_dir(&root);
        let bad = plugins_root.join("bad_plugin");
        std::fs::create_dir_all(&bad).unwrap();
        // schemaVersion 与当前常量不一致：扫描应跳过并给出原因
        std::fs::write(
            bad.join("manifest.json"),
            serde_json::json!({
                "schemaVersion": 999,
                "id": "bad_plugin",
                "name": "Bad",
                "version": "0.1.0",
                "kind": "egress",
                "transport": "declarative",
                "egressProfile": { "wireProtocols": ["openai_chat"] }
            })
            .to_string(),
        )
        .unwrap();

        let scan = scan_external_plugins_v2_with_skips(&root);
        assert!(scan.plugins.is_empty());
        assert_eq!(scan.skipped.len(), 1, "skipped={:?}", scan.skipped);
        assert_eq!(scan.skipped[0].dir_name, "bad_plugin");
        assert!(
            scan.skipped[0]
                .reason
                .contains("ERR_PLUGIN_SCHEMA_UNSUPPORTED"),
            "unexpected reason: {}",
            scan.skipped[0].reason
        );
        assert!(scan.unknown_fields.is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_semantically_invalid_manifests() {
        let root = std::env::temp_dir().join(format!("qwitch_semantic_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let write = |extra: serde_json::Value| {
            let mut base = serde_json::json!({
                "schemaVersion": 2,
                "id": "sem_plugin",
                "name": "Semantic",
                "version": "0.1.0",
                "kind": "ingress",
                "transport": "declarative",
                "ingressProfile": { "wireProtocols": ["openai_chat"] }
            });
            base.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            std::fs::write(root.join("manifest.json"), base.to_string()).unwrap();
        };

        // kind 与 profile 交叉校验
        write(serde_json::json!({ "kind": "egress", "ingressProfile": null }));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(err.contains("ERR_PLUGIN_MANIFEST_INVALID"), "{err}");

        // version 必须合法 semver
        write(serde_json::json!({ "version": "not-semver" }));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(err.contains("ERR_PLUGIN_MANIFEST_INVALID"), "{err}");

        // platforms 只能取已知枚举
        write(serde_json::json!({ "platforms": ["macos", "solaris"] }));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(err.contains("ERR_PLUGIN_MANIFEST_INVALID"), "{err}");

        // brand.accentColor 必须是 #RRGGBB
        write(serde_json::json!({ "brand": { "accentColor": "red" } }));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(err.contains("ERR_PLUGIN_MANIFEST_INVALID"), "{err}");

        // 未知顶层字段只告警不拒绝（前向兼容），并通过告警通道返回字段名
        write(serde_json::json!({ "wireProtocol": ["openai_chat"], "zeta": 1 }));
        let (_, _, unknown) = validate_plugin_dir_with_warnings(&root).unwrap();
        assert_eq!(
            unknown,
            vec!["wireProtocol".to_string(), "zeta".to_string()]
        );

        // brand.icon：安全图片 data: / https:// 内联图标放行；明文 http:// 与非图片 data: 拒绝
        write(serde_json::json!({ "brand": { "icon": "data:image/png;base64,AAAA" } }));
        assert!(validate_plugin_dir(&root).is_ok());
        write(serde_json::json!({ "brand": { "icon": "https://example.com/icon.png" } }));
        assert!(validate_plugin_dir(&root).is_ok());
        write(serde_json::json!({ "brand": { "icon": "http://example.com/icon.png" } }));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(err.contains("ERR_PLUGIN_MANIFEST_INVALID"), "{err}");
        write(serde_json::json!({ "brand": { "icon": "data:text/html;base64,AAAA" } }));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(err.contains("ERR_PLUGIN_MANIFEST_INVALID"), "{err}");

        // brand.icon：绝对路径与越界路径拒绝
        write(serde_json::json!({ "brand": { "icon": "/icons/agent-codex.png" } }));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(err.contains("ERR_PLUGIN_MANIFEST_INVALID"), "{err}");
        write(serde_json::json!({ "brand": { "icon": "../escape.png" } }));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(err.contains("ERR_PLUGIN_MANIFEST_INVALID"), "{err}");

        // brand.icon：插件内相对路径必须存在、为普通文件且不超过 256KB
        write(serde_json::json!({ "brand": { "icon": "assets/icon.png" } }));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(err.contains("ERR_PLUGIN_MANIFEST_INVALID"), "{err}");
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(root.join("assets/icon.png"), b"png").unwrap();
        assert!(validate_plugin_dir(&root).is_ok());
        let resolved = resolve_plugin_brand_icon(&root, "assets/icon.png").unwrap();
        assert!(resolved.starts_with("data:image/png;base64,"), "{resolved}");
        assert!(resolve_plugin_brand_icon(&root, "https://example.com/icon.png").is_none());
        std::fs::write(
            root.join("assets/huge.png"),
            vec![0u8; (MAX_MANIFEST_BYTES + 1) as usize],
        )
        .unwrap();
        write(serde_json::json!({ "brand": { "icon": "assets/huge.png" } }));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(err.contains("ERR_PLUGIN_MANIFEST_INVALID"), "{err}");

        // 外部插件不得声明 webview_oauth（仅内置厂商可用）
        write(serde_json::json!({
            "kind": "egress",
            "ingressProfile": null,
            "egressProfile": {
                "wireProtocols": ["openai_chat"],
                "authMethods": ["local_import", "webview_oauth"]
            }
        }));
        let err = validate_plugin_dir(&root).unwrap_err();
        assert!(err.contains("ERR_PLUGIN_AUTH_METHOD_UNSUPPORTED"), "{err}");
        write(serde_json::json!({
            "kind": "egress",
            "ingressProfile": null,
            "egressProfile": {
                "wireProtocols": ["openai_chat"],
                "authMethods": ["local_import", "token_paste"]
            }
        }));
        assert!(validate_plugin_dir(&root).is_ok());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn scan_reports_unknown_manifest_fields() {
        let root = std::env::temp_dir().join(format!("qwitch_scan_unknown_{}", Uuid::new_v4()));
        let plugin_dir = plugins_root_dir(&root).join("warn_plugin");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(
            plugin_dir.join("manifest.json"),
            serde_json::json!({
                "schemaVersion": 2,
                "id": "warn_plugin",
                "name": "Warn",
                "version": "0.1.0",
                "kind": "ingress",
                "transport": "declarative",
                "ingressProfile": { "wireProtocols": ["openai_chat"] },
                "wireProtocol": ["openai_chat"]
            })
            .to_string(),
        )
        .unwrap();

        let scan = scan_external_plugins_v2_with_skips(&root);
        assert_eq!(scan.plugins.len(), 1);
        assert!(scan.skipped.is_empty());
        assert_eq!(scan.unknown_fields.len(), 1);
        assert_eq!(scan.unknown_fields[0].plugin_id, "warn_plugin");
        assert_eq!(
            scan.unknown_fields[0].fields,
            vec!["wireProtocol".to_string()]
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn guarded_commit_restore_backup_preserves_previous_version() {
        let root = std::env::temp_dir().join(format!("qwitch_restore_bak_{}", Uuid::new_v4()));
        let builtins = HashSet::new();
        let src_v1 = root.join("src_v1.json");
        let src_v2 = root.join("src_v2.json");
        let make_manifest = |ver: &str| {
            serde_json::json!({
                "schemaVersion": 2,
                "id": "upgrade_test",
                "name": "Upgrade Test",
                "version": ver,
                "kind": "ingress",
                "transport": "declarative",
                "ingressProfile": { "wireProtocols": ["openai_chat"] }
            })
            .to_string()
        };
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&src_v1, make_manifest("1.0.0")).unwrap();
        std::fs::write(&src_v2, make_manifest("2.0.0")).unwrap();

        let staged_v1 = stage_json_plugin(&src_v1, &root, &builtins).unwrap();
        let committed_v1 = commit_staged_plugin_guarded(staged_v1, &root).unwrap();
        let final_dir = committed_v1.final_dir.clone();
        committed_v1.commit_cleanup();

        let staged_v2 = stage_json_plugin(&src_v2, &root, &builtins).unwrap();
        let committed_v2 = commit_staged_plugin_guarded(staged_v2, &root).unwrap();
        assert!(std::fs::read_to_string(final_dir.join("manifest.json"))
            .unwrap()
            .contains("\"2.0.0\""));

        committed_v2.restore_backup();
        assert!(std::fs::read_to_string(final_dir.join("manifest.json"))
            .unwrap()
            .contains("\"1.0.0\""));

        let _ = std::fs::remove_dir_all(&root);
    }
}
