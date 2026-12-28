use std::time::Duration;

use futures_util::StreamExt;
use semver::Version;
use serde::{Deserialize, Serialize};
#[cfg(target_os = "windows")]
use sha2::{Digest, Sha256};

const REPO: &str = "LuckyOneTwoThree/Qwitch";
const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/LuckyOneTwoThree/Qwitch/releases/latest";
const CHECKSUMS_ASSET_NAME: &str = "SHA256SUMS.txt";
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const MAX_DOWNLOAD_BYTES: u64 = 200 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    html_url: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_url: String,
    pub release_notes: String,
    pub published_at: Option<String>,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub asset_size: Option<u64>,
    pub checksums_url: Option<String>,
    /// windows_installer：下载安装包并拉起安装程序；macos_dmg：引导手动替换应用
    pub strategy: String,
    pub platform_label: String,
    pub platform_label_is_current: bool,
    pub can_auto_install: bool,
    pub hint: String,
}

fn build_client(timeout_secs: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent(format!("Qwitch/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("ERR_UPDATE_HTTP_CLIENT_INIT|{e}"))
}

fn build_client_no_redirect(timeout_secs: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent(format!("Qwitch/{}", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("ERR_UPDATE_HTTP_CLIENT_INIT|{e}"))
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn build_download_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        // 安装包可达 200 MiB：不能用「整请求总超时」，慢速链路会被 300s 直接掐断。
        // 连接与单次读取分别限时，既避免挂死，也给大文件留足时间。
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .user_agent(format!("Qwitch/{}", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("ERR_UPDATE_REDIRECT_LIMIT")
            } else if let Err(msg) = validate_github_url(attempt.url().as_str()) {
                attempt.error(msg)
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|e| format!("ERR_UPDATE_HTTP_CLIENT_INIT|{e}"))
}

fn validate_official_repo_url(raw: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw).map_err(|e| format!("ERR_UPDATE_URL_INVALID|{e}"))?;
    if url.scheme() != "https" {
        return Err("ERR_UPDATE_URL_NOT_HTTPS".into());
    }
    let host = url
        .host_str()
        .ok_or_else(|| "ERR_UPDATE_URL_MISSING_HOST".to_string())?
        .to_ascii_lowercase();
    if host != "github.com" {
        return Err("ERR_UPDATE_REPO_NOT_GITHUB".into());
    }
    let expected_prefix = format!("/{}/", REPO.to_ascii_lowercase());
    if !url
        .path()
        .to_ascii_lowercase()
        .starts_with(&expected_prefix)
    {
        return Err("ERR_UPDATE_REPO_NOT_OFFICIAL".into());
    }
    Ok(url)
}

fn validate_github_url(raw: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw).map_err(|e| format!("ERR_UPDATE_URL_INVALID|{e}"))?;
    if url.scheme() != "https" {
        return Err("ERR_UPDATE_URL_NOT_HTTPS".into());
    }
    let host = url
        .host_str()
        .ok_or_else(|| "ERR_UPDATE_URL_MISSING_HOST".to_string())?
        .to_ascii_lowercase();
    if host == "github.com" {
        return validate_official_repo_url(raw);
    }
    let allowed = matches!(
        host.as_str(),
        "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    );
    if !allowed {
        return Err("ERR_UPDATE_URL_NOT_ALLOWED".into());
    }
    Ok(url)
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn sanitize_asset_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.chars().any(|c| c.is_control())
    {
        return Err("ERR_UPDATE_ASSET_NAME_INVALID".into());
    }
    Ok(name.to_string())
}

/// 平台标签是否只是「当前平台」占位。
///
/// 前端据此决定是否把标签替换成「当前平台」的本地化文案。早期前端是拿
/// `platform_label === "当前平台"` 做字符串比较的——一旦后端本地化该字段，
/// 这个隐式契约就会静默失效，所以改成显式布尔位。
fn platform_label_is_current() -> bool {
    !(cfg!(target_os = "macos") || cfg!(target_os = "windows"))
}

fn platform_label() -> &'static str {
    if cfg!(target_os = "macos") && cfg!(target_arch = "aarch64") {
        "macOS Apple Silicon"
    } else if cfg!(target_os = "macos") {
        "macOS Intel"
    } else if cfg!(target_os = "windows") {
        "Windows x64"
    } else {
        "Current platform"
    }
}

fn pick_asset_for<'a>(assets: &'a [GithubAsset], os: &str, arch: &str) -> Option<&'a GithubAsset> {
    match os {
        "macos" => {
            let want_arm = arch == "aarch64";
            assets.iter().find(|asset| {
                let name = asset.name.to_ascii_lowercase();
                name.ends_with(".dmg")
                    && if want_arm {
                        name.contains("aarch64")
                    } else {
                        name.contains("x64")
                    }
            })
        }
        "windows" => assets.iter().find(|asset| {
            let name = asset.name.to_ascii_lowercase();
            name.ends_with("x64-setup.exe")
        }),
        _ => None,
    }
}

