use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::adapter::{
    claude_sub::ClaudeSubAdapter, codearts::CodeArtsAdapter, codex_sub::CodexSubAdapter,
    doubaowork::DoubaoWorkAdapter, github_copilot::GithubCopilotAdapter,
    lobsterai::LobsterAiAdapter, minimax::MiniMaxAdapter, qoder::QoderAdapter, trae::TraeAdapter,
    workbuddy::WorkBuddyAdapter, AdapterError, ToolAdapter,
};
use crate::domain::UnifiedErrorCode;
use crate::platform::PlatformHost;
use crate::providers::workbuddy::edition::WorkBuddyEdition;
use crate::scheduler::AntiRiskScheduler;
use crate::storage::QwitchDatabase;

use super::{is_migration_frozen, is_valid_oauth_uid, record_import_quota_check, AppState};

const POPUP_REDIRECT_JS: &str = r#"
(function() {
  if (window.__qwitchPopupInjected) return;
  window.__qwitchPopupInjected = true;
  window.open = function(url) {
    if (typeof url === 'string' && url && url !== 'about:blank') {
      window.location.href = url;
      return window;
    }
    return {
      closed: false,
      close: function() {},
      focus: function() {},
      location: {
        set href(u) { if (typeof u === 'string' && u) window.location.href = u; },
        get href() { return window.location.href; },
        replace: function(u) { if (typeof u === 'string' && u) window.location.replace(u); },
        assign: function(u) { if (typeof u === 'string' && u) window.location.assign(u); }
      }
    };
  };
  document.addEventListener('click', function(e) {
    const a = e.target && e.target.closest ? e.target.closest('a[target="_blank"]') : null;
    if (a && a.href && /^https?:\/\//i.test(a.href)) {
      e.preventDefault();
      window.location.href = a.href;
    }
  }, true);
})();
"#;

#[cfg(target_os = "windows")]
const OAUTH_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
#[cfg(not(target_os = "windows"))]
const OAUTH_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

fn allowed_oauth_hosts(tool_id: &str) -> &'static [&'static str] {
    match tool_id {
        "trae_cn" => &[
            "trae.cn",
            "mchost.guru",
            "douyin.com",
            "bytedance.com",
            "snssdk.com",
            "volcengine.com",
            "bytegoofy.com",
            "bytetos.com",
            "byteimg.com",
            "zijieapi.com",
            "yhgfb-cn-static.com",
            "doubao.com",
            "doubaocdn.com",
            "feishu.cn",
            "larkoffice.com",
            "weixin.qq.com",
            "wx.qq.com",
            "qq.com",
            "github.com",
            "apple.com",
            "microsoftonline.com",
            "okta.com",
        ],
        "workbuddy" => &[
            "copilot.tencent.com",
            "workbuddy.cn",
            "tencent.com",
            "qcloud.com",
            "qq.com",
            "weixin.qq.com",
            "wx.qq.com",
            "work.weixin.qq.com",
            "wechat.com",
            "microsoftonline.com",
            "okta.com",
        ],
        "workbuddy_ai" => &[
            "workbuddy.ai",
            "codebuddy.ai",
            "tencent.com",
            "tencentid.com",
            "qcloud.com",
            "gtimg.com",
            "qq.com",
            "weixin.qq.com",
            "work.weixin.qq.com",
            // 国际版登录页的社交登录由 Keycloak iframe 触发整页跳转到第三方 IdP，
            // 仅放行需要发生顶层导航的登录域；资源域（githubassets/gstatic 等）
            // 不需要出现在顶层导航白名单里，避免把用户内容域暴露给 OAuth 弹窗。
            "github.com",
            "google.com",
            "apple.com",
            "x.com",
            "twitter.com",
        ],
        "qoder_cn" => &[
            "qoder.cn",
            "qoder.com.cn",
            "aliyun.com",
            "alibabacloud.com",
            "alipay.com",
            "dingtalk.com",
            "taobao.com",
            "alibaba.com",
            "github.com",
            "google.com",
            "microsoftonline.com",
            "okta.com",
        ],
        "minimax_code_cn" => &[
            "minimax.cn",
            "minimaxi.com",
            "xaminim.com",
            // 登录页资源与滑块验证码 iframe（腾讯 TCaptcha 及其 CDN）
            "hailuoai.com",
            "hailuo.ai",
            "qcloud.com",
            "gtimg.com",
            "tencentcs.com",
            "tencentrio.com",
            "qq.com",
            "github.com",
            "google.com",
            "microsoftonline.com",
            "apple.com",
            "weixin.qq.com",
        ],
        "lobsterai" => &[
            "youdao.com",
            "163.com",
            "netease.com",
            "126.com",
            "126.net",
            "127.net",
            "ydstatic.com",
            "weixin.qq.com",
            "wx.qq.com",
            "qq.com",
            "apple.com",
            "github.com",
            "microsoftonline.com",
        ],
        "doubaowork" => &[
            "doubao.com",
            "doubaocdn.com",
            "douyin.com",
            "bytedance.com",
            "bytegoofy.com",
            "bytetos.com",
            "byteimg.com",
            "snssdk.com",
            "feishu.cn",
            "larkoffice.com",
            "volcengine.com",
            "yhgfb-cn-static.com",
            "zijieapi.com",
            "qq.com",
            "weixin.qq.com",
            "wx.qq.com",
            "apple.com",
        ],
        "codearts" => &[
            "huaweicloud.com",
            "myhuaweicloud.com",
            "myhuaweicloud.cn",
            "hwclouds-dns.com",
            "hc-cdn.com",
            "huawei.com",
            "weixin.qq.com",
            "wx.qq.com",
            "qq.com",
        ],
        "codex_sub" => &[
            "openai.com",
            "chatgpt.com",
            "auth0.com",
            "google.com",
            "gstatic.com",
            "googleapis.com",
            "microsoftonline.com",
            "microsoft.com",
            "live.com",
            "msauth.net",
            "msftauth.net",
            "apple.com",
            "github.com",
            "okta.com",
            "arkoselabs.com",
            "cloudflare.com",
            "challenges.cloudflare.com",
            "hcaptcha.com",
        ],
        "github_copilot" => &[
            "github.com",
            "githubassets.com",
            "githubusercontent.com",
            "microsoftonline.com",
            "okta.com",
            "duosecurity.com",
        ],
        "claude_sub" => &[
            "claude.ai",
            "claude.com",
            "anthropic.com",
            "google.com",
            "gstatic.com",
            "googleapis.com",
            "apple.com",
            "cloudflare.com",
            "challenges.cloudflare.com",
            "okta.com",
            "microsoftonline.com",
        ],
        _ => &[],
    }
}

fn is_allowed_oauth_url(url: &tauri::Url, allowed_hosts: &[&str]) -> bool {
    if url.as_str() == "about:blank" {
        return true;
    }
    if url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    allowed_hosts
        .iter()
        .any(|base| host == *base || host.ends_with(&format!(".{base}")))
}

#[allow(clippy::too_many_arguments)]
async fn persist_oauth_envelope(
    app: &AppHandle,
    db: &Arc<QwitchDatabase>,
    host: &Arc<dyn PlatformHost>,
    master_key: &[u8; 32],
    adapter: &Arc<dyn ToolAdapter>,
    scheduler: &Arc<AntiRiskScheduler>,
    flow_seq: &Arc<AtomicU64>,
    flow_id: u64,
    win_label: &str,
    tool_id: &str,
    label: &str,
    target_account_id: Option<&str>,
    envelope: crate::domain::CredentialEnvelope,
) {
    let close_window = || {
        if flow_seq.load(Ordering::SeqCst) == flow_id {
            if let Some(win) = app.get_webview_window(win_label) {
                let _ = win.close();
            }
        }
    };

    if flow_seq.load(Ordering::SeqCst) != flow_id {
        return;
    }

    if envelope.tool_id != tool_id {
        let _ = app.emit(
            "qwitch://oauth-error",
            format!(
                "ERR_OAUTH_TOOL_MISMATCH|expected={tool_id};actual={}",
                envelope.tool_id
            ),
        );
        close_window();
        return;
    }

    if !is_valid_oauth_uid(&envelope.uid) {
        let _ = app.emit("qwitch://oauth-error", "ERR_OAUTH_INVALID_UID");
        close_window();
        return;
    }

    let mut matched_local = false;
    let envelope_to_save = if tool_id == "codearts" {
        envelope
    } else {
        match adapter.import_from_local(host.as_ref()).await {
            Ok(local_env) if !local_env.uid.trim().is_empty() && local_env.uid == envelope.uid => {
                matched_local = true;
                local_env.merge_from(&envelope)
            }
            _ => envelope,
        }
    };

    if flow_seq.load(Ordering::SeqCst) != flow_id {
        return;
    }

    // 换机交接冻结期间禁止写回新凭据（与备份导出/导入的凭据冻结策略一致）。
    if is_migration_frozen(db) {
        let _ = app.emit("qwitch://oauth-error", "ERR_MIGRATION_FROZEN");
        close_window();
        return;
    }
    let save_res = if let Some(acc_id) = target_account_id {
        let label_override = (!label.is_empty()).then_some(label);
        db.bind_account_credential(master_key, acc_id, label_override, &envelope_to_save)
    } else {
        db.upsert_account(
            master_key,
            (!label.is_empty()).then_some(label),
            &envelope_to_save,
        )
    };
    match save_res {
        Ok(summary) => {
            if matched_local {
                let _ = db.set_active_on_client(tool_id, &summary.id);
            }
            let cred_for_quota = db
                .get_account_credential(master_key, &summary.id)
                .map(|(_, env)| env)
                .unwrap_or(envelope_to_save);
            let log_msg = if target_account_id.is_some() {
                format!(
                    "通过内置授权补充/更新 {} ({})",
                    summary.label, summary.uid_masked
                )
            } else {
                format!(
                    "通过内置授权导入 {} ({})",
                    summary.label, summary.uid_masked
                )
            };
            let _ = db.append_action_log_keyed(
                Some(&summary.id),
                tool_id,
                "import",
                "success",
                None,
                &log_msg,
                Some(if target_account_id.is_some() {
                    "log.msg.import.oauthCredentialUpdated"
                } else {
                    "log.msg.import.oauthImported"
                }),
                Some(&crate::storage::log_params(&[
                    ("label", &summary.label),
                    ("uid", &summary.uid_masked),
                ])),
            );
            let _ = app.emit("qwitch://account-updated", &summary.id);
            let _ = app.emit("qwitch://logs-updated", ());
            close_window();

            if summary.has_api_token && adapter.manifest().capabilities.supports_quota_query {
                let app_bg = app.clone();
                let db_bg = Arc::clone(db);
                let key_bg = *master_key;
                let adapter_bg = Arc::clone(adapter);
                let scheduler_bg = Arc::clone(scheduler);
                let gateway_bg = Arc::clone(&app.state::<AppState>().gateway);
                tauri::async_runtime::spawn(async move {
                    let _guard = scheduler_bg.acquire_tool_guard(&summary.tool_id).await;
                    record_import_quota_check(
                        &db_bg,
                        &key_bg,
                        &adapter_bg,
                        &summary,
                        &cred_for_quota,
                        &gateway_bg,
                    )
                    .await;
                    let _ = app_bg.emit("qwitch://account-updated", &summary.id);
                    let _ = app_bg.emit("qwitch://logs-updated", ());
                });
            }
        }
        Err(e) => {
            let _ = app.emit("qwitch://oauth-error", format!("ERR_OAUTH_SAVE_FAILED|{e}"));
            close_window();
        }
    }
}

