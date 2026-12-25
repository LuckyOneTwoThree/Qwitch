# Qwitch API 资产架构设计与迭代基线

> **文档状态**：参考（一期已落地，最后核对 2026-12-24）  
> **适用范围**：厂商预设清单以 `src/types/apiProvider.ts` 的 `API_PROVIDER_PRESETS` 为准，模型推荐目录以 `src-tauri/src/domain/model_meta.rs`（`resources/model_presets.json`）为准  
> **关联文档**：[架构与基线设计](ARCHITECTURE.md) · [双端插件架构设计](PLUGIN_ARCHITECTURE_DESIGN.md) · [号池网关架构设计](POOL_GATEWAY_DESIGN.md)

---

## 1. 背景与产品定位

此前版本中的 `custom_api_key`（「标准 API」）仅预留了末位兜底与网关转发骨架，存在四个结构性短板：
1. 界面中缺少录入入口，用户无法创建/管理通用 API Key；
2. 所有第三方 API 被强行塞进单一 `tool_id = "custom_api_key"` 命名空间，不同厂商的 Base URL、协议与模型目录互相冲突；
3. 被硬编码锁死为 `T3Fallback`，无法作为 T1 主力（例如包月 Coding Plan、官方按量 Key 或中转站）参与调度；
4. 上游协议依赖模型名猜测且 URL 拼接与模型探测不一致。

本次重构将「账号资产」明确拆分为两类心智完全独立的资产：
- **订阅账号**（原「账号资产」）：绑定本地桌面端登录态（内置厂商清单见 `src-tauri/src/providers/mod.rs` 的 `ALL`），核心关注额度水位、每日签到、事务切号与凭据保活。
- **API 资产**（新分类）：厂商 API Key / Coding Plan / 中转站 / 本地模型服务（Ollama 等），核心关注 Base URL、显式协议、连通性测试、模型目录与同厂商多 Key 高可用池。

---

## 2. 核心领域模型与 ID 规范