fn find_checksums_asset(assets: &[GithubAsset]) -> Option<&GithubAsset> {
    assets
        .iter()
        .find(|asset| asset.name.eq_ignore_ascii_case(CHECKSUMS_ASSET_NAME))
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn parse_checksum(text: &str, file_name: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let name = parts.next()?.trim_start_matches('*');
        if name == file_name || name.ends_with(&format!("/{file_name}")) {
            Some(hash.to_ascii_lowercase())
        } else {
            None
        }
    })
}

fn strategy_hint() -> (String, bool, String) {
    if cfg!(target_os = "windows") {
        (
            "windows_installer".to_string(),
            true,
            "ERR_UPDATE_HINT_WINDOWS".to_string(),
        )
    } else if cfg!(target_os = "macos") {
        (
            "macos_dmg".to_string(),
            false,
            "ERR_UPDATE_HINT_MACOS".to_string(),
        )
    } else {
        (
            "manual".to_string(),
            false,
            "ERR_UPDATE_HINT_MANUAL".to_string(),
        )
    }
}

fn expected_asset_name_for(version: &str, os: &str, arch: &str) -> Option<String> {
    match os {
        "macos" => {
            let suffix = if arch == "aarch64" { "aarch64" } else { "x64" };
            Some(format!("Qwitch_{version}_{suffix}.dmg"))
        }
        "windows" => Some(format!("Qwitch_{version}_x64-setup.exe")),
        _ => None,
    }
}

fn expected_asset_name(version: &str) -> Option<String> {
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "other"
    };
    expected_asset_name_for(version, os, std::env::consts::ARCH)
}

fn parse_release_tag_version(tag: &str) -> Result<(String, Version), String> {
    let ver_str = tag.trim().trim_start_matches(['v', 'V']).to_string();
    let parsed =
        Version::parse(&ver_str).map_err(|e| format!("ERR_UPDATE_VERSION_LATEST_INVALID|{e}"))?;
    Ok((ver_str, parsed))
}

fn current_os_tag() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "other"
    }
}

fn build_update_info_from_release(
    release: GithubRelease,
    current_version: &str,
    os: &str,
    arch: &str,
) -> Result<AppUpdateInfo, String> {
    let current = Version::parse(current_version)
        .map_err(|e| format!("ERR_UPDATE_VERSION_CURRENT_INVALID|{e}"))?;
    let (latest_version, latest) = parse_release_tag_version(&release.tag_name)?;

    let asset = pick_asset_for(&release.assets, os, arch);
    let checksums = find_checksums_asset(&release.assets);
    let (strategy, can_auto_install, hint) = strategy_hint();

    Ok(AppUpdateInfo {
        update_available: latest > current,
        current_version: current_version.to_string(),
        latest_version,
        release_url: release.html_url,
        release_notes: release.body.unwrap_or_default(),
        published_at: release.published_at,
        asset_name: asset.map(|a| a.name.clone()),
        asset_url: asset.map(|a| a.browser_download_url.clone()),
        asset_size: asset.map(|a| a.size).filter(|size| *size > 0),
        checksums_url: checksums.map(|a| a.browser_download_url.clone()),
        strategy,
        platform_label: platform_label().to_string(),
        platform_label_is_current: platform_label_is_current(),
        can_auto_install,
        hint,
    })
}

async fn fetch_release_via_api(client: &reqwest::Client) -> Result<AppUpdateInfo, String> {
    let response = client
        .get(LATEST_RELEASE_URL)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("ERR_UPDATE_CHECK_FAILED|{e}"))?;

    if !response.status().is_success() {
        return Err(format!(
            "ERR_UPDATE_CHECK_HTTP|{}",
            response.status().as_u16()
        ));
    }

    let release: GithubRelease = response
        .json()
        .await
        .map_err(|e| format!("ERR_UPDATE_RELEASE_PARSE_FAILED|{e}"))?;

    build_update_info_from_release(
        release,
        env!("CARGO_PKG_VERSION"),
        current_os_tag(),
        std::env::consts::ARCH,
    )
}

