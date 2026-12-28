//! 厂商协议录制样本库的公共回放工具与测试。
//!
//! 样本放在 `src-tauri/tests/fixtures/protocol/` 与 `src-tauri/tests/fixtures/sse/`，
//! 全部为脱敏后的上游响应片段。测试只读本地文件、不联网，把样本喂给真实解析器后
//! 与 golden 比对；上游协议形状或解析器行为一旦漂移，CI 会直接给出 diff。
//!
//! 更新 golden：`PROTOCOL_FIXTURE_UPDATE=1 cargo test --lib protocol_fixture_`
//! （SSE 转换层仍用 `PHASE0_UPDATE_GOLDEN=1`）。更新后必须人工核对 diff。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::domain::{CredentialEnvelope, CredentialPayload, QuotaSnapshot, UpstreamModelOption};

pub(crate) fn protocol_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/protocol")
}

pub(crate) fn sse_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sse")
}

pub(crate) fn read_protocol_fixture(rel: &str) -> String {
    let path = protocol_root().join(rel);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("读取协议样本 {} 失败: {e}", path.display()))
}

pub(crate) fn read_protocol_json(rel: &str) -> Value {
    let raw = read_protocol_fixture(rel);
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("解析协议样本 {rel} 失败: {e}"))
}

pub(crate) fn assert_protocol_golden(rel: &str, actual: &str) {
    let path = protocol_root().join(rel);
    if std::env::var_os("PROTOCOL_FIXTURE_UPDATE").is_some() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create protocol fixture dir");
        }
        std::fs::write(&path, actual).expect("write protocol golden");
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("读取协议 golden {} 失败: {e}", path.display()));
    assert_eq!(actual, expected, "协议 golden 漂移: {}", path.display());
}

pub(crate) fn pretty_json(value: &Value) -> String {
    let mut out = serde_json::to_string_pretty(value).expect("serialize protocol golden");
    out.push('\n');
    out
}

pub(crate) fn normalize_ir_response(resp: &crate::gateway::ir::IrResponse) -> Value {
    json!({
        "model": resp.model,
        "text": resp.text,
        "thinking": resp.thinking,
        "tool_calls": resp.tool_calls,
        "finish_reason": resp.finish_reason,
        "usage": {
            "input_tokens": resp.usage.input_tokens,
            "output_tokens": resp.usage.output_tokens,
            "cache_read_tokens": resp.usage.cache_read_tokens,
            "cache_write_tokens": resp.usage.cache_write_tokens,
            "reasoning_tokens": resp.usage.reasoning_tokens,
            "measured": resp.usage.measured,
            "cache_reported": resp.usage.cache_reported,
            "cache_unknown": resp.usage.cache_unknown,
        },
    })
}

pub(crate) fn normalize_models(models: &[UpstreamModelOption]) -> Value {
    serde_json::to_value(models).expect("serialize models")
}

pub(crate) fn normalize_quota(snapshot: &QuotaSnapshot) -> Value {
    let mut value = serde_json::to_value(snapshot).expect("serialize quota");
    if let Some(obj) = value.as_object_mut() {
        obj.remove("fetchedAt");
    }
    value
}

pub(crate) fn normalize_credential(cred: &CredentialEnvelope) -> Value {
    let payload = match &cred.payload {
        CredentialPayload::Token {
            access_token,
            refresh_token,
            expires_at,
            extra,
        } => {
            let mut extra_keys: Vec<&String> = extra.keys().collect();
            extra_keys.sort();
            let mut selected = BTreeMap::new();
            for key in [
                "chatgpt_account_id",
                "subscription_type",
                "qwitch_account_uid",
            ] {
                if let Some(value) = extra.get(key) {
                    selected.insert(key.to_string(), value.clone());
                }
            }
            json!({
                "kind": "token",
                "access_token": access_token,
                "refresh_token": refresh_token,
                "expires_at": expires_at,
                "extra_keys": extra_keys,
                "extra_selected": selected,
            })
        }
        CredentialPayload::Cookies {
            cookies,
            user_agent,
        } => {
            let mut keys: Vec<&String> = cookies.keys().collect();
            keys.sort();
            json!({
                "kind": "cookies",
                "cookie_keys": keys,
                "user_agent": user_agent,
            })
        }
        CredentialPayload::LocalSnapshot { files } => {
            let mut keys: Vec<&String> = files.keys().collect();
            keys.sort();
            json!({
                "kind": "local_snapshot",
                "file_keys": keys,
            })
        }
    };
    json!({
        "tool_id": cred.tool_id,
        "uid": cred.uid,
        "display_name": cred.display_name,
        "display_email": cred.display_email,
        "payload": payload,
    })
}