const LOBSTER_CALLBACK_PORT: u16 = 47821;
const LOBSTER_CALLBACK_PATH: &str = "/auth/callback";
const LOBSTER_CALLBACK_URI: &str = "http://127.0.0.1:47821/auth/callback";

/// 识别并校验 LobsterAI 内置授权回调地址（本地回环回调与 `lobsterai://auth/callback`）。
/// 返回 `None` 表示非回调导航，继续按官方 HTTPS 白名单放行。
pub(crate) fn parse_lobster_callback_url(
    nav_url: &tauri::Url,
    expected_nonce: &str,
) -> Option<Result<String, &'static str>> {
    let is_loopback = nav_url.scheme() == "http"
        && nav_url.host_str() == Some("127.0.0.1")
        && nav_url.port() == Some(LOBSTER_CALLBACK_PORT)
        && nav_url.path() == LOBSTER_CALLBACK_PATH;
    let is_deeplink = nav_url.scheme() == "lobsterai"
        && nav_url.host_str() == Some("auth")
        && nav_url.path() == "/callback";

    if !is_loopback && !is_deeplink {
        return None;
    }

    let find_param = |key: &str| -> Option<String> {
        nav_url
            .query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };

    if find_param("state").as_deref() != Some(expected_nonce) {
        return Some(Err("ERR_OAUTH_STATE_MISMATCH"));
    }

    match find_param("code") {
        Some(code) => Some(Ok(code)),
        None => Some(Err("ERR_OAUTH_AUTHCODE_MISSING")),
    }
}

fn close_existing_oauth_windows(app: &AppHandle) {
    for (existing_label, existing_win) in app.webview_windows() {
        if existing_label == "oauth-login" || existing_label.starts_with("oauth-login-") {
            let _ = existing_win.close();
        }
    }
}