/// 校验「即将安装的更新」确实是从当前版本升级，而非降级/跨版本替换。
///
/// 背景：`download_and_install_update` 的 `asset_url` / `checksums_url` 由前端传入，
/// 而 `validate_official_repo_url` 只校验「属于本仓库」，因此任意历史 tag 的安装包
/// 都能通过 URL 校验，且其 SHA256SUMS.txt 同样能通过校验和验证 —— 即存在降级安装
/// （downgrade）面。此函数在真正执行安装前重新拉取 latest release 并要求：
///   1. 目标资产名与 latest release 中该平台的资产名逐字一致；
///   2. 目标资产 URL 与 latest release 中该资产的下载地址逐字一致；
///   3. checksums URL（若提供）与 latest release 的 SHA256SUMS.txt 地址一致；
///   4. latest 版本严格大于当前版本（禁止降级与同版本重装）。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn validate_update_target(
    latest: &AppUpdateInfo,
    current_version: &str,
    asset_name: &str,
    asset_url: &str,
    checksums_url: Option<&str>,
) -> Result<(), String> {
    let current = Version::parse(current_version)
        .map_err(|e| format!("ERR_UPDATE_VERSION_CURRENT_INVALID|{e}"))?;
    let latest_ver = Version::parse(&latest.latest_version)
        .map_err(|e| format!("ERR_UPDATE_VERSION_LATEST_INVALID|{e}"))?;

    if latest_ver <= current {
        return Err(format!(
            "ERR_UPDATE_DOWNGRADE_BLOCKED|{} → {}",
            latest.latest_version, current_version
        ));
    }

    let expected_name = latest
        .asset_name
        .as_deref()
        .ok_or_else(|| format!("ERR_UPDATE_NO_ASSET_FOR_PLATFORM|{}", latest.latest_version))?;
    if expected_name != asset_name {
        return Err(format!(
            "ERR_UPDATE_ASSET_MISMATCH|{asset_name} ≠ {expected_name}"
        ));
    }

    let expected_url = latest
        .asset_url
        .as_deref()
        .ok_or_else(|| "ERR_UPDATE_ASSET_URL_MISSING".to_string())?;
    if expected_url != asset_url {
        return Err("ERR_UPDATE_ASSET_URL_MISMATCH".into());
    }

    match (latest.checksums_url.as_deref(), checksums_url) {
        (Some(expected), Some(given)) if expected != given => {
            return Err("ERR_UPDATE_CHECKSUM_URL_MISMATCH".into());
        }
        (Some(_), None) => {
            return Err("ERR_UPDATE_CHECKSUM_MISSING".into());
        }
        (None, Some(_)) => {
            return Err("ERR_UPDATE_CHECKSUM_UNEXPECTED".into());
        }
        _ => {}
    }

    Ok(())
}

/// GitHub API 有匿名限流（共享出口 IP 很容易 403）。
/// 备用方案走 releases/latest 的 302 跳转获取版本号，再按发布命名规则拼接资产地址。
async fn fetch_release_via_redirect(client: &reqwest::Client) -> Result<AppUpdateInfo, String> {
    let latest_url = format!("https://github.com/{REPO}/releases/latest");
    let response = client
        .get(&latest_url)
        .send()
        .await
        .map_err(|e| format!("ERR_UPDATE_FALLBACK_CHECK_FAILED|{e}"))?;
    let status = response.status();
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| format!("ERR_UPDATE_FALLBACK_MISSING_LOCATION|{}", status.as_u16()))?;

    let release_url = validate_official_repo_url(location)?;
    if !release_url.path().contains("/releases/tag/") {
        return Err("ERR_UPDATE_FALLBACK_REDIRECT_BLOCKED".into());
    }
    let tag = release_url
        .path()
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string();
    if tag.is_empty() {
        return Err("ERR_UPDATE_FALLBACK_TAG_UNPARSED".into());
    }

    let (latest_version, latest) = parse_release_tag_version(&tag)?;
    let current_version = env!("CARGO_PKG_VERSION").to_string();
    let current = Version::parse(&current_version)
        .map_err(|e| format!("ERR_UPDATE_VERSION_CURRENT_INVALID|{e}"))?;
    let asset_name = expected_asset_name(&latest_version);
    let asset_url = asset_name
        .as_ref()
        .map(|name| format!("https://github.com/{REPO}/releases/download/{tag}/{name}"));
    let checksums_url = Some(format!(
        "https://github.com/{REPO}/releases/download/{tag}/{CHECKSUMS_ASSET_NAME}"
    ));
    let (strategy, can_auto_install, hint) = strategy_hint();

    Ok(AppUpdateInfo {
        update_available: latest > current,
        current_version,
        latest_version,
        release_url: release_url.to_string(),
        release_notes: String::new(),
        published_at: None,
        asset_name,
        asset_url,
        asset_size: None,
        checksums_url,
        strategy,
        platform_label: platform_label().to_string(),
        platform_label_is_current: platform_label_is_current(),
        can_auto_install,
        hint,
    })
}

/// 两条取版本路径都失败时的错误串：用 `|` 接嵌套码，前端词典才能本地化；
/// 旧实现用 `；` 拼接，前端会把整段当 code 查词典失败而显示裸码。
fn combine_update_check_errors(api_error: &str, fallback_error: &str) -> String {
    if api_error.starts_with("ERR_UPDATE_CHECK_FAILED|") {
        format!("{api_error} / {fallback_error}")
    } else {
        format!("ERR_UPDATE_CHECK_FAILED|{api_error} / {fallback_error}")
    }
}

