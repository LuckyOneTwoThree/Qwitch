//! Trae CN `agent-v3` 任务通道：`POST https://api5-normal.mchost.guru/api/agent/v3/create_agent_task`。
//!
//! 2026-12-21 起 Trae CN 服务端对部分账号的 `llm_utils_chat` 返回 `4011 (access_rejected [U002])`，
//! 而官方桌面端主对话走 SOLO Agent 任务接口 `create_agent_task`（同一账号/设备/Token 正常返回 200）。
//! 线格式依据 MIT 协议的 `magpie-community/plugins` (`packages/trae/agentv3.mjs`) 与
//! `trae2api-hub` (`trae_agent_v3.py`)：
//!
//! - 请求体为 AES-256-GCM 密封：`key = BASE_KEY` 前 8 字节与随机 8 字节 salt 异或（`x-request-pin`），
//!   12 字节随机 nonce，AAD 为 `x-requested-at`（unix 秒），body 为 `base64(nonce || ciphertext || tag)`。
//! - 对话压平为单段 prompt，系统提示词写入 `raw_rules`（`always_apply`），工具打包为名为 `client` 的
//!   MCP Server（`mcp_tool_name` 必须是对象映射，列表会 400）；工具调用回传 `run_mcp` 并在这里解包。
//! - `config_name` 与 `model_name` 必须是基础模型 ID（不能带 `-max` / `@max` 后缀）。

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use chrono::{FixedOffset, Utc};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use uuid::Uuid;

use super::io_frames::{read_bounded_response_text, send_with_head_timeout};
use super::ir::{declared_tool_names, tool_calls_disabled, IrPart, IrRequest, IrRole};
use super::privstream::{self, SseBlockReader, SseSink};
use super::trae::{stable_session_uuid, trae_error_response};
use crate::adapter::trae::TraeChatIdentity;
use crate::domain::{PoolMember, TraeRouteMeta};

pub(crate) const TRAE_V3_BILLING_HOST: &str = "https://api5-normal.mchost.guru";
pub(crate) const TRAE_V3_PATH: &str = "/api/agent/v3/create_agent_task";
const TRAE_V3_UPLOAD_URL_PATH: &str = "/api/ide/v1/get_resource_upload_url";
const TRAE_V3_UPLOAD_COMMIT_PATH: &str = "/api/ide/v1/commit_resource_upload_result";
const OLD_IMAGE_PLACEHOLDER: &str = "[Image from an earlier turn, not re-attached]";
const TRAE_V3_CLIENT_VERSION: &str = "3.4.38";
const TRAE_V3_CLIENT_CODE: &str = "20261124";
const TRAE_V3_APP_ID: &str = "6eefa01c-1036-4c7e-9ca5-d891f63bfcd8";
const TRAE_V3_BASE_KEY_HEX: &str =
    "6195f24ca4d430f8a4833de7db8dac37d148a084e7464a351ffa68585c16b955";

const V3_PREFER_TTL_MS: i64 = 60 * 60 * 1000;
const UPLOADED_IMAGE_TTL_MS: i64 = 60 * 60 * 1000;
const MAX_UPLOADED_IMAGES: usize = 500;
const MAX_ROTATED_CONVS: usize = 512;

fn uploaded_images_map() -> &'static Mutex<HashMap<String, (String, i64)>> {
    static MAP: OnceLock<Mutex<HashMap<String, (String, i64)>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn v3_preferred_map() -> &'static Mutex<HashMap<String, i64>> {
    static MAP: OnceLock<Mutex<HashMap<String, i64>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn rotated_convs_map() -> &'static Mutex<HashMap<(String, String), String>> {
    static MAP: OnceLock<Mutex<HashMap<(String, String), String>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn should_prefer_v3(account_id: &str) -> bool {
    let now = Utc::now().timestamp_millis();
    let mut g = v3_preferred_map().lock().unwrap_or_else(|e| e.into_inner());
    match g.get(account_id).copied() {
        Some(ts) if now.saturating_sub(ts) < V3_PREFER_TTL_MS => true,
        Some(_) => {
            g.remove(account_id);
            false
        }
        None => false,
    }
}

pub(crate) fn mark_v3_preferred(account_id: &str) {
    let now = Utc::now().timestamp_millis();
    let mut g = v3_preferred_map().lock().unwrap_or_else(|e| e.into_inner());
    g.insert(account_id.to_string(), now);
}

pub(crate) fn clear_v3_preferred(account_id: &str) {
    let mut g = v3_preferred_map().lock().unwrap_or_else(|e| e.into_inner());
    g.remove(account_id);
}

/// 账号删除时回收全部 agent-v3 静态缓存表（偏好、会话轮换与已上传图片引用）。
pub(crate) fn forget_account(account_id: &str) {
    clear_v3_preferred(account_id);
    rotated_convs_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(aid, _), _| aid != account_id);
    let prefix = format!("{account_id}:");
    uploaded_images_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|k, _| !k.starts_with(&prefix));
}

fn resolve_v3_conversation_id(account_id: &str, session: Option<&str>) -> String {
    let Some(sk) = session.map(str::trim).filter(|s| !s.is_empty()) else {
        return Uuid::new_v4().to_string();
    };
    let key = (account_id.to_string(), sk.to_string());
    let g = rotated_convs_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(rotated) = g.get(&key) {
        return rotated.clone();
    }
    stable_session_uuid(sk)
}

fn rotate_v3_conversation_id(account_id: &str, session: Option<&str>) -> String {
    let next = Uuid::new_v4().to_string();
    if let Some(sk) = session.map(str::trim).filter(|s| !s.is_empty()) {
        let mut g = rotated_convs_map()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if g.len() >= MAX_ROTATED_CONVS {
            if let Some(k) = g.keys().next().cloned() {
                g.remove(&k);
            }
        }
        g.insert((account_id.to_string(), sk.to_string()), next.clone());
    }
    next
}

// ---------------------------------------------------------------------------
// AES-256-GCM 密封 / 解封
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(crate) struct SealedV3Body {
    pub(crate) body: String,
    pub(crate) pin: String,
    pub(crate) at: String,
}

fn derive_v3_key(salt: [u8; 8]) -> Result<[u8; 32], String> {
    let raw = hex::decode(TRAE_V3_BASE_KEY_HEX).map_err(|e| format!("invalid v3 base key: {e}"))?;
    let mut key = [0u8; 32];
    if raw.len() != 32 {
        return Err("invalid v3 base key length".into());
    }
    key.copy_from_slice(&raw);
    for i in 0..8 {
        key[i] ^= salt[i];
    }
    Ok(key)
}

pub(crate) fn seal_v3_body_with(
    plain: &str,
    salt: [u8; 8],
    nonce: [u8; 12],
    at_secs: i64,
) -> Result<SealedV3Body, String> {
    let key = derive_v3_key(salt)?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| format!("aes init failed: {e}"))?;
    let at = at_secs.to_string();
    let ct = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: plain.as_bytes(),
                aad: at.as_bytes(),
            },
        )
        .map_err(|e| format!("aes encrypt failed: {e}"))?;
    let mut out = Vec::with_capacity(12 + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(SealedV3Body {
        body: BASE64.encode(&out),
        pin: hex::encode(salt),
        at,
    })
}

pub(crate) fn seal_v3_body(plain: &str) -> Result<SealedV3Body, String> {
    use rand::RngCore;
    let mut salt = [0u8; 8];
    let mut nonce = [0u8; 12];
    let mut rng = rand::thread_rng();
    rng.fill_bytes(&mut salt);
    rng.fill_bytes(&mut nonce);
    let at_secs = Utc::now().timestamp();
    seal_v3_body_with(plain, salt, nonce, at_secs)
}

#[cfg(test)]
pub(crate) fn unseal_v3_body(body_b64: &str, pin_hex: &str, at: &str) -> Result<String, String> {
    let salt_bytes = hex::decode(pin_hex).map_err(|e| format!("invalid pin hex: {e}"))?;
    if salt_bytes.len() != 8 {
        return Err("invalid pin length".into());
    }
    let mut salt = [0u8; 8];
    salt.copy_from_slice(&salt_bytes);
    let key = derive_v3_key(salt)?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| format!("aes init failed: {e}"))?;
    let raw = BASE64
        .decode(body_b64)
        .map_err(|e| format!("invalid sealed base64: {e}"))?;
    if raw.len() < 28 {
        return Err("sealed body too short".into());
    }
    let (nonce, ct) = raw.split_at(12);
    let plain = cipher
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ct,
                aad: at.as_bytes(),
            },
        )
        .map_err(|e| format!("aes decrypt failed: {e}"))?;
    String::from_utf8(plain).map_err(|e| format!("invalid utf8 plaintext: {e}"))
}

// ---------------------------------------------------------------------------
// 请求体与请求头构造
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(crate) struct V3ImageBlob {
    pub(crate) data: Vec<u8>,
    pub(crate) mime: &'static str,
    pub(crate) ext: &'static str,
}

