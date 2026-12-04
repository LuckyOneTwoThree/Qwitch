use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use uuid::Uuid;

use crate::adapter::external::{
    adapter_content_hash, is_valid_entry_args, is_valid_entry_command, resolve_exec_command,
    ALLOWED_PLUGIN_ENV_VARS,
};
use crate::domain::{
    resolve_vendor_wire_model_id, split_scoped_model_id, CredentialEnvelope, PoolMember,
    UpstreamModelOption, WireProtocolKind,
};
use crate::gateway::ir::{
    to_upstream_anthropic_body, to_upstream_openai_chat_body, to_upstream_openai_responses_body,
    IrRequest,
};
use crate::plugins::egress::EgressTransport;
use crate::plugins::manifest::{PluginEntry, PluginManifest};

const MAX_SUBPROCESS_STREAM_BODY: usize = 64 * 1024 * 1024;
const MAX_SUBPROCESS_LINE_BYTES: usize = 8 * 1024 * 1024;
/// 增量流式的管道缓冲深度：够吸收插件突发输出，又不至于把整段响应堆在内存里
const MAX_SUBPROCESS_CHUNKS: usize = 32;
/// 完整性校验结果缓存时长：插件目录哈希要遍历并 SHA-256 全部文件，
/// 每次调用都重算会成为高频热路径开销；短 TTL 让同波请求复用结果。
const INTEGRITY_CACHE_TTL: Duration = Duration::from_secs(10);

async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<String>, String> {
    let mut buf = Vec::new();
    loop {
        let available = reader
            .fill_buf()
            .await
            .map_err(|e| format!("读取插件输出失败: {e}"))?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            return Ok(Some(String::from_utf8_lossy(&buf).into_owned()));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if buf.len() + pos > max_bytes {
                return Err(format!("插件单行输出超过 {} 字节上限", max_bytes));
            }
            buf.extend_from_slice(&available[..pos]);
            reader.consume(pos + 1);
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(Some(String::from_utf8_lossy(&buf).into_owned()));
        }
        if buf.len() + available.len() > max_bytes {
            return Err(format!("插件单行输出超过 {} 字节上限", max_bytes));
        }
        let len = available.len();
        buf.extend_from_slice(available);
        reader.consume(len);
    }
}

#[derive(Debug, Clone)]
pub struct SubprocessStreamOutput {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
    pub auth_patch: Option<Value>,
}

pub struct SubprocessPluginHost {
    manifest: PluginManifest,
    plugin_dir: PathBuf,
    entry: PluginEntry,
    pinned_hash: String,
    /// 完整性校验结果缓存（含失败结果），避免每次调用都全量哈希插件目录
    integrity_cache: std::sync::Mutex<Option<(Instant, Result<(), String>)>>,
}

impl SubprocessPluginHost {
    pub fn new(
        manifest: PluginManifest,
        plugin_dir: PathBuf,
        pinned_hash: String,
    ) -> Result<Self, String> {
        let entry = manifest
            .entry
            .clone()
            .ok_or_else(|| format!("subprocess 插件 {} 缺少 entry", manifest.id))?;
        Ok(Self {
            manifest,
            plugin_dir,
            entry,
            pinned_hash,
            integrity_cache: std::sync::Mutex::new(None),
        })
    }

    fn cached_integrity(&self) -> Option<Result<(), String>> {
        let g = self
            .integrity_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.as_ref().and_then(|(checked_at, result)| {
            (checked_at.elapsed() < INTEGRITY_CACHE_TTL).then(|| result.clone())
        })
    }