#[tauri::command]
pub async fn check_app_update() -> Result<AppUpdateInfo, String> {
    let client = build_client(20)?;
    match fetch_release_via_api(&client).await {
        Ok(info) => Ok(info),
        Err(api_error) => {
            let fallback_client = build_client_no_redirect(20)?;
            fetch_release_via_redirect(&fallback_client)
                .await
                .map_err(|fallback_error| combine_update_check_errors(&api_error, &fallback_error))
        }
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn update_staging_dir(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("updates")
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
async fn fetch_expected_checksum(
    client: &reqwest::Client,
    checksums_url: &str,
    file_name: &str,
) -> Result<String, String> {
    let url = validate_official_repo_url(checksums_url)?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("ERR_UPDATE_CHECKSUM_DOWNLOAD_FAILED|{e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "ERR_UPDATE_CHECKSUM_DOWNLOAD_HTTP|{}",
            response.status().as_u16()
        ));
    }
    validate_github_url(response.url().as_str())?;
    const MAX_CHECKSUMS_BYTES: usize = 256 * 1024;
    let mut raw_checksums: Vec<u8> = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("ERR_UPDATE_CHECKSUM_READ_FAILED|{e}"))?;
        if raw_checksums.len() + chunk.len() > MAX_CHECKSUMS_BYTES {
            return Err("ERR_UPDATE_CHECKSUM_TOO_LARGE".into());
        }
        raw_checksums.extend_from_slice(&chunk);
    }
    let text = String::from_utf8(raw_checksums)
        .map_err(|e| format!("ERR_UPDATE_CHECKSUM_NOT_UTF8|{e}"))?;
    parse_checksum(&text, file_name).ok_or_else(|| "ERR_UPDATE_CHECKSUM_RECORD_MISSING".to_string())
}