#[derive(Debug, Clone)]
pub(crate) struct V3Flattened {
    pub(crate) prompt: String,
    pub(crate) system: String,
    pub(crate) images: Vec<V3ImageBlob>,
}

fn image_kind(raw_mime: &str) -> Option<(&'static str, &'static str)> {
    match raw_mime.trim().to_ascii_lowercase().as_str() {
        "image/png" => Some(("image/png", "png")),
        "image/jpeg" | "image/jpg" => Some(("image/jpeg", "jpg")),
        "image/webp" => Some(("image/webp", "webp")),
        "image/gif" => Some(("image/gif", "gif")),
        _ => None,
    }
}

fn parse_data_uri_base64(raw: &str) -> Option<(&str, &str)> {
    let rest = raw.strip_prefix("data:")?;
    let (meta, b64) = rest.split_once(";base64,")?;
    let mime = meta.split(';').next()?.trim();
    Some((mime, b64.trim()))
}

pub(crate) fn extract_inline_v3_image(
    media_type: &str,
    data_base64: Option<&str>,
    url: Option<&str>,
) -> Option<V3ImageBlob> {
    if let Some(raw_b64) = data_base64.map(str::trim).filter(|s| !s.is_empty()) {
        let (mime_raw, b64) = if let Some((m, payload)) = parse_data_uri_base64(raw_b64) {
            (m, payload)
        } else {
            (media_type, raw_b64)
        };
        let (mime, ext) = image_kind(mime_raw)?;
        let data = BASE64.decode(b64).ok()?;
        if !data.is_empty() {
            return Some(V3ImageBlob { data, mime, ext });
        }
        return None;
    }
    let raw_url = url.map(str::trim).filter(|s| !s.is_empty())?;
    let (mime_raw, b64) = parse_data_uri_base64(raw_url)?;
    let (mime, ext) = image_kind(mime_raw)?;
    let data = BASE64.decode(b64).ok()?;
    if data.is_empty() {
        None
    } else {
        Some(V3ImageBlob { data, mime, ext })
    }
}

fn crc32_hex(data: &[u8]) -> String {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    format!("{:08x}", crc.sum())
}

fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(data))
}