    fn store_integrity(&self, result: &Result<(), String>) {
        *self
            .integrity_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), result.clone()));
    }

    pub async fn verify_integrity_async(&self) -> Result<(), String> {
        if let Some(hit) = self.cached_integrity() {
            return hit;
        }
        let plugin_dir = self.plugin_dir.clone();
        let entry = self.entry.clone();
        let plugin_id = self.manifest.id.clone();
        let pinned_hash = self.pinned_hash.clone();
        let result = tokio::task::spawn_blocking(move || {
            if !is_valid_entry_command(&plugin_dir, &entry.command)
                || !is_valid_entry_args(&plugin_dir, &entry.command, &entry.args)
            {
                return Err(format!("外部插件 {plugin_id} 入口校验失败，已拒绝执行"));
            }
            let actual_hash = adapter_content_hash(&plugin_dir)
                .map_err(|e| format!("外部插件 {plugin_id} 完整性校验失败: {e}"))?;
            if !actual_hash.eq_ignore_ascii_case(&pinned_hash) {
                return Err(format!(
                    "外部插件 {plugin_id} 内容哈希不一致（已被修改），已拒绝执行"
                ));
            }
            Ok(())
        })
        .await
        .map_err(|e| format!("插件完整性校验任务失败: {e}"))?;
        self.store_integrity(&result);
        result
    }

    pub fn verify_integrity(&self) -> Result<(), String> {
        if let Some(hit) = self.cached_integrity() {
            return hit;
        }
        let result = (|| {
            if !is_valid_entry_command(&self.plugin_dir, &self.entry.command)
                || !is_valid_entry_args(&self.plugin_dir, &self.entry.command, &self.entry.args)
            {
                return Err(format!(
                    "外部插件 {} 入口校验失败，已拒绝执行",
                    self.manifest.id
                ));
            }
            let actual_hash = adapter_content_hash(&self.plugin_dir)
                .map_err(|e| format!("外部插件 {} 完整性校验失败: {e}", self.manifest.id))?;
            if !actual_hash.eq_ignore_ascii_case(&self.pinned_hash) {
                return Err(format!(
                    "外部插件 {} 内容哈希不一致（已被修改），已拒绝执行",
                    self.manifest.id
                ));
            }
            Ok(())
        })();
        self.store_integrity(&result);
        result
    }

    fn spawn_command(&self) -> Command {
        let exec_cmd = resolve_exec_command(&self.plugin_dir, &self.entry.command);
        let mut cmd = Command::new(exec_cmd);
        cmd.args(&self.entry.args)
            .current_dir(&self.plugin_dir)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for key in ALLOWED_PLUGIN_ENV_VARS {
            if let Some(val) = std::env::var_os(key) {
                cmd.env(key, val);
            }
        }
        crate::platform::hide_console_tokio(&mut cmd);
        cmd
    }

    pub async fn discover_models(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<Vec<UpstreamModelOption>, String> {
        self.verify_integrity_async().await?;
        let req_id = Uuid::new_v4().to_string();
        let req = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": "discover_models",
            "params": { "credential": cred }
        });
        let mut child = self
            .spawn_command()
            .spawn()
            .map_err(|e| format!("启动插件 {} 失败: {e}", self.manifest.id))?;

        let timeout = Duration::from_millis(self.entry.timeout_ms.clamp(1000, 60_000));
        let mut stdin = child.stdin.take();
        let stdout = child.stdout.take();

        let result = tokio::time::timeout(timeout, async {
            if let Some(mut s) = stdin.take() {
                let mut line = req.to_string().into_bytes();
                line.push(b'\n');
                let _ = s.write_all(&line).await;
                let _ = s.shutdown().await;
            }
            let Some(out) = stdout else {
                return Err("插件无标准输出".to_string());
            };
            let mut reader = BufReader::new(out);
            while let Some(line) = read_bounded_line(&mut reader, MAX_SUBPROCESS_LINE_BYTES).await?
            {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let parsed: Value =
                    serde_json::from_str(trimmed).map_err(|e| format!("解析插件响应失败: {e}"))?;
                if parsed.get("id").and_then(Value::as_str) != Some(req_id.as_str()) {
                    continue;
                }
                if let Some(err) = parsed.get("error") {
                    let msg = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("插件返回错误");
                    return Err(msg.to_string());
                }
                let models_val = parsed
                    .get("result")
                    .cloned()
                    .unwrap_or(Value::Array(vec![]));
                let models: Vec<UpstreamModelOption> = serde_json::from_value(models_val)
                    .map_err(|e| format!("解析模型列表失败: {e}"))?;
                return Ok(models);
            }
            Err(format!(
                "插件 {} 未返回 discover_models 响应",
                self.manifest.id
            ))
        })
        .await;

        match result {
            Ok(inner) => {
                // 请求已返回；若插件未随响应退出（例如又拉起了继承管道的孙进程），
                // 主动回收，避免下面的 wait() 在管道未关闭时永久挂起。
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                inner
            }
            Err(_) => {
                // 超时：必须先 start_kill 再 wait。旧实现先 wait 后 kill，
                // 插件不退出时 wait 永久阻塞，kill 永远不会执行（请求挂死）。
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                Err(format!("插件 {} discover_models 超时", self.manifest.id))
            }
        }
    }

    /// 统一构造插件调用参数：协议、wire 模型、请求体与是否流式。
    fn build_invoke_request(
        &self,
        tool_id: &str,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> (WireProtocolKind, String, Value, bool) {
        let (_, bare) = split_scoped_model_id(upstream_model);
        let wire_model = resolve_vendor_wire_model_id(tool_id, bare);
        let profile = self.manifest.egress_profile.as_ref();
        let protocol = profile
            .and_then(|p| p.wire_protocols.first().copied())
            .unwrap_or(WireProtocolKind::OpenaiChat);
        let constraints = profile.map(|p| &p.constraints);
        let stream = constraints.is_some_and(|c| c.must_stream) || ir_req.stream;
        let body = match protocol {
            WireProtocolKind::AnthropicMessages => {
                to_upstream_anthropic_body(ir_req, &wire_model, stream, None)
            }
            WireProtocolKind::OpenaiResponses => {
                to_upstream_openai_responses_body(ir_req, &wire_model, stream, constraints, None)
            }
            WireProtocolKind::OpenaiChat => {
                to_upstream_openai_chat_body(ir_req, &wire_model, stream, None)
            }
        };
        (protocol, wire_model, body, stream)
    }

    /// 以增量方式调用插件：等首帧 `head` 拿到状态码后立刻返回可流式读取的响应，
    /// 后续 `chunk` 由后台任务逐条解码后推入响应 body。
    ///
    /// 这样客户端不必等插件把整段 SSE 收完才看到首字节；客户端断开时 mpsc 接收端
    /// 被丢弃，后台任务随即退出并回收插件进程（`kill_on_drop` 兜底）。
    pub async fn invoke_stream_incremental(
        &self,
        request_id: &str,
        cred: &CredentialEnvelope,
        protocol: WireProtocolKind,
        wire_model: &str,
        body: &Value,
        stream: bool,
    ) -> Result<(u16, HashMap<String, String>, reqwest::Response), String> {
        self.invoke_stream_incremental_with_patch(
            request_id, cred, protocol, wire_model, body, stream, None,
        )
        .await
    }

    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    pub async fn invoke_stream_incremental_with_patch(
        &self,
        request_id: &str,
        cred: &CredentialEnvelope,
        protocol: WireProtocolKind,
        wire_model: &str,
        body: &Value,
        stream: bool,
        auth_patch_tx: Option<crate::plugins::egress::AuthPatchSender>,
    ) -> Result<(u16, HashMap<String, String>, reqwest::Response), String> {
        self.verify_integrity_async().await?;
        let req = json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "method": "invoke_stream",
            "params": {
                "requestId": request_id,
                "credential": cred,
                "protocol": protocol,
                "wireModel": wire_model,
                "body": body,
                "stream": stream
            }
        });
        let mut child = self
            .spawn_command()
            .spawn()
            .map_err(|e| format!("启动插件 {} 失败: {e}", self.manifest.id))?;
        let head_timeout = Duration::from_millis(self.entry.timeout_ms.clamp(1000, 120_000));
        let mut stdin = child.stdin.take();
        let Some(stdout) = child.stdout.take() else {
            let _ = child.start_kill();
            return Err("插件无标准输出".to_string());
        };

        let head = tokio::time::timeout(head_timeout, async {
            if let Some(mut s) = stdin.take() {
                let mut line = req.to_string().into_bytes();
                line.push(b'\n');
                let _ = s.write_all(&line).await;
                let _ = s.shutdown().await;
            }
            let mut reader = BufReader::new(stdout);
            let mut status: u16 = 200;
            let mut headers: HashMap<String, String> = HashMap::new();
            // head 之前如果已经来了 chunk（协议未强制 head 必须首帧），先缓存下来，
            // 否则会在等待 head 的过程中丢掉首批增量；同时限制预缓存体积防止 OOM。
            let mut pending: Vec<Vec<u8>> = Vec::new();
            let mut pending_bytes: usize = 0;
            loop {
                let Some(line) = read_bounded_line(&mut reader, MAX_SUBPROCESS_LINE_BYTES).await?
                else {
                    return Err(format!("外部插件 {} 未发送 head 即退出", self.manifest.id));
                };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(ev) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                match ev.get("event").and_then(Value::as_str) {
                    Some("auth_refreshed") => {
                        if let Some(patch) = ev.get("authPatch").cloned() {
                            if let Some(tx) = auth_patch_tx.as_ref() {
                                let _ = tx.send(patch);
                            }
                        }
                    }
                    Some("head") => {
                        if let Some(valid_code) = ev
                            .get("status")
                            .and_then(Value::as_u64)
                            .and_then(|c| u16::try_from(c).ok())
                            .filter(|c| (100..=599).contains(c))
                        {
                            status = valid_code;
                        }
                        if let Some(obj) = ev.get("headers").and_then(Value::as_object) {
                            for (k, v) in obj {
                                if let Some(vs) = v.as_str() {
                                    headers.insert(k.to_ascii_lowercase(), vs.to_string());
                                }
                            }
                        }
                        return Ok((status, headers, reader, pending));
                    }
                    Some("chunk") => {
                        if let Some(b64) = ev.get("dataBase64").and_then(Value::as_str) {
                            let bytes = BASE64
                                .decode(b64)
                                .map_err(|e| format!("解码插件 chunk 失败: {e}"))?;
                            pending_bytes = pending_bytes.saturating_add(bytes.len());
                            if pending_bytes > MAX_SUBPROCESS_STREAM_BODY {
                                return Err("外部插件流式输出超过 64MB 上限".to_string());
                            }
                            pending.push(bytes);
                        }
                    }
                    Some("error") => {
                        let msg = ev
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("外部插件推理失败");
                        return Err(msg.to_string());
                    }
                    // 插件可能直接以 done 收尾（例如空回复），此时没有 head，按默认 200 处理
                    Some("done") => return Ok((status, headers, reader, pending)),
                    _ => {}
                }
            }
        })
        .await;

        let (status, headers, mut reader, pending) = match head {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                return Err(e);
            }
            Err(_) => {
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                return Err(format!("外部插件 {} 执行超时", self.manifest.id));
            }
        };

        let (tx, rx) =
            tokio::sync::mpsc::channel::<Result<Vec<u8>, std::io::Error>>(MAX_SUBPROCESS_CHUNKS);
        let stream_auth_patch_tx = auth_patch_tx;
        tokio::spawn(async move {
            let mut child = child;
            let mut sent_bytes = 0usize;
            for bytes in pending {
                sent_bytes = sent_bytes.saturating_add(bytes.len());
                if sent_bytes > MAX_SUBPROCESS_STREAM_BODY {
                    let _ = tx
                        .send(Err(std::io::Error::other("外部插件流式输出超过 64MB 上限")))
                        .await;
                    let _ = child.start_kill();
                    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                    return;
                }
                if tx.send(Ok(bytes)).await.is_err() {
                    let _ = child.start_kill();
                    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                    return;
                }
            }
            const SUBPROCESS_STREAM_LINE_IDLE_TIMEOUT: Duration = Duration::from_secs(120);
            loop {
                let line_res = match tokio::time::timeout(
                    SUBPROCESS_STREAM_LINE_IDLE_TIMEOUT,
                    read_bounded_line(&mut reader, MAX_SUBPROCESS_LINE_BYTES),
                )
                .await
                {
                    Ok(res) => res,
                    Err(_) => {
                        let _ = tx
                            .send(Err(std::io::Error::new(
                                std::io::ErrorKind::TimedOut,
                                "外部插件流式输出空闲超时",
                            )))
                            .await;
                        break;
                    }
                };
                match line_res {
                    Ok(Some(line)) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(ev) = serde_json::from_str::<Value>(trimmed) else {
                            continue;
                        };
                        match ev.get("event").and_then(Value::as_str) {
                            Some("auth_refreshed") => {
                                if let Some(patch) = ev.get("authPatch").cloned() {
                                    if let Some(tx) = stream_auth_patch_tx.as_ref() {
                                        let _ = tx.send(patch);
                                    }
                                }
                            }
                            Some("chunk") => {
                                let Some(b64) = ev.get("dataBase64").and_then(Value::as_str) else {
                                    continue;
                                };
                                let bytes = match BASE64.decode(b64) {
                                    Ok(b) => b,
                                    Err(e) => {
                                        let _ = tx
                                            .send(Err(std::io::Error::new(
                                                std::io::ErrorKind::InvalidData,
                                                format!("解码插件 chunk 失败: {e}"),
                                            )))
                                            .await;
                                        break;
                                    }
                                };
                                sent_bytes = sent_bytes.saturating_add(bytes.len());
                                if sent_bytes > MAX_SUBPROCESS_STREAM_BODY {
                                    let _ = tx
                                        .send(Err(std::io::Error::other(
                                            "外部插件流式输出超过 64MB 上限",
                                        )))
                                        .await;
                                    break;
                                }
                                if tx.send(Ok(bytes)).await.is_err() {
                                    break;
                                }
                            }
                            Some("error") => {
                                let msg = ev
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("外部插件推理失败")
                                    .to_string();
                                let _ = tx.send(Err(std::io::Error::other(msg))).await;
                                break;
                            }
                            Some("done") => break,
                            _ => {}
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let _ = tx.send(Err(std::io::Error::other(e))).await;
                        break;
                    }
                }
            }
            drop(tx);
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
        });

        let body_stream = futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let content_type = headers.get("content-type").cloned().unwrap_or_else(|| {
            if stream {
                "text/event-stream; charset=utf-8".to_string()
            } else {
                "application/json".to_string()
            }
        });
        let http_resp = http::Response::builder()
            .status(
                reqwest::StatusCode::from_u16(status)
                    .unwrap_or(reqwest::StatusCode::INTERNAL_SERVER_ERROR),
            )
            .header("content-type", content_type)
            .header("cache-control", "no-cache")
            .body(reqwest::Body::wrap_stream(body_stream))
            .map_err(|e| format!("构造插件流式响应失败: {e}"))?;
        Ok((status, headers, reqwest::Response::from(http_resp)))
    }

    pub async fn invoke_stream_raw(
        &self,
        request_id: &str,
        cred: &CredentialEnvelope,
        protocol: WireProtocolKind,
        wire_model: &str,
        body: &Value,
        stream: bool,
    ) -> Result<SubprocessStreamOutput, String> {
        self.verify_integrity_async().await?;
        let req = json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "method": "invoke_stream",
            "params": {
                "requestId": request_id,
                "credential": cred,
                "protocol": protocol,
                "wireModel": wire_model,
                "body": body,
                "stream": stream
            }
        });
        let mut child = self
            .spawn_command()
            .spawn()
            .map_err(|e| format!("启动插件 {} 失败: {e}", self.manifest.id))?;

        let timeout = Duration::from_millis(self.entry.timeout_ms.clamp(1000, 120_000));
        let mut stdin = child.stdin.take();
        let stdout = child.stdout.take();

        let res = tokio::time::timeout(timeout, async {
            if let Some(mut s) = stdin.take() {
                let mut line = req.to_string().into_bytes();
                line.push(b'\n');
                let _ = s.write_all(&line).await;
                let _ = s.shutdown().await;
            }
            let Some(out) = stdout else {
                return Err("插件无标准输出".to_string());
            };
            let mut status: u16 = 200;
            let mut headers: HashMap<String, String> = HashMap::new();
            let mut acc_body: Vec<u8> = Vec::new();
            let mut auth_patch: Option<Value> = None;

            let mut reader = BufReader::new(out);
            while let Some(line) = read_bounded_line(&mut reader, MAX_SUBPROCESS_LINE_BYTES).await?
            {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(ev) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                match ev.get("event").and_then(Value::as_str) {
                    Some("head") => {
                        if let Some(valid_code) = ev
                            .get("status")
                            .and_then(Value::as_u64)
                            .and_then(|c| u16::try_from(c).ok())
                            .filter(|c| (100..=599).contains(c))
                        {
                            status = valid_code;
                        }
                        if let Some(obj) = ev.get("headers").and_then(Value::as_object) {
                            for (k, v) in obj {
                                if let Some(vs) = v.as_str() {
                                    headers.insert(k.to_ascii_lowercase(), vs.to_string());
                                }
                            }
                        }
                    }
                    Some("chunk") => {
                        if let Some(b64) = ev.get("dataBase64").and_then(Value::as_str) {
                            let bytes = BASE64
                                .decode(b64)
                                .map_err(|e| format!("解码插件 chunk 失败: {e}"))?;
                            if acc_body.len() + bytes.len() > MAX_SUBPROCESS_STREAM_BODY {
                                return Err("外部插件流式输出超过 64MB 上限".into());
                            }
                            acc_body.extend_from_slice(&bytes);
                        }
                    }
                    Some("auth_refreshed") => {
                        if let Some(patch) = ev.get("authPatch") {
                            auth_patch = Some(patch.clone());
                        }
                    }
                    Some("error") => {
                        let msg = ev
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("外部插件推理失败");
                        return Err(msg.to_string());
                    }
                    Some("done") => {
                        return Ok(SubprocessStreamOutput {
                            status,
                            headers,
                            body: acc_body,
                            auth_patch,
                        });
                    }
                    _ => {}
                }
            }
            Err(format!("外部插件 {} 未发送 done 结束帧", self.manifest.id))
        })
        .await;

        match res {
            Ok(inner) => {
                // 请求已返回；主动回收未退出的插件进程（原因同 discover_models）。
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                inner
            }
            Err(_) => {
                // 超时：先 start_kill 再 wait，防止插件不退出导致请求挂死。
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                Err(format!("外部插件 {} 执行超时", self.manifest.id))
            }
        }
    }

    /// 非流式调用，并把插件刷新后的 `authPatch` 回传给网关。
    #[allow(clippy::too_many_arguments)]
    pub async fn invoke_stream_raw_with_patch(
        &self,
        request_id: &str,
        cred: &CredentialEnvelope,
        protocol: WireProtocolKind,
        wire_model: &str,
        body: &Value,
        stream: bool,
        auth_patch_tx: Option<crate::plugins::egress::AuthPatchSender>,
    ) -> Result<SubprocessStreamOutput, String> {
        let out = self
            .invoke_stream_raw(request_id, cred, protocol, wire_model, body, stream)
            .await?;
        if let (Some(patch), Some(tx)) = (out.auth_patch.clone(), auth_patch_tx) {
            let _ = tx.send(patch);
        }
        Ok(out)
    }
}