#[tauri::command]
pub async fn start_webview_oauth(
    app: AppHandle,
    state: State<'_, AppState>,
    tool_id: String,
    label: String,
    target_account_id: Option<String>,
) -> Result<(), String> {
    let flow_id = state.oauth_flow_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let flow_nonce = uuid::Uuid::new_v4().to_string();
    let win_label = format!("oauth-login-{flow_id}");

    close_existing_oauth_windows(&app);

    enum OAuthMode {
        TraeCallback {
            flow: crate::adapter::trae::TraeOAuthFlow,
            listener: tokio::net::TcpListener,
            handled: Arc<std::sync::atomic::AtomicBool>,
        },
        LobsterAiCallback,
        DoubaoCookiePoll,
        WorkBuddyPoll {
            state_token: String,
            edition: WorkBuddyEdition,
        },
        QoderPkcePoll {
            nonce: String,
            verifier: String,
            machine_id: String,
        },
        MiniMaxDevicePoll {
            auth: crate::adapter::minimax::MiniMaxDeviceAuth,
        },
        CodeArtsCallback {
            flow: crate::adapter::codearts::CodeArtsOAuthFlow,
        },
        CodexCallback {
            flow: crate::adapter::codex_sub::CodexOAuthFlow,
        },
        CopilotDevicePoll {
            auth: crate::adapter::github_copilot::CopilotDeviceAuth,
        },
        ClaudeCliAuth {
            session: crate::adapter::claude_sub::ClaudeCliOAuthSession,
        },
    }

    let (login_url, mode) = match tool_id.as_str() {
        "trae_cn" => {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .map_err(|e| format!("ERR_OAUTH_TRAE_CALLBACK_LISTEN_FAILED|{e}"))?;
            let callback_port = listener
                .local_addr()
                .map_err(|e| format!("ERR_OAUTH_TRAE_CALLBACK_PORT_FAILED|{e}"))?
                .port();
            let flow = TraeAdapter::create_oauth_flow(callback_port).map_err(|e| format!("{e}"))?;
            (
                flow.auth_url.clone(),
                OAuthMode::TraeCallback {
                    flow,
                    listener,
                    handled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                },
            )
        }
        "lobsterai" => {
            let auth_url =
                LobsterAiAdapter::build_oauth_login_url(LOBSTER_CALLBACK_URI, &flow_nonce)
                    .map_err(|e| format!("{e}"))?;
            (auth_url, OAuthMode::LobsterAiCallback)
        }
        "doubaowork" => (
            "https://www.doubao.com/chat/".to_string(),
            OAuthMode::DoubaoCookiePoll,
        ),
        "workbuddy" | "workbuddy_ai" => {
            let edition = if tool_id == "workbuddy_ai" {
                WorkBuddyEdition::AI
            } else {
                WorkBuddyEdition::CN
            };
            let (state_token, auth_url) =
                WorkBuddyAdapter::create_oauth_session_for(edition).await?;
            (
                auth_url,
                OAuthMode::WorkBuddyPoll {
                    state_token,
                    edition,
                },
            )
        }
        "qoder_cn" => {
            let (auth_url, nonce, verifier, machine_id) =
                QoderAdapter::create_pkce_device_flow(state.host.as_ref());
            (
                auth_url,
                OAuthMode::QoderPkcePoll {
                    nonce,
                    verifier,
                    machine_id,
                },
            )
        }
        "minimax_code_cn" => {
            let auth = MiniMaxAdapter::create_device_authorization()
                .await
                .map_err(|e| format!("{e}"))?;
            let auth_url = auth.login_url().to_string();
            (auth_url, OAuthMode::MiniMaxDevicePoll { auth })
        }
        "codearts" => {
            let flow = CodeArtsAdapter::create_oauth_flow().map_err(|e| format!("{e}"))?;
            let auth_url = flow.auth_url.clone();
            (auth_url, OAuthMode::CodeArtsCallback { flow })
        }
        "codex_sub" => {
            let port = crate::adapter::codex_sub::CODEX_CALLBACK_PORT;
            let flow = CodexSubAdapter::create_oauth_flow(port).map_err(|e| format!("{e}"))?;
            (flow.auth_url.clone(), OAuthMode::CodexCallback { flow })
        }
        "github_copilot" => {
            let auth = GithubCopilotAdapter::create_device_authorization()
                .await
                .map_err(|e| format!("{e}"))?;
            let auth_url = auth.verification_uri.clone();
            (auth_url, OAuthMode::CopilotDevicePoll { auth })
        }
        "claude_sub" => {
            let session = ClaudeSubAdapter::start_cli_oauth_login()
                .await
                .map_err(|e| format!("{e}"))?;
            let auth_url = session.auth_url.clone();
            (auth_url, OAuthMode::ClaudeCliAuth { session })
        }
        _ => return Err(format!("ERR_OAUTH_WEBVIEW_UNSUPPORTED|{tool_id}")),
    };

    let allowed_hosts = allowed_oauth_hosts(&tool_id);
    let parsed_url: tauri::Url = login_url
        .parse()
        .map_err(|e| format!("ERR_OAUTH_URL_PARSE_FAILED|{e}"))?;
    if !is_allowed_oauth_url(&parsed_url, allowed_hosts) {
        return Err(format!("ERR_OAUTH_URL_NOT_ALLOWED|{parsed_url}"));
    }

    let adapter = super::tool_adapter(&state, &tool_id)
        .ok_or_else(|| format!("ERR_ADAPTER_NOT_REGISTERED|{tool_id}"))?;

    let db = Arc::clone(&state.db);
    let host_arc = Arc::clone(&state.host);
    let scheduler_arc = Arc::clone(&state.scheduler);
    let master_key = state.master_key;
    let flow_seq = Arc::clone(&state.oauth_flow_seq);
    let app_handle = app.clone();
    let tool_id_owned = tool_id.clone();
    let label_owned = label.trim().to_string();
    let target_id_owned = target_account_id.filter(|s| !s.trim().is_empty());

    let app_for_popup = app.clone();
    let win_label_popup = win_label.clone();
    let init_js: String = match &mode {
        OAuthMode::TraeCallback { .. }
        | OAuthMode::LobsterAiCallback
        | OAuthMode::WorkBuddyPoll { .. }
        | OAuthMode::QoderPkcePoll { .. } => POPUP_REDIRECT_JS.to_string(),
        OAuthMode::CopilotDevicePoll { auth } => {
            let code_json =
                serde_json::to_string(&auth.user_code).unwrap_or_else(|_| "\"\"".into());
            format!(
                r#"(function() {{
  if (window.__qwitchCopilotPill) return;
  window.__qwitchCopilotPill = true;
  var code = {code_json};
  function mount() {{
    if (!document.body || document.getElementById('qwitch-copilot-code-pill')) return;
    var el = document.createElement('div');
    el.id = 'qwitch-copilot-code-pill';
    el.style.cssText = 'position:fixed;top:14px;right:14px;z-index:2147483647;background:#0f172a;color:#f8fafc;border:1px solid rgba(148,163,184,0.35);border-radius:12px;padding:10px 14px;font-family:-apple-system,BlinkMacSystemFont,Segoe UI,sans-serif;font-size:12px;box-shadow:0 10px 25px rgba(0,0,0,0.35);display:flex;align-items:center;gap:10px;';
    var label = document.createElement('span');
    label.textContent = 'Device Code: ';
    label.style.opacity = '0.75';
    var strong = document.createElement('strong');
    strong.textContent = code;
    strong.style.cssText = 'font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:14px;letter-spacing:0.08em;color:#38bdf8;';
    var btn = document.createElement('button');
    btn.textContent = 'Copy';
    btn.style.cssText = 'background:#0284c7;color:#fff;border:none;border-radius:7px;padding:4px 10px;cursor:pointer;font-size:11px;font-weight:600;';
    btn.onclick = function() {{
      if (navigator.clipboard && navigator.clipboard.writeText) {{
        navigator.clipboard.writeText(code).then(function() {{ btn.textContent = 'Copied'; }});
      }}
    }};
    el.appendChild(label);
    el.appendChild(strong);
    el.appendChild(btn);
    document.body.appendChild(el);
  }}
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', mount);
  else mount();
}})();"#
            )
        }
        // MiniMax / 豆包工作 / CodeArts / Codex / Claude 官方登录页依赖自身安全脚本，不注入自定义 JS
        OAuthMode::MiniMaxDevicePoll { .. }
        | OAuthMode::DoubaoCookiePoll
        | OAuthMode::CodeArtsCallback { .. }
        | OAuthMode::CodexCallback { .. }
        | OAuthMode::ClaudeCliAuth { .. } => String::new(),
    };

    let locale = crate::i18n::resolve_locale(&super::load_app_settings(&state.db).locale);
    let window_title = match &mode {
        OAuthMode::CopilotDevicePoll { auth } => crate::i18n::oauth_copilot_window_title(
            locale,
            &adapter.manifest().name,
            &auth.user_code,
        ),
        _ => crate::i18n::oauth_window_title(locale, &adapter.manifest().name),
    };

    let blank_url: tauri::Url = "about:blank"
        .parse()
        .map_err(|e| format!("ERR_OAUTH_BLANK_AUTH_URL_FAILED|{e}"))?;

    let mut builder = WebviewWindowBuilder::new(&app, &win_label, WebviewUrl::External(blank_url))
        .title(window_title)
        .inner_size(960.0, 720.0)
        .center()
        .incognito(true)
        .user_agent(OAUTH_USER_AGENT)
        .on_new_window(move |url, _features| {
            if url.as_str() != "about:blank" && is_allowed_oauth_url(&url, allowed_hosts) {
                if let Some(win) = app_for_popup.get_webview_window(&win_label_popup) {
                    let _ = win.navigate(url);
                }
            }
            tauri::webview::NewWindowResponse::Deny
        });

    if !init_js.is_empty() {
        builder = builder.initialization_script(&init_js);
    }

    if let OAuthMode::TraeCallback { flow, handled, .. } = &mode {
        let app_nav = app_handle.clone();
        let db_nav = Arc::clone(&db);
        let scheduler_nav = Arc::clone(&scheduler_arc);
        let host_nav = Arc::clone(&host_arc);
        let adapter_nav = Arc::clone(&adapter);
        let flow_seq_nav = Arc::clone(&flow_seq);
        let handled_nav = Arc::clone(handled);
        let tid_nav = tool_id_owned.clone();
        let lbl_nav = label_owned.clone();
        let target_nav = target_id_owned.clone();
        let win_label_nav = win_label.clone();
        let callback_port = flow.callback_port;
        let device_id = flow.device_id.clone();
        let machine_id = flow.machine_id.clone();

        builder = builder.on_navigation(move |nav_url| {
            // Trae 授权页在扫码/验证码成功后会做 HTTPS → HTTP 顶层跳转至
            // http://127.0.0.1:<port>/authorize?userJwt=...&refreshToken=...，
            // 浏览器会剥离 Referer 且不发 Origin，直接放行会被本机回调服务 403 拦截。
            // 在 Qwitch 自有的隔离 OAuth 窗口内直接拦截并取消导航，既消除 403 又不放宽
            // 本机 TCP 监听的 Origin 校验。
            if is_trae_callback_url(nav_url, callback_port) {
                if let Ok(cb_url) = reqwest::Url::parse(nav_url.as_str()) {
                    if trae_callback_has_payload(&cb_url)
                        && flow_seq_nav.load(Ordering::SeqCst) == flow_id
                        && !handled_nav.swap(true, Ordering::SeqCst)
                    {
                        let app_clone = app_nav.clone();
                        let db_clone = Arc::clone(&db_nav);
                        let scheduler_clone = Arc::clone(&scheduler_nav);
                        let host_clone = Arc::clone(&host_nav);
                        let adapter_clone = Arc::clone(&adapter_nav);
                        let flow_seq_clone = Arc::clone(&flow_seq_nav);
                        let tid = tid_nav.clone();
                        let lbl = lbl_nav.clone();
                        let target_id = target_nav.clone();
                        let win_l = win_label_nav.clone();
                        let dev_id = device_id.clone();
                        let mach_id = machine_id.clone();

                        // 始终在异步任务内完成交换与关窗，避免 Windows WebView2 在
                        // NavigationStarting 同步回调内重入关窗导致崩溃/死锁。
                        tauri::async_runtime::spawn(async move {
                            match TraeAdapter::new(true)
                                .exchange_oauth_callback(&cb_url, &dev_id, &mach_id)
                                .await
                            {
                                Ok(envelope) => {
                                    persist_oauth_envelope(
                                        &app_clone,
                                        &db_clone,
                                        &host_clone,
                                        &master_key,
                                        &adapter_clone,
                                        &scheduler_clone,
                                        &flow_seq_clone,
                                        flow_id,
                                        &win_l,
                                        &tid,
                                        &lbl,
                                        target_id.as_deref(),
                                        envelope,
                                    )
                                    .await;
                                }
                                Err(e) => {
                                    if flow_seq_clone.load(Ordering::SeqCst) == flow_id {
                                        let _ = app_clone.emit(
                                            "qwitch://oauth-error",
                                            crate::storage::crypto::sanitize_log_message(&format!(
                                                "{e}"
                                            )),
                                        );
                                        if let Some(win) = app_clone.get_webview_window(&win_l) {
                                            let _ = win.close();
                                        }
                                    }
                                }
                            }
                        });
                    }
                }
                return false;
            }
            nav_url.as_str() == "about:blank" || is_allowed_oauth_url(nav_url, allowed_hosts)
        });
    } else if let OAuthMode::CodexCallback { flow } = &mode {
        let app_nav = app_handle.clone();
        let db_nav = Arc::clone(&db);
        let scheduler_nav = Arc::clone(&scheduler_arc);
        let host_nav = Arc::clone(&host_arc);
        let adapter_nav = Arc::clone(&adapter);
        let flow_seq_nav = Arc::clone(&flow_seq);
        let tid_nav = tool_id_owned.clone();
        let lbl_nav = label_owned.clone();
        let target_nav = target_id_owned.clone();
        let win_label_nav = win_label.clone();
        let callback_port = flow.callback_port;
        let expected_state = flow.state.clone();
        let verifier = flow.verifier.clone();
        let redirect_uri = flow.redirect_uri.clone();
        let handled_callback = Arc::new(std::sync::atomic::AtomicBool::new(false));

        builder = builder.on_navigation(move |nav_url| {
            // 直接在隔离 OAuth 窗口内拦截 http://localhost:1455/auth/callback（含 127.0.0.1），
            // 避免绑定固定 1455 端口导致重开 EADDRINUSE、与本机 codex CLI 冲突或 IPv4/IPv6 不匹配。
            if is_codex_callback_url(nav_url, callback_port) {
                if flow_seq_nav.load(Ordering::SeqCst) != flow_id {
                    return false;
                }
                match parse_codex_callback_url(nav_url, &expected_state) {
                    CodexCallbackResult::Error(err_msg) => {
                        if !handled_callback.swap(true, Ordering::SeqCst) {
                            let app_c = app_nav.clone();
                            let win_c = win_label_nav.clone();
                            let seq_c = Arc::clone(&flow_seq_nav);
                            tauri::async_runtime::spawn(async move {
                                if seq_c.load(Ordering::SeqCst) == flow_id {
                                    let _ = app_c.emit("qwitch://oauth-error", err_msg);
                                    if let Some(win) = app_c.get_webview_window(&win_c) {
                                        let _ = win.close();
                                    }
                                }
                            });
                        }
                    }
                    CodexCallbackResult::InvalidState => {
                        if !handled_callback.swap(true, Ordering::SeqCst) {
                            let app_c = app_nav.clone();
                            let win_c = win_label_nav.clone();
                            let seq_c = Arc::clone(&flow_seq_nav);
                            tauri::async_runtime::spawn(async move {
                                if seq_c.load(Ordering::SeqCst) == flow_id {
                                    let _ = app_c
                                        .emit("qwitch://oauth-error", "ERR_OAUTH_STATE_MISMATCH");
                                    if let Some(win) = app_c.get_webview_window(&win_c) {
                                        let _ = win.close();
                                    }
                                }
                            });
                        }
                    }
                    CodexCallbackResult::Code(code) => {
                        if !handled_callback.swap(true, Ordering::SeqCst) {
                            let app_clone = app_nav.clone();
                            let db_clone = Arc::clone(&db_nav);
                            let scheduler_clone = Arc::clone(&scheduler_nav);
                            let host_clone = Arc::clone(&host_nav);
                            let adapter_clone = Arc::clone(&adapter_nav);
                            let flow_seq_clone = Arc::clone(&flow_seq_nav);
                            let tid = tid_nav.clone();
                            let lbl = lbl_nav.clone();
                            let target_id = target_nav.clone();
                            let win_l = win_label_nav.clone();
                            let ver = verifier.clone();
                            let redir = redirect_uri.clone();
                            tauri::async_runtime::spawn(async move {
                                match CodexSubAdapter::exchange_oauth_code(&code, &ver, &redir)
                                    .await
                                {
                                    Ok(envelope) => {
                                        persist_oauth_envelope(
                                            &app_clone,
                                            &db_clone,
                                            &host_clone,
                                            &master_key,
                                            &adapter_clone,
                                            &scheduler_clone,
                                            &flow_seq_clone,
                                            flow_id,
                                            &win_l,
                                            &tid,
                                            &lbl,
                                            target_id.as_deref(),
                                            envelope,
                                        )
                                        .await;
                                    }
                                    Err(err) => {
                                        if flow_seq_clone.load(Ordering::SeqCst) == flow_id {
                                            let _ = app_clone.emit(
                                                "qwitch://oauth-error",
                                                crate::storage::crypto::sanitize_log_message(
                                                    &format!("{err}"),
                                                ),
                                            );
                                            if let Some(win) = app_clone.get_webview_window(&win_l)
                                            {
                                                let _ = win.close();
                                            }
                                        }
                                    }
                                }
                            });
                        }
                    }
                    CodexCallbackResult::Empty => {}
                }
                return false;
            }
            nav_url.as_str() == "about:blank" || is_allowed_oauth_url(nav_url, allowed_hosts)
        });
    } else if let OAuthMode::ClaudeCliAuth { session } = &mode {
        let callback_port = session.callback_port;
        builder = builder.on_navigation(move |nav_url| {
            let is_cb = callback_port.is_some_and(|port| {
                nav_url.scheme() == "http"
                    && matches!(
                        nav_url.host_str(),
                        Some("localhost" | "127.0.0.1" | "[::1]")
                    )
                    && nav_url.port() == Some(port)
            });
            is_cb
                || nav_url.as_str() == "about:blank"
                || is_allowed_oauth_url(nav_url, allowed_hosts)
        });
    } else if matches!(mode, OAuthMode::LobsterAiCallback) {
        let app_nav = app_handle.clone();
        let db_nav = Arc::clone(&db);
        let scheduler_nav = Arc::clone(&scheduler_arc);
        let host_nav = Arc::clone(&host_arc);
        let adapter_nav = Arc::clone(&adapter);
        let flow_seq_nav = Arc::clone(&flow_seq);
        let expected_nonce = flow_nonce.clone();
        let consumed_nonces = Arc::clone(&state.consumed_oauth_nonces);
        let tid_nav = tool_id_owned.clone();
        let lbl_nav = label_owned.clone();
        let target_nav = target_id_owned.clone();
        let win_label_nav = win_label.clone();

        builder = builder.on_navigation(move |nav_url| {
            if let Some(cb_res) = parse_lobster_callback_url(nav_url, &expected_nonce) {
                if flow_seq_nav.load(Ordering::SeqCst) != flow_id {
                    return false;
                }

                let close_cb_win = |app_ref: &AppHandle, win_l: &str| {
                    let app_c = app_ref.clone();
                    let win_c = win_l.to_string();
                    let seq_c = Arc::clone(&flow_seq_nav);
                    // Windows WebView2 的 on_navigation 运行在 NavigationStarting 同步 COM 回调内，
                    // 直接 win.close() 会触发重入崩溃/死锁，需延后到异步任务中关闭。
                    tauri::async_runtime::spawn(async move {
                        if seq_c.load(Ordering::SeqCst) == flow_id {
                            if let Some(win) = app_c.get_webview_window(&win_c) {
                                let _ = win.close();
                            }
                        }
                    });
                };

                match cb_res {
                    Ok(code) => {
                        match consume_oauth_nonce(&consumed_nonces, &expected_nonce) {
                            Ok(true) => {}
                            Ok(false) => {
                                let _ = app_nav.emit(
                                    "qwitch://oauth-error",
                                    "该授权回调已被使用过，已拒绝重复提交",
                                );
                                return false;
                            }
                            Err(()) => {
                                let _ = app_nav.emit(
                                    "qwitch://oauth-error",
                                    "内置授权回调校验失败（内部状态不可用），已拒绝该请求",
                                );
                                return false;
                            }
                        }

                        let app_clone = app_nav.clone();
                        let db_clone = Arc::clone(&db_nav);
                        let scheduler_clone = Arc::clone(&scheduler_nav);
                        let host_clone = Arc::clone(&host_nav);
                        let adapter_clone = Arc::clone(&adapter_nav);
                        let flow_seq_clone = Arc::clone(&flow_seq_nav);
                        let tid = tid_nav.clone();
                        let lbl = lbl_nav.clone();
                        let target_id = target_nav.clone();
                        let win_l = win_label_nav.clone();

                        tauri::async_runtime::spawn(async move {
                            match LobsterAiAdapter::exchange_auth_code(&code).await {
                                Ok(envelope) => {
                                    persist_oauth_envelope(
                                        &app_clone,
                                        &db_clone,
                                        &host_clone,
                                        &master_key,
                                        &adapter_clone,
                                        &scheduler_clone,
                                        &flow_seq_clone,
                                        flow_id,
                                        &win_l,
                                        &tid,
                                        &lbl,
                                        target_id.as_deref(),
                                        envelope,
                                    )
                                    .await;
                                }
                                Err(e) => {
                                    let _ = app_clone.emit(
                                        "qwitch://oauth-error",
                                        crate::storage::crypto::sanitize_log_message(&format!(
                                            "交换 LobsterAI 授权令牌失败: {e}"
                                        )),
                                    );
                                    if flow_seq_clone.load(Ordering::SeqCst) == flow_id {
                                        if let Some(win) = app_clone.get_webview_window(&win_l) {
                                            let _ = win.close();
                                        }
                                    }
                                }
                            }
                        });
                    }
                    Err(msg) => {
                        let _ = app_nav.emit("qwitch://oauth-error", msg);
                        close_cb_win(&app_nav, &win_label_nav);
                    }
                }
                return false;
            }
            nav_url.as_str() == "about:blank" || is_allowed_oauth_url(nav_url, allowed_hosts)
        });
    } else if let OAuthMode::CodeArtsCallback { flow } = &mode {
        let app_nav = app_handle.clone();
        let db_nav = Arc::clone(&db);
        let scheduler_nav = Arc::clone(&scheduler_arc);
        let host_nav = Arc::clone(&host_arc);
        let adapter_nav = Arc::clone(&adapter);
        let flow_seq_nav = Arc::clone(&flow_seq);
        let tid_nav = tool_id_owned.clone();
        let lbl_nav = label_owned.clone();
        let target_nav = target_id_owned.clone();
        let win_label_nav = win_label.clone();
        let expected_port = flow.port;
        let code_verifier = flow.code_verifier.clone();
        let dpop_pkcs8 = flow.dpop_pkcs8.clone();
        let handled_callback = Arc::new(std::sync::atomic::AtomicBool::new(false));

        builder = builder.on_navigation(move |nav_url| {
            let is_cb = nav_url.scheme() == "http"
                && nav_url.host_str() == Some("127.0.0.1")
                && nav_url.port() == Some(expected_port)
                && nav_url.path() == "/oauth/callback";
            if is_cb {
                if flow_seq_nav.load(Ordering::SeqCst) != flow_id {
                    return false;
                }
                if handled_callback.swap(true, Ordering::SeqCst) {
                    return false;
                }
                let find_param = |key: &str| -> Option<String> {
                    nav_url
                        .query_pairs()
                        .find(|(k, _)| k == key)
                        .map(|(_, v)| v.trim().to_string())
                        .filter(|v| !v.is_empty())
                };
                let Some(code) = find_param("code") else {
                    let err_msg = find_param("error_description")
                        .or_else(|| find_param("error"))
                        .unwrap_or_else(|| "CodeArts 授权回调缺少 code 参数，请重试".into());
                    let _ = app_nav.emit("qwitch://oauth-error", err_msg);
                    let app_c = app_nav.clone();
                    let win_c = win_label_nav.clone();
                    let seq_c = Arc::clone(&flow_seq_nav);
                    tauri::async_runtime::spawn(async move {
                        if seq_c.load(Ordering::SeqCst) == flow_id {
                            if let Some(win) = app_c.get_webview_window(&win_c) {
                                let _ = win.close();
                            }
                        }
                    });
                    return false;
                };

                let app_clone = app_nav.clone();
                let db_clone = Arc::clone(&db_nav);
                let scheduler_clone = Arc::clone(&scheduler_nav);
                let host_clone = Arc::clone(&host_nav);
                let adapter_clone = Arc::clone(&adapter_nav);
                let flow_seq_clone = Arc::clone(&flow_seq_nav);
                let tid = tid_nav.clone();
                let lbl = lbl_nav.clone();
                let target_id = target_nav.clone();
                let win_l = win_label_nav.clone();
                let verifier = code_verifier.clone();
                let dpop = dpop_pkcs8.clone();

                tauri::async_runtime::spawn(async move {
                    match CodeArtsAdapter::new()
                        .exchange_authorization_code(&code, &verifier, expected_port, &dpop)
                        .await
                    {
                        Ok(envelope) => {
                            persist_oauth_envelope(
                                &app_clone,
                                &db_clone,
                                &host_clone,
                                &master_key,
                                &adapter_clone,
                                &scheduler_clone,
                                &flow_seq_clone,
                                flow_id,
                                &win_l,
                                &tid,
                                &lbl,
                                target_id.as_deref(),
                                envelope,
                            )
                            .await;
                        }
                        Err(e) => {
                            let _ = app_clone.emit(
                                "qwitch://oauth-error",
                                crate::storage::crypto::sanitize_log_message(&format!(
                                    "交换 CodeArts 授权令牌失败: {e}"
                                )),
                            );
                            if flow_seq_clone.load(Ordering::SeqCst) == flow_id {
                                if let Some(win) = app_clone.get_webview_window(&win_l) {
                                    let _ = win.close();
                                }
                            }
                        }
                    }
                });
                return false;
            }
            nav_url.as_str() == "about:blank" || is_allowed_oauth_url(nav_url, allowed_hosts)
        });
    } else {
        builder = builder.on_navigation(move |nav_url| {
            nav_url.as_str() == "about:blank" || is_allowed_oauth_url(nav_url, allowed_hosts)
        });
    }

    if state.oauth_flow_seq.load(Ordering::SeqCst) != flow_id {
        return Ok(());
    }
    close_existing_oauth_windows(&app);

    let oauth_win = builder
        .build()
        .map_err(|e| format!("ERR_OAUTH_WINDOW_OPEN_FAILED|{e}"))?;
    let _ = oauth_win.clear_all_browsing_data();
    if let Err(e) = oauth_win.navigate(parsed_url) {
        let _ = oauth_win.close();
        return Err(format!("ERR_OAUTH_NAVIGATION_FAILED|{e}"));
    }

    match mode {
        OAuthMode::LobsterAiCallback | OAuthMode::CodeArtsCallback { .. } => {}
        OAuthMode::TraeCallback {
            flow,
            listener,
            handled,
        } => {
            tauri::async_runtime::spawn(async move {
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(300);
                let mut finished = false;

                while tokio::time::Instant::now() < deadline {
                    if handled.load(Ordering::SeqCst)
                        || flow_seq.load(Ordering::SeqCst) != flow_id
                        || app_handle.get_webview_window(&win_label).is_none()
                    {
                        finished = true;
                        break;
                    }

                    let accept_res = tokio::time::timeout(
                        std::time::Duration::from_millis(500),
                        listener.accept(),
                    )
                    .await;
                    let Ok(Ok((mut socket, _))) = accept_res else {
                        continue;
                    };

                    let mut buf = Vec::with_capacity(8192);
                    let mut tmp = [0u8; 4096];
                    let read_res = tokio::time::timeout(std::time::Duration::from_secs(3), async {
                        loop {
                            let n = socket.read(&mut tmp).await?;
                            if n == 0 {
                                break;
                            }
                            buf.extend_from_slice(&tmp[..n]);
                            if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= 65_536 {
                                break;
                            }
                        }
                        Ok::<(), std::io::Error>(())
                    })
                    .await;
                    if read_res.is_err() {
                        continue;
                    }

                    let req_str = String::from_utf8_lossy(&buf);
                    let Some(req_line) = req_str.lines().next() else {
                        continue;
                    };
                    let Ok(allowed_origin) = validate_trae_callback_origin(&req_str) else {
                        let resp =
                            "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = socket.write_all(resp.as_bytes()).await;
                        continue;
                    };
                    let cors_headers = trae_cors_headers(allowed_origin.as_deref());
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let target = parts.next().unwrap_or("/");

                    if method.eq_ignore_ascii_case("OPTIONS") {
                        let resp = format!(
                            "HTTP/1.1 204 No Content\r\n{cors_headers}Content-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = socket.write_all(resp.as_bytes()).await;
                        continue;
                    }

                    let Ok(cb_url) = reqwest::Url::parse(&format!(
                        "http://127.0.0.1:{}{target}",
                        flow.callback_port
                    )) else {
                        let resp = format!(
                            "HTTP/1.1 400 Bad Request\r\n{cors_headers}Content-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = socket.write_all(resp.as_bytes()).await;
                        continue;
                    };

                    if cb_url.path() != "/authorize" {
                        let resp = format!(
                            "HTTP/1.1 404 Not Found\r\n{cors_headers}Content-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = socket.write_all(resp.as_bytes()).await;
                        continue;
                    }

                    let has_payload = trae_callback_has_payload(&cb_url);
                    if !has_payload {
                        let body = "<!doctype html><meta charset=\"utf-8\"><p>未收到授权凭据，请返回重试。</p>";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\n{cors_headers}Content-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = socket.write_all(resp.as_bytes()).await;
                        continue;
                    }

                    let body = "<!doctype html><meta charset=\"utf-8\"><p>Trae 授权已接收，正在返回 Qwitch...</p>";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\n{cors_headers}Content-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.shutdown().await;

                    finished = true;
                    if handled.swap(true, Ordering::SeqCst) {
                        break;
                    }
                    match TraeAdapter::new(true)
                        .exchange_oauth_callback(&cb_url, &flow.device_id, &flow.machine_id)
                        .await
                    {
                        Ok(envelope) => {
                            persist_oauth_envelope(
                                &app_handle,
                                &db,
                                &host_arc,
                                &master_key,
                                &adapter,
                                &scheduler_arc,
                                &flow_seq,
                                flow_id,
                                &win_label,
                                &tool_id_owned,
                                &label_owned,
                                target_id_owned.as_deref(),
                                envelope,
                            )
                            .await;
                        }
                        Err(e) => {
                            if flow_seq.load(Ordering::SeqCst) == flow_id {
                                let _ = app_handle.emit(
                                    "qwitch://oauth-error",
                                    crate::storage::crypto::sanitize_log_message(&format!("{e}")),
                                );
                                if let Some(win) = app_handle.get_webview_window(&win_label) {
                                    let _ = win.close();
                                }
                            }
                        }
                    }
                    break;
                }

                if !finished && flow_seq.load(Ordering::SeqCst) == flow_id {
                    if let Some(win) = app_handle.get_webview_window(&win_label) {
                        let _ = app_handle.emit(
                            "qwitch://oauth-error",
                            "Trae CN 内置授权登录超时（5 分钟未完成），请重试",
                        );
                        let _ = win.close();
                    }
                }
            });
        }
        OAuthMode::WorkBuddyPoll {
            state_token,
            edition,
        } => {
            tauri::async_runtime::spawn(async move {
                let mut consecutive_errors = 0u32;
                let mut finished = false;
                for _ in 0..180 {
                    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                    if flow_seq.load(Ordering::SeqCst) != flow_id
                        || app_handle.get_webview_window(&win_label).is_none()
                    {
                        finished = true;
                        break;
                    }
                    match WorkBuddyAdapter::poll_oauth_result_for(edition, &state_token).await {
                        Ok(Some(envelope)) => {
                            finished = true;
                            persist_oauth_envelope(
                                &app_handle,
                                &db,
                                &host_arc,
                                &master_key,
                                &adapter,
                                &scheduler_arc,
                                &flow_seq,
                                flow_id,
                                &win_label,
                                &tool_id_owned,
                                &label_owned,
                                target_id_owned.as_deref(),
                                envelope,
                            )
                            .await;
                            break;
                        }
                        Ok(None) => {
                            consecutive_errors = 0;
                        }
                        Err(err) => {
                            let fatal = err.contains("无法唯一确认账号身份")
                                || err.contains("未获取到账号 UID");
                            consecutive_errors += 1;
                            if fatal || consecutive_errors >= 5 {
                                finished = true;
                                if flow_seq.load(Ordering::SeqCst) == flow_id {
                                    let _ = app_handle.emit(
                                        "qwitch://oauth-error",
                                        crate::storage::crypto::sanitize_log_message(&err),
                                    );
                                    if let Some(win) = app_handle.get_webview_window(&win_label) {
                                        let _ = win.close();
                                    }
                                }
                                break;
                            }
                        }
                    }
                }
                if !finished && flow_seq.load(Ordering::SeqCst) == flow_id {
                    if let Some(win) = app_handle.get_webview_window(&win_label) {
                        let _ = app_handle.emit(
                            "qwitch://oauth-error",
                            "WorkBuddy 内置授权登录超时（4.5 分钟未完成），请重试",
                        );
                        let _ = win.close();
                    }
                }
            });
        }
        OAuthMode::QoderPkcePoll {
            nonce,
            verifier,
            machine_id,
        } => {
            tauri::async_runtime::spawn(async move {
                let mut consecutive_errors = 0u32;
                let mut finished = false;
                for _ in 0..180 {
                    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                    if flow_seq.load(Ordering::SeqCst) != flow_id
                        || app_handle.get_webview_window(&win_label).is_none()
                    {
                        finished = true;
                        break;
                    }
                    match QoderAdapter::poll_pkce_device_token(&nonce, &verifier, &machine_id).await
                    {
                        Ok(Some(envelope)) => {
                            finished = true;
                            persist_oauth_envelope(
                                &app_handle,
                                &db,
                                &host_arc,
                                &master_key,
                                &adapter,
                                &scheduler_arc,
                                &flow_seq,
                                flow_id,
                                &win_label,
                                &tool_id_owned,
                                &label_owned,
                                target_id_owned.as_deref(),
                                envelope,
                            )
                            .await;
                            break;
                        }
                        Ok(None) => {
                            consecutive_errors = 0;
                        }
                        Err(err) => {
                            consecutive_errors += 1;
                            if consecutive_errors >= 5 {
                                finished = true;
                                if flow_seq.load(Ordering::SeqCst) == flow_id {
                                    let _ = app_handle.emit(
                                        "qwitch://oauth-error",
                                        crate::storage::crypto::sanitize_log_message(&err),
                                    );
                                    if let Some(win) = app_handle.get_webview_window(&win_label) {
                                        let _ = win.close();
                                    }
                                }
                                break;
                            }
                        }
                    }
                }
                if !finished && flow_seq.load(Ordering::SeqCst) == flow_id {
                    if let Some(win) = app_handle.get_webview_window(&win_label) {
                        let _ = app_handle.emit(
                            "qwitch://oauth-error",
                            "Qoder CN 内置授权登录超时（4.5 分钟未完成），请重试",
                        );
                        let _ = win.close();
                    }
                }
            });
        }
        OAuthMode::MiniMaxDevicePoll { auth } => {
            tauri::async_runtime::spawn(async move {
                let mut consecutive_errors: u32 = 0;
                let mut poll_interval_ms = auth.poll_interval_ms().clamp(1_000, 30_000);
                loop {
                    if flow_seq.load(Ordering::SeqCst) != flow_id
                        || app_handle.get_webview_window(&win_label).is_none()
                    {
                        break;
                    }
                    if auth.is_expired() {
                        if flow_seq.load(Ordering::SeqCst) == flow_id {
                            let _ = app_handle.emit(
                                "qwitch://oauth-error",
                                "MiniMax 内置授权登录已超时，请重新发起授权",
                            );
                            if let Some(win) = app_handle.get_webview_window(&win_label) {
                                let _ = win.close();
                            }
                        }
                        break;
                    }
                    match MiniMaxAdapter::poll_device_authorization(&auth, host_arc.as_ref()).await
                    {
                        Ok(crate::adapter::minimax::DeviceAuthPoll::Pending) => {
                            consecutive_errors = 0;
                            tokio::time::sleep(std::time::Duration::from_millis(poll_interval_ms))
                                .await;
                        }
                        Ok(crate::adapter::minimax::DeviceAuthPoll::SlowDown) => {
                            consecutive_errors = 0;
                            poll_interval_ms = (poll_interval_ms.saturating_add(5_000)).min(30_000);
                            tokio::time::sleep(std::time::Duration::from_millis(poll_interval_ms))
                                .await;
                        }
                        Ok(crate::adapter::minimax::DeviceAuthPoll::Ready(envelope)) => {
                            persist_oauth_envelope(
                                &app_handle,
                                &db,
                                &host_arc,
                                &master_key,
                                &adapter,
                                &scheduler_arc,
                                &flow_seq,
                                flow_id,
                                &win_label,
                                &tool_id_owned,
                                &label_owned,
                                target_id_owned.as_deref(),
                                *envelope,
                            )
                            .await;
                            break;
                        }
                        Err(err) => {
                            let is_transient = matches!(
                                err,
                                AdapterError::Unified {
                                    code: UnifiedErrorCode::NetworkError,
                                    ..
                                }
                            );
                            if is_transient {
                                consecutive_errors += 1;
                                if consecutive_errors < 5 {
                                    tokio::time::sleep(std::time::Duration::from_millis(
                                        poll_interval_ms,
                                    ))
                                    .await;
                                    continue;
                                }
                            }
                            if flow_seq.load(Ordering::SeqCst) == flow_id {
                                let _ = app_handle.emit(
                                    "qwitch://oauth-error",
                                    crate::storage::crypto::sanitize_log_message(&format!("{err}")),
                                );
                                if let Some(win) = app_handle.get_webview_window(&win_label) {
                                    let _ = win.close();
                                }
                            }
                            break;
                        }
                    }
                }
            });
        }
        OAuthMode::CodexCallback { .. } => {}
        OAuthMode::CopilotDevicePoll { auth } => {
            tauri::async_runtime::spawn(async move {
                let mut consecutive_errors: u32 = 0;
                let mut poll_interval_ms = auth.poll_interval_ms().clamp(2_000, 30_000);
                loop {
                    if flow_seq.load(Ordering::SeqCst) != flow_id
                        || app_handle.get_webview_window(&win_label).is_none()
                    {
                        break;
                    }
                    if auth.is_expired() {
                        if flow_seq.load(Ordering::SeqCst) == flow_id {
                            let _ = app_handle.emit(
                                "qwitch://oauth-error",
                                "GitHub Copilot 设备码授权已超时，请重新发起授权",
                            );
                            if let Some(win) = app_handle.get_webview_window(&win_label) {
                                let _ = win.close();
                            }
                        }
                        break;
                    }
                    match GithubCopilotAdapter::poll_device_authorization(&auth).await {
                        Ok(crate::adapter::github_copilot::CopilotDevicePoll::Pending) => {
                            consecutive_errors = 0;
                            tokio::time::sleep(std::time::Duration::from_millis(poll_interval_ms))
                                .await;
                        }
                        Ok(crate::adapter::github_copilot::CopilotDevicePoll::SlowDown) => {
                            consecutive_errors = 0;
                            poll_interval_ms = (poll_interval_ms.saturating_add(5_000)).min(30_000);
                            tokio::time::sleep(std::time::Duration::from_millis(poll_interval_ms))
                                .await;
                        }
                        Ok(crate::adapter::github_copilot::CopilotDevicePoll::Ready(envelope)) => {
                            persist_oauth_envelope(
                                &app_handle,
                                &db,
                                &host_arc,
                                &master_key,
                                &adapter,
                                &scheduler_arc,
                                &flow_seq,
                                flow_id,
                                &win_label,
                                &tool_id_owned,
                                &label_owned,
                                target_id_owned.as_deref(),
                                *envelope,
                            )
                            .await;
                            break;
                        }
                        Err(err) => {
                            let is_transient = matches!(
                                err,
                                AdapterError::Unified {
                                    code: UnifiedErrorCode::NetworkError,
                                    ..
                                }
                            );
                            if is_transient {
                                consecutive_errors += 1;
                                if consecutive_errors < 5 {
                                    tokio::time::sleep(std::time::Duration::from_millis(
                                        poll_interval_ms,
                                    ))
                                    .await;
                                    continue;
                                }
                            }
                            if flow_seq.load(Ordering::SeqCst) == flow_id {
                                let _ = app_handle.emit(
                                    "qwitch://oauth-error",
                                    crate::storage::crypto::sanitize_log_message(&format!("{err}")),
                                );
                                if let Some(win) = app_handle.get_webview_window(&win_label) {
                                    let _ = win.close();
                                }
                            }
                            break;
                        }
                    }
                }
            });
        }
        OAuthMode::ClaudeCliAuth { mut session } => {
            tauri::async_runtime::spawn(async move {
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(300);
                loop {
                    if flow_seq.load(Ordering::SeqCst) != flow_id
                        || app_handle.get_webview_window(&win_label).is_none()
                    {
                        let _ = session.child.start_kill();
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_secs(3),
                            session.child.wait(),
                        )
                        .await;
                        ClaudeSubAdapter::cleanup_isolated_dir(&session.config_dir);
                        break;
                    }
                    if tokio::time::Instant::now() >= deadline {
                        let _ = session.child.start_kill();
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_secs(3),
                            session.child.wait(),
                        )
                        .await;
                        ClaudeSubAdapter::cleanup_isolated_dir(&session.config_dir);
                        if flow_seq.load(Ordering::SeqCst) == flow_id {
                            let _ = app_handle.emit(
                                "qwitch://oauth-error",
                                "Claude 授权登录超时（5 分钟未完成），请重试",
                            );
                            if let Some(win) = app_handle.get_webview_window(&win_label) {
                                let _ = win.close();
                            }
                        }
                        break;
                    }
                    match session.child.try_wait() {
                        Ok(Some(status)) => {
                            if status.success() {
                                let res = ClaudeSubAdapter::read_isolated_credentials(
                                    &session.config_dir,
                                );
                                ClaudeSubAdapter::cleanup_isolated_dir(&session.config_dir);
                                match res {
                                    Ok(envelope) => {
                                        persist_oauth_envelope(
                                            &app_handle,
                                            &db,
                                            &host_arc,
                                            &master_key,
                                            &adapter,
                                            &scheduler_arc,
                                            &flow_seq,
                                            flow_id,
                                            &win_label,
                                            &tool_id_owned,
                                            &label_owned,
                                            target_id_owned.as_deref(),
                                            envelope,
                                        )
                                        .await;
                                    }
                                    Err(err) => {
                                        if flow_seq.load(Ordering::SeqCst) == flow_id {
                                            let _ = app_handle.emit(
                                                "qwitch://oauth-error",
                                                crate::storage::crypto::sanitize_log_message(
                                                    &format!("{err}"),
                                                ),
                                            );
                                            if let Some(win) =
                                                app_handle.get_webview_window(&win_label)
                                            {
                                                let _ = win.close();
                                            }
                                        }
                                    }
                                }
                            } else {
                                ClaudeSubAdapter::cleanup_isolated_dir(&session.config_dir);
                                if flow_seq.load(Ordering::SeqCst) == flow_id {
                                    let _ = app_handle.emit(
                                        "qwitch://oauth-error",
                                        format!("ERR_OAUTH_CLAUDE_LOGIN_INCOMPLETE|{status}"),
                                    );
                                    if let Some(win) = app_handle.get_webview_window(&win_label) {
                                        let _ = win.close();
                                    }
                                }
                            }
                            break;
                        }
                        Ok(None) => {
                            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                        }
                        Err(err) => {
                            let _ = session.child.start_kill();
                            let _ = tokio::time::timeout(
                                std::time::Duration::from_secs(3),
                                session.child.wait(),
                            )
                            .await;
                            ClaudeSubAdapter::cleanup_isolated_dir(&session.config_dir);
                            if flow_seq.load(Ordering::SeqCst) == flow_id {
                                let _ = app_handle.emit(
                                    "qwitch://oauth-error",
                                    format!("ERR_OAUTH_CLAUDE_LOGIN_WAIT_FAILED|{err}"),
                                );
                                if let Some(win) = app_handle.get_webview_window(&win_label) {
                                    let _ = win.close();
                                }
                            }
                            break;
                        }
                    }
                }
            });
        }
        OAuthMode::DoubaoCookiePoll => {
            tauri::async_runtime::spawn(async move {
                let mut consecutive_errors: u32 = 0;
                let mut last_rejected_cookie: Option<String> = None;
                let mut finished = false;
                for _ in 0..180 {
                    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                    if flow_seq.load(Ordering::SeqCst) != flow_id {
                        finished = true;
                        break;
                    }
                    let Some(win) = app_handle.get_webview_window(&win_label) else {
                        finished = true;
                        break;
                    };
                    let win_for_cookies = win.clone();
                    let cookies = match tokio::task::spawn_blocking(move || {
                        win_for_cookies.cookies()
                    })
                    .await
                    {
                        Ok(Ok(list)) => list,
                        _ => continue,
                    };
                    let Some(cookie_header) = build_doubao_cookie_header(&cookies) else {
                        continue;
                    };
                    if last_rejected_cookie.as_deref() == Some(cookie_header.as_str()) {
                        continue;
                    }
                    match DoubaoWorkAdapter::verify_cookie_and_build_envelope(&cookie_header).await
                    {
                        Ok(envelope) => {
                            finished = true;
                            persist_oauth_envelope(
                                &app_handle,
                                &db,
                                &host_arc,
                                &master_key,
                                &adapter,
                                &scheduler_arc,
                                &flow_seq,
                                flow_id,
                                &win_label,
                                &tool_id_owned,
                                &label_owned,
                                target_id_owned.as_deref(),
                                envelope,
                            )
                            .await;
                            break;
                        }
                        Err(AdapterError::Unified {
                            code:
                                UnifiedErrorCode::InvalidCredential | UnifiedErrorCode::AuthExpired,
                            ..
                        }) => {
                            last_rejected_cookie = Some(cookie_header);
                            consecutive_errors = 0;
                        }
                        Err(err) => {
                            consecutive_errors += 1;
                            if consecutive_errors >= 5 {
                                finished = true;
                                if flow_seq.load(Ordering::SeqCst) == flow_id {
                                    let _ = app_handle.emit(
                                        "qwitch://oauth-error",
                                        crate::storage::crypto::sanitize_log_message(&format!(
                                            "{err}"
                                        )),
                                    );
                                    let _ = win.close();
                                }
                                break;
                            }
                        }
                    }
                }
                if !finished && flow_seq.load(Ordering::SeqCst) == flow_id {
                    if let Some(win) = app_handle.get_webview_window(&win_label) {
                        let _ = app_handle.emit(
                            "qwitch://oauth-error",
                            "豆包工作内置授权登录超时（4.5 分钟未完成），请重试",
                        );
                        let _ = win.close();
                    }
                }
            });
        }
    }

    Ok(())
}