fn find_override_resource_id(v: &Value) -> Option<String> {
    match v {
        Value::Object(map) => {
            if let Some(s) = map
                .get("override_resource_id")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                return Some(s.to_string());
            }
            for child in map.values() {
                if let Some(found) = find_override_resource_id(child) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(find_override_resource_id),
        _ => None,
    }
}

fn unwrap_upload_response(mut val: Value) -> Value {
    if let Value::Object(ref mut map) = val {
        for key in ["Result", "result", "data"] {
            if let Some(Value::Object(inner)) = map.get(key).cloned() {
                for (k, v) in inner {
                    map.insert(k, v);
                }
            }
        }
    }
    val
}

fn normalize_v3_upload_host(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.starts_with("http://") {
        return None;
    }
    let candidate = if trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let url = reqwest::Url::parse(&candidate).ok()?;
    if url.scheme() != "https" {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    const ALLOWED_SUFFIXES: &[&str] = &[
        "mchost.guru",
        "byteintlapi.com",
        "volces.com",
        "byteimg.com",
        "bytedance.com",
        "snssdk.com",
        "zijieapi.com",
        "bytegoofy.com",
        "bytetos.com",
        "doubao.com",
        "doubaocdn.com",
    ];
    let allowed = ALLOWED_SUFFIXES
        .iter()
        .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")));
    if !allowed {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

pub(crate) async fn upload_v3_image(
    client: &reqwest::Client,
    token: &str,
    identity: &TraeChatIdentity,
    blob: &V3ImageBlob,
) -> Result<String, String> {
    let uid = identity.uid.as_str();
    let cache_key = format!(
        "{}|{}",
        if !uid.trim().is_empty() { uid } else { token },
        sha256_hex(&blob.data)
    );
    let now_ms = Utc::now().timestamp_millis();
    {
        let g = uploaded_images_map()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((cached_id, ts)) = g.get(&cache_key) {
            if now_ms.saturating_sub(*ts) < UPLOADED_IMAGE_TTL_MS {
                return Ok(cached_id.clone());
            }
        }
    }

    let ask = |path: &'static str, payload: Value| {
        let url = format!("{TRAE_V3_BILLING_HOST}{path}");
        let req = build_v3_headers_base(client.post(&url), token, identity, None).json(&payload);
        async move {
            let resp = send_with_head_timeout(req, "Trae agent-v3 upload ").await?;
            let status = resp.status();
            let text = read_bounded_response_text(resp, "Trae agent-v3 upload").await?;
            if !status.is_success() {
                return Err(format!("{path} answered {status}: {}", text.trim()));
            }
            let parsed: Value = serde_json::from_str(&text)
                .map_err(|e| format!("{path} invalid JSON response: {e}"))?;
            Ok(unwrap_upload_response(parsed))
        }
    };

    let target_name = format!("{}.{}", Uuid::new_v4(), blob.ext);
    let to = ask(
        TRAE_V3_UPLOAD_URL_PATH,
        json!({ "targets": [target_name], "biz_type": "image" }),
    )
    .await?;
    let store = to
        .get("store_infos")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .ok_or_else(|| "upload response missing store_infos".to_string())?;
    let store_uri = store
        .get("store_uri")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "upload response missing store_uri".to_string())?
        .to_string();
    let store_auth = store.get("auth").and_then(Value::as_str).unwrap_or("");
    let raw_host = match to.get("upload_hosts") {
        Some(Value::Array(arr)) => arr.first().and_then(Value::as_str),
        Some(Value::String(s)) => Some(s.as_str()),
        _ => None,
    }
    .filter(|s| !s.trim().is_empty())
    .ok_or_else(|| "upload response missing upload_hosts".to_string())?;
    let put_host = normalize_v3_upload_host(raw_host)
        .ok_or_else(|| format!("upload host not allowed: {raw_host}"))?;
    let put_url = format!("{put_host}/{}", store_uri.trim_start_matches('/'));
    let put_resp = send_with_head_timeout(
        client
            .put(&put_url)
            .header("Authorization", store_auth)
            .header("Content-CRC32", crc32_hex(&blob.data))
            .header("Content-Type", blob.mime)
            .body(blob.data.clone()),
        "Trae agent-v3 image PUT ",
    )
    .await?;
    if !put_resp.status().is_success() {
        let status = put_resp.status();
        let err_txt = read_bounded_response_text(put_resp, "Trae agent-v3 image PUT")
            .await
            .unwrap_or_default();
        return Err(format!("image PUT answered {status}: {}", err_txt.trim()));
    }
    let session_key = to
        .get("session_key")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let done = ask(
        TRAE_V3_UPLOAD_COMMIT_PATH,
        json!({
            "oids": [store_uri],
            "success_oids": [store_uri],
            "session_key": session_key,
            "biz_type": "image",
        }),
    )
    .await
    .ok();
    let id = done
        .as_ref()
        .and_then(find_override_resource_id)
        .or_else(|| find_override_resource_id(&to))
        .unwrap_or_else(|| store_uri.clone());

    let mut g = uploaded_images_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if g.len() >= MAX_UPLOADED_IMAGES {
        if let Some(oldest_k) = g
            .iter()
            .min_by_key(|(_, (_, ts))| *ts)
            .map(|(k, _)| k.clone())
        {
            g.remove(&oldest_k);
        }
    }
    g.insert(cache_key, (id.clone(), now_ms));
    Ok(id)
}

pub(crate) fn flatten_ir_for_v3(ir_req: &IrRequest) -> Option<V3Flattened> {
    let mut system_parts: Vec<String> = Vec::new();
    if let Some(sys) = ir_req
        .system_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        system_parts.push(sys.to_string());
    }

    let mut call_names: HashMap<String, String> = HashMap::new();
    for msg in &ir_req.messages {
        for part in &msg.parts {
            if let IrPart::ToolCall { id, name, .. } = part {
                if !id.is_empty() && !name.is_empty() {
                    call_names.insert(id.clone(), name.clone());
                }
            }
        }
    }

    // 计算当前轮次边界：仅上传最新 user 块以及上一条 assistant 之后的新图片（含 tool 结果），
    // 更早轮次的图片按官方客户端约定替换为占位符；当前轮次无法内联上传的图片返回 None 回退旧通道。
    let mut end = ir_req.messages.len();
    while end > 0 && ir_req.messages[end - 1].role == IrRole::Assistant {
        end -= 1;
    }
    let mut asked = end;
    while asked > 0 && ir_req.messages[asked - 1].role != IrRole::Assistant {
        asked -= 1;
    }
    let mut user_end = end;
    while user_end > 0 && ir_req.messages[user_end - 1].role != IrRole::User {
        user_end -= 1;
    }
    let mut user_from = user_end;
    while user_from > 0 && ir_req.messages[user_from - 1].role == IrRole::User {
        user_from -= 1;
    }

    let mut images: Vec<V3ImageBlob> = Vec::new();
    let mut lost_latest_image = false;

    let collect_parts =
        |parts: &[IrPart], at: usize, images: &mut Vec<V3ImageBlob>, lost: &mut bool| -> String {
            let mut pieces: Vec<String> = Vec::new();
            for p in parts {
                match p {
                    IrPart::Text(t) if !t.trim().is_empty() => pieces.push(t.clone()),
                    IrPart::Image {
                        media_type,
                        data_base64,
                        url,
                    } => {
                        let is_recent = at >= asked || (at >= user_from && at < user_end);
                        if is_recent {
                            if let Some(blob) = extract_inline_v3_image(
                                media_type,
                                data_base64.as_deref(),
                                url.as_deref(),
                            ) {
                                images.push(blob);
                                pieces.push(format!("[Image #{}]", images.len()));
                                continue;
                            }
                            if at >= asked {
                                *lost = true;
                                continue;
                            }
                        }
                        pieces.push(OLD_IMAGE_PLACEHOLDER.to_string());
                    }
                    _ => {}
                }
            }
            pieces.join("\n").trim().to_string()
        };

    let mut blocks: Vec<String> = Vec::new();
    for (at, msg) in ir_req.messages.iter().enumerate() {
        match msg.role {
            IrRole::System => {
                let text = collect_text_parts(&msg.parts);
                if !text.is_empty() {
                    system_parts.push(text);
                }
            }
            IrRole::User => {
                let text = collect_parts(&msg.parts, at, &mut images, &mut lost_latest_image);
                if !text.is_empty() {
                    blocks.push(format!("User: {text}"));
                }
            }
            IrRole::Assistant => {
                let text = collect_parts(&msg.parts, at, &mut images, &mut lost_latest_image);
                let mut out = if text.is_empty() {
                    "Assistant:".to_string()
                } else {
                    format!("Assistant: {text}")
                };
                let mut has_call = false;
                for part in &msg.parts {
                    if let IrPart::ToolCall {
                        id,
                        name,
                        args_json,
                    } = part
                    {
                        has_call = true;
                        out.push_str(&format!(
                            "\n[Assistant called tool {name} (call_id={id}) with arguments: {args_json}]"
                        ));
                    }
                }
                if !text.is_empty() || has_call {
                    blocks.push(out);
                }
            }
            IrRole::Tool => {
                let mut pushed_result = false;
                let mut extra_parts: Vec<IrPart> = Vec::new();
                for part in &msg.parts {
                    if let IrPart::ToolResult {
                        call_id, content, ..
                    } = part
                    {
                        pushed_result = true;
                        let name_suffix = call_names
                            .get(call_id)
                            .map(|n| format!(", name={n}"))
                            .unwrap_or_default();
                        blocks.push(format!(
                            "Tool result (call_id={call_id}{name_suffix}):\n{content}"
                        ));
                    } else {
                        extra_parts.push(part.clone());
                    }
                }
                if !extra_parts.is_empty() {
                    let text = collect_parts(&extra_parts, at, &mut images, &mut lost_latest_image);
                    if !text.is_empty() {
                        blocks.push(format!("Tool result:\n{text}"));
                    }
                } else if !pushed_result {
                    let text = collect_parts(&msg.parts, at, &mut images, &mut lost_latest_image);
                    if !text.is_empty() {
                        blocks.push(format!("Tool result:\n{text}"));
                    }
                }
            }
        }
    }

    if blocks.is_empty() || lost_latest_image {
        return None;
    }
    Some(V3Flattened {
        prompt: blocks.join("\n\n"),
        system: system_parts.join("\n\n"),
        images,
    })
}

fn collect_text_parts(parts: &[IrPart]) -> String {
    parts
        .iter()
        .filter_map(|p| match p {
            IrPart::Text(t) if !t.trim().is_empty() => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

pub(crate) fn pack_v3_tools(ir_req: &IrRequest) -> (Value, Value, Vec<String>) {
    if tool_calls_disabled(&ir_req.tool_choice) || ir_req.tools.is_empty() {
        return (json!([]), json!({}), Vec::new());
    }
    let only_name: Option<String> = match &ir_req.tool_choice {
        Some(obj @ Value::Object(_)) => obj
            .pointer("/function/name")
            .or_else(|| obj.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        Some(Value::String(s))
            if !matches!(
                s.to_ascii_lowercase().as_str(),
                "auto" | "required" | "any" | ""
            ) =>
        {
            Some(s.trim().to_string())
        }
        _ => None,
    };

    let mut seen = HashSet::new();
    let mut tool_defs = Vec::new();
    let mut names = Vec::new();

    for t in &ir_req.tools {
        let fn_obj = t.get("function").filter(|v| v.is_object()).unwrap_or(t);
        let name = fn_obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if name.is_empty() || !seen.insert(name.to_string()) {
            continue;
        }
        if only_name.as_deref().is_some_and(|only| only != name) {
            continue;
        }
        let desc = fn_obj
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("");
        let schema_str = match fn_obj
            .get("parameters")
            .or_else(|| fn_obj.get("input_schema"))
        {
            Some(Value::String(s)) => s.clone(),
            Some(v) => serde_json::to_string(v)
                .unwrap_or_else(|_| r#"{"type":"object","properties":{}}"#.into()),
            None => r#"{"type":"object","properties":{}}"#.to_string(),
        };
        names.push(name.to_string());
        tool_defs.push(json!({
            "name": name,
            "full_label": format!("client_{name}"),
            "description": desc,
            "input_schema": schema_str,
        }));
    }

    if tool_defs.is_empty() {
        return (json!([]), json!({}), Vec::new());
    }
    let list = json!([{
        "server_name": "client",
        "defer_loading_server_name": "client",
        "tools": tool_defs,
    }]);
    let name_map = json!({ "client": names });
    (list, name_map, names)
}

fn tool_note(names: &[String]) -> String {
    if names.is_empty() {
        return String::new();
    }
    format!(
        "Available tools: {}.\nOnly these can be run in this conversation. Call one through run_mcp, with server_name \"client\" and tool_name exactly as written here. A call to any other name fails, even if an earlier turn made one.",
        names.join(", ")
    )
}

fn shanghai_day_strings() -> (String, String) {
    let tz = FixedOffset::east_opt(8 * 3600).expect("valid +08:00 offset");
    let now = Utc::now().with_timezone(&tz);
    (
        now.format("%Y-%m-%d").to_string(),
        now.format("%Y%m%d 00:00:00, %A").to_string(),
    )
}

fn random_hex_12() -> String {
    use rand::RngCore;
    let mut b = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

fn v3_platform_fields(identity: &TraeChatIdentity) -> (&str, &str, &str, &str) {
    let device_type = if identity.device_type.trim().is_empty() {
        "windows"
    } else {
        identity.device_type.trim()
    };
    let system_type = match device_type.to_ascii_lowercase().as_str() {
        "mac" | "macos" | "darwin" => "macOS",
        "win" | "windows" => "Windows",
        _ => "Linux",
    };
    let os_version = if identity.os_version.trim().is_empty() {
        "Windows 11 Pro"
    } else {
        identity.os_version.trim()
    };
    let terminal_shell_type = match system_type {
        "Windows" => "powershell7+",
        "macOS" => "zsh",
        _ => "bash",
    };
    (device_type, system_type, os_version, terminal_shell_type)
}

fn v3_header_value(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii() && !c.is_ascii_control())
        .collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_v3_task_body(
    ir_req: &IrRequest,
    token: &str,
    identity: &TraeChatIdentity,
    base_model: &str,
    conv_id: &str,
    effort: Option<&str>,
    flat: &V3Flattened,
    image_ids: &[String],
) -> Option<Value> {
    if flat.images.len() != image_ids.len() {
        return None;
    }
    let uid = identity.uid.as_str();
    let device_id = identity.device_id.as_str();
    let (_device_type, system_type, os_version, terminal_shell_type) = v3_platform_fields(identity);
    let system = &flat.system;
    let (mcp_tool_list, mcp_tool_name, tool_names) = pack_v3_tools(ir_req);
    let note = tool_note(&tool_names);
    let prompt = if note.is_empty() {
        flat.prompt.clone()
    } else {
        format!("{}\n\n{note}", flat.prompt)
    };
    let mut query_items = vec![json!({
        "type": "text",
        "data": { "content": prompt },
    })];
    let mut input_messages = vec![json!({
        "type": "text",
        "text_content": prompt,
    })];
    for id in image_ids {
        query_items.push(json!({
            "type": "image",
            "data": { "image_id": id },
        }));
        input_messages.push(json!({
            "type": "image",
            "image_id": id,
        }));
    }
    let query = serde_json::to_string(&query_items).ok()?;
    let (date_str, stamp_str) = shanghai_day_strings();
    let unique_user = if !device_id.trim().is_empty() {
        device_id
    } else {
        uid
    };
    let mut variables = Map::new();
    for part in [
        json!({
            "agent_name": "Agent",
            "agent_type": "solo_agent",
            "is_solo_mode": true,
            "is_in_chat_mode": false,
            "is_in_plan_v2": true,
            "finish_tool_name": "finish",
            "response_can_be_text": true,
            "native_function_call": true,
            "is_auto_mode": false,
            "powered_by": base_model,
            "date": date_str,
            "current_time": stamp_str,
            "user_timezone": "Asia/Shanghai",
            "workspace_folder": "",
            "workspace_folders": "",
            "workspace_rule": "",
            "global_rule": "",
            "left_turns": Value::Null,
            "enable_multi_agent_reader": false,
            "sub_agents": Value::Null,
            "parent_agent_instruction": Value::Null,
            "user_auto_run_prompt": Value::Null,
            "custom_agent_prompt": if system.is_empty() { Value::Null } else { json!(system) },
            "system_type": system_type,
            "locale": "zh-cn",
            "language_settings": "zh-cn",
            "environment_context": "",
            "os_version": os_version,
            "available_commands": Value::Null,
            "actived_environments": "",
            "supported_environments": "",
            "init_env_enabled": "true",
            "has_terminal_info": true,
            "max_terminals_count": 5,
            "available_terminals_count": 0,
            "available_terminals": "<available_terminal>\nNo available terminals. Running command will automatically create a new terminal.\n</available_terminal>",
            "terminal_shell_type": terminal_shell_type,
            "memory_info": Value::Null,
        }),
        json!({
            "project_chat_memory_folder": "",
            "chat_memory_folder": "",
            "project_id_for_chat_memory": "",
            "enable_chat_memory_with_history": false,
            "enable_todo_list": true,
            "empty_todo_list": true,
            "current_filename": "",
            "brand": "Trae",
            "hash_workspace": false,
            "hash_code": 0,
            "hash_file": 0,
            "hash_folder": 0,
            "is_command": false,
            "identifier": "",
            "is_inline_chat": false,
            "badge_clickable": true,
            "workspace_path": "",
            "file_path": Value::Null,
            "is_workspace_folder_changed": false,
            "is_worktree": false,
            "home_dir": "",
            "unique_user_id": unique_user,
            "workspace_id": "",
            "user_data_dir": "",
            "skills_dir": Value::Null,
            "vm_session_base_dir": Value::Null,
            "work_dir": Value::Null,
            "upload_dir": Value::Null,
            "design_libraries_dir": Value::Null,
            "enable_terminal_tool": Value::Null,
            "enable_plan_mode": Value::Null,
            "language": "",
            "raw_input": prompt,
            "input": prompt,
            "doc_type": "",
            "sandbox_mode_enabled": "true",
            "sandbox_filesystem_config": "",
            "sandbox_network_config": Value::Null,
            "ralph_loop_context": Value::Null,
            "is_scheduled_task": Value::Null,
        }),
    ] {
        if let Value::Object(map) = part {
            variables.extend(map);
        }
    }
    let variables = Value::Object(variables);
    let raw_rules = if system.is_empty() {
        json!([])
    } else {
        json!([{
            "file_path": "SYSTEM_INSTRUCTIONS.md",
            "content": system,
            "rule_type": "always_apply",
        }])
    };
    let mut body_map = Map::new();
    for part in [
        json!({
            "agent_id": Value::Null,
            "tunnel_id": Value::Null,
            "is_custom_model": false,
            "provider": "",
            "conversation_id": conv_id,
            "session_id": random_hex_12(),
            "user_id": uid,
            "device_id": device_id,
            "ide_version": TRAE_V3_CLIENT_VERSION,
            "plugin_channel": "stable_cn",
            "agent_type": "solo_agent",
            "function": "solo_agent",
            "config_name": base_model,
            "model_name": base_model,
            "config_source": 1,
            "agent_version": "v3",
            "mode_type": 2,
            "is_solo_mode": true,
            "session_type": "side_chat",
            "permission_profile_id": "auto_approval",
            "extra": {
                "auth_token": token,
                "user_scope": "marscode",
            },
            "query": query,
            "user_input": {
                "id": random_hex_12(),
                "messages": input_messages,
                "query": query,
            },
        }),
        json!({
            "history_id_list": [],
            "missing_history": Value::Null,
            "available_tool_list": [],
            "mcp_tool_list": mcp_tool_list,
            "mcp_tool_name": mcp_tool_name,
            "render_context": {
                "variables": serde_json::to_string(&variables).unwrap_or_else(|_| "{}".into()),
                "references": {},
            },
            "request_seq": 1,
            "queue_id": Value::Null,
            "custom_agent_list": [],
            "custom_subagent_info": {},
            "extra_config": {
                "disable_parallel_agent": true,
                "enable_todo_list": true,
                "enable_core_memory": false,
                "enable_ask_user_question_tool_user_config": true,
                "enable_init_command_user_config": false,
                "enable_chat_memory_user_config": false,
                "enable_cloud_memory_client_config": false,
                "disable_exit_plan_mode_tool": true,
                "visible_session_ids": Value::Null,
                "hooks_configured": false,
            },
            "skill_list": [],
            "skill_list_changed": false,
            "access_type": 0,
            "is_remote_req": false,
            "mcp_folder_base_path": "",
            "enable_decouple_model_extra_config": true,
            "history_message_limit": 600,
            "raw_rules": raw_rules,
        }),
    ] {
        if let Value::Object(map) = part {
            body_map.extend(map);
        }
    }
    let mut body = Value::Object(body_map);
    if let Some(eff) = effort.filter(|s| !s.trim().is_empty()) {
        body["reasoning_effort_level"] = json!(eff.trim());
    }
    Some(body)
}

fn build_v3_headers_base(
    req: reqwest::RequestBuilder,
    token: &str,
    identity: &TraeChatIdentity,
    sealed: Option<&SealedV3Body>,
) -> reqwest::RequestBuilder {
    use rand::RngCore;
    let mut trace_b = [0u8; 16];
    let mut span_b = [0u8; 8];
    let mut rng = rand::thread_rng();
    rng.fill_bytes(&mut trace_b);
    rng.fill_bytes(&mut span_b);
    let trace = hex::encode(trace_b);
    let span = hex::encode(span_b);
    let (device_type, _system_type, os_version, _terminal_shell_type) =
        v3_platform_fields(identity);
    let device_type = v3_header_value(device_type).unwrap_or_else(|| "windows".to_string());
    let os_version = v3_header_value(os_version).unwrap_or_else(|| "Windows 11 Pro".to_string());
    let device_brand = identity
        .device_brand
        .as_deref()
        .and_then(v3_header_value)
        .unwrap_or_else(|| "All%20Series".to_string());
    let device_cpu = if std::env::consts::ARCH == "aarch64" {
        "ARM64"
    } else {
        "x64"
    };
    let mut out = req
        .header("Content-Type", "application/json")
        .header(
            "Accept",
            if sealed.is_some() {
                "text/event-stream"
            } else {
                "application/json"
            },
        )
        .header("User-Agent", "TraeClient/TTNet")
        .header("Authorization", format!("Cloud-IDE-JWT {token}"))
        .header("X-Cloudide-Token", token)
        .header("X-Ide-Token", token)
        .header("X-Uid", &identity.uid)
        .header("X-App-Id", TRAE_V3_APP_ID)
        .header("App-Version", TRAE_V3_CLIENT_VERSION)
        .header("X-App-Version", TRAE_V3_CLIENT_VERSION)
        .header("X-Ide-Version", TRAE_V3_CLIENT_VERSION)
        .header("X-Ide-Version-Code", TRAE_V3_CLIENT_CODE)
        .header("X-App-Version-Code", TRAE_V3_CLIENT_CODE)
        .header("X-Ide-Version-Type", "stable")
        .header("X-Plugin-Channel", "stable_cn")
        .header("Package-Type", "stable_cn")
        .header("X-Device-Id", &identity.device_id)
        .header("X-Machine-Id", &identity.device_id)
        .header("X-Device-Type", &device_type)
        .header("X-Device-Cpu", device_cpu)
        .header("X-OS-Version", &os_version)
        .header("X-Device-Brand", &device_brand)
        .header("Request-Traffic-Type", "prod")
        .header("X-User-Region", "CN")
        .header("X-Harness", "1")
        .header("X-Bridge-Transport", "aha")
        .header("X-Agent-Host-Type", "0")
        .header("X-Lgw-Req-Sdk-Type", "3")
        .header("X-Custom-Trace-Id", &trace)
        .header("Traceparent", format!("00-{trace}-{span}-01"))
        .header("X-Flow-Traceparent", format!("04-{trace}-{span}-01"))
        .header("X-Request-Id", format!("req_{}", Uuid::new_v4()))
        .header("X-Trae-Request-Id", Uuid::new_v4().to_string());
    if let Some(s) = sealed {
        let at_ms = Utc::now().timestamp_millis().to_string();
        out = out
            .header("X-Request-Pin", &s.pin)
            .header("X-Requested-At", &s.at)
            .header("X-Requested-At-Ms", &at_ms);
    }
    out
}

pub(crate) fn build_v3_request(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    identity: &TraeChatIdentity,
    sealed: &SealedV3Body,
) -> reqwest::RequestBuilder {
    build_v3_headers_base(client.post(url), token, identity, Some(sealed)).body(sealed.body.clone())
}

// ---------------------------------------------------------------------------
// SSE 解析、run_mcp 解包与 OpenAI chunk 转换
// ---------------------------------------------------------------------------

pub(crate) fn parse_sse_block(block: &str) -> (String, String) {
    let mut event = String::new();
    let mut data_lines = Vec::new();
    for raw_line in block.lines() {
        let line = raw_line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("event:") {
            event = rest.trim().to_ascii_lowercase();
        } else if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.strip_prefix(' ').unwrap_or(rest));
        }
    }
    (event, data_lines.join("\n"))
}

pub(crate) fn v3_block_error(block: &str) -> Option<(Option<String>, String)> {
    let (event, raw_data) = parse_sse_block(block);
    let trimmed = raw_data.trim();
    if trimmed.is_empty() && event != "error" {
        return None;
    }
    let val = serde_json::from_str::<Value>(trimmed).ok();
    if event == "error" {
        if let Some(v) = val {
            let code = v
                .get("code")
                .or_else(|| v.pointer("/error/code"))
                .map(|c| match c {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                });
            let msg = v
                .get("message")
                .or_else(|| v.get("msg"))
                .or_else(|| v.pointer("/error/message"))
                .and_then(Value::as_str)
                .unwrap_or("Trae agent-v3 returned an error")
                .to_string();
            return Some((code, msg));
        }
        return Some((
            None,
            if trimmed.is_empty() {
                "Trae agent-v3 returned an error".to_string()
            } else {
                trimmed.to_string()
            },
        ));
    }
    if event.is_empty() {
        if let Some(v) = val {
            let has_content = v.get("thought").is_some() || v.get("content").is_some();
            if !has_content && (v.get("code").is_some() || v.get("error").is_some()) {
                let code = v
                    .get("code")
                    .or_else(|| v.pointer("/error/code"))
                    .map(|c| match c {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    });
                let msg = v
                    .get("message")
                    .or_else(|| v.get("msg"))
                    .or_else(|| v.pointer("/error/message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Trae agent-v3 returned an error")
                    .to_string();
                return Some((code, msg));
            }
        }
    }
    None
}

pub(crate) fn v3_block_is_decisive(block: &str) -> bool {
    if v3_block_error(block).is_some() {
        return true;
    }
    let (event, _) = parse_sse_block(block);
    matches!(
        event.as_str(),
        "thought" | "output" | "message" | "tool_call" | "turn_completion" | "done" | "chat_done"
    )
}

#[derive(Default)]
struct ArgAccum {
    is_str: bool,
    text: String,
    raw: Option<Value>,
}

pub(crate) fn merge_v3_arg_pieces(pieces: &[Value]) -> Map<String, Value> {
    let mut keys: Vec<(String, ArgAccum)> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();
    for piece in pieces {
        let parsed: Option<Value> = match piece {
            Value::String(s) => serde_json::from_str::<Value>(s).ok(),
            Value::Object(_) => Some(piece.clone()),
            _ => None,
        };
        let Some(Value::Object(obj)) = parsed else {
            continue;
        };
        for (k, v) in obj {
            let idx = if let Some(&i) = index_by_key.get(&k) {
                i
            } else {
                let i = keys.len();
                index_by_key.insert(k.clone(), i);
                keys.push((k, ArgAccum::default()));
                i
            };
            let entry = &mut keys[idx].1;
            match v {
                Value::String(s) => {
                    if s.is_empty() {
                        continue;
                    }
                    entry.is_str = true;
                    if !entry.text.is_empty() && s.starts_with(&entry.text) {
                        entry.text = s;
                    } else {
                        entry.text.push_str(&s);
                    }
                }
                other => {
                    entry.raw = Some(other);
                }
            }
        }
    }
    let mut out = Map::new();
    for (k, entry) in keys {
        if entry.is_str {
            out.insert(k, Value::String(entry.text));
        } else if let Some(raw) = entry.raw {
            out.insert(k, raw);
        }
    }
    out
}

fn plain_tool_name(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '_' | '.' | '-'))
        .flat_map(char::to_lowercase)
        .collect()
}

pub(crate) fn unwrap_v3_call(
    name: &str,
    args: Map<String, Value>,
    declared: &HashSet<String>,
) -> (String, Value) {
    let (mut resolved_name, mut resolved_args) = if name == "run_mcp" {
        let inner = args
            .get("tool_name")
            .or_else(|| args.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if inner.is_empty() {
            return (name.to_string(), Value::Object(args));
        }
        let mut inner_name = inner.to_string();
        if !declared.contains(&inner_name) {
            if let Some(stripped) = inner_name.strip_prefix("client_") {
                if declared.contains(stripped) {
                    inner_name = stripped.to_string();
                }
            }
        }
        let raw_args = args.get("args").or_else(|| args.get("arguments"));
        let parsed_args = match raw_args {
            Some(Value::Object(m)) => Value::Object(m.clone()),
            Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
                Ok(Value::Object(m)) => Value::Object(m),
                _ => json!({ "arguments": s }),
            },
            _ => json!({}),
        };
        (inner_name, parsed_args)
    } else {
        (name.to_string(), Value::Object(args))
    };

    if !declared.contains(&resolved_name) {
        let target = plain_tool_name(&resolved_name);
        let matches: Vec<&String> = declared
            .iter()
            .filter(|d| plain_tool_name(d) == target)
            .collect();
        if matches.len() == 1 {
            resolved_name = matches[0].clone();
        }
    }
    if !resolved_args.is_object() {
        resolved_args = json!({});
    }
    (resolved_name, resolved_args)
}

#[derive(Debug, Clone, Default)]
struct V3Usage {
    prompt_tokens: u64,
    completion_tokens: u64,
    cached_tokens: u64,
    reasoning_tokens: u64,
    has_cache_detail: bool,
}

fn parse_v3_usage(val: &Value) -> Option<V3Usage> {
    let u = val.get("usage").filter(|v| v.is_object()).unwrap_or(val);
    let prompt = u
        .get("prompt_tokens")
        .or_else(|| u.get("input_tokens"))
        .and_then(Value::as_u64)?;
    let completion = u
        .get("completion_tokens")
        .or_else(|| u.get("output_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cached_opt = u
        .pointer("/prompt_tokens_details/cached_tokens")
        .or_else(|| u.get("cache_read_input_tokens"))
        .and_then(Value::as_u64);
    let reasoning = u
        .pointer("/completion_tokens_details/reasoning_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Some(V3Usage {
        prompt_tokens: prompt,
        completion_tokens: completion,
        cached_tokens: cached_opt.unwrap_or(0),
        reasoning_tokens: reasoning,
        has_cache_detail: cached_opt.is_some(),
    })
}

fn aggregate_v3_usage(calls: &[V3Usage]) -> Option<Value> {
    let mut distinct: Vec<&V3Usage> = Vec::new();
    for (i, u) in calls.iter().enumerate() {
        if calls
            .get(i + 1)
            .is_some_and(|next| next.prompt_tokens == u.prompt_tokens)
        {
            continue;
        }
        distinct.push(u);
    }
    if distinct.is_empty() {
        return None;
    }
    let first = distinct[0];
    let completion_tokens: u64 = distinct.iter().map(|u| u.completion_tokens).sum();
    let reasoning_tokens: u64 = distinct.iter().map(|u| u.reasoning_tokens).sum();
    let mut out = json!({
        "prompt_tokens": first.prompt_tokens,
        "completion_tokens": completion_tokens,
        "total_tokens": first.prompt_tokens.saturating_add(completion_tokens),
    });
    if first.has_cache_detail {
        out["prompt_tokens_details"] = json!({ "cached_tokens": first.cached_tokens });
    }
    if reasoning_tokens > 0 {
        out["completion_tokens_details"] = json!({ "reasoning_tokens": reasoning_tokens });
    }
    Some(out)
}

fn sse_chunk(id: &str, model: &str, delta: Value, finish_reason: Value) -> Vec<u8> {
    let payload = json!({
        "id": id,
        "object": "chat.completion.chunk",
        "model": model,
        "choices": [{
            "index": 0,
            "delta": delta,
            "finish_reason": finish_reason,
        }],
    });
    format!("data: {payload}\n\n").into_bytes()
}

fn map_v3_finish(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "end_turn" | "stop" => Some("stop"),
        "tool_use" | "tool_calls" => Some("tool_calls"),
        "max_tokens" | "length" => Some("length"),
        "content_filter" => Some("content_filter"),
        _ => None,
    }
}

struct V3CallAccum {
    id: String,
    name: String,
    pieces: Vec<Value>,
}

struct V3StreamState {
    resp_id: String,
    model: String,
    declared: HashSet<String>,
    calls: Vec<V3CallAccum>,
    call_idx_by_key: HashMap<String, usize>,
    usages: Vec<V3Usage>,
    finish_reason: Option<&'static str>,
    saw_done: bool,
    saw_text: bool,
}

impl V3StreamState {
    fn new(model: &str, declared: HashSet<String>) -> Self {
        Self {
            resp_id: format!("chatcmpl-traev3-{}", Uuid::new_v4().simple()),
            model: model.to_string(),
            declared,
            calls: Vec::new(),
            call_idx_by_key: HashMap::new(),
            usages: Vec::new(),
            finish_reason: None,
            saw_done: false,
            saw_text: false,
        }
    }

    fn on_block(&mut self, block: &str) -> Vec<u8> {
        let (event, raw_data) = parse_sse_block(block);
        let Ok(d) = serde_json::from_str::<Value>(raw_data.trim()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        match event.as_str() {
            "thought" | "output" | "message" => {
                if let Some(r) = d.get("reasoning_content").and_then(Value::as_str) {
                    if !r.is_empty() {
                        out.extend_from_slice(&sse_chunk(
                            &self.resp_id,
                            &self.model,
                            json!({ "reasoning_content": r }),
                            Value::Null,
                        ));
                    }
                }
                let text = if event == "thought" {
                    d.get("thought").and_then(Value::as_str)
                } else {
                    d.get("response")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .or_else(|| d.get("content").and_then(Value::as_str))
                };
                if let Some(t) = text {
                    if !t.is_empty() {
                        self.saw_text = true;
                        out.extend_from_slice(&sse_chunk(
                            &self.resp_id,
                            &self.model,
                            json!({ "content": t }),
                            Value::Null,
                        ));
                    }
                }
            }
            "tool_call" => {
                let id = d
                    .get("toolcall_id")
                    .or_else(|| d.get("tool_call_id"))
                    .or_else(|| d.get("toolCallId"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let name = d
                    .get("tool_name")
                    .or_else(|| d.get("name"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if id.is_empty() && name.is_empty() {
                    return Vec::new();
                }
                let key = if !id.is_empty() {
                    id.to_string()
                } else {
                    format!("name:{name}")
                };
                let existing = if !id.is_empty() {
                    self.call_idx_by_key.get(&key).copied()
                } else {
                    self.calls
                        .iter()
                        .position(|c| c.name == name)
                        .or_else(|| self.call_idx_by_key.get(&key).copied())
                };
                let idx = if let Some(i) = existing {
                    i
                } else {
                    let i = self.calls.len();
                    self.call_idx_by_key.insert(key, i);
                    self.calls.push(V3CallAccum {
                        id: if !id.is_empty() {
                            id.to_string()
                        } else {
                            format!("call_{}", Uuid::new_v4().simple())
                        },
                        name: name.to_string(),
                        pieces: Vec::new(),
                    });
                    i
                };
                if !name.is_empty() {
                    self.calls[idx].name = name.to_string();
                }
                if let Some(args) = d.get("arguments").or_else(|| d.get("args")) {
                    if !(args.is_null() || args.as_str() == Some("")) {
                        self.calls[idx].pieces.push(args.clone());
                    }
                }
            }
            "token_usage" => {
                if let Some(u) = parse_v3_usage(&d) {
                    self.usages.push(u);
                }
            }
            "turn_completion" | "done" | "chat_done" => {
                self.saw_done = true;
                if let Some(raw_f) = d
                    .get("finish_reason")
                    .or_else(|| d.get("stop_reason"))
                    .and_then(Value::as_str)
                {
                    if let Some(mapped) = map_v3_finish(raw_f) {
                        self.finish_reason = Some(mapped);
                    }
                }
            }
            _ => {}
        }
        out
    }

    fn tool_call_frames(&self) -> (Vec<u8>, usize) {
        let mut out = Vec::new();
        let mut emitted_calls = 0usize;
        for c in &self.calls {
            let merged = merge_v3_arg_pieces(&c.pieces);
            let (name, args) = unwrap_v3_call(&c.name, merged, &self.declared);
            if name.is_empty() {
                continue;
            }
            let args_str = serde_json::to_string(&args).unwrap_or_else(|_| "{}".into());
            out.extend_from_slice(&sse_chunk(
                &self.resp_id,
                &self.model,
                json!({
                    "tool_calls": [{
                        "index": emitted_calls,
                        "id": c.id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": args_str,
                        }
                    }]
                }),
                Value::Null,
            ));
            emitted_calls += 1;
        }
        (out, emitted_calls)
    }

    /// 中断收尾：补发已缓冲的工具调用，但不补发 finish_reason / usage / `[DONE]`。
    /// 调用方随后会补一帧结构化 error，与 `run_trae_stream` 的 `settle_aborted` 对齐。
    fn settle_aborted(&self) -> Vec<u8> {
        self.tool_call_frames().0
    }

    fn finish(self) -> Vec<u8> {
        let mut out = Vec::new();
        let (calls_out, emitted_calls) = self.tool_call_frames();
        out.extend_from_slice(&calls_out);
        if !self.saw_done && !self.saw_text && emitted_calls == 0 {
            let err = json!({
                "error": {
                    "message": "Trae agent-v3 ended before turn completion",
                    "type": "trae_error"
                }
            });
            out.extend_from_slice(format!("data: {err}\n\n").as_bytes());
            return out;
        }
        let finish = if !self.saw_done {
            "length"
        } else if emitted_calls > 0
            && !matches!(self.finish_reason, Some("length") | Some("content_filter"))
        {
            "tool_calls"
        } else {
            self.finish_reason.unwrap_or("stop")
        };
        out.extend_from_slice(&sse_chunk(
            &self.resp_id,
            &self.model,
            json!({}),
            json!(finish),
        ));
        if let Some(usage) = aggregate_v3_usage(&self.usages) {
            let payload = json!({
                "id": self.resp_id,
                "object": "chat.completion.chunk",
                "model": self.model,
                "choices": [],
                "usage": usage,
            });
            out.extend_from_slice(format!("data: {payload}\n\n").as_bytes());
        }
        out.extend_from_slice(b"data: [DONE]\n\n");
        out
    }
}

async fn abort_v3_stream(state: &V3StreamState, sink: &SseSink, err: Value) {
    let tail = state.settle_aborted();
    if !tail.is_empty() && !sink.send(tail).await {
        return;
    }
    let _ = sink.send(format!("data: {err}\n\n").into_bytes()).await;
}

async fn run_trae_v3_stream(
    mut resp: reqwest::Response,
    mut reader: SseBlockReader,
    mut state: V3StreamState,
    sink: SseSink,
) {
    if !sink
        .send(sse_chunk(
            &state.resp_id,
            &state.model,
            json!({ "role": "assistant" }),
            Value::Null,
        ))
        .await
    {
        return;
    }

    while let Some(block) = reader.pop_block() {
        if let Some((code, msg)) = v3_block_error(&block) {
            let err = json!({
                "error": { "code": code, "message": msg, "type": "trae_error" }
            });
            abort_v3_stream(&state, &sink, err).await;
            return;
        }
        let chunk = state.on_block(&block);
        if !sink.send(chunk).await {
            return;
        }
    }

    let mut keepalive = tokio::time::interval(super::sse_frames::SSE_CLIENT_KEEPALIVE_INTERVAL);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    keepalive.tick().await;
    let mut idle_deadline = tokio::time::Instant::now() + super::io_frames::SSE_RELAY_IDLE_TIMEOUT;
    let mut total_bytes: u64 = 0;
    loop {
        tokio::select! {
            _ = sink.closed() => {
                return;
            }
            _ = keepalive.tick() => {
                if !sink.send(b": keep-alive\n\n".to_vec()).await {
                    return;
                }
            }
            item = resp.chunk() => {
                match item {
                    Ok(Some(bytes)) => {
                        idle_deadline = tokio::time::Instant::now() + super::io_frames::SSE_RELAY_IDLE_TIMEOUT;
                        total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                        if total_bytes > super::io_frames::MAX_UPSTREAM_BODY {
                            let err = json!({
                                "error": { "message": "Trae agent-v3 stream exceeded the size limit", "type": "trae_error" }
                            });
                            abort_v3_stream(&state, &sink, err).await;
                            return;
                        }
                        reader.push(&bytes);
                        if reader.overflowed() {
                            let err = json!({
                                "error": { "message": "Trae agent-v3 SSE frame exceeded the buffer limit", "type": "trae_error" }
                            });
                            abort_v3_stream(&state, &sink, err).await;
                            return;
                        }
                        while let Some(block) = reader.pop_block() {
                            if let Some((code, msg)) = v3_block_error(&block) {
                                let err = json!({
                                    "error": { "code": code, "message": msg, "type": "trae_error" }
                                });
                                abort_v3_stream(&state, &sink, err).await;
                                return;
                            }
                            let chunk = state.on_block(&block);
                            if !sink.send(chunk).await {
                                return;
                            }
                        }
                    }
                    Ok(None) => {
                        reader.finish();
                        if reader.overflowed() {
                            let err = json!({
                                "error": { "message": "Trae agent-v3 SSE frame exceeded the buffer limit", "type": "trae_error" }
                            });
                            abort_v3_stream(&state, &sink, err).await;
                            return;
                        }
                        while let Some(block) = reader.pop_block() {
                            if let Some((code, msg)) = v3_block_error(&block) {
                                let err = json!({
                                    "error": { "code": code, "message": msg, "type": "trae_error" }
                                });
                                abort_v3_stream(&state, &sink, err).await;
                                return;
                            }
                            let chunk = state.on_block(&block);
                            if !sink.send(chunk).await {
                                return;
                            }
                        }
                        break;
                    }
                    Err(e) => {
                        let err = json!({
                            "error": {
                                "message": format!("Trae agent-v3 stream error: {}", super::io_frames::format_reqwest_error_chain(e)),
                                "type": "trae_error"
                            }
                        });
                        abort_v3_stream(&state, &sink, err).await;
                        return;
                    }
                }
            }
            _ = tokio::time::sleep_until(idle_deadline) => {
                let err = json!({
                    "error": { "message": "Trae agent-v3 stream idle timeout", "type": "trae_error" }
                });
                abort_v3_stream(&state, &sink, err).await;
                return;
            }
        }
    }

    let _ = sink.send(state.finish()).await;
}

fn is_v3_rotatable_4011(status: u16, code: Option<&str>, msg: &str) -> bool {
    if status == 429 {
        return false;
    }
    super::trae::is_trae_4011_refusal(code, msg)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn send_trae_agent_v3_stream(
    client: &reqwest::Client,
    member: &PoolMember,
    token: &str,
    identity: &TraeChatIdentity,
    ir_req: &IrRequest,
    route: &TraeRouteMeta,
) -> Result<Option<reqwest::Response>, String> {
    let Some(flat) = flatten_ir_for_v3(ir_req) else {
        return Ok(None);
    };
    let mut image_ids = Vec::with_capacity(flat.images.len());
    for blob in &flat.images {
        match upload_v3_image(client, token, identity, blob).await {
            Ok(id) => image_ids.push(id),
            Err(err) => {
                eprintln!("Qwitch Trae agent-v3 图片上传失败，回退 llm_utils_chat: {err}");
                return Ok(None);
            }
        }
    }

    let base_model = route
        .config_name
        .trim_end_matches("-max")
        .trim_end_matches("@max");
    let effort = ir_req
        .thinking
        .and_then(|mode| super::reasoning::trae_reasoning_effort(mode, &route.reasoning_levels));
    let url = format!("{TRAE_V3_BILLING_HOST}{TRAE_V3_PATH}");
    let mut conv_id = resolve_v3_conversation_id(&member.account_id, ir_req.session.as_deref());

    for attempt in 0..2 {
        let Some(body_val) = build_v3_task_body(
            ir_req, token, identity, base_model, &conv_id, effort, &flat, &image_ids,
        ) else {
            return Ok(None);
        };
        let plain = serde_json::to_string(&body_val).map_err(|e| e.to_string())?;
        let sealed = seal_v3_body(&plain)?;
        let req = build_v3_request(client, &url, token, identity, &sealed);
        let mut resp = send_with_head_timeout(req, "Trae agent-v3 ").await?;
        let status = resp.status();
        if !status.is_success() {
            let raw = read_bounded_response_text(resp, "Trae agent-v3").await?;
            let msg = raw.trim().to_string();
            let rotatable = is_v3_rotatable_4011(status.as_u16(), None, &msg);
            if attempt == 0 && rotatable {
                conv_id = rotate_v3_conversation_id(&member.account_id, ir_req.session.as_deref());
                continue;
            }
            let code = rotatable.then(|| "4011".to_string());
            return Ok(Some(trae_error_response(status.as_u16(), code, &msg)));
        }

        let mut reader = SseBlockReader::default();
        let peek = privstream::peek_upstream_stream(
            &mut resp,
            &mut reader,
            v3_block_error,
            v3_block_is_decisive,
        )
        .await?;
        if let Some((code, msg)) = peek.error {
            let rotatable = is_v3_rotatable_4011(status.as_u16(), code.as_deref(), &msg);
            if attempt == 0 && rotatable {
                conv_id = rotate_v3_conversation_id(&member.account_id, ir_req.session.as_deref());
                continue;
            }
            let code = if rotatable {
                Some("4011".to_string())
            } else {
                code
            };
            return Ok(Some(trae_error_response(status.as_u16(), code, &msg)));
        }

        let declared: HashSet<String> = if tool_calls_disabled(&ir_req.tool_choice) {
            HashSet::new()
        } else {
            declared_tool_names(&ir_req.tools).into_iter().collect()
        };
        let state = V3StreamState::new(&ir_req.model, declared);
        let (sink, rx) = privstream::sse_channel();
        tokio::spawn(run_trae_v3_stream(resp, reader, state, sink));
        return privstream::sse_response(rx).map(Some);
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::WireProtocolKind;
    use crate::gateway::ir::{IrMessage, IrPart, IrRole};

    fn sample_identity() -> TraeChatIdentity {
        TraeChatIdentity {
            device_id: "dev-1".into(),
            uid: "uid-1".into(),
            device_type: "mac".into(),
            os_version: "macOS 15.2".into(),
            device_brand: Some("Mac15,12".into()),
        }
    }

    fn sample_ir(with_tool: bool) -> IrRequest {
        IrRequest {
            incoming_protocol: WireProtocolKind::OpenaiChat,
            model: "trae_cn/deepseek-v4.1-flash".into(),
            stream: true,
            system_prompt: Some("You are concise.".into()),
            messages: vec![IrMessage {
                role: IrRole::User,
                parts: vec![IrPart::Text("List files".into())],
            }],
            tools: if with_tool {
                vec![json!({
                    "type": "function",
                    "function": {
                        "name": "list_dir",
                        "description": "List directory",
                        "parameters": { "type": "object", "properties": { "path": { "type": "string" } } }
                    }
                })]
            } else {
                Vec::new()
            },
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            thinking: None,
            session: Some("sess-1".into()),
            raw_body: None,
            is_compact: false,
        }
    }

    #[test]
    fn seal_and_unseal_roundtrip_matches_aes_256_gcm_format() {
        let salt = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let nonce = [9u8; 12];
        let plain = r#"{"hello":"trae-v3"}"#;
        let sealed = seal_v3_body_with(plain, salt, nonce, 1_766_500_000).expect("seal");
        assert_eq!(sealed.pin, "0102030405060708");
        assert_eq!(sealed.at, "1766500000");
        let recovered = unseal_v3_body(&sealed.body, &sealed.pin, &sealed.at).expect("unseal");
        assert_eq!(recovered, plain);
        // Wrong AAD must fail authentication
        assert!(unseal_v3_body(&sealed.body, &sealed.pin, "1766500001").is_err());
    }

    #[test]
    fn build_v3_task_body_packs_tools_as_map_and_base_model() {
        let ir = sample_ir(true);
        let flat = flatten_ir_for_v3(&ir).expect("flat");
        let body = build_v3_task_body(
            &ir,
            "tok",
            &sample_identity(),
            "deepseek-v4.1-flash",
            "conv-1",
            Some("high"),
            &flat,
            &[],
        )
        .expect("body");
        assert_eq!(body["config_name"], "deepseek-v4.1-flash");
        assert_eq!(body["model_name"], "deepseek-v4.1-flash");
        assert_eq!(body["reasoning_effort_level"], "high");
        assert_eq!(body["mcp_tool_name"], json!({ "client": ["list_dir"] }));
        assert!(body["mcp_tool_name"].is_object());
        assert_eq!(body["raw_rules"][0]["content"], "You are concise.");
        let prompt = body["user_input"]["messages"][0]["text_content"]
            .as_str()
            .unwrap();
        assert!(prompt.contains("User: List files"));
        assert!(prompt.contains("Available tools: list_dir."));
    }

    #[test]
    fn crc32_hex_matches_standard_ieee_checksum() {
        assert_eq!(crc32_hex(b"123456789"), "cbf43926");
    }

    #[test]
    fn flatten_extracts_recent_inline_images_and_placeholders_old_ones() {
        let png_b64 = BASE64.encode(b"\x89PNG\r\n\x1a\nfake");
        let mut ir = sample_ir(false);
        ir.messages = vec![
            IrMessage {
                role: IrRole::User,
                parts: vec![
                    IrPart::Text("old shot".into()),
                    IrPart::Image {
                        media_type: "image/png".into(),
                        data_base64: Some(png_b64.clone()),
                        url: None,
                    },
                ],
            },
            IrMessage {
                role: IrRole::Assistant,
                parts: vec![IrPart::Text("noted".into())],
            },
            IrMessage {
                role: IrRole::User,
                parts: vec![
                    IrPart::Text("new shot".into()),
                    IrPart::Image {
                        media_type: "image/png".into(),
                        data_base64: Some(png_b64),
                        url: None,
                    },
                ],
            },
        ];
        let flat = flatten_ir_for_v3(&ir).expect("flat with inline image");
        assert_eq!(flat.images.len(), 1);
        assert_eq!(flat.images[0].mime, "image/png");
        assert_eq!(flat.images[0].ext, "png");
        assert!(flat.prompt.contains(OLD_IMAGE_PLACEHOLDER));
        assert!(flat.prompt.contains("[Image #1]"));

        // External HTTP(S) image URL in the latest turn cannot be uploaded → None
        ir.messages[2].parts[1] = IrPart::Image {
            media_type: "image/png".into(),
            data_base64: None,
            url: Some("https://example.com/pic.png".into()),
        };
        assert!(flatten_ir_for_v3(&ir).is_none());
    }

    #[test]
    fn build_v3_task_body_includes_uploaded_image_ids_in_query_and_user_input() {
        let mut ir = sample_ir(false);
        ir.messages[0].parts.push(IrPart::Image {
            media_type: "image/png".into(),
            data_base64: Some(BASE64.encode(b"\x89PNG\r\n\x1a\nimg")),
            url: None,
        });
        let flat = flatten_ir_for_v3(&ir).expect("flat");
        let ids = vec!["res-img-1".to_string()];
        let body = build_v3_task_body(
            &ir,
            "tok",
            &sample_identity(),
            "deepseek-v4.1-flash",
            "conv-1",
            None,
            &flat,
            &ids,
        )
        .expect("body with image");
        let query_val: Value =
            serde_json::from_str(body["query"].as_str().unwrap()).expect("query json");
        assert_eq!(
            query_val[1],
            json!({ "type": "image", "data": { "image_id": "res-img-1" } })
        );
        assert_eq!(
            body["user_input"]["messages"][1],
            json!({ "type": "image", "image_id": "res-img-1" })
        );
    }

    #[test]
    fn merge_args_and_unwrap_run_mcp_strips_client_prefix() {
        let pieces = vec![
            json!({ "path": "/a" }),
            json!({ "path": "/a/b", "depth": 2 }),
        ];
        let merged = merge_v3_arg_pieces(&pieces);
        assert_eq!(merged.get("path"), Some(&json!("/a/b")));
        assert_eq!(merged.get("depth"), Some(&json!(2)));

        let mut wrapper = Map::new();
        wrapper.insert("tool_name".into(), json!("client_list_dir"));
        wrapper.insert("args".into(), json!(r#"{"path":"/tmp"}"#));
        let declared = HashSet::from(["list_dir".to_string()]);
        let (name, args) = unwrap_v3_call("run_mcp", wrapper, &declared);
        assert_eq!(name, "list_dir");
        assert_eq!(args, json!({ "path": "/tmp" }));
    }

    #[test]
    fn v3_stream_converts_thought_tool_call_and_usage_to_openai_sse() {
        let declared = HashSet::from(["list_dir".to_string()]);
        let mut st = V3StreamState::new("trae_cn/deepseek-v4.1-flash", declared);
        let mut all = Vec::new();
        all.extend_from_slice(&st.on_block("event: thought\ndata: {\"thought\":\"Checking\"}\n\n"));
        all.extend_from_slice(&st.on_block(
            "event: tool_call\ndata: {\"toolcall_id\":\"c1\",\"tool_name\":\"run_mcp\",\"arguments\":{\"tool_name\":\"client_list_dir\",\"args\":{\"path\":\".\"}}}\n\n",
        ));
        all.extend_from_slice(&st.on_block(
            "event: token_usage\ndata: {\"prompt_tokens\":100,\"completion_tokens\":20,\"prompt_tokens_details\":{\"cached_tokens\":60}}\n\n",
        ));
        all.extend_from_slice(&st.on_block(
            "event: token_usage\ndata: {\"prompt_tokens\":125,\"completion_tokens\":30,\"prompt_tokens_details\":{\"cached_tokens\":60}}\n\n",
        ));
        all.extend_from_slice(
            &st.on_block("event: turn_completion\ndata: {\"finish_reason\":\"tool_use\"}\n\n"),
        );
        all.extend_from_slice(&st.finish());

        let text = String::from_utf8(all).unwrap();
        assert!(text.contains("\"content\":\"Checking\""));
        assert!(text.contains("\"name\":\"list_dir\""));
        assert!(text.contains("\"arguments\":\"{\\\"path\\\":\\\".\\\"}\""));
        assert!(text.contains("\"finish_reason\":\"tool_calls\""));
        assert!(text.contains("\"prompt_tokens\":100"));
        assert!(text.contains("\"completion_tokens\":50"));
        assert!(text.contains("\"cached_tokens\":60"));
        assert!(text.contains("data: [DONE]"));
    }

    #[test]
    fn v3_stream_truncated_reports_length_and_error_has_no_done() {
        let mut st = V3StreamState::new("trae_cn/deepseek-v4.1-flash", HashSet::new());
        let mut all = Vec::new();
        all.extend_from_slice(&st.on_block("event: output\ndata: {\"content\":\"partial\"}\n\n"));
        all.extend_from_slice(&st.finish());
        let text = String::from_utf8(all).unwrap();
        assert!(text.contains("\"finish_reason\":\"length\""));
        assert!(!text.contains("\"finish_reason\":\"stop\""));

        let empty = V3StreamState::new("trae_cn/deepseek-v4.1-flash", HashSet::new());
        let err = String::from_utf8(empty.finish()).unwrap();
        assert!(err.contains("\"error\""));
        assert!(!err.contains("data: [DONE]"));
    }

    #[test]
    fn v3_tool_call_continuation_without_id_merges_into_existing_call() {
        let declared = HashSet::from(["list_dir".to_string()]);
        let mut st = V3StreamState::new("trae_cn/deepseek-v4.1-flash", declared);
        let mut all = Vec::new();
        all.extend_from_slice(&st.on_block(
            "event: tool_call\ndata: {\"toolcall_id\":\"c1\",\"tool_name\":\"list_dir\",\"arguments\":{\"path\":\"a\"}}\n\n",
        ));
        all.extend_from_slice(&st.on_block(
            "event: tool_call\ndata: {\"tool_name\":\"list_dir\",\"arguments\":{\"depth\":2}}\n\n",
        ));
        all.extend_from_slice(
            &st.on_block("event: turn_completion\ndata: {\"finish_reason\":\"tool_use\"}\n\n"),
        );
        all.extend_from_slice(&st.finish());
        let text = String::from_utf8(all).unwrap();
        assert_eq!(text.matches("\"name\":\"list_dir\"").count(), 1);
        assert!(text.contains("\\\"path\\\":\\\"a\\\""));
        assert!(text.contains("\\\"depth\\\":2"));
    }

    #[test]
    fn v3_upload_host_allowlist_rejects_http_and_unknown_hosts() {
        assert_eq!(
            normalize_v3_upload_host("https://upload.mchost.guru/"),
            Some("https://upload.mchost.guru".to_string())
        );
        assert_eq!(
            normalize_v3_upload_host("upload.mchost.guru"),
            Some("https://upload.mchost.guru".to_string())
        );
        assert!(normalize_v3_upload_host("http://upload.mchost.guru").is_none());
        assert!(normalize_v3_upload_host("https://evil.example.com").is_none());
        assert!(normalize_v3_upload_host("https://mchost.guru.evil.example.com").is_none());
    }

    #[tokio::test]
    async fn v3_stream_error_flushes_buffered_tool_calls_before_error_frame() {
        let body = concat!(
            "event: tool_call\ndata: {\"toolcall_id\":\"c1\",\"tool_name\":\"run_mcp\",\"arguments\":{\"tool_name\":\"client_list_dir\",\"args\":{\"path\":\".\"}}}\n\n",
            "event: error\ndata: {\"code\":\"500\",\"message\":\"upstream boom\"}\n\n"
        );
        let http_resp = http::Response::builder()
            .status(200)
            .header("content-type", "text/event-stream")
            .body(reqwest::Body::from(body.to_string()))
            .unwrap();
        let resp = reqwest::Response::from(http_resp);
        let declared = HashSet::from(["list_dir".to_string()]);
        let state = V3StreamState::new("trae_cn/deepseek-v4.1-flash", declared);
        let (sink, mut rx) = privstream::sse_channel();
        run_trae_v3_stream(resp, SseBlockReader::default(), state, sink).await;
        let mut all = Vec::new();
        while let Some(Ok(chunk)) = rx.recv().await {
            all.extend_from_slice(&chunk);
        }
        let text = String::from_utf8(all).unwrap();
        assert!(
            text.contains("\"name\":\"list_dir\""),
            "错误路径必须补发已缓冲的工具调用：{text}"
        );
        assert!(
            text.contains("\"error\"") && text.contains("upstream boom"),
            "随后仍要下发结构化错误帧：{text}"
        );
        assert!(
            !text.contains("\"finish_reason\":\"") && !text.contains("data: [DONE]"),
            "中断收尾不能伪造正常收尾帧：{text}"
        );
    }

    #[test]
    fn v3_platform_fields_follow_identity() {
        let identity = sample_identity();
        let (device_type, system_type, os_version, shell) = v3_platform_fields(&identity);
        assert_eq!(device_type, "mac");
        assert_eq!(system_type, "macOS");
        assert_eq!(os_version, "macOS 15.2");
        assert_eq!(shell, "zsh");
    }
}