#[async_trait]
impl EgressTransport for SubprocessPluginHost {
    fn id(&self) -> &str {
        &self.manifest.id
    }

    async fn send_stream(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<reqwest::Response, String> {
        let (protocol, wire_model, body, stream) =
            self.build_invoke_request(&member.tool_id, ir_req, upstream_model);
        let req_id = Uuid::new_v4().to_string();
        let (_, _, resp) = self
            .invoke_stream_incremental(&req_id, cred, protocol, &wire_model, &body, stream)
            .await?;
        Ok(resp)
    }

    async fn call_buffered(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<(u16, String), String> {
        let (protocol, wire_model, body, stream) =
            self.build_invoke_request(&member.tool_id, ir_req, upstream_model);
        let req_id = Uuid::new_v4().to_string();
        let out = self
            .invoke_stream_raw(&req_id, cred, protocol, &wire_model, &body, stream)
            .await?;
        Ok((out.status, String::from_utf8_lossy(&out.body).to_string()))
    }

    async fn send_stream_with_patch(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
        auth_patch_tx: Option<&crate::plugins::egress::AuthPatchSender>,
    ) -> Result<reqwest::Response, String> {
        let (protocol, wire_model, body, stream) =
            self.build_invoke_request(&member.tool_id, ir_req, upstream_model);
        let req_id = Uuid::new_v4().to_string();
        let (_, _, resp) = self
            .invoke_stream_incremental_with_patch(
                &req_id,
                cred,
                protocol,
                &wire_model,
                &body,
                stream,
                auth_patch_tx.cloned(),
            )
            .await?;
        Ok(resp)
    }

    async fn call_buffered_with_patch(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
        auth_patch_tx: Option<&crate::plugins::egress::AuthPatchSender>,
    ) -> Result<(u16, String), String> {
        let (protocol, wire_model, body, stream) =
            self.build_invoke_request(&member.tool_id, ir_req, upstream_model);
        let req_id = Uuid::new_v4().to_string();
        let out = self
            .invoke_stream_raw_with_patch(
                &req_id,
                cred,
                protocol,
                &wire_model,
                &body,
                stream,
                auth_patch_tx.cloned(),
            )
            .await?;
        Ok((out.status, String::from_utf8_lossy(&out.body).to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::CredentialPayload;
    use crate::plugins::manifest::{PluginBrand, PluginEntryMode, PluginKind, PluginTransport};

    fn has_node() -> bool {
        std::process::Command::new("node")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    fn dummy_cred(tool_id: &str) -> CredentialEnvelope {
        CredentialEnvelope {
            tool_id: tool_id.into(),
            uid: "u1".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "tok_test".into(),
                refresh_token: None,
                expires_at: None,
                extra: HashMap::new(),
            },
        }
    }

    #[tokio::test]
    async fn subprocess_host_discovers_models_streams_chunks_and_blocks_tampering() {
        if !has_node() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("qwitch_sub_host_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = r#"
import readline from 'node:readline';
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const req = JSON.parse(line);
  if (req.method === 'discover_models') {
    process.stdout.write(JSON.stringify({
      jsonrpc: '2.0',
      id: req.id,
      result: [{
        id: 'gpt-5.4',
        displayName: 'GPT-5.4',
        vendorWireId: 'gpt-5.4',
        family: 'GPT',
        source: 'live'
      }]
    }) + '\n');
    process.exit(0);
  }
  if (req.method === 'invoke_stream') {
    process.stdout.write(JSON.stringify({ event: 'head', status: 200, headers: { 'content-type': 'text/event-stream' } }) + '\n');
    process.stdout.write(JSON.stringify({ event: 'chunk', dataBase64: Buffer.from('hello ').toString('base64') }) + '\n');
    process.stdout.write(JSON.stringify({ event: 'chunk', dataBase64: Buffer.from('codex').toString('base64') }) + '\n');
    process.stdout.write(JSON.stringify({ event: 'auth_refreshed', authPatch: { accessToken: 'new_tok' } }) + '\n');
    process.stdout.write(JSON.stringify({ event: 'done' }) + '\n');
    process.exit(0);
  }
});
"#;
        std::fs::write(dir.join("plugin.mjs"), script).unwrap();
        let manifest = PluginManifest {
            schema_version: 2,
            id: "codex_sub_test".into(),
            name: "Codex Test".into(),
            version: "1.0.0".into(),
            kind: PluginKind::Egress,
            transport: PluginTransport::Subprocess,
            platforms: Vec::new(),
            brand: PluginBrand::default(),
            entry: Some(PluginEntry {
                command: "node".into(),
                args: vec!["plugin.mjs".into()],
                mode: PluginEntryMode::Oneshot,
                timeout_ms: 10_000,
            }),
            egress_profile: None,
            ingress_profile: None,
        };
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();

        let hash = adapter_content_hash(&dir).unwrap();
        let host = SubprocessPluginHost::new(manifest.clone(), dir.clone(), hash.clone()).unwrap();
        let cred = dummy_cred("codex_sub_test");

        let models = host.discover_models(&cred).await.unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "gpt-5.4");

        let out = host
            .invoke_stream_raw(
                "r1",
                &cred,
                WireProtocolKind::OpenaiResponses,
                "gpt-5.4",
                &json!({"input":"hi"}),
                true,
            )
            .await
            .unwrap();
        assert_eq!(out.status, 200);
        assert_eq!(String::from_utf8_lossy(&out.body), "hello codex");
        assert_eq!(out.auth_patch.unwrap()["accessToken"], "new_tok");

        // 增量流式路径应在 head 到达后就返回可读响应，且 chunk 内容完整
        let (status, _, resp) = host
            .invoke_stream_incremental(
                "r2",
                &cred,
                WireProtocolKind::OpenaiResponses,
                "gpt-5.4",
                &json!({"input":"hi"}),
                true,
            )
            .await
            .unwrap();
        assert_eq!(status, 200);
        assert_eq!(resp.text().await.unwrap(), "hello codex");

        // 篡改脚本后必须拒绝执行。完整性结果有 10s TTL 缓存，插件变更在真实
        // 场景中会触发重载（新建 host），这里同样用新 host 验证重新哈希会拒绝。
        std::fs::write(dir.join("plugin.mjs"), "console.log('pwned');").unwrap();
        let reloaded = SubprocessPluginHost::new(manifest, dir.clone(), hash).unwrap();
        let tampered_err = reloaded.discover_models(&cred).await.unwrap_err();
        assert!(tampered_err.contains("哈希不一致"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