### 2.1 厂商 ID 规范（`api_<slug>`）
- 厂商 ID 统一采用 `api_<slug>`（例如 `api_deepseek`、`api_openrouter`、`api_zhipu_coding`、`api_custom`）。
- 仅包含 `[a-z0-9_]`，总长度 ≤ 48，**不使用冒号**，完全满足 [PLUGIN_ARCHITECTURE_DESIGN.md](PLUGIN_ARCHITECTURE_DESIGN.md#41-统一-pluginmanifest-schema) 的插件 ID 正则 `^[a-z0-9][a-z0-9_-]{0,63}$` 以及网关 `scoped_model_id`（`api_deepseek/deepseek-chat`）与 TOML/JSON 键名约定。

### 2.2 厂商实体（`api_providers` 表）
一个厂商一行。字段分四组，具体列名、默认值与迁移以 `src-tauri/src/storage/mod.rs` 为准：

| 组 | 内容 |
| --- | --- |
| 标识与展示 | `id`（`api_<slug>`）、`name`、`preset_id`、`accent_color`、`icon`、`enabled` |
| 出站声明 | `base_url`、`wire_protocol`、`auth_scheme`、`auth_header_name`、`extra_headers_json` |
| 模型目录 | `models_path`、`manual_models_json` |
| 网络与测通状态 | `allow_lan_http`、`last_test_status`、`last_test_latency_ms`、`last_test_error`、`last_tested_at` |

读写实现集中在 `src-tauri/src/storage/api_providers.rs`，前端类型见 `src/types/apiProvider.ts` 的 `ApiProviderRecord`。

### 2.3 API Key 凭据（复用 `accounts` 表）
- 每个厂商可添加 **1 把或多把 API Key**，以 `tool_id = provider.id` 存入 `accounts` 表：
  - `uid_hash = HMAC(master_key, tool_id, api_key)`：同厂商下防止重复导入同一把 Key；
  - `uid_masked = mask_api_key(api_key)`：前端仅展示脱敏前后缀（如 `sk-ab•••89ef`）；
  - `encrypted_credential`：AES-256-GCM + AAD（绑定 `tool_id` 与 `account_id`）加密存储 `CredentialPayload::Token`，`extra` 中同步保存厂商元信息（`base_url`、`wire_protocol`、`auth_scheme`、`auth_header_name`、`allow_lan_http`、`models_path`、`extra_headers_json`）；
  - `has_local_snapshot = 0`、`has_api_token = 1`、`renewal_mode = "manual"`（以 `src-tauri/src/storage/api_providers.rs` 的插入语句为准）。
- 修改厂商的 `base_url` / 协议 / 鉴权方式时，自动同步更新其下属所有 `accounts` 凭据的 `extra` 元数据。

---

## 3. 协议、URL 拼装与安全规范

### 3.1 显式协议与鉴权声明
- 每个厂商显式声明 `wire_protocol`（`openai_chat` | `anthropic_messages` | `openai_responses`）与 `auth_scheme`（`bearer` | `x_api_key` | `custom_header`）。
- 网关调度与出站分发直接读取厂商声明，彻底取消根据模型名猜 Anthropic 协议的脆弱逻辑。

### 3.2 智能 URL 拼装（`build_upstream_endpoint`）
- **严格路径模式**：若 `base_url` 以 `#` 结尾，去掉末尾 `#` 后原样作为最终请求 URL（适配非标中转站）。
- **版本段感知拼装**：去掉末尾 `/` 后检查路径段是否已包含 `v<数字>`（例如 `/v1`、`/api/v3`、`/api/paas/v4`）：
  - `openai_chat`：已有版本段拼 `/chat/completions`，否则拼 `/v1/chat/completions`；
  - `anthropic_messages`：已有版本段拼 `/messages`，否则拼 `/v1/messages`；
  - `openai_responses`：已有版本段拼 `/responses`，否则拼 `/v1/responses`。

### 3.3 网络安全边界
- 默认仅允许 `https://` 与本机回环 `http://127.0.0.1` / `http://localhost` / `http://[::1]`（支持本地 Ollama / LM Studio）。
- 如需接入局域网自建网关（如 `http://192.168.x.x`、`http://10.x.x.x`、`http://*.local`），需在该厂商显式勾选 `allow_lan_http = true`，不全局放开。

---

## 4. 与插件底座、号池及网关的衔接

1. **热同步到 `PluginRegistry`**：应用启动及每次增删改启停 `api_providers` 时，自动将厂商同步为 `PluginRegistry` 中的声明式 `Egress` 记录与 `StandardHttpEgress` 实例（跳过外部脚本校验），立即参与兼容性引擎（🟢/🟡/🔴）评估与网关路由。
2. **T1 平权与同厂商多 Key 池**：解除此前对 API Key 的强制 `T3Fallback` 锁定与 `fallback_api_key_enabled` 限制。同厂商多把 Key 默认为 `T1Primary`，复用现有号池策略（主号优先 / 轮询 / 429 自动冷却 / 会话亲和）。
3. **后台保活与统计隔离**：`TokenKeepaliveWorker`、顶部「一键领取 / 批量查额」与「待完善」KPI 自动排除 `is_api_provider_tool_id` 账号。
4. **存量平滑迁移**：启动时若发现历史 `tool_id = "custom_api_key"` 账号，按 `(base_url, 协议)` 分组迁移为 `api_custom` / `api_custom_2` …（后缀自动避让已存在的 ID）。不同中转各一把 Key 是典型用法，折叠到同一厂商会让「保存厂商」把第一个 base_url 扩散覆盖掉全部账号。实现见 `src-tauri/src/storage/api_providers.rs` 的 `migrate_legacy_custom_api_key`。

---

## 5. Tauri IPC 命令契约（Phase 2）

命令清单以 `src-tauri/src/lib.rs` 的 `generate_handler!` 为准（与 `src-tauri/build.rs` 的 `APP_COMMANDS`、`src-tauri/capabilities/*.json` 对齐，由 `src-tauri/tests/command_acl.rs` 守护）；下面只记与 API 资产相关的**行为契约**，不重复列清单：

- `list_api_providers_cmd`：返回全部厂商配置与关联状态。
- `save_api_provider_cmd`：新增或更新厂商（支持同时录入首把 Key），同步 `PluginRegistry` 并广播工作区更新。
- `delete_api_provider_cmd`：删除厂商并级联清理其关联 Key 与模型缓存。
- `toggle_api_provider_cmd`：启停厂商并热刷新 `PluginRegistry`。
- `test_api_provider_cmd`：测试连通性与延迟（ms）。先拉 `/models`，再挑一个候选模型**真的发一次极小补全**，两者都过才算「测通」；可选 `accountId` 指定被测 Key（缺省取该厂商第一把非禁用 Key），结果会落库测试状态。
- `add_api_provider_key_cmd`：为指定厂商追加 API Key（自动 HMAC 去重）。
- `update_api_provider_key_cmd`：更新 Key 别名或替换密钥。
- `save_api_provider_models_cmd`：保存手动维护的模型目录与别名映射。

### 5.1 「测通」的判定与账号状态副作用

单次测通分两步，任一环失败都不代表 Key 不可用：

1. **目录探测**（`/models`，10s 超时）：`401/402/403` 说明 Key 本身被拒（与模型无关），直接判凭据失效；其它错误（404/405 未开放目录、5xx、超时）只记失败。
2. **推理探测**（真实补全，20s 超时）：候选模型按「显式指定 → 该 Key 列出的模型 → 厂商预设模型」排序，首个模型报 `400/404/422` 时换下一个候选重试一次（聚合商常把无权使用的模型也列出来）；显式指定模型时不替换。

只有「上游明确拒绝该 Key」才会改写账号状态：`401/402` → `expired`，其余明确拒绝 → `risk_paused`；网络超时、5xx、模型未开通都**保持原状**。原因：调度器会直接跳过 `expired/risk_paused` 成员（见 `gateway/scheduler.rs` 的 `collect_for_model`），误判等于把一把可用 Key 静默移出路由。测通成功时，`expired/risk_paused` 会恢复为 `active`，`disabled`（手动禁用）永不被测试结果改写。

### 5.2 新增 Key 的自动入池

`add_api_provider_key_cmd` 在同一个事务里完成：写账号 → 继承同厂商已有 Key 的实时模型缓存 → 加入所有已配置该厂商的号池。号池成员的 `supported_models` 取该池内同厂商成员的**并集**（旧实现用 `GROUP BY` 取任意一行，可能抽到空集导致新 Key 无法路由），`tier` 取池内优先级最高的成员。

---

## 6. 分期路线图

- **一期（已落地）**：多厂商 API 资产管理、内置厂商预设（清单以 `src/types/apiProvider.ts` 的 `API_PROVIDER_PRESETS` 为准）、连通测试（含真实推理探测与逐 Key 测通）、手动+自动模型目录、同厂商多 Key 号池、内置 Agent 接入（清单见 `create_builtin_ingress_plugins()`）与三协议流式转发。
- **二期（后续扩展）**：跨厂商聚合号池（支持跨厂商/订阅+API 混编与模型名映射）、高频厂商（如 DeepSeek / OpenRouter）标准余额查询。