#[derive(Clone, Copy)]
struct RawDoubaoCookie<'a> {
    domain: Option<&'a str>,
    name: &'a str,
    value: &'a str,
    expired: bool,
}

fn is_doubao_cookie_domain(raw_domain: Option<&str>) -> bool {
    let Some(raw) = raw_domain else {
        return false;
    };
    let d = raw.trim().trim_start_matches('.').to_ascii_lowercase();
    d == "doubao.com" || d.ends_with(".doubao.com")
}

fn is_valid_http_cookie_pair(name: &str, value: &str) -> bool {
    if name.is_empty()
        || value.is_empty()
        || name
            .bytes()
            .any(|b| !(0x21..0x7f).contains(&b) || matches!(b, b';' | b'='))
        || value
            .bytes()
            .any(|b| !(0x20..0x7f).contains(&b) || b == b';')
    {
        return false;
    }
    reqwest::header::HeaderValue::from_str(&format!("{name}={value}")).is_ok()
}

fn build_doubao_cookie_header_from_entries(entries: &[RawDoubaoCookie<'_>]) -> Option<String> {
    // 先按域名从泛到专排序（先 `.doubao.com`，后 `www.doubao.com`），确保主机级 Cookie 覆盖域级同名项
    let mut matched: Vec<(usize, bool, &str, &str)> = Vec::new();
    for entry in entries {
        if entry.expired || !is_doubao_cookie_domain(entry.domain) {
            continue;
        }
        let name = entry.name.trim();
        let val = entry.value.trim();
        if !is_valid_http_cookie_pair(name, val) {
            continue;
        }
        let raw_dom = entry.domain.unwrap_or("").trim();
        let norm_len = raw_dom.trim_start_matches('.').len();
        let is_exact_host = !raw_dom.starts_with('.');
        matched.push((norm_len, is_exact_host, name, val));
    }
    matched.sort_by_key(|(len, exact, _, _)| (*len, *exact));

    let mut map = std::collections::BTreeMap::<&str, &str>::new();
    for (_, _, name, val) in matched {
        map.insert(name, val);
    }

    let has_session = ["sessionid", "sessionid_ss", "sid_tt"]
        .iter()
        .any(|k| map.get(k).is_some_and(|v| !v.is_empty()));
    if !has_session {
        return None;
    }

    let joined = map
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ");
    reqwest::header::HeaderValue::from_str(&joined)
        .ok()
        .map(|_| joined)
}

fn build_doubao_cookie_header(cookies: &[tauri::webview::Cookie<'_>]) -> Option<String> {
    let now_ts = chrono::Utc::now().timestamp();
    let entries: Vec<RawDoubaoCookie<'_>> = cookies
        .iter()
        .map(|cookie| {
            let expired = cookie
                .expires_datetime()
                .is_some_and(|dt| dt.unix_timestamp() <= now_ts);
            RawDoubaoCookie {
                domain: cookie.domain(),
                name: cookie.name(),
                value: cookie.value(),
                expired,
            }
        })
        .collect();
    build_doubao_cookie_header_from_entries(&entries)
}

/// 尝试消费一个 OAuth 回调 nonce（一次性语义）。
///
/// 返回 `true` 表示首次消费成功；`false` 表示该 nonce 已被使用过。
/// 独立成函数以便单元测试覆盖「重放被拒」这一安全属性。
pub(crate) fn consume_oauth_nonce(
    consumed: &std::sync::Mutex<std::collections::HashSet<String>>,
    nonce: &str,
) -> Result<bool, ()> {
    let mut guard = consumed.lock().map_err(|_| ())?;
    if guard.contains(nonce) {
        return Ok(false);
    }
    if guard.len() >= 512 {
        guard.clear();
    }
    Ok(guard.insert(nonce.to_string()))
}

#[derive(Debug, PartialEq, Eq)]
enum CodexCallbackResult {
    Code(String),
    Error(String),
    InvalidState,
    Empty,
}

fn is_codex_callback_url(url: &tauri::Url, expected_port: u16) -> bool {
    url.scheme() == "http"
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
        && url.port() == Some(expected_port)
        && url.path() == "/auth/callback"
}

fn parse_codex_callback_url(url: &tauri::Url, expected_state: &str) -> CodexCallbackResult {
    let state = url
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default();
    if state != expected_state {
        return CodexCallbackResult::InvalidState;
    }
    if let Some(err) = url
        .query_pairs()
        .find(|(k, _)| k == "error" || k == "error_description")
        .map(|(_, v)| v.into_owned())
        .filter(|s| !s.trim().is_empty())
    {
        return CodexCallbackResult::Error(err);
    }
    if let Some(code) = url
        .query_pairs()
        .find(|(k, _)| k == "code")
        .map(|(_, v)| v.into_owned())
        .filter(|s| !s.trim().is_empty())
    {
        return CodexCallbackResult::Code(code);
    }
    CodexCallbackResult::Empty
}

fn is_trae_callback_url(url: &tauri::Url, expected_port: u16) -> bool {
    url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.port() == Some(expected_port)
        && url.path() == "/authorize"
}

fn trae_callback_has_payload(url: &reqwest::Url) -> bool {
    url.query_pairs().any(|(k, v)| {
        !v.trim().is_empty() && matches!(k.as_ref(), "userJwt" | "refreshToken" | "error")
    })
}

fn is_allowed_trae_callback_source(raw_url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw_url.trim()) else {
        return false;
    };
    let Some(host) = parsed.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    matches!(host.as_str(), "trae.cn" | "trae.ai" | "bytedance.com")
        || host.ends_with(".trae.cn")
        || host.ends_with(".trae.ai")
        || host.ends_with(".bytedance.com")
}

fn validate_trae_callback_origin(req_str: &str) -> Result<Option<String>, ()> {
    let mut origin: Option<String> = None;
    let mut referer: Option<String> = None;
    for line in req_str.lines().skip(1) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':') {
            if name.eq_ignore_ascii_case("origin") {
                origin = Some(val.trim().to_string());
            } else if name.eq_ignore_ascii_case("referer") {
                referer = Some(val.trim().to_string());
            }
        }
    }
    if let Some(orig) = origin {
        if !is_allowed_trae_callback_source(&orig) {
            return Err(());
        }
        return Ok(Some(orig));
    }
    if let Some(ref_url) = referer {
        if !is_allowed_trae_callback_source(&ref_url) {
            return Err(());
        }
        return Ok(None);
    }
    // 两个头都没有就一律拒绝：Trae 的真实回调是授权页用 fetch/XHR 打过来的（代码里为此
    // 专门处理了 OPTIONS 预检与 Private-Network 头），必然带 Origin。放行「无头」请求等于
    // 给任意网页（`referrerpolicy="no-referrer"` 的 img/导航）与本地进程留了凭据注入入口：
    // 只要猜中随机端口，就能把自己的 userJwt 塞进用户的 Qwitch 账号。
    Err(())
}

