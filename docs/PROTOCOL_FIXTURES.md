# 厂商协议录制样本库与 CI 回放

> 状态：**现行**。本文说明协议样本库的目录、回放门禁、录制/脱敏流程与覆盖边界。
> 厂商清单以 `src-tauri/src/providers/mod.rs` 的 `ALL` 为准；样本清单以
> `src-tauri/tests/fixtures/` 与对应测试为准，正文不抄数量。

## 1. 为什么需要它

厂商私有协议会持续漂移：上游改字段名、改 SSE 事件名、改错误码、改模型目录或额度
结构，都会让网关在用户侧才暴露问题。真机探针（`probe_real_*`）能核对线上行为，
但需要真实账号与外网，永远保持 `#[ignore]`，不会在 CI 运行。

样本库把「上游响应长什么样」固化成脱敏后的本地文件，CI 只做本地回放：

- 上游样本变化 → 更新样本后重算 golden，diff 直接显示协议形状变化；
- 解析器/转换器行为变化 → 回放测试失败，diff 显示语义变化；
- 不需要网络、账号或额度，macOS / Windows / Linux 都能跑。

## 2. 样本分层与目录

### 2.1 SSE 转换层 golden

目录：`src-tauri/tests/fixtures/sse/`

- `upstream/*.txt`：录制的上游 SSE 原文（脱敏）。
- `*.json`：经解析器/转换器后归一化的下游 `chat.completion.chunk` 语义快照。

回放测试在 `src-tauri/src/gateway/tests/mod.rs` 的 `phase0_*` 与
`phase4_goldens_cover_all_sampled_builtin_egress_vendors`。覆盖 Trae / Qoder 专用
转换器、OpenAI 兼容 SSE、Anthropic Messages SSE、豆包原生事件流，以及 Codex
Responses SSE 与 GitHub Copilot OpenAI Chat SSE。`claude_sub` 为合规模式、不参与
网关推理，没有推理 SSE 样本。

### 2.2 协议样本库

目录：`src-tauri/tests/fixtures/protocol/`

| 子目录 | 内容 | 回放入口 |
| --- | --- | --- |
| `json/upstream/` | 非流式 JSON 响应片段（OpenAI Chat / Anthropic Messages / Responses / 文本工具调用） | `gateway::tests::protocol_fixture_json_responses_match_golden` |
| `errors/` | 厂商错误体与 SSE 错误帧分类输入（`cases.json`） | `gateway::tests::protocol_fixture_error_classifications_match_golden` |
| `catalog/upstream/` | 模型目录响应（WorkBuddy / Qoder / Trae / MiniMax / 龙虾 / 豆包 / Codex / Copilot / 码道 / 通用 API） | `protocol_fixtures::protocol_fixture_catalog_parsers_match_golden` |
| `quota/upstream/` | 额度响应（Codex / Copilot / Claude 订阅 / MiniMax / Qoder / 龙虾 / 豆包 / Trae） | `protocol_fixtures::protocol_fixture_quota_parsers_match_golden` 与各 adapter 的 `protocol_fixture_*_quota_matches_golden` |
| `auth/upstream/` | 本机凭据文件格式（Codex `auth.json`、Claude `.credentials.json`、Copilot `hosts.json` / `hosts.yml`） | `protocol_fixtures::protocol_fixture_auth_parsers_match_golden` |
| `doubao/` | 豆包原生 AGW SSE 片段（正常流、审核话术、登录失效、空流、风控） | `protocol_fixtures::protocol_fixture_doubao_native_streams_match_golden` |
| `requests/` | 请求体形状（豆包 chat body、WorkBuddy 清洗后 body） | `gateway::doubao::tests::protocol_fixture_doubao_chat_body_matches_golden`、`gateway::tests::protocol_fixture_workbuddy_chat_body_matches_golden` |

每个上游样本都有同名 golden（`*.golden.json` 或 `sse/*.json`）。归一化会去掉随机
`id` / `created` / `fetchedAt` 等不稳定字段，只保留协议语义。

## 3. 回放与门禁

本地：

```bash
cd src-tauri && cargo test --locked --lib protocol_fixture_
cd src-tauri && cargo test --locked --lib phase0_
npm run audit:fixtures
```

`npm run verify:all` 会跑 Rust 全量测试；`npm run audit:fixtures` 额外做不依赖 Rust
构建的快速审计：样本是否脱敏、每个上游样本是否都有 golden、样本目录是否为空。
CI 的 `frontend` job 与 `release.yml` 的 `verify` job 都包含该审计步骤；Rust 回放
测试由现有的 `cargo test --locked --all-targets` 覆盖。

更新 golden：

```bash
./scripts/record-protocol-fixtures.sh update-goldens
```

等价于：

```bash
cd src-tauri && PHASE0_UPDATE_GOLDEN=1 cargo test --locked --lib phase0_
cd src-tauri && PROTOCOL_FIXTURE_UPDATE=1 cargo test --locked --lib protocol_fixture_ -- --test-threads=1
```