#[cfg(target_os = "windows")]
fn hash_file_sha256_hex(path: &std::path::Path) -> Result<String, String> {
    use std::io::Read;
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("ERR_UPDATE_INSTALLER_READ_FAILED|{e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("ERR_UPDATE_INSTALLER_READ_FAILED|{e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// 清理上次自动更新遗留的临时安装包（兼容清理私有 updates 目录与旧版 %TEMP% 残留）。
///
/// 进程拉起安装器后会在 900ms 内退出，此时安装包仍被安装器占用，不能立即删除；
/// 下次更新时顺手清掉 24 小时前的残留，避免长期堆积 200 MiB 级文件。
#[cfg(target_os = "windows")]
fn clean_stale_update_files(staging_dir: &std::path::Path) {
    let now = std::time::SystemTime::now();
    for dir in [staging_dir, std::env::temp_dir().as_path()] {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !name.starts_with("qwitch-update-") {
                continue;
            }
            let stale = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|modified| now.duration_since(modified).ok())
                .is_some_and(|age| age.as_secs() > 24 * 60 * 60);
            if stale {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// Windows：下载官方安装包、校验 SHA256 后拉起安装程序，并退出 Qwitch 以便覆盖安装。
#[tauri::command]
pub async fn download_and_install_update(
    app: tauri::AppHandle,
    asset_url: String,
    asset_name: String,
    checksums_url: Option<String>,
) -> Result<String, String> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (&app, &asset_url, &asset_name, &checksums_url);
        Err("ERR_UPDATE_AUTO_INSTALL_UNSUPPORTED".into())
    }

    #[cfg(target_os = "windows")]
    {
        static UPDATE_IN_FLIGHT: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        struct InFlightGuard;
        impl Drop for InFlightGuard {
            fn drop(&mut self) {
                UPDATE_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
            }
        }
        if UPDATE_IN_FLIGHT
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_err()
        {
            return Err("ERR_UPDATE_ALREADY_DOWNLOADING".into());
        }
        let _in_flight_guard = InFlightGuard;

        let file_name = sanitize_asset_name(&asset_name)?;
        if !file_name.to_ascii_lowercase().ends_with(".exe") {
            return Err("ERR_UPDATE_ASSET_NOT_INSTALLER".into());
        }
        let checksums_url =
            checksums_url.ok_or_else(|| "ERR_UPDATE_SHA256SUMS_MISSING".to_string())?;

        let api_client = build_client(20)?;
        let client = build_download_client()?;
        let url = validate_official_repo_url(&asset_url)?;

        // 安装前重新确认「目标确实是当前最新版本」：阻断降级安装与跨版本替换。
        // API 调用使用专用客户端（download client 的重定向白名单不含 api.github.com）。
        let latest = match fetch_release_via_api(&api_client).await {
            Ok(info) => info,
            Err(api_err) => {
                let no_redirect_client = build_client_no_redirect(20)?;
                fetch_release_via_redirect(&no_redirect_client)
                    .await
                    .map_err(|redirect_err| {
                        format!("ERR_UPDATE_LATEST_UNCONFIRMED|{api_err} / {redirect_err}")
                    })?
            }
        };
        validate_update_target(
            &latest,
            env!("CARGO_PKG_VERSION"),
            &file_name,
            &asset_url,
            Some(&checksums_url),
        )?;

        // 先下载并解析期望 SHA256，再下载大安装包，避免缺失/异常校验和浪费带宽或留下落盘窗口。
        let expected_hex = fetch_expected_checksum(&client, &checksums_url, &file_name).await?;

        let mut response = client
            .get(url)
            .send()
            .await
            .map_err(|e| format!("ERR_UPDATE_INSTALLER_DOWNLOAD_FAILED|{e}"))?;
        if !response.status().is_success() {
            return Err(format!(
                "ERR_UPDATE_DOWNLOAD_HTTP|{}",
                response.status().as_u16()
            ));
        }
        if let Some(len) = response.content_length() {
            if len > MAX_DOWNLOAD_BYTES {
                return Err("ERR_UPDATE_SIZE_ABNORMAL".into());
            }
        }
        validate_github_url(response.url().as_str())?;

        // 临时安装包名做字符白名单净化：`file_name` 来自更新元数据，保留扩展名（安装器可能依赖），
        // 其余字符一律替换为 `_`；落盘到应用私有数据目录 `updates/` 并使用 create_new 避免共享 %TEMP% 覆盖。
        let safe_name: String = file_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let safe_name = if safe_name.trim_matches('.').is_empty() {
            "installer.exe".to_string()
        } else {
            safe_name
        };
        let data_dir =
            crate::platform::PlatformHost::qwitch_data_dir(&crate::platform::NativePlatformHost)
                .map_err(|e| format!("ERR_UPDATE_TEMP_WRITE_FAILED|{e}"))?;
        let staging_dir = update_staging_dir(&data_dir);
        tokio::fs::create_dir_all(&staging_dir)
            .await
            .map_err(|e| format!("ERR_UPDATE_TEMP_WRITE_FAILED|{e}"))?;
        let staging_dir_clean = staging_dir.clone();
        let _ =
            tokio::task::spawn_blocking(move || clean_stale_update_files(&staging_dir_clean)).await;
        let path = staging_dir.join(format!(
            "qwitch-update-{}-{safe_name}",
            uuid::Uuid::new_v4()
        ));

        use tokio::io::AsyncWriteExt;
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await
            .map_err(|e| format!("ERR_UPDATE_TEMP_WRITE_FAILED|{e}"))?;
        let mut hasher = Sha256::new();
        let mut total_bytes: u64 = 0;
        while let Some(chunk) = match response.chunk().await {
            Ok(c) => c,
            Err(e) => {
                drop(file);
                let _ = tokio::fs::remove_file(&path).await;
                return Err(format!("ERR_UPDATE_INSTALLER_READ_FAILED|{e}"));
            }
        } {
            total_bytes = total_bytes.saturating_add(chunk.len() as u64);
            if total_bytes > MAX_DOWNLOAD_BYTES {
                drop(file);
                let _ = tokio::fs::remove_file(&path).await;
                return Err("ERR_UPDATE_SIZE_ABNORMAL".into());
            }
            hasher.update(&chunk);
            if let Err(e) = file.write_all(&chunk).await {
                drop(file);
                let _ = tokio::fs::remove_file(&path).await;
                return Err(format!("ERR_UPDATE_TEMP_WRITE_FAILED|{e}"));
            }
        }
        if let Err(e) = file.flush().await {
            drop(file);
            let _ = tokio::fs::remove_file(&path).await;
            return Err(format!("ERR_UPDATE_TEMP_WRITE_FAILED|{e}"));
        }
        drop(file);

        let actual_hex = hex::encode(hasher.finalize());
        if !actual_hex.eq_ignore_ascii_case(&expected_hex) {
            let _ = tokio::fs::remove_file(&path).await;
            return Err("ERR_UPDATE_SHA256_MISMATCH".into());
        }
        // 启动前从落盘文件再核验一次 SHA256，缩窄写入与拉起之间的 TOCTOU 窗口。
        let path_verify = path.clone();
        let disk_hex = tokio::task::spawn_blocking(move || hash_file_sha256_hex(&path_verify))
            .await
            .map_err(|e| format!("ERR_UPDATE_INSTALLER_READ_FAILED|{e}"))??;
        if !disk_hex.eq_ignore_ascii_case(&expected_hex) {
            let _ = tokio::fs::remove_file(&path).await;
            return Err("ERR_UPDATE_SHA256_MISMATCH".into());
        }

        let spawn_result = tokio::process::Command::new(&path).spawn();
        if let Err(e) = spawn_result {
            if e.raw_os_error() == Some(740) {
                // ERROR_ELEVATION_REQUIRED: 在阻塞线程池调用 Win32 ShellExecuteW("runas") 提权，
                // 避免在 Tokio worker 线程阻塞以及避免 cmd /C start 的路径元字符拆分。
                let path_elev = path.clone();
                let elev_res =
                    tokio::task::spawn_blocking(move || launch_windows_elevated(&path_elev)).await;
                match elev_res {
                    Ok(Ok(())) => {}
                    Ok(Err(e2)) => {
                        let _ = tokio::fs::remove_file(&path).await;
                        return Err(format!("ERR_UPDATE_ELEVATED_LAUNCH_FAILED|{e2}"));
                    }
                    Err(e2) => {
                        let _ = tokio::fs::remove_file(&path).await;
                        return Err(format!("ERR_UPDATE_ELEVATED_LAUNCH_FAILED|{e2}"));
                    }
                }
            } else {
                let _ = tokio::fs::remove_file(&path).await;
                return Err(format!("ERR_UPDATE_INSTALLER_LAUNCH_FAILED|{e}"));
            }
        }

        let app_exit = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(900)).await;
            app_exit.exit(0);
        });

        Ok("OK_UPDATE_INSTALL_STARTED".to_string())
    }
}