pub(crate) fn normalize_doubao_stream(
    parsed: &crate::gateway::doubao::DoubaoParsedStream,
) -> Value {
    json!({
        "conversation_id": parsed.conversation_id,
        "reasoning": parsed.reasoning,
        "content": parsed.content,
        "error": parsed.error,
        "moderation_notice": crate::gateway::doubao::is_doubao_moderation_notice(&parsed.content),
    })
}

fn list_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            list_files(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

fn has_token_like(text: &str, prefix: &str) -> bool {
    let bytes = text.as_bytes();
    let needle = prefix.as_bytes();
    let mut i = 0usize;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let before_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            let mut j = i + needle.len();
            let mut tail = 0usize;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_' || bytes[j] == b'-')
            {
                j += 1;
                tail += 1;
            }
            if before_ok && tail >= 8 {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn assert_fixture_sanitized(path: &Path, text: &str) {
    let rel = path.display();
    let lower = text.to_ascii_lowercase();
    for needle in [
        "eyj",
        "ghp_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "sessionid=",
        "sid_tt=",
        "ttwid=",
        "uid_tt=",
        "set-cookie",
    ] {
        assert!(
            !lower.contains(needle),
            "协议样本疑似含敏感信息（{needle}）: {rel}"
        );
    }
    for prefix in [
        "sk-",
        "sk_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxr-",
        "xoxs-",
    ] {
        assert!(
            !has_token_like(text, prefix),
            "协议样本疑似含令牌前缀（{prefix}）: {rel}"
        );
    }
    for (idx, line) in text.lines().enumerate() {
        let line_no = idx + 1;
        if let Some(pos) = line.find("Bearer ") {
            let token = line[pos + "Bearer ".len()..]
                .split(|c: char| c.is_whitespace() || c == '"' || c == '\'')
                .next()
                .unwrap_or("");
            assert!(
                token == "REDACTED" || token.starts_with("test-") || token.is_empty(),
                "协议样本疑似含 Bearer 令牌: {rel}:{line_no}"
            );
        }
        for key in [
            "\"access_token\"",
            "\"refresh_token\"",
            "\"id_token\"",
            "\"oauth_token\"",
            "\"accessToken\"",
            "\"refreshToken\"",
            "\"sessionid\"",
            "\"cookie\"",
            "\"api_key\"",
            "\"apiKey\"",
            "\"api-key\"",
            "\"x-api-key\"",
            "\"x-goog-api-key\"",
            "\"OPENAI_API_KEY\"",
            "\"openaiApiKey\"",
            "\"openai_api_key\"",
        ] {
            if let Some(pos) = line.find(key) {
                let rest = &line[pos + key.len()..];
                if let Some(colon) = rest.find(':') {
                    let value = rest[colon + 1..].trim().trim_start_matches('"');
                    let value = value
                        .split(|c: char| c == '"' || c == ',' || c.is_whitespace())
                        .next()
                        .unwrap_or("");
                    assert!(
                        value.is_empty()
                            || value == "null"
                            || value == "REDACTED"
                            || value.starts_with("test-")
                            || value.starts_with("***"),
                        "协议样本疑似含明文凭据（{key}）: {rel}:{line_no}"
                    );
                }
            }
        }
        if let Some(at) = line.find('@') {
            let tail = &line[at..];
            let domain = tail[1..]
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-')
                .next()
                .unwrap_or("");
            assert!(
                domain.ends_with("example.invalid")
                    || domain.ends_with("example.com")
                    || domain.ends_with("test.invalid"),
                "协议样本疑似含真实邮箱: {rel}:{line_no}"
            );
        }
        for token in line.split(|c: char| !c.is_ascii_digit()) {
            if token.len() == 11 && token.starts_with('1') {
                let second = token.as_bytes()[1];
                assert!(
                    !(b'3'..=b'9').contains(&second),
                    "协议样本疑似含手机号: {rel}:{line_no}"
                );
            }
        }
    }
}

#[test]
fn protocol_fixture_catalog_parsers_match_golden() {
    use crate::providers::doubaowork::discoverer::parse_doubao_brief_list;
    use crate::providers::lobsterai::discoverer::parse_lobsterai_models;
    use crate::providers::minimax_code_cn::discoverer::parse_minimax_models;
    use crate::providers::probe::parse_openai_models_list;
    use crate::providers::qoder_cn::discoverer::parse_qoder_model_list;
    use crate::providers::trae_cn::discoverer::parse_trae_detail_param;
    use crate::providers::workbuddy::discoverer::parse_workbuddy_v3_config_for;

    let vendors = [
        "workbuddy",
        "workbuddy_ai",
        "qoder_cn",
        "trae_cn",
        "minimax_code_cn",
        "lobsterai",
        "doubaowork",
        "codex_sub",
        "github_copilot",
        "codearts",
        "custom_api_key",
    ];
    for vendor in vendors {
        let body = read_protocol_json(&format!("catalog/upstream/{vendor}.json"));
        let models = match vendor {
            "workbuddy" => parse_workbuddy_v3_config_for("workbuddy", &body),
            "workbuddy_ai" => parse_workbuddy_v3_config_for("workbuddy_ai", &body),
            "qoder_cn" => parse_qoder_model_list(&body),
            "trae_cn" => parse_trae_detail_param(&body),
            "minimax_code_cn" => parse_minimax_models(&body),
            "lobsterai" => parse_lobsterai_models(&body),
            "doubaowork" => parse_doubao_brief_list(&body),
            "codex_sub" => {
                crate::providers::codex_sub::discoverer::parse_codex_models_json(&body, "live")
            }
            "github_copilot" => {
                crate::providers::github_copilot::discoverer::parse_copilot_models_json(&body)
            }
            "codearts" => parse_openai_models_list("codearts", &body),
            "custom_api_key" => parse_openai_models_list("custom_api_key", &body),
            other => panic!("未配置目录解析器: {other}"),
        };
        assert!(!models.is_empty(), "目录样本 {vendor} 解析结果为空");
        assert_protocol_golden(
            &format!("catalog/{vendor}.golden.json"),
            &pretty_json(&normalize_models(&models)),
        );
    }
}

#[test]
fn protocol_fixture_quota_parsers_match_golden() {
    use crate::providers::claude_sub::adapter::parse_claude_oauth_usage;
    use crate::providers::codex_sub::adapter::parse_wham_usage;
    use crate::providers::github_copilot::adapter::parse_copilot_user_quota;

    let codex = parse_wham_usage(&read_protocol_json("quota/upstream/codex_sub.json"));
    assert_protocol_golden(
        "quota/codex_sub.golden.json",
        &pretty_json(&normalize_quota(&codex)),
    );

    let copilot =
        parse_copilot_user_quota(&read_protocol_json("quota/upstream/github_copilot.json"));
    assert_protocol_golden(
        "quota/github_copilot.golden.json",
        &pretty_json(&normalize_quota(&copilot)),
    );

    let claude = parse_claude_oauth_usage(
        &read_protocol_json("quota/upstream/claude_sub.json"),
        Some("pro"),
    );
    assert_protocol_golden(
        "quota/claude_sub.golden.json",
        &pretty_json(&normalize_quota(&claude)),
    );
}

#[test]
fn protocol_fixture_auth_parsers_match_golden() {
    use crate::providers::claude_sub::adapter::parse_claude_credentials_json;
    use crate::providers::codex_sub::adapter::parse_codex_auth_json;
    use crate::providers::github_copilot::adapter::{
        parse_copilot_hosts_json, parse_gh_hosts_user, parse_gh_hosts_yml,
    };

    let codex = parse_codex_auth_json(&read_protocol_fixture("auth/upstream/codex_auth.json"))
        .expect("解析 codex auth.json");
    assert_protocol_golden(
        "auth/codex_auth.golden.json",
        &pretty_json(&normalize_credential(&codex)),
    );

    let claude = parse_claude_credentials_json(&read_protocol_fixture(
        "auth/upstream/claude_credentials.json",
    ))
    .expect("解析 claude credentials.json");
    assert_protocol_golden(
        "auth/claude_credentials.golden.json",
        &pretty_json(&normalize_credential(&claude)),
    );

    let copilot_json = parse_copilot_hosts_json(&read_protocol_fixture(
        "auth/upstream/copilot_hosts_json.json",
    ))
    .expect("解析 copilot hosts.json");
    assert_protocol_golden(
        "auth/copilot_hosts_json.golden.json",
        &pretty_json(&normalize_credential(&copilot_json)),
    );

    let hosts_yml = read_protocol_fixture("auth/upstream/copilot_hosts_yml.yml");
    let copilot_yml = parse_gh_hosts_yml(&hosts_yml).expect("解析 gh hosts.yml");
    let user = parse_gh_hosts_user(&hosts_yml);
    assert_protocol_golden(
        "auth/copilot_hosts_yml.golden.json",
        &pretty_json(&json!({
            "credential": normalize_credential(&copilot_yml),
            "user": user,
        })),
    );
}

#[test]
fn protocol_fixture_doubao_native_streams_match_golden() {
    use crate::gateway::doubao::parse_doubao_sse;

    let dir = protocol_root().join("doubao");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .expect("read doubao fixtures")
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            (path.extension().and_then(|e| e.to_str()) == Some("txt"))
                .then(|| {
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .map(str::to_string)
                })
                .flatten()
        })
        .collect();
    names.sort();
    assert!(!names.is_empty(), "豆包原生协议样本不能为空");
    for name in names {
        let raw = read_protocol_fixture(&format!("doubao/{name}.txt"));
        let parsed = parse_doubao_sse(&raw);
        assert_protocol_golden(
            &format!("doubao/{name}.golden.json"),
            &pretty_json(&normalize_doubao_stream(&parsed)),
        );
    }
}

#[test]
fn protocol_fixture_inventory_is_complete() {
    if std::env::var_os("PROTOCOL_FIXTURE_UPDATE").is_some() {
        return;
    }
    let root = protocol_root();
    for (upstream_dir, golden_dir, ext) in [
        ("catalog/upstream", "catalog", Some("json")),
        ("quota/upstream", "quota", Some("json")),
        ("auth/upstream", "auth", None),
        ("doubao", "doubao", Some("txt")),
    ] {
        let dir = root.join(upstream_dir);
        let mut count = 0usize;
        for entry in std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("读取样本目录 {} 失败: {e}", dir.display()))
            .flatten()
        {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            if let Some(ext) = ext {
                if path.extension().and_then(|e| e.to_str()) != Some(ext) {
                    continue;
                }
            }
            count += 1;
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .expect("fixture stem");
            let golden = root.join(golden_dir).join(format!("{stem}.golden.json"));
            assert!(
                golden.is_file(),
                "缺少协议 golden: {}（样本 {}）",
                golden.display(),
                path.display()
            );
        }
        assert!(count > 0, "样本目录为空: {}", dir.display());
    }

    let json_dir = root.join("json/upstream");
    let mut json_count = 0usize;
    for entry in std::fs::read_dir(&json_dir)
        .unwrap_or_else(|e| panic!("读取样本目录 {} 失败: {e}", json_dir.display()))
        .flatten()
    {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        json_count += 1;
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .expect("fixture stem");
        let golden = root.join("json").join(format!("{stem}.golden.json"));
        assert!(
            golden.is_file(),
            "缺少协议 golden: {}（样本 {}）",
            golden.display(),
            path.display()
        );
    }
    assert!(json_count > 0, "JSON 响应样本不能为空");

    assert!(
        root.join("errors/cases.json").is_file(),
        "缺少错误分类样本 errors/cases.json"
    );
    assert!(
        root.join("errors/classifications.golden.json").is_file(),
        "缺少错误分类 golden errors/classifications.golden.json"
    );
}

#[test]
fn protocol_fixture_files_are_sanitized() {
    let mut files = Vec::new();
    list_files(&sse_root(), &mut files);
    list_files(&protocol_root(), &mut files);
    assert!(!files.is_empty(), "协议样本目录为空");
    for path in files {
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("读取样本 {} 失败: {e}", path.display()));
        assert_fixture_sanitized(&path, &text);
    }
}
