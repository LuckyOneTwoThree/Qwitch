# Qwitch 号池网关与 Agent 指向架构设计（路线 C）

> **文档状态**：参考（以代码为准，最后核对 2026-12-24）  
> **适用版本**：以当前代码为准（原 v0.5.1 设计基线已随实现演进）  
> **关联文档**：[架构与基线设计](ARCHITECTURE.md) · [核心契约与数据模型](CORE_DESIGN.md) · [内置适配器规范](ADAPTER_SPEC.md) · [插件架构设计](PLUGIN_ARCHITECTURE_DESIGN.md)

---

## 1. 产品范式与核心定位

### 1.1 「号池做账号底座 · 模型显式直出」vs magpie「订阅×模型散装」

在调研同层级项目 `magpie` 后，Qwitch 明确了截然不同的主次范式——**号池管账号高可用底座，模型在使用时是首要显式选择项**：

| 维度 | magpie（订阅 × 模型散装） | Qwitch v2（号池底座 · 模型显式直出 → M:N Agent） |
| --- | --- | --- |
| **第一公民** | 散装 `provider/model` 条目 | **分层账号池（T1/T2/T3）+ 显式开放模型清单（`PoolModelPolicy`）** |
| **使用与切换心智** | 下拉框混杂几十上百个不同订阅商前缀的模型 | **客户端直接选具体模型**（如 `claude-sonnet-4.6`、`deepseek-v4`）；网关**严格锁模绝不私自偷换模型**，后台全自动在具备该模型的多个同/跨工具账号间调度与 429 接力 |
| **异构额度处理** | 未区分跨工具百分比量纲差异 | **两层调度架构**：跨工具/跨档严守 `T1 主力 → T2 备选 → T3 付费 API Key 兜底`，**仅在同类型工具多账号间按 `quota_snapshots` 水位竞争** |
| **Agent 挂载方式** | 往所有客户端灌全量模型目录 | **1 Agent 可同时挂载多个号池（M:N）**，只向客户端暴露你勾选开放的精选模型并指定 `★ 默认模型` |
| **系统重量** | Go 100+ 包 + 全套插件市场/MCP 路由/记忆系统 | Tauri v2 + Rust 轻量内核，纯本地、低内存、零遥测、严格 IPC ACL |

### 1.2 不可妥协的工程与安全边界