#[cfg(target_os = "windows")]
fn launch_windows_elevated(path: &std::path::Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut core::ffi::c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }
    let op: Vec<u16> = "runas\0".encode_utf16().collect();
    let file: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SW_SHOWNORMAL = 1; 返回值 > 32 表示成功
    let rc = unsafe {
        ShellExecuteW(
            core::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            core::ptr::null(),
            core::ptr::null(),
            1,
        )
    };
    if rc <= 32 {
        return Err(format!("ShellExecuteW failed with code {rc}"));
    }
    Ok(())
}

/// macOS：用系统默认浏览器打开架构对应的 DMG 或 Release 页面。
#[tauri::command]
pub async fn open_update_url(url: String) -> Result<(), String> {
    let parsed = validate_official_repo_url(&url)?;
    #[cfg(target_os = "macos")]
    {
        tokio::process::Command::new("open")
            .arg(parsed.as_str())
            .spawn()
            .map_err(|e| format!("ERR_UPDATE_OPEN_DOWNLOAD_PAGE_FAILED|{e}"))?;
    }
    #[cfg(target_os = "windows")]
    {
        tokio::process::Command::new("explorer")
            .arg(parsed.as_str())
            .spawn()
            .map_err(|e| format!("ERR_UPDATE_OPEN_DOWNLOAD_PAGE_FAILED|{e}"))?;
    }
    #[cfg(target_os = "linux")]
    {
        tokio::process::Command::new("xdg-open")
            .arg(parsed.as_str())
            .spawn()
            .map_err(|e| format!("ERR_UPDATE_OPEN_DOWNLOAD_PAGE_FAILED|{e}"))?;
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        return Err("ERR_UPDATE_DOWNLOAD_PAGE_UNSUPPORTED".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> GithubAsset {
        GithubAsset {
            name: name.to_string(),
            browser_download_url: format!("https://github.com/x/y/releases/download/v1/{name}"),
            size: 1024,
        }
    }

    #[test]
    fn combined_update_check_error_keeps_nested_codes_localizable() {
        let msg = combine_update_check_errors(
            "ERR_UPDATE_CHECK_FAILED|rate limited",
            "ERR_UPDATE_URL_NOT_ALLOWED",
        );
        assert_eq!(
            msg,
            "ERR_UPDATE_CHECK_FAILED|rate limited / ERR_UPDATE_URL_NOT_ALLOWED"
        );
        let msg =
            combine_update_check_errors("ERR_UPDATE_URL_NOT_ALLOWED", "ERR_UPDATE_URL_NOT_ALLOWED");
        assert_eq!(
            msg,
            "ERR_UPDATE_CHECK_FAILED|ERR_UPDATE_URL_NOT_ALLOWED / ERR_UPDATE_URL_NOT_ALLOWED"
        );
        assert!(!msg.contains("；"));
    }

    #[test]
    fn update_asset_selection_is_arch_specific() {
        let assets = vec![
            asset("Qwitch_0.2.1_aarch64.dmg"),
            asset("Qwitch_0.2.1_x64.dmg"),
            asset("Qwitch_0.2.1_x64-setup.exe"),
            asset("SHA256SUMS.txt"),
        ];
        assert_eq!(
            pick_asset_for(&assets, "macos", "aarch64").map(|a| a.name.as_str()),
            Some("Qwitch_0.2.1_aarch64.dmg")
        );
        assert_eq!(
            pick_asset_for(&assets, "macos", "x86_64").map(|a| a.name.as_str()),
            Some("Qwitch_0.2.1_x64.dmg")
        );
        assert_eq!(
            pick_asset_for(&assets, "windows", "x86_64").map(|a| a.name.as_str()),
            Some("Qwitch_0.2.1_x64-setup.exe")
        );
        assert!(find_checksums_asset(&assets).is_some());

        assert_eq!(
            expected_asset_name_for("0.2.1", "macos", "aarch64").as_deref(),
            Some("Qwitch_0.2.1_aarch64.dmg")
        );
        assert_eq!(
            expected_asset_name_for("0.2.1", "macos", "x86_64").as_deref(),
            Some("Qwitch_0.2.1_x64.dmg")
        );
        assert_eq!(
            expected_asset_name_for("0.2.1", "windows", "x86_64").as_deref(),
            Some("Qwitch_0.2.1_x64-setup.exe")
        );
    }

    #[test]
    fn checksum_parser_matches_file_name_only() {
        let h1 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let h2 = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
        let text = format!(
            "\
{h1}  Qwitch_0.2.1_x64-setup.exe
{h2}  *Qwitch_0.2.1_aarch64.dmg
short123  Qwitch_0.2.1_short.dmg
zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz  Qwitch_0.2.1_badhex.dmg
"
        );
        assert_eq!(
            parse_checksum(&text, "Qwitch_0.2.1_x64-setup.exe").as_deref(),
            Some(h1)
        );
        assert_eq!(
            parse_checksum(&text, "Qwitch_0.2.1_aarch64.dmg").as_deref(),
            Some(h2)
        );
        assert!(parse_checksum(&text, "Qwitch_0.2.1_short.dmg").is_none());
        assert!(parse_checksum(&text, "Qwitch_0.2.1_badhex.dmg").is_none());
        assert!(parse_checksum(&text, "Qwitch_0.2.0_x64.dmg").is_none());
    }

    fn sample_latest(version: &str) -> AppUpdateInfo {
        AppUpdateInfo {
            update_available: true,
            current_version: "0.3.0".to_string(),
            latest_version: version.to_string(),
            release_url: "https://github.com/LuckyOneTwoThree/Qwitch/releases".to_string(),
            release_notes: String::new(),
            published_at: None,
            asset_name: Some("Qwitch_0.4.0_x64-setup.exe".to_string()),
            asset_url: Some(
                "https://github.com/LuckyOneTwoThree/Qwitch/releases/download/v0.4.0/Qwitch_0.4.0_x64-setup.exe"
                    .to_string(),
            ),
            asset_size: Some(1024),
            checksums_url: Some(
                "https://github.com/LuckyOneTwoThree/Qwitch/releases/download/v0.4.0/SHA256SUMS.txt"
                    .to_string(),
            ),
            strategy: "auto_install".to_string(),
            platform_label: "Windows".to_string(),
            platform_label_is_current: false,
            can_auto_install: true,
            hint: String::new(),
        }
    }

    #[test]
    fn update_target_rejects_downgrade_and_same_version() {
        let latest = sample_latest("0.4.0");
        let name = "Qwitch_0.4.0_x64-setup.exe";
        let url = latest.asset_url.as_deref().unwrap();
        let ck = latest.checksums_url.as_deref();

        // 正常升级：通过
        assert!(validate_update_target(&latest, "0.3.0", name, url, ck).is_ok());

        // 降级：拒绝（这是 anti-rollback 的核心目标）
        assert!(validate_update_target(&latest, "0.5.0", name, url, ck).is_err());

        // 同版本重装：拒绝
        assert!(validate_update_target(&latest, "0.4.0", name, url, ck).is_err());
    }

    #[test]
    fn update_target_rejects_asset_and_checksum_mismatch() {
        let latest = sample_latest("0.4.0");
        let name = "Qwitch_0.4.0_x64-setup.exe";
        let url = latest.asset_url.as_deref().unwrap();
        let ck = latest.checksums_url.as_deref();

        // 资产名不一致（例如指向旧版本安装包）
        assert!(
            validate_update_target(&latest, "0.3.0", "Qwitch_0.1.0_x64-setup.exe", url, ck)
                .is_err()
        );
        // 下载地址不一致
        assert!(validate_update_target(
            &latest,
            "0.3.0",
            name,
            "https://github.com/LuckyOneTwoThree/Qwitch/releases/download/v0.1.0/Qwitch_0.4.0_x64-setup.exe",
            ck
        )
        .is_err());
        // 校验和地址不一致
        assert!(validate_update_target(
            &latest,
            "0.3.0",
            name,
            url,
            Some("https://github.com/LuckyOneTwoThree/Qwitch/releases/download/v0.1.0/SHA256SUMS.txt")
        )
        .is_err());
        // 请求未提供校验和
        assert!(validate_update_target(&latest, "0.3.0", name, url, None).is_err());
    }

    #[test]
    fn update_url_allowlist_rejects_non_github_and_http() {
        assert!(validate_github_url(
            "https://github.com/LuckyOneTwoThree/Qwitch/releases/download/v0.2.1/a.dmg"
        )
        .is_ok());
        assert!(validate_github_url(
            "https://objects.githubusercontent.com/github-production-release-asset-123/a.exe"
        )
        .is_ok());
        assert!(
            validate_github_url("https://raw.githubusercontent.com/evil/repo/main/a.exe").is_err()
        );
        assert!(validate_official_repo_url(
            "https://github.com/LuckyOneTwoThree/Qwitch/releases/download/v0.2.4/a.dmg"
        )
        .is_ok());
        assert!(validate_official_repo_url("https://objects.githubusercontent.com/x").is_err());
        assert!(
            validate_github_url("https://github.com/evil/repo/releases/download/v1/a.exe").is_err()
        );
        assert!(validate_github_url("http://github.com/LuckyOneTwoThree/Qwitch/x").is_err());
        assert!(validate_github_url("https://example.com/x").is_err());
        assert!(validate_github_url("https://evilgithub.com/x").is_err());
        assert!(sanitize_asset_name("../evil.exe").is_err());
        assert!(sanitize_asset_name("Qwitch_0.2.1_x64-setup.exe").is_ok());
    }

    #[test]
    fn release_api_parses_v_prefixed_tags_and_preserves_metadata() {
        for tag in ["v0.2.4", "V0.2.4"] {
            let release = GithubRelease {
                tag_name: tag.to_string(),
                body: Some("## Release Notes\n- Bug fixes".to_string()),
                html_url: format!("https://github.com/{REPO}/releases/tag/{tag}"),
                published_at: Some("2026-11-20T01:00:00Z".to_string()),
                assets: vec![
                    GithubAsset {
                        name: "Qwitch_0.2.4_aarch64.dmg".to_string(),
                        browser_download_url: format!(
                            "https://github.com/{REPO}/releases/download/{tag}/Qwitch_0.2.4_aarch64.dmg"
                        ),
                        size: 12_345_678,
                    },
                    asset("SHA256SUMS.txt"),
                ],
            };
            let info = build_update_info_from_release(release, "0.2.3", "macos", "aarch64")
                .expect("api release parse");
            assert!(info.update_available);
            assert_eq!(info.latest_version, "0.2.4");
            assert_eq!(info.release_notes, "## Release Notes\n- Bug fixes");
            assert_eq!(info.published_at.as_deref(), Some("2026-11-20T01:00:00Z"));
            assert_eq!(info.asset_size, Some(12_345_678));
            assert_eq!(info.asset_name.as_deref(), Some("Qwitch_0.2.4_aarch64.dmg"));
            assert!(info.checksums_url.is_some());
        }
    }

    #[test]
    fn official_repo_url_and_missing_checksums_metadata() {
        assert!(validate_official_repo_url(
            "https://github.com/LuckyOneTwoThree/Qwitch/releases/latest"
        )
        .is_ok());
        assert!(validate_official_repo_url(
            "http://github.com/LuckyOneTwoThree/Qwitch/releases/latest"
        )
        .is_err());
        assert!(validate_official_repo_url("https://example.com/Qwitch/releases").is_err());
        assert!(
            validate_official_repo_url("https://github.com/OtherUser/Qwitch/releases/latest")
                .is_err()
        );

        let release_no_sum = GithubRelease {
            tag_name: "v0.3.0".to_string(),
            body: None,
            html_url: format!("https://github.com/{REPO}/releases/tag/v0.3.0"),
            published_at: None,
            assets: vec![GithubAsset {
                name: "Qwitch_0.3.0_x64-setup.exe".to_string(),
                browser_download_url: format!(
                    "https://github.com/{REPO}/releases/download/v0.3.0/Qwitch_0.3.0_x64-setup.exe"
                ),
                size: 1024,
            }],
        };
        let info = build_update_info_from_release(release_no_sum, "0.2.3", "windows", "x86_64")
            .expect("parse release without checksums");
        assert!(info.update_available);
        assert!(info.checksums_url.is_none());
        let expected_can_auto_install = cfg!(target_os = "windows");
        assert_eq!(info.can_auto_install, expected_can_auto_install);
    }

    #[test]
    fn update_staging_dir_lives_inside_private_data_dir() {
        let data_dir = std::path::Path::new("/tmp/qwitch-data");
        assert_eq!(update_staging_dir(data_dir), data_dir.join("updates"));
    }
}