fn trae_cors_headers(allowed_origin: Option<&str>) -> String {
    match allowed_origin {
        Some(origin) => format!(
            "Access-Control-Allow-Origin: {origin}\r\nVary: Origin\r\nAccess-Control-Allow-Methods: GET, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nAccess-Control-Allow-Private-Network: true\r\n"
        ),
        None => "Access-Control-Allow-Methods: GET, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\n".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth_uid_validation_rejects_objects_and_blacklist() {
        assert!(is_valid_oauth_uid("u_123456"));
        assert!(is_valid_oauth_uid("1234567890"));
        assert!(!is_valid_oauth_uid("[object Object]"));
        assert!(!is_valid_oauth_uid("a,b"));
        assert!(!is_valid_oauth_uid("has space"));
        assert!(!is_valid_oauth_uid("{\"id\":1}"));
        assert!(!is_valid_oauth_uid(""));
        assert!(!is_valid_oauth_uid("x"));
        assert!(!is_valid_oauth_uid("null"));
        assert!(!is_valid_oauth_uid("0"));
        assert!(!is_valid_oauth_uid("guest"));
    }

    #[test]
    fn workbuddy_ai_oauth_hosts_allow_international_login_and_block_cn() {
        let hosts = allowed_oauth_hosts("workbuddy_ai");
        for url in [
            "https://www.workbuddy.ai/login/",
            "https://download.codebuddy.ai/client",
            "https://open.weixin.qq.com/connect/oauth2/authorize",
            "https://login.work.weixin.qq.com/x",
            "https://oauth2.account.tencent.com/x",
            "https://foo.tencentid.com/x",
            "https://turing.captcha.qcloud.com/x",
            "https://global.captcha.gtimg.com/x",
            // 国际版登录页的第三方 IdP 整页跳转
            "https://github.com/login/oauth/authorize",
            "https://accounts.google.com/o/oauth2/v2/auth",
            "https://appleid.apple.com/auth/authorize",
            "https://x.com/i/oauth2/authorize",
        ] {
            assert!(
                is_allowed_oauth_url(&url.parse().unwrap(), hosts),
                "{url} should be allowed"
            );
        }
        assert!(!is_allowed_oauth_url(
            &"https://evil-workbuddy.ai/login".parse().unwrap(),
            hosts
        ));
        assert!(!is_allowed_oauth_url(
            &"https://www.workbuddy.cn/login".parse().unwrap(),
            hosts
        ));
        assert!(!is_allowed_oauth_url(
            &"https://evil-github.com/login".parse().unwrap(),
            hosts
        ));
        assert!(!is_allowed_oauth_url(
            &"https://github.com.evil.example/login".parse().unwrap(),
            hosts
        ));
        // 资源域 / 用户内容域不进入顶层导航白名单
        assert!(!is_allowed_oauth_url(
            &"https://raw.githubusercontent.com/user/repo/main/page.html"
                .parse()
                .unwrap(),
            hosts
        ));
        assert!(!is_allowed_oauth_url(
            &"https://githubassets.com/foo.png".parse().unwrap(),
            hosts
        ));
        assert!(!is_allowed_oauth_url(
            &"https://accounts.googleusercontent.com/x".parse().unwrap(),
            hosts
        ));
    }

    #[test]
    fn oauth_url_whitelist_allows_official_sso_https_and_blocks_http_or_evil() {
        let trae = allowed_oauth_hosts("trae_cn");
        assert!(is_allowed_oauth_url(
            &"https://www.trae.cn/authorization".parse().unwrap(),
            trae
        ));
        assert!(is_allowed_oauth_url(
            &"https://accounts.doubao.com/passport/web/login/"
                .parse()
                .unwrap(),
            trae
        ));
        assert!(is_allowed_oauth_url(
            &"https://open.douyin.com/platform/oauth/connect"
                .parse()
                .unwrap(),
            trae
        ));
        assert!(is_allowed_oauth_url(
            &"https://passport.feishu.cn/suite/passport/page/login"
                .parse()
                .unwrap(),
            trae
        ));
        assert!(!is_allowed_oauth_url(
            &"http://www.trae.cn/login".parse().unwrap(),
            trae
        ));
        assert!(!is_allowed_oauth_url(
            &"https://evil-trae.cn/login".parse().unwrap(),
            trae
        ));

        let wb = allowed_oauth_hosts("workbuddy");
        assert!(is_allowed_oauth_url(
            &"https://open.weixin.qq.com/connect/qrconnect"
                .parse()
                .unwrap(),
            wb
        ));
        assert!(!is_allowed_oauth_url(
            &"https://phish.example.com".parse().unwrap(),
            wb
        ));

        let qd = allowed_oauth_hosts("qoder_cn");
        assert!(is_allowed_oauth_url(
            &"https://account.aliyun.com/login/login.htm"
                .parse()
                .unwrap(),
            qd
        ));
        assert!(is_allowed_oauth_url(
            &"https://github.com/login".parse().unwrap(),
            qd
        ));
        assert!(!is_allowed_oauth_url(
            &"http://qoder.cn/login".parse().unwrap(),
            qd
        ));
        assert!(is_allowed_oauth_url(&"about:blank".parse().unwrap(), qd));
    }

    #[test]
    fn minimax_oauth_whitelist_covers_captcha_iframe_domains() {
        // on_navigation 会校验 iframe 导航：腾讯 TCaptcha 的 iframe 必须在白名单内，
        // 否则登录页会一直停在“获取验证码/验证组件加载失败”。
        let mm = allowed_oauth_hosts("minimax_code_cn");
        for url in [
            "https://account.minimax.cn/oauth-authorize?user_code=ABCD-EFGH",
            "https://account.minimax.cn/unified-login?login_redirect=%2Foauth-authorize",
            "https://turing.captcha.qcloud.com/TCaptcha.js",
            "https://ca.turing.captcha.qcloud.com/",
            "https://cloudcache.tencentcs.com/",
            "https://static.hailuoai.com/app.js",
        ] {
            assert!(
                is_allowed_oauth_url(&url.parse().unwrap(), mm),
                "应允许 {url}"
            );
        }
        assert!(!is_allowed_oauth_url(
            &"https://evil.example.com/steal".parse().unwrap(),
            mm
        ));
    }

    #[test]
    fn oauth_nonce_is_single_use() {
        use std::collections::HashSet;
        use std::sync::Mutex;

        let consumed: Mutex<HashSet<String>> = Mutex::new(HashSet::new());

        // 首次消费成功
        assert_eq!(consume_oauth_nonce(&consumed, "nonce-A"), Ok(true));
        // 重放被拒（这正是防止授权页内脚本注入任意 token 的关键）
        assert_eq!(consume_oauth_nonce(&consumed, "nonce-A"), Ok(false));
        assert_eq!(consume_oauth_nonce(&consumed, "nonce-A"), Ok(false));
        // 不同 nonce 互不影响
        assert_eq!(consume_oauth_nonce(&consumed, "nonce-B"), Ok(true));
    }

    #[test]
    fn lobsterai_oauth_whitelist_and_callback_validation() {
        let hosts = allowed_oauth_hosts("lobsterai");
        for url in [
            "https://lobsterai-server.youdao.com/login",
            "https://lobsterai.youdao.com/portal",
            "https://cstatic.126.net/dummy.js",
            "https://dun.163.com/api/v2/check",
            "https://urs.netease.com/login",
            "https://open.weixin.qq.com/connect/qrconnect",
        ] {
            assert!(
                is_allowed_oauth_url(&url.parse().unwrap(), hosts),
                "应允许 {url}"
            );
        }
        for bad in [
            "http://lobsterai.youdao.com/portal",
            "https://evil.example.com/phish",
        ] {
            assert!(!is_allowed_oauth_url(&bad.parse().unwrap(), hosts));
        }

        let valid_loopback: tauri::Url =
            "http://127.0.0.1:47821/auth/callback?code=c_123&state=nonce-ok"
                .parse()
                .unwrap();
        assert_eq!(
            parse_lobster_callback_url(&valid_loopback, "nonce-ok"),
            Some(Ok("c_123".to_string()))
        );
        assert!(matches!(
            parse_lobster_callback_url(&valid_loopback, "wrong-nonce"),
            Some(Err(_))
        ));

        let valid_deeplink: tauri::Url = "lobsterai://auth/callback?code=c_deep&state=nonce-ok"
            .parse()
            .unwrap();
        assert_eq!(
            parse_lobster_callback_url(&valid_deeplink, "nonce-ok"),
            Some(Ok("c_deep".to_string()))
        );
        let missing_state_deeplink: tauri::Url =
            "lobsterai://auth/callback?code=c_deep".parse().unwrap();
        assert!(matches!(
            parse_lobster_callback_url(&missing_state_deeplink, "nonce-ok"),
            Some(Err(_))
        ));

        let non_cb: tauri::Url = "https://lobsterai.youdao.com/portal".parse().unwrap();
        assert_eq!(parse_lobster_callback_url(&non_cb, "nonce-ok"), None);
    }

    #[test]
    fn doubaowork_oauth_whitelist_allows_official_domains_and_blocks_untrusted() {
        let hosts = allowed_oauth_hosts("doubaowork");
        for url in [
            "https://www.doubao.com/chat/",
            "https://accounts.doubao.com/passport/web/login/",
            "https://open.douyin.com/platform/oauth/connect",
            "https://lf-rc1.yhgfb-cn-static.com/obj/rc-verifycenter/captcha.js",
            "https://passport.feishu.cn/suite/passport/page/login",
        ] {
            assert!(
                is_allowed_oauth_url(&url.parse().unwrap(), hosts),
                "应允许 {url}"
            );
        }
        for bad in [
            "http://www.doubao.com/chat/",
            "https://evil.example.com/steal",
        ] {
            assert!(!is_allowed_oauth_url(&bad.parse().unwrap(), hosts));
        }
    }

    #[test]
    fn doubao_cookie_header_matches_subdomains_skips_expired_non_ascii_and_prefers_host() {
        let entries = [
            RawDoubaoCookie {
                domain: Some(".doubao.com"),
                name: "sessionid",
                value: "wild-session",
                expired: false,
            },
            RawDoubaoCookie {
                domain: Some("www.doubao.com"),
                name: "sessionid",
                value: "host-session",
                expired: false,
            },
            RawDoubaoCookie {
                domain: Some(".doubao.com"),
                name: "sid_tt",
                value: "expired-sid",
                expired: true,
            },
            RawDoubaoCookie {
                domain: Some(".doubao.com"),
                name: "cn_banner",
                value: "豆包中文值",
                expired: false,
            },
            RawDoubaoCookie {
                domain: Some("evil-doubao.com"),
                name: "sid_tt",
                value: "evil-sid",
                expired: false,
            },
            RawDoubaoCookie {
                domain: Some("accounts.doubao.com"),
                name: "odin_tt",
                value: "ok_odin",
                expired: false,
            },
        ];

        let header =
            build_doubao_cookie_header_from_entries(&entries).expect("valid cookie header");
        assert!(header.contains("sessionid=host-session"));
        assert!(header.contains("odin_tt=ok_odin"));
        assert!(!header.contains("wild-session"));
        assert!(!header.contains("expired-sid"));
        assert!(!header.contains("cn_banner"));
        assert!(!header.contains("evil-sid"));
    }

    #[test]
    fn trae_callback_origin_allows_official_and_blocks_cross_origin_injection() {
        let ok_trae = "GET /authorize?userJwt=x HTTP/1.1\r\nOrigin: https://www.trae.cn\r\n\r\n";
        assert_eq!(
            validate_trae_callback_origin(ok_trae).unwrap().as_deref(),
            Some("https://www.trae.cn")
        );

        let ok_referer = "GET /authorize?userJwt=x HTTP/1.1\r\nReferer: https://www.trae.cn/authorization\r\n\r\n";
        assert_eq!(validate_trae_callback_origin(ok_referer).unwrap(), None);

        // 两个头都缺失：必须拒绝，否则网页（no-referrer 的 img/导航）与本地进程
        // 只要猜中随机端口就能把自己的 userJwt 注入用户账号
        let no_headers = "GET /authorize?userJwt=x HTTP/1.1\r\nHost: 127.0.0.1:1234\r\n\r\n";
        assert!(validate_trae_callback_origin(no_headers).is_err());

        let bad_origin =
            "GET /authorize?userJwt=evil HTTP/1.1\r\nOrigin: https://evil.example\r\n\r\n";
        assert!(validate_trae_callback_origin(bad_origin).is_err());

        let bad_http_trae =
            "GET /authorize?userJwt=evil HTTP/1.1\r\nOrigin: http://www.trae.cn\r\n\r\n";
        assert!(validate_trae_callback_origin(bad_http_trae).is_err());

        let bad_referer =
            "GET /authorize?userJwt=evil HTTP/1.1\r\nReferer: https://evil.example/pwn\r\n\r\n";
        assert!(validate_trae_callback_origin(bad_referer).is_err());

        let bad_localhost =
            "GET /authorize?userJwt=evil HTTP/1.1\r\nOrigin: http://127.0.0.1:3000\r\n\r\n";
        assert!(validate_trae_callback_origin(bad_localhost).is_err());
        let bad_localhost_name =
            "GET /authorize?userJwt=evil HTTP/1.1\r\nOrigin: http://localhost:3000\r\n\r\n";
        assert!(validate_trae_callback_origin(bad_localhost_name).is_err());

        let hdrs = trae_cors_headers(Some("https://www.trae.cn"));
        assert!(hdrs.contains("Access-Control-Allow-Origin: https://www.trae.cn"));
        assert!(!hdrs.contains("Access-Control-Allow-Origin: *"));
    }

    #[test]
    fn trae_callback_url_and_payload_matching() {
        let ok: tauri::Url = "http://127.0.0.1:43210/authorize?userJwt=jwt123"
            .parse()
            .unwrap();
        assert!(is_trae_callback_url(&ok, 43210));
        assert!(!is_trae_callback_url(&ok, 43211));
        assert!(!is_trae_callback_url(
            &"https://127.0.0.1:43210/authorize?userJwt=jwt123"
                .parse()
                .unwrap(),
            43210
        ));
        assert!(!is_trae_callback_url(
            &"http://localhost:43210/authorize?userJwt=jwt123"
                .parse()
                .unwrap(),
            43210
        ));
        assert!(!is_trae_callback_url(
            &"http://127.0.0.1:43210/other?userJwt=jwt123"
                .parse()
                .unwrap(),
            43210
        ));

        assert!(trae_callback_has_payload(
            &reqwest::Url::parse("http://127.0.0.1:43210/authorize?userJwt=abc").unwrap()
        ));
        assert!(trae_callback_has_payload(
            &reqwest::Url::parse("http://127.0.0.1:43210/authorize?refreshToken=rt").unwrap()
        ));
        assert!(trae_callback_has_payload(
            &reqwest::Url::parse("http://127.0.0.1:43210/authorize?error=denied").unwrap()
        ));
        assert!(!trae_callback_has_payload(
            &reqwest::Url::parse("http://127.0.0.1:43210/authorize").unwrap()
        ));
        assert!(!trae_callback_has_payload(
            &reqwest::Url::parse("http://127.0.0.1:43210/authorize?userJwt=%20").unwrap()
        ));
    }

    #[test]
    fn codex_callback_url_and_state_validation() {
        let cb: tauri::Url = "http://localhost:1455/auth/callback?code=abc&state=st1"
            .parse()
            .unwrap();
        assert!(is_codex_callback_url(&cb, 1455));
        assert!(is_codex_callback_url(
            &"http://127.0.0.1:1455/auth/callback?code=abc&state=st1"
                .parse()
                .unwrap(),
            1455
        ));
        assert!(!is_codex_callback_url(&cb, 1456));
        assert!(!is_codex_callback_url(
            &"http://localhost:1455/other?code=abc&state=st1"
                .parse()
                .unwrap(),
            1455
        ));
        assert_eq!(
            parse_codex_callback_url(&cb, "st1"),
            CodexCallbackResult::Code("abc".into())
        );
        assert_eq!(
            parse_codex_callback_url(&cb, "wrong"),
            CodexCallbackResult::InvalidState
        );
        assert_eq!(
            parse_codex_callback_url(
                &"http://localhost:1455/auth/callback?error=access_denied&state=st1"
                    .parse()
                    .unwrap(),
                "st1"
            ),
            CodexCallbackResult::Error("access_denied".into())
        );
        assert_eq!(
            parse_codex_callback_url(
                &"http://localhost:1455/auth/callback?state=st1"
                    .parse()
                    .unwrap(),
                "st1"
            ),
            CodexCallbackResult::Empty
        );
    }
}