沿用 [ARCHITECTURE.md](ARCHITECTURE.md#13-明确的非目标non-goals) 与安全基线：
1. **Local-First & Human-in-the-Loop**：本地网关**默认关闭**，必须由用户主动开启服务、主动创建号池并确认挂载某 Agent；不静默扫描或劫持未授权配置文件。
2. **零明文插件落盘**：严禁外部插件在磁盘写入 `plugin-auth.json` 等明文凭据；所有 Token 均由 Rust 主进程按需从 AES-256-GCM SQLite 解密后经内存通道单次注入，刷新后由 Rust 单飞加密落盘。
3. **Loopback 隔离与反重绑定**：网关仅绑定 `127.0.0.1:<port>`（默认 `8187`），强校验 `Host` 头与绑定专属 Token（`qwitch-bind-<token>`），拦截浏览器 `Origin` / `Sec-Fetch-*` 跨域与 DNS Rebinding 请求（`403`）。
4. **IPC 最小权限延续**：前端永远不传递任意配置文件写入路径；目标 Agent 的探测、读写、备份与还原均由 Rust 后端硬编码白名单目录或受控环境变量解析完成。`capabilities/default.json` 覆盖 `main` 与 `tray` 窗口，`capabilities/tray.json` 只保留托盘额外窗口权限，`capabilities/capsule.json` 为胶囊窗口最小权限子集（不含高危命令），由 `src-tauri/tests/command_acl.rs` 校验。

### 1.3 两条产品原则（从已归档交互稿提炼，不得推翻）

这两条是产品取舍而非实现细节，交互稿可以不看，但结论必须守住：

1. **模型显式直出，网关绝不私自换模型。** 客户端干活时选中的模型是首要语义，网关只能在「具备该模型的账号之间」切号；任何"降级到别的模型"的行为都视为缺陷。这就是锁模逻辑存在的原因。
2. **禁止跨工具比对「剩余百分比」。** Trae 按次数、WorkBuddy 按可攒积分、Qoder 按每日刷新额度、API Key 按余额，量纲不同，跨工具比百分比等于比苹果和橘子。因此调度分两层：跨工具/跨档只走 `T1 → T2 → T3` 与编排顺位（API Key 锁 T3 兜底），**只有同工具多账号之间**才按 `quota_snapshots` 水位竞争。

> 完整交互推演见归档件 `docs/archive/POOL_GATEWAY_PRD_UX.md`（仅作历史背景，其中导航结构与 Agent 数量已过时）。

---

## 2. 总体架构（路线 C：纯 Rust 稳核心 + 钉扎子进程插件桥）

```text
┌────────────────────────────────────────────────────────────────────────────┐
│  1. 目标 Agent 挂载层（适用实现：src-tauri/src/plugins/ingress/）          │
│     内置入口插件清单见 create_builtin_ingress_plugins()，agent_wiring/ 仅门面│
│     职责：配置探测 · Stash 原值备份 · 最小键注入 · Drift 漂移检测 · 还原   │
└───────────────────────────────────▲────────────────────────────────────────┘
                                    │ HTTP 127.0.0.1:8187 (Loopback + 随机 Token)
┌───────────────────────────────────▼────────────────────────────────────────┐
│  2. 本地多协议网关与号池引擎（纯 Rust / tokio TcpListener: gateway/）      │
│     ├─ 协议解析 & IR 互转：OpenAI Chat ↔ Anthropic Messages ↔ OpenAI Resp. │
│     ├─ 流式与工具：同协议 SSE 透传 · 跨协议增量文本+工具 · tools 完整透传  │
│     ├─ 号池调度器：消费 quota_snapshots（水位优先 / 耗尽 / 顺序 / 原子轮询）│
│     ├─ 稳定性护栏：会话亲和（保 Prompt Cache）+ 首字节前 Failover + 冷却   │
│     └─ 凭据锁隔离：按 account_id 的 RefreshSingleFlight（独立于签到锁）   │
└─────────────────────────┬───────────────────────────────┬──────────────────┘
                          │                               │
                          ▼                               ▼
┌────────────────────────────────────┐   ┌───────────────────────────────────┐
│ 3A. Rust 原生标准上游（零运行时）   │   │ 3B. 订阅私有协议 & 外部插件桥     │
│ • 多厂商 API 资产（api_<slug>）    │   │ • 内置订阅厂商                     │
│   显式协议 + 同厂商多 Key 池 + T1  │   │   （providers/<tool_id>/ 按需实现  │
│ • 协议干净的原生内置订阅           │   │    各自私有协议，清单见            │
│   （MiniMax / WorkBuddy 等直连）   │   │    providers/mod.rs 的 ALL）       │
│                                    │   │ • 外部插件按需走钉扎子进程桥       │
└────────────────────────────────────┘   └───────────────────────────────────┘
```

### 2.1 为什么选择「路线 C（改良混合架构）」

1. **避免主仓变成逆向维护黑洞**：外部工具（如 `magpie`）的实战教训证明，国内 AI 工具客户端几乎每月调整 UA 校验、设备签名、模型列表甚至触发条款封控。把易变的厂商私有推理协议隔离进极简插件桥，主仓只维护网关 IR、号池路由、Agent 挂载与零信任安全边界，可大幅降低发版频率与主仓合规风险。
2. **避免账号分裂与两套状态**：不照搬 magpie 近 4000 行 `host.js` + `plugin-auth.json`。Qwitch 的 `qwitch.db` 仍是全系统唯一的账号真相源（Single Source of Truth），查额、每日签到、桌面冷切与号池推理共享同一套加密凭据。
3. **极简运行时哲学**：未启用桥接类上游时完全零外部依赖（纯 Rust 跑通通用 API Key 与原生 HTTP 通道）；启用插件上游时按需复用本机 `bun` / `node` 或受控独立运行环境。

---

## 3. 核心引擎设计

### 3.1 统一协议中间表示（IR）与双向流式转换

参考 `magpie/internal/gateway/ir.go` 设计，采用星型 IR 避免 `N × N` 两两转换爆炸：

```rust
pub enum WireProtocol {
    OpenAiChat,       // POST /v1/chat/completions
    AnthropicMessages,// POST /v1/messages, /v1/messages/count_tokens
    OpenAiResponses,  // POST /v1/responses, /v1/responses/compact
}

pub enum IrPart {
    Text { text: String },
    Image { media_type: String, data_base64: Option<String>, url: Option<String>, detail: Option<String> },
    File { media_type: String, data_base64: Option<String>, url: Option<String> },
    ToolCall { id: String, name: String, args_json: String, thought_signature: Option<String> },
    ToolResult { call_id: String, content: String, is_error: bool, images: Vec<IrPart> },
    Thinking { text: String, signature: Option<String>, sealed_json: Option<String>, sealed_by: Option<WireProtocol> },
}
```

**关键转换约束**：
- **SSE 背压与首字节前门控（Pre-First-Byte Gate）**：上游返回非 `2xx` 或在首包有效内容（Content/ToolCall/Thinking）写出前断流，网关**不向客户端写状态码**，而是立即触发 Failover 尝试池内下一个候选账号；一旦向 Agent 写出首字节（`200 OK` + SSE chunk），该次请求锁定上游不再切换，避免半截响应拼接损坏对话。
- **推理签名隔离**：Anthropic 的 `thinking.signature` / `redacted_thinking` 与 OpenAI Responses 的 `encrypted_content` 仅在同源协议间原样透传；跨协议调度时自动降级为纯文本思考或安全剥离非法密封块，避免上游返回 `invalid_encrypted_content` 400 错误。
- **Tool Call ID 与连续助手消息归并**：兼容 Anthropic「并行 `tool_use` 拆段」与 OpenAI `call_id` 长度限制（超长 ID 确定性映射回收）。

### 3.2 两层号池调度引擎（锁模 · 梯队分层 · 同工具水位竞争）

每次请求明确携带目标 `requested_model`（严格锁模原则），调度执行 4 步管线：

1. **同模前置过滤**：
   - 仅保留 `supported_models` 包含 `requested_model` 的账号成员；
   - 排除 `enabled == false`、`accounts.status != Active`、处于运行时 `cooldown_until_ms > now` 的成员；
   - 若池策略 `skip_active_client_account == true`，仅当对应桌面端进程正在运行且出口未声明 `concurrent_with_desktop_client` 时，跳过 `is_active_on_client == true` 的成员；
   - 若 `fallback_api_key_enabled == false`，排除兜底成员（历史 `custom_api_key`，以及用户主动降到 T3 的 `api_*` 账号；判定口径见 `src-tauri/src/domain/api_providers.rs` 的 `is_fallback_api_key_member`）；
   - `codearts` 的 `client_readonly` 只读凭据可入池，但不主动消耗客户端一次性 `refreshToken`。
   - 若主模型无可用成员：**默认严格报错拒绝私自换模型**；仅当用户在该模型的 `PoolModelPolicy` 显式配置了 `fallback_model_id` 时才转入备用模型轨道并透明记录日志。
2. **两层排序（梯队优先 × 梯队内策略）**：
   - **跨梯队铁律**：严格按 **`T1 主力档 → T2 备选降级档 → T3 付费兜底档`** 分层；只要 T1 存在健康成员，绝不降级至 T2 / T3。
   - **梯队内部策略**：
     - `quota_first`（**同工具水位优先**）：不同工具额度量纲不同，跨工具严守用户编排顺位，**仅在同类型工具多账号间按 `quota_snapshots` 剩余水位降序竞争**；
     - `order`（**固定顺位**）：严格按梯队与成员 `priority` 顺序顺延（`PoolStrategy::Drain` 枚举仍保留以兼容旧数据，读入时与 `order` 一样归一为 `Order`）；
     - `round_robin`（**均衡轮询**）：在当前最高可用梯队内轮转分摊并发压力。
3. **会话亲和（Session Affinity）覆盖**：
   - 提取会话键：优先显式会话头（`x-conversation-id` / `x-session-id` / `session_id` / `conversation_id` / `x-opencode-session` / `x-session-affinity`），其次请求体 `prompt_cache_key`、`conversation`（字符串或 `{id}`）、`metadata.session_id` / `sessionId` / `conversation_id` / `conversationId`、`metadata.user_id`（含 `session_` 时截取该段）；均缺失时按调用方 Agent + 首条用户文本（剥离 `<system-reminder>`，过短时返回 `None`）+ 首条用户消息图片 + `user` / `safety_identifier` + 稳定 `metadata` 键派生指纹；
   - 亲和键为 `pool_id::effective_model::session_key`，按调用方 Agent 隔离（`scoped_affinity_session_key`），容量上限为 `record_affinity_inner` 中的 `AFFINITY_CAP`，超限按插入顺序 FIFO 淘汰；
   - `AffinityMode` 仍保留 `auto_cache` / `session` / `turn` / `off` 四个枚举值以兼容既有数据，但当前调度器对任意非 `off` 模式行为一致：若上次成功账号仍在候选列表中则置顶，没有 TTL 或 turn/session 语义差异；`off` 禁用亲和；
   - 运行期手动 Override 优先于亲和；清除 Override 会同时清理该 `(pool_id, model_id)` 的亲和条目。
4. **Failover 与状态回写**：
   - 上游返回 `401` 且号池开启 `auto_refresh_on_401`：进入按 `account_id` 的 `RefreshSingleFlight`，仅一个协程刷新 Token；刷新成功或复用刚刷新的令牌后原地重试一次；刷新遇到瞬时错误只记录失败并结束本次尝试（缓冲路径写入短冷却），不标记账号过期；永久性鉴权失败（或刷新返回终态鉴权错误）才把 `accounts.status` 标记为 `Expired` 并切换下一号；
   - 上游返回 `429` / 并发限流：按 `rate_limit_cooldown_secs` 写入冷却（会话上限类错误取 `pool.cooldown_seconds.min(15)`，其余尊重厂商 `cooldown_cap_secs`），并无缝切到池内下一号；
   - 上游返回 `403` / 明确风控挑战：仅写入运行期冷却（`pool.cooldown_seconds.max(60)`）并记录 `ERR_GATEWAY_UPSTREAM_RISK_CHALLENGE` 轨迹，不修改 `accounts.status`、不发送 `qwitch://account-updated`；账号级不可用（封禁/停用文案）走 `cool_unusable_account` 写入冷却与操作日志；
   - 末位兜底：若号池配置了标准 API Key 账号，可在所有订阅号均冷却或耗尽时作为最终兜底。

### 3.3 锁隔离与并发安全

- **绝不复用 `AntiRiskScheduler.queue_lock`**：现有的 `AntiRiskScheduler` 是单队列 + 1.5~3.5s 随机抖动的串行防风控队列（见 [scheduler/mod.rs](../src-tauri/src/scheduler/mod.rs)）。网关长连接 SSE 推理必须并发异步执行，不能被批量签到/查额阻塞，也不能反过来阻塞查额。
- **共享 `RefreshSingleFlight`**：按 `account_id` 粒度在 `GatewayRuntime` 中维护 `Arc<tokio::sync::Mutex<()>>` 单飞锁表（`refresh_lock_for`），确保「网关并发请求」与「用户手动刷新额度」同一时刻不会对同一账号发出两次 `refresh_credential`。
- **锁等待可观测，读写连接组不轻拆**：`QwitchDatabase::conn` 每次取锁都记一条等待时长（原子累加，不额外取锁），`lock_wait_snapshot()` 给出 `acquisitions / contended(>1ms) / slow(>50ms) / total_us / max_us`。口径上来后可以确认一件事：**一次请求收尾只取两次锁**——「轨迹 + 用量」在 `append_and_finalize_routing_trace` 里同一个事务写完（用例 `trace_and_usage_write_acquires_lock_once` 把它钉成契约），外加一次号池统计。没有长事务、也没有每行 fsync，等锁只可能来自备份/迁移这类运维期操作，而它们已经走阻塞池。因此「写连接 + 读连接组」的收益不足以抵掉「两百多个存储方法逐个判读写 + 跨连接读旧快照」的风险，暂不拆；等 `slow` 桶真的涨起来再按数据重启这项。
- **锁中毒不封库**：`QwitchDatabase::conn` 在 `Mutex<Connection>` 中毒时直接接管内部值继续用并打一行日志，而不是把中毒升级成永久错误——SQLite 单条语句没有半提交状态，`Transaction` 也会在栈展开时回滚；若按错误处理，一次持锁 panic 之后每次读写都会失败，用户只能重启。回归用例见 `storage::tests::poisoned_connection_lock_is_recovered_instead_of_bricking_storage`。
- **存储层同步锁不占 worker**：`QwitchDatabase` 内部是一把同步 `Mutex<Connection>`（WAL 下写本来就串行）。网关请求路径上的每一次存储调用——路由快照、候选凭据读取、轨迹 / 统计 / 操作日志写入、账号状态更新、刷新凭据回写——都经 [db_blocking.rs](../src-tauri/src/gateway/db_blocking.rs) 放进 `spawn_blocking`：备份、迁移、批量写入持锁期间，等锁的请求落在阻塞池，worker 始终可调度，正在转发的 SSE 流不会被一起冻住。存储层仍是单连接串行，这一层只保证「等锁不占 worker」；命令层同样通过阻塞池执行存储调用。回归用例见 `gateway::tests::held_db_lock_does_not_freeze_the_runtime`。
- **路由轨迹落库与可观测性**：成功与失败路径都先写响应再 fire-and-forget 落库；空回合自动追问在轨迹中记为独立 `follow_up` attempt（不计入 Failover 判定）；工具参数 JSON 解析失败写运行日志、轨迹明细与 `X-Qwitch-Tool-Args-Invalid` 响应头，协议体仍保持 `{}` 不破坏兼容。
- **连接并发上限**：网关监听循环用信号量限制同时在处理的连接数与溢出等待数，常量 `MAX_GATEWAY_CONCURRENT_CONNS` / `MAX_GATEWAY_OVERFLOW_WAITERS` 定义在 `src-tauri/src/gateway/mod.rs` 的 `start_server` 内（以代码为准）。超限连接会被直接拒绝；池内账号冷却时原地等待（`COOLDOWN_GRACE_MS`）会在 sleep 前释放连接许可、醒来后重新获取，不占用连接许可。

### 3.4 外部插件子进程桥（`src-tauri/src/plugins/subprocess.rs`）

- **协议裁剪**：基于 stdio 行级 NDJSON RPC，v2 方法集以 `src-tauri/src/plugins/subprocess.rs` 为准（语义与参数表见 [PLUGIN_ARCHITECTURE_DESIGN.md](PLUGIN_ARCHITECTURE_DESIGN.md) §4.4）：
  - 账号生命周期：`account.importLocal` / `account.parseToken` / `account.inspectQuota` / `account.claimDaily` / `account.fetchProfile` / `account.applySession` / `account.backupSession` / `account.restoreSession` / `account.refresh`；
  - 推理、模型发现与中止：`discover_models` / `invoke_stream` / `abort`（流式回传 `head` / `chunk` / `auth_refreshed` / `done` / `error`）。
  - 旧 v1 外部适配器桥 [adapter/external.rs](../src-tauri/src/adapter/external.rs) 仅调用 `import_local` / `parse_manual_token` / `inspect_quota` / `claim_daily` / `apply_session`，未实现 `refresh_credential` / `backup_session` / `restore_session` / `detect_local_active_uid`（沿用 trait 默认实现），两套协议并存。
- **凭据注入与回写契约**：
  - 桥接进程禁用本地 `plugin-auth.json` 文件写入；插件通过 `{ event: "auth_refreshed", accountId, authPatch }` 回传刷新结果；
  - Rust 侧验证后反向合并入 `CredentialEnvelope`，经 `AES-256-GCM(AAD)` 更新 `qwitch.db`。
- **安全复用**：v2 插件走 `plugins/subprocess.rs` + `plugins/installer.rs` 机制——目录内容 SHA-256 哈希绑定、原生系统弹窗一次性信任票据、环境变量严格白名单（仅透传 `PATH`/`HOME`/`TMPDIR` 等必需变量，绝不透传无关凭据）；v1 旧桥复用 [adapter/external.rs](../src-tauri/src/adapter/external.rs) 的同类校验。

### 3.5 私有协议链路的测试分层与真机探针

私有协议链路的回归分三层，越往上越接近真实、越不能进 CI。网关测试集中在 `src-tauri/src/gateway/tests/mod.rs` 单文件模块（其余模块内联 `#[cfg(test)]`），共享同一份导入：

1. **转换层 golden 与协议样本库**（CI）：`src-tauri/tests/fixtures/sse/` 与 `src-tauri/tests/fixtures/protocol/` 下录制的脱敏上游样本（SSE / JSON 响应、错误体、模型目录、额度、本机凭据文件、豆包原生事件流）→ 真实解析器/转换器 → 归一化 golden 逐字节比对，锁住「协议形状不变」。样本清单、录制/脱敏流程与覆盖边界见 [PROTOCOL_FIXTURES.md](PROTOCOL_FIXTURES.md)。
2. **进程内全链路冒烟**（CI）：起真实网关（真实库 + 号池）指向本地假上游，走完「HTTP 接入 → 路由 → 调度 → 出口请求构造 → SSE 转换 → 客户端帧」。只覆盖**允许自定义 `base_url`** 的出口；码道（上游域名与签名固定）与豆包工作（固定域名 + 会话握手）没有注入缝，只做第 1 层覆盖。
3. **真机探针**（手动，`#[ignore]`）：`probe_real_*` 测试读本机真实数据目录的库与主密钥、访问真实上游并消耗少量额度，用于核对「上游到底流不流式」这类线上行为。前置与用法见 `src-tauri/src/probe_support.rs`，串行执行用 `scripts/run-real-probes.sh`；录制/更新样本用 `scripts/record-protocol-fixtures.sh`。

---

## 4. 上游订阅接入矩阵与约束

内置订阅厂商的清单与顺序以 `src-tauri/src/providers/mod.rs` 的 `ALL` 为准，均可直接作为号池成员源；API 资产（`api_*`）走标准 HTTP 出口，同样可入池参与调度（兜底口径见 §3.2）；历史 `custom_api_key` 账号启动时由 `migrate_legacy_custom_api_key` 迁移为 `api_custom*`。

| 上游工具 (`tool_id`) | 通道策略 | 参考来源 / 模块 | Qwitch 凭据桥接字段 | 关键约束与工程对策 |
| --- | --- | --- | --- | --- |
| **MiniMax Code CN** (`minimax_code_cn`) | **Rust 原生（Anthropic Messages）** | `providers/minimax_code_cn/{adapter,discoverer}.rs` | `auth.json` 明文 `accessToken` + `refresh_credential` | Token ~1h 过期，依赖 `RefreshSingleFlight` 提前 5 分钟刷新；实时模型探测对齐 `?region=cn&buildEnv=prod` 与对象映射解析 |
| **WorkBuddy** (`workbuddy`) | **Rust 原生** | `providers/workbuddy/{adapter,discoverer,edition,egress,manifest,paths}.rs` + `gateway/upstream_call.rs` + `gateway/body_rewrite.rs` | `decrypted_token.txt` / `workbuddy-desktop.info` + `uid` | `copilot.tencent.com` 强制校验 `User-Agent: WorkBuddy/<ver>`（错误码 `10085`）；需处理加密快照未解密时的状态引导 |
| **WorkBuddy AI（国际版）** (`workbuddy_ai`) | **Rust 原生** | `providers/workbuddy_ai/{manifest,discoverer,adapter}.rs` + 共享 `providers/workbuddy/{adapter,egress,paths}.rs`（`WorkBuddyEdition::AI`） | `decrypted_token.txt` / `workbuddy-desktop-ai.info` + `uid` | 与国行共用协议、SSE 转换与请求体清洗，默认端点 `https://www.workbuddy.ai`、默认 `X-Domain: www.workbuddy.ai`；OAuth `platform=workbuddy-ai`；模型 wire ID 与目录 ID 恒等（不做 `kimi-k3 -> kimi-k3-1` 重写）；配置目录优先 `~/.workbuddy-ai/auth` 并回退旧 `CodeBuddyExtension` |
| **有道龙虾** (`lobsterai`) | **Rust 原生** | `providers/lobsterai/{adapter,discoverer}.rs` | `decrypted_token.txt` + `refreshToken` + `yid` | 已有提前 5 分钟刷新能力并同步回传新 Token 入库；manifest 声明 `concurrent_with_desktop_client = true`（免除活跃桌面端跳过），支持实时模型目录探测 |
| **Qoder CN** (`qoder_cn`) | **Rust 原生** | `providers/qoder_cn/{adapter,discoverer}.rs` + `adapter/qoder_cosy.rs` + `gateway/qoder.rs` | `decrypted_token.txt` + `device_token` + `machine_id` | 对话推理强依赖 `device_token`、`Cosy-MachineId` 与 `rsa 0.10` PKCS#1 v1.5 加密封装及 Cosy 签名；支持工具调用与实时模型目录探测；manifest 声明 `concurrent_with_desktop_client = true`（免除活跃桌面端跳过） |
| **Trae CN** (`trae_cn`) | **Rust 原生 SSE** | `providers/trae_cn/{adapter,discoverer}.rs` + `gateway/trae.rs` | `Cloud-IDE-JWT` + `trae_device.json` | 强绑定账号级设备身份（`x-device-*`），严格复用 `trae_device.json`；实时模型探测对齐 `batch_get_detail_param` / `get_detail_param` 回退；manifest 声明 `concurrent_with_desktop_client = false`（参与活跃桌面端跳过） |
| **豆包工作** (`doubaowork`) | **Rust 原生 HTTP/SSE** | `providers/doubaowork/{adapter,discoverer,egress,protocol}.rs` | Cookie (`sessionid` / `sid_tt`) + `UniParams` | 字节 AGW 私有流式协议；原生支持会话初始化、增量 SSE/非流式响应、响应后异步清理临时会话，并从本机缓存目录读取模型清单；manifest 声明 `concurrent_with_desktop_client = true` |
| **华为云码道** (`codearts`) | **Rust 原生签名上游** | `providers/codearts/{adapter,discoverer}.rs` + `gateway/upstream_send.rs` | `accessKey` / `secretKey` / `securityToken`（区分 `client_readonly` / `isolated_oauth`，缓存于 `accounts.codearts_mode`） | 华为云 `SDK-HMAC-SHA256` 签名上游（支持 `.myhuaweicloud.cn` 回退）；`client_readonly` 可入池但不主动消耗客户端一次性 `refreshToken`（遇到 `APIG.0602` 过期仅尝试本机磁盘只读重同步），`isolated_oauth` 走单飞 DPoP 刷新；遇到 `TM.00001041` 并发限流做短冷却；manifest 声明 `concurrent_with_desktop_client = true` |
| **Codex 订阅** (`codex_sub`) | **Rust 原生 OpenAI Responses** | `providers/codex_sub/{adapter,discoverer,egress,manifest,paths}.rs` | `$CODEX_HOME`（默认 `~/.codex`）下 `auth.json` 的 `access_token` / `refresh_token`，以及 `chatgpt_account_id` | 出口固定为 `chatgpt.com/backend-api/codex/responses`，必须带 `ChatGPT-Account-Id` 头；清单声明 `must_stream`、`requires_instructions`、`disallow_store`、推理模型剥离 `temperature`；刷新提前量为 5 分钟，当前活跃账号刷新后会回写 `auth.json`；OAuth 本机回调固定端口见 `CODEX_CALLBACK_PORT`；manifest 声明 `concurrent_with_desktop_client = true` |
| **GitHub Copilot** (`github_copilot`) | **Rust 原生 OpenAI Chat** | `providers/github_copilot/{adapter,discoverer,egress,manifest,paths}.rs` | 本机 `apps.json` / `hosts.json`（或 gh CLI `hosts.yml`）中的 GitHub OAuth token | 长期 OAuth token 必须先用 `copilot_internal/v2/token` 换短期 Copilot token，进程内缓存并在过期前 60s 重新交换；请求需带 `Copilot-Integration-Id` / `Editor-Version` 等编辑器身份头；`token_switch: never` 且 `supports_client_switch = false`（客户端是 VS Code，不做冷切换）；额度按 Premium Requests 计；manifest 声明 `concurrent_with_desktop_client = true` |
| **Claude 订阅** (`claude_sub`) | **合规模式（不参与网关推理）** | `providers/claude_sub/{adapter,discoverer,egress,manifest,paths}.rs` | `$CLAUDE_CONFIG_DIR`（默认 `~/.claude`）下 `.credentials.json` 的 OAuth `access_token` | `wire_protocols` 为空、`egress` 直接返回 `ERR_CLAUDE_SUB_COMPLIANCE_ONLY`：按 Anthropic 消费者条款只提供 5h/7d 额度查询与本机账号切换，跨工具网关池明确不路由；OAuth 登录依赖本机 Claude Code CLI；模型目录为空；manifest 声明 `concurrent_with_desktop_client = true` |
| **通用标准 API Key**（历史 `custom_api_key`） | **Rust 原生** | `gateway/upstream_send.rs` + `gateway/upstream_call.rs` | API Key + Base URL + Protocol | 启动时由 `migrate_legacy_custom_api_key` 迁移为 `api_custom*`；新配置请使用 API 资产（`api_*`） |

---

## 5. 消费端 Agent 挂载规范（Stash + Drift + 无损还原）

内置入口插件的完整清单以 `src-tauri/src/plugins/ingress/mod.rs` 的 `create_builtin_ingress_plugins()` 为准；下文的防坑要点按插件实现补充，新增或改名时同步本表（见 [AGENTS.md](../AGENTS.md) §5）。

所有 Agent 挂载均遵循**四步事务**：`探测 (Detect) → 备份原值 (Stash) → 最小键写入 (Wire) → 漂移校验 (Drift Check)`。解绑时根据 Stash 精确还原。

### 5.1 OpenCode (`opencode`)
- **配置文件**：`$OPENCODE_CONFIG_DIR` 或 `$XDG_CONFIG_HOME/opencode/` 下按优先级查找 `opencode.jsonc` / `opencode.json` / `config.json`。
- **接入协议**：OpenAI Chat Completions（`http://127.0.0.1:<port>/v1`）。
- **核心规范（防坑要点）**：
  - 探测 `opencode --version` 区分 **1.x** 与 **2.x**：
    - **1.x**：写入 `provider.qwitch-<vendor>`（按厂商拆分 provider id；`npm: "@ai-sdk/openai-compatible"`、`options.baseURL`、`options.apiKey`、`models: { "<wire_model_id>": ... }`），顶层 `model` 设为 `<provider>/<wire_model_id>`。
    - **2.x**：必须写入 **`providers.qwitch-<vendor>`**（`package: "aisdk:@ai-sdk/openai-compatible"`、`settings.baseURL`、`settings.apiKey`、`models: { "<wire_model_id>": ... }`），顶层 `model` 同样设为 `<provider>/<wire_model_id>`。若配置文件同时存在 `provider` 与 `providers`，OpenCode 2 会整块忽略 `provider`，导致更新不可见。
  - **多号池同列映射**：1 个 OpenCode 实例可同时挂载多个 Qwitch 号池；模型按厂商分组，每个厂商一个 `qwitch-<vendor>` provider，模型键为 `wire_model_id`（同名模型自动附带号池显示名区分），`model` 设为选定的 `★ 默认模型`。

### 5.2 DeepSeek Harness (`dsh`)
- **配置文件**：`$DSH_HOME`（默认 `~/.dsh`）下的桌面版补丁文件（当前实现只解析桌面版 profile，未写入 Web/CLI profile）：
  - 桌面版：`~/.dsh/profiles/desktop/cordis.patch.yml`
  - 凭据双处：`~/.dsh/.env` 与 `~/.dsh/.credentials.yaml`
- **接入协议**：OpenAI Chat Completions（`http://127.0.0.1:<port>/v1`）。
- **核心规范（防坑要点）**：
  1. **严禁覆盖 `llm-deepseek` 原生行**：必须修改 `llm-pi-ai`（`@deepseek-ai/dsh-llm-pi-ai`）的 `providers.qwitch` 路由并设置 `agent-default-model`，避免用户在 dsh Models 页改 Key 时互相覆写。
  2. **双写凭据库**：`dsh` **桌面版不读取 `.env`**，必须同时写入 `.env` 与 `.credentials.yaml` 的 `refs.QWITCH_GATEWAY_KEY`；若仅 `.env` 存在而 `.credentials.yaml` 缺失，Drift 检测必须报 `drifted` 并提示一键修复。
  3. **既有会话提示**：`agent-default-model` 仅作用于新建会话，UI 需明确提示已有会话需手动切模型。

### 5.3 Claude 桌面版 (`claude_desktop`)
- **配置文件**：
  - macOS：`~/Library/Application Support/Claude/` 与 `Claude-3p/`（开启独立双开模式时使用隔离目录 `~/Library/Application Support/Claude-Qwitch-3p/`，并通过 `open -n -a /Applications/Claude.app --args --user-data-dir=<隔离目录>` 启动官方 Claude.app）
  - Windows：`%LOCALAPPDATA%\Claude\` 与 `Claude-3p\`（若检测到 MSIX 商店版，同步覆盖 `LocalCache\Local\` 与真实 `%LOCALAPPDATA%`）
- **接入协议**：Anthropic Messages（`POST /v1/messages`、`POST /v1/messages/count_tokens`、`GET /v1/models`）。
- **核心规范（防坑要点）**：
  1. **`3p` 网关模式写入**：
     - `claude_desktop_config.json` 写入 `"deploymentMode": "3p"`；
     - `Claude-3p/configLibrary/<qwitch-uuid>.json` 写入 `inferenceProvider: "gateway"`、`inferenceGatewayBaseUrl: "http://127.0.0.1:<port>"`、`inferenceGatewayApiKey: "<binding_token>"`、`inferenceGatewayAuthScheme: "bearer"`、`disableDeploymentModeChooser: true`、`coworkEgressAllowedHosts: ["*"]`、`toolSearchEnabled: true`；
     - `_meta.json` 将 `appliedId` 指向该 UUID。
  2. **模型 ID 精准伪装机制（核心！）**：Claude Desktop 客户端内嵌正则黑名单（过滤包含 `deepseek / doubao / glm / gpt / kimi / minimax / qwen / ...` 的 ID）与白名单（必须含 `claude / sonnet / opus / haiku / fable / mythos / anthropic`）。因此网关针对 Claude Desktop 的 `/v1/models` 下发**多号池汇总后的显式模型列表**：
     - 原生含 `claude / sonnet / opus / haiku` 的模型（如 `claude-sonnet-4.6`）：直过白名单无需伪装；
     - 非 Anthropic 名称（如 `deepseek-v4`、`MiniMax-M2.5`、`pangu-coder-pro`）：Claude Desktop ≥ 2.x 底层 ID 自动映射为 **`mythos-qwitch-<pool_model_hash>`**（过白名单且保留 Thinking Effort 滑块），Claude Desktop 1.x 回退为 `anthropic/qwitch-<hash>`；
     - `display_name` 始终保留清晰模型名（当同一 Claude 实例同时挂载多个号池出现同名模型时自动追加 `· <号池名称>` 区分）。
  3. **重启与双开隔离**：配置仅在启动时读取，修改后触发受控重启或引导用户开启 macOS 独立双开副本（保留官方登录态不冲突）。

### 5.4 Codex 桌面版 (`codex_desktop`)
- **配置文件**：`$CODEX_HOME/config.toml`（默认 `~/.codex/config.toml`）。
- **接入协议**：OpenAI Responses API（`POST /v1/responses`、`POST /v1/responses/compact`、`GET /v1/models`）。
- **核心规范（防坑要点）**：
  1. **独立 `[model_providers.qwitch]` 模式**：
     - 写入 `model_provider = "qwitch"`、`model = "<默认 wire 模型 ID>"`、`model_catalog_json = "~/.codex/qwitch_models.json"`、以及 `[model_providers.qwitch]`（`name = "Qwitch Multi-Pool Gateway"`, `base_url = "http://127.0.0.1:<port>/v1"`, `wire_api = "responses"`, `experimental_bearer_token = "<binding_token>"`, `http_headers = { "x-openai-actor-authorization" = "qwitch" }`, `requires_openai_auth = true`, `stream_idle_timeout_ms = 600000`），同时生成关联模型 catalog JSON（含合理的 `context_window` 与 `auto_compact_token_limit` 防止上下文溢出不压缩）。
  2. **解绑绝不删除 `[model_providers.qwitch]` 表**：Codex 在加载历史线程时若找不到线程记录的 `model_provider` 会直接拒绝加载配置；解绑仅把顶层 `model_provider` 与 `model` 按 Stash 还原，保留 `[model_providers.qwitch]` 定义表。
  3. **WebSocket 升级 `426` 降级**：Codex 对 `/responses` 优先尝试 WebSocket；网关收到 `Upgrade: websocket` 直接返回 `426 Upgrade Required`，Codex 自动平滑降级至 HTTP SSE POST。
  4. **`app-server` 精准热重启**：macOS 上关闭 Codex 窗口时后台 `app-server` 进程不退出导致新配置不生效，Qwitch 提供「仅重启 app-server（不关闭桌面窗口）」动作。
  5. **本机代理 502 诊断**：Codex 底层 `reqwest` 在开启系统全局代理 / `HTTP_PROXY` 时可能把 `127.0.0.1` 发给代理导致 502。挂载与自检流程必须检测本机代理并提示配置 `NO_PROXY=127.0.0.1,localhost`。
  6. **未匹配模型严格不静默换模型**：若未命中任何已启用号池模型且为非 Qwitch 作用域模型（不含已注册 `<tool_id>/` 前缀），当检测到 Codex 自有登录态时直连 Codex 自有凭据；其余未匹配请求一律返回 `404 Not Found` 诊断信息，绝不静默切换到其他号池模型。

### 5.5 MiMo Code (`mimo`)
- **配置文件**：`~/.config/mimocode/mimocode.jsonc`（依次回退 `mimocode.json`、`config.json`；可用 `MIMOCODE_CONFIG_DIR` 覆盖目录）。
- **接入协议**：OpenAI Chat Completions（`http://127.0.0.1:<port>/v1`）。
- **核心规范**：注入 Qwitch 网关端点与绑定令牌；修改模型清单或网关端口后支持从 Qwitch 优雅重启桌面客户端生效。

### 5.6 ZCode (`zcode`)
- **配置文件**：`~/.zcode/v2/config.json`（同时写入 `~/.zcode/v2/provider_config.json` 的 rules 形式配置）。
- **接入协议**：Anthropic Messages（`http://127.0.0.1:<port>`）。
- **核心规范**：注入 Anthropic 兼容网关地址与绑定令牌；修改模型清单或网关端口后支持从 Qwitch 优雅重启桌面客户端生效。

### 5.7 Claude Code CLI (`claude_code`)
- **配置文件**：`$CLAUDE_CONFIG_DIR`（默认 `~/.claude`）下的 `settings.json`。
- **接入协议**：Anthropic Messages；base_url **只写到** `http://127.0.0.1:<port>`（不带 `/v1`），CLI 会自行追加 `/v1/messages`。
- **写入内容**：`env.ANTHROPIC_BASE_URL`、`env.ANTHROPIC_AUTH_TOKEN`，有默认模型时再写 `env.ANTHROPIC_MODEL`。
- **核心规范（防坑要点）**：
  1. 解绑只删这三个键，`env` 变空则整块移除，用户其它设置（如 `permissions`）原样保留。
  2. base_url 以 `/v1` 结尾会被写后自检直接拒绝（`ERR_CLAUDE_CODE_SELFCHECK_BASE_URL`），这也是最常见的 404 来源。
  3. 不检测运行中进程、也不重启客户端：CLI 每次调用都重新读 `settings.json`，`requires_restart_on_gateway_change = false`。
  4. 文件被手改成非法 JSON、或端口 / 令牌不匹配时判为 `drifted`（`ERR_CLAUDE_CODE_CONFIG_DRIFT`），走一键修复而不是整份覆盖用户文件。

### 5.8 MiniMax Code (`minimax_code`)
- **配置文件**：`$MINIMAX_HOME`（默认 `~/.minimax`）下的 `config.yaml`。
- **接入协议**：OpenAI Chat Completions。
- **写入内容**：在顶层 `custom_provider:` 下插入带 `# qwitch:managed-start` / `# qwitch:managed-end` 哨兵的 `qwitch:` 块（`kind: custom`、`api: openai-completions`、`options.baseURL` / `options.apiKey`、逐模型的 `limit.context` / `limit.output`），并把顶层 `defaultModel` 指向 `qwitch/<model>`。
- **核心规范（防坑要点）**：
  1. 只替换哨兵块内的内容，块外的注释与其它自定义 provider 不动；旧版直接写在 `custom_provider.qwitch` 下的块也会被识别并清理。顶层 `custom_provider` 为单行内联 flow mapping 时按顶层逗号安全展开后合并；多行 flow mapping、锚点/别名等无法安全合并的形态直接拒绝写入（`ERR_MINIMAX_CODE_YAML_UNSAFE`），不改动原配置。
  2. 解绑删除哨兵块与残留的 `defaultModel: qwitch/...`；`custom_provider:` 若已无子项，连表头一起移除，避免留下空壳把客户端配置弄坏。
  3. 写盘后自检 `custom_provider:`、`qwitch:`、`api: openai-completions`、端口、令牌五项，并校验 flow 结构、`custom_provider` 唯一性与块内单行 flow；失败报 `ERR_MINIMAX_CODE_SELFCHECK_FAILED`。
  4. 改模型清单或网关端口后需重启客户端生效；macOS 上插件会重启 `/Applications/MiniMax Code.app`。
  5. 安装探测以 `mcode` CLI、`~/.minimax` 目录或 App 包为准。

### 5.9 Hermes Agent (`hermes`)
- **配置文件**：
  - 根目录解析：优先 `HERMES_HOME`（若指向 `<root>/profiles/<name>`，则 `<name>` 为主 profile，配置写到该 profile 目录）；否则 macOS/Linux 为 `~/.hermes` + `HERMES_DATA_DIR_SUFFIX`，Windows 为 `%LOCALAPPDATA%\hermes` + 同名后缀。
  - 主配置：主目录下 `config.yaml`；命名 profile 配置：根目录 `profiles/*/config.yaml`（仅同步已存在的 profile，不新建 profile 目录）。
- **接入协议**：OpenAI Chat Completions（`http://127.0.0.1:<port>/v1`）。
- **写入内容**：
  - 在 `providers.qwitch` 下写入 `name: Qwitch`、`base_url`、`api_key`（每 Agent 绑定令牌）、`api_mode: chat_completions`、`discover_models: false` 与暴露模型清单；仅在模型有已知上下文窗口（> 0）时写入 `context_length`，否则写 `{}`；不写 `reasoning_efforts`，不改动 `agent.reasoning_effort`。
  - **模型键编码**：Hermes 桌面端渲染模型名时只保留最后一个 `/` 之后的片段，会丢掉订阅前缀；因此写入 Hermes 的模型键把 wire 模型 ID 中的 `/` 编码为 `::`（本身含 `::` 的 ID 保持原样），主配置 `model.default` 使用同一编码；网关在精确解析失败时把 `::` 还原为 `/` 再解析（见 `resolve_target_pool_and_model`），既有 ID 语义不变。
  - 主配置额外写入 `model.provider: qwitch` 与 `model.default: "<默认模型键>"`（标量；既有的 dict 形式 `default` 会被归一化为标量），保留 `model.*` 其它键、其它顶层键（含 Hermes 自身保存时追加的 `_config_version`）、注释与 CRLF 换行风格。
  - 命名 profile 只追加 `providers.qwitch`，不修改其 `model` 块；因此之后新建的 profile 需要重新同步一次接入才能生效。
- **无损还原**：解绑 / 漂移修复采用外科式还原：只从当前配置删除 `providers.qwitch`；若当前 `model.provider` 仍指向 `qwitch` / `custom:qwitch`，才从加密 Stash 还原原来的 `model.provider` 与 `model.default`；用户已切到其它 provider 时保留当前 `model` 块。其它 provider、注释与用户在绑定后的其它编辑全部保留；原文件不存在时，清理后仅剩空壳才删除文件。
- **安全边界**：行级 YAML 改写遇到锚点 / 别名、非映射 `providers`、非空内联映射等无法安全编辑的结构会直接拒绝并报 `ERR_HERMES_YAML_UNSAFE`，绝不覆盖用户配置。检测到 `HERMES_CONFIG_BACKEND` 为非 `file` 后端、`HERMES_MANAGED` / `<root>/.managed` 托管标记，或托管配置（`HERMES_MANAGED_DIR` / `/etc/hermes`）已接管 `model` / `providers` 时拒绝写入。
- **漂移与重启**：漂移检测会重新解析路径，要求所有配置文件的 `providers.qwitch` 端口与绑定令牌一致，且主配置的 `model.provider` 指向 Qwitch、`model.default` 非空。修改端口后不自动重启；显式重启动作在 macOS 上重启 `/Applications/Hermes Agent.app`，其它平台提示手动重启客户端。版本探测读取 macOS App 包 `Info.plist` 的 `CFBundleShortVersionString`，轮询期间不执行 `hermes --version`。

---

## 6. SQLite Schema 与 IPC 契约

表结构不在文档里手抄：字段、索引与增量迁移只看 `src-tauri/src/storage/mod.rs`，下面只记「每张表负责什么、谁写谁读」。

### 6.1 表职责

| 表 | 存什么 | 谁写 / 谁读 |
| --- | --- | --- |
| `accounts` | 账号与 AES-256-GCM 加密凭据、状态、本机活跃标记、码道鉴权模式缓存 `codearts_mode` | 导入 / Token 添加 / 凭据刷新写（启动期回填 `codearts_mode`）；命令层与网关调度读 |
| `quota_snapshots` | 每账号最近一次额度与签到状态快照 | 查额写；UI 与调度读 |
| `action_logs` | 脱敏操作日志（含归档列与多语渲染键） | 命令层写；日志页与统计读 |
| `app_settings` | KV 配置（客户端路径、调度抖动、网关端口等） | 设置命令写；全局读 |
| `account_pools` | 路由方案主记录：调度策略、亲和模式、冷却、当日统计 | 方案命令写；网关调度与方案工作区读 |
| `pool_members` | 方案成员：账号、可用模型、梯队、顺位 | 方案命令与「新增 Key 自动入池」写；调度读 |
| `pool_model_policies` | 方案内每个模型的开放状态、默认思考、可选降级模型 | 方案命令写；锁模与降级判定读 |
| `agent_bindings` | Agent → 方案的 M:N 绑定、默认模型、绑定令牌哈希、状态 | 绑定命令写；网关按 agent 解析与 UI 读 |
| `agent_config_stashes` | 挂载前的原配置文件加密备份 | 绑定时写；解绑与漂移修复读 |
| `gateway_request_logs` | 单次请求的路由流水（协议、最终账号与模型、TTFT、token 用量），不存 prompt / response 明文 | 网关写；路由观测读 |
| `gateway_usage_daily` | 按日 × 工具 × 账号 × 方案 × Agent × 模型的用量聚合与 TTFT 直方图 | 网关写入 + 启动回填；用量面板读 |
| `account_discovered_models` | 账号维度的实时模型缓存 | 模型探测写；UI 与调度读 |
| `api_providers` | API 资产厂商配置与最近测通结果 | `src-tauri/src/storage/api_providers.rs` 写；命令层与注册表读 |
| `plugin_states` | 插件启用 / 已添加 / 钉扎哈希 / 覆盖内置 / 权限 | 插件命令写；注册表读 |
| `plugin_builtin_restore` | 内置插件被覆盖前的原始启用状态 | 覆盖与恢复流程读写 |
| `plugin_capability_probes` | 出口插件 × 模型的能力探测结果缓存 | 探测写；兼容性评估读 |
| `plugin_orders` | 出口 / 入口插件各自的展示排序 | 排序命令写；注册表快照读 |
| `quota_alert_dedup` | 低额度 / 连续故障 / 恢复回切提醒的周期去重键与触发时间 | 通知评估写；启动与每日维护裁剪读 |
| `api_model_pricing`（存于 `app_settings`） | API 模型参考单价（USD / CNY 每百万 token） | 用量看板设置写；备份导出与费用估算读 |

> **缓存命中率口径**：与 magpie 的 `cache_unknown` 语义一致——上游明确不统计提示缓存（`magpie_cache_unknown`）或厂商声明 `counts_no_cache` 且缓存读写均为 0 的已计量请求，计入 `cache_unknown_count` / `cache_unknown_tokens` 并从命中率分母中剔除；剩余可统计请求为 0 时前端显示「—」而非 0%。字段与迁移以 `src-tauri/src/storage/mod.rs` 为准。

字段名、默认值、索引与补列逻辑以 `src-tauri/src/storage/mod.rs` 为准。

### 6.2 命令分组与权限边界

命令清单不在文档里枚举，唯一真相是 `src-tauri/src/lib.rs` 的 `generate_handler!`；它必须与 `src-tauri/build.rs` 的 `APP_COMMANDS` 对齐。`capabilities/default.json` 覆盖 `main` 与 `tray` 窗口，`capabilities/tray.json` 只保留托盘额外窗口权限，`capabilities/capsule.json` 为胶囊窗口最小权限子集（不含高危命令），均由 `src-tauri/tests/command_acl.rs` 守护（规则见 [AGENTS.md](../AGENTS.md) §3）。按职责可分为几组：

- **网关与端口**：启停网关、改端口、端口占用检查、代理模拟开关。
- **方案与成员**：方案增删改、模型策略、成员顺位、工具模型与调度时间。
- **Agent 挂载**：环境与运行态探测、挂载 / 改默认模型 / 解绑 / 清空接线、漂移修复、重启客户端。
- **API 资产**：厂商增删改启停、连通性测试、Key 增改、手动模型目录。
- **账号与会话**：导入与预检、Token 添加、OAuth、本机会话采集、桌面端冷切换、状态与备注。
- **额度与领取**：单号查额、批量查额、批量领取（后两者共用单队列锁）。
- **日志 / 用量 / 备份**：操作日志查询与导出、网关用量概览与 CSV 导出、加密备份导入导出、迁移冻结状态。
- **驾驶舱与胶囊**：驾驶舱快照、同模型快捷切换、清除 Override、暂停/恢复 Agent、关闭预警、选择观察计划，以及胶囊窗口的显示/隐藏/置顶/防截屏与网关开关。

权限边界：托盘与主窗口加载同一份前端 bundle，因此 `default.json` 同时覆盖 `main` 与 `tray` 两个窗口，命令白名单保持一致；`tray.json` 只保留托盘额外窗口权限；`capsule.json` 是最小权限子集（仅胶囊窗口所需命令，且不含高危命令，由 `command_acl.rs` 校验）；前端永远不传任意文件路径，写入目标由后端按厂商 `paths` 规范解析。

实时同步事件沿用以 `qwitch://` 前缀的事件名（网关状态、方案更新、绑定更新、用量刷新等），前端监听点即事件清单来源。

---

## 7. 落地历史

本节原为四阶段排期，现已全部交付；逐批次的实际完成记录见 [CHANGELOG.md](../CHANGELOG.md)，此处不再复述。