更新后必须人工 `git diff src-tauri/tests/fixtures`，确认每一处变化都是预期的协议
变更，而不是解析器回归。

## 4. 录制与脱敏流程

### 4.1 前置

真机录制需要本机真实数据目录里的库与主密钥，以及一个对应厂商的真实账号：

- `QWITCH_PROBE_ACCOUNT`：必填，账号 ID（Qwitch「账号」页可复制）；
- `QWITCH_PROBE_DATA_DIR`：可选，覆盖数据目录（缺省按平台解析）；
- `QWITCH_PROBE_TOOL`：录制探针要用的厂商 `tool_id`；
- `QWITCH_PROBE_WIRE_MODEL`：可选，覆盖上游 wire model；
- `QWITCH_PROBE_PROMPT`：可选，覆盖录制用的提示词；
- `QWITCH_PROBE_RECORD_KIND`：`sse`（默认）或 `json`，选择流式/非流式录制。

### 4.2 录制一条样本

```bash
QWITCH_PROBE_ACCOUNT=<账号ID> ./scripts/record-protocol-fixtures.sh \
  record trae_cn src-tauri/tests/fixtures/sse/upstream/trae_cn.txt sse
```

脚本会调用 `probe_real_record_upstream_sample`（`#[ignore]`），把原始上游响应写到
临时文件，再经 `scripts/sanitize-fixture.mjs` 脱敏后写入目标路径。豆包工作的
`send_stream` 返回的是转换后的流，脚本会自动改走
`probe_real_doubaowork_raw_upstream_chunk_timing` 录制原始字节。

非流式 JSON 样本：

```bash
QWITCH_PROBE_ACCOUNT=<账号ID> ./scripts/record-protocol-fixtures.sh \
  record workbuddy src-tauri/tests/fixtures/protocol/json/upstream/workbuddy.json json
```

也可以手工把已捕获的原始响应交给脱敏器：

```bash
node scripts/sanitize-fixture.mjs /tmp/raw.sse.txt \
  src-tauri/tests/fixtures/sse/upstream/trae_cn.txt
```

### 4.3 脱敏规则

`scripts/sanitize-fixture.mjs` 只做文本级替换，保留 SSE/JSON 形状：

- `access_token` / `refresh_token` / `id_token` / `oauth_token` / `sessionid` /
  `sid_tt` / `ttwid` / `uid_tt` / `cookie` / `authorization` / `api_key` / `apiKey` /
  `api-key` / `x-api-key` / `OPENAI_API_KEY` / `openaiApiKey` / `secret` / `password` 等键的值
  替换为 `REDACTED`；
- `conversation_id` / `message_id` / `block_id` / `parent_id` / `request_id` /
  `session_id` / `device_id` / `account_id` / `uid` 等标识按原值稳定映射为伪名：数字保持
  纯数字与长度，非数字映射为不同的 `REDACTED_<hash>`，`parent_id` 等引用与对应
  `block_id` 同步替换，避免豆包等按块 id 关联的协议样本被改坏；
- `Bearer` 令牌、JWT、`sk-*` / `sk_*` / `ghp_*` / `github_pat_*` / `xox?-*` 令牌替换为占位符；
- 邮箱替换为 `redacted@example.invalid`，手机号替换为 `00000000000`；
- UUID 与长十六进制串按原值稳定映射为不同的伪 UUID / 伪十六进制串。

脱敏后若仍命中敏感模式，脚本直接失败。CI 的 `protocol-fixture-audit.mjs` 与 Rust
测试 `protocol_fixture_files_are_sanitized` 会对已提交样本做同样的检查。

**禁止**把真实 Token、Cookie、账号 ID、邮箱、手机号、`qwitch.db` 或未脱敏原始响应
提交进仓库。手工编写样本时，凭据字段一律使用 `test-` 前缀或 `REDACTED` 占位符。

## 5. 新增厂商或协议时

1. 在 `src-tauri/tests/fixtures/sse/upstream/` 或 `src-tauri/tests/fixtures/protocol/`
   对应子目录加入脱敏样本；
2. 在对应测试里接入解析器/转换器，并用 `assert_protocol_golden` 或
   `phase0_assert_sse_golden` 比对 golden；
3. 若新增了 SSE 上游样本，同步更新
   `phase4_goldens_cover_all_sampled_builtin_egress_vendors` 的厂商清单；
4. 运行 `./scripts/record-protocol-fixtures.sh update-goldens` 生成 golden，人工核对
   diff；
5. 运行 `npm run audit:fixtures` 与 `cd src-tauri && cargo test --locked --lib protocol_fixture_`
   确认通过。

## 6. 与真机探针的关系

- 样本库回答「协议形状是否变了」，在 CI 里可观测；
- 真机探针回答「线上到底流不流式、真实账号是否可用」，仍需手动执行，入口见
  `src-tauri/src/probe_support.rs` 与 `scripts/run-real-probes.sh`；
- 录制探针本身也是 `#[ignore]`，只在更新样本时手动运行，不进入 CI。
