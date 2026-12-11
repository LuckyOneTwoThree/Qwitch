# Qwitch 双端插件化深度解耦与独立维护优化方案（V2 执行版）

> **文档状态**：V2 执行版，取代 V1《插件解耦优化方案》（V1 已从仓库删除，如需追溯用 `git log --diff-filter=D` 找回）  
> **代码基线**：`v0.9.14` / `ccbdffd`，V1 文档提交 `ca11639`  
> **关联基线**：[双端插件化架构设计基线（v0.8.0）](../PLUGIN_ARCHITECTURE_DESIGN.md) · [号池网关与 Agent 指向架构设计](../POOL_GATEWAY_DESIGN.md) · [内置适配器规范](../ADAPTER_SPEC.md)  
> **使用方式**：本文件是唯一执行基线；§6 任务清单按 ID 推进，§8 门禁每个阶段必须全绿后才能进入下一阶段。

---

## 0. V2 修订摘要

本版基于对 V1 的逐条回码核验，保留其架构判断，补齐“可开工”所需的契约、边界与任务拆分。

| 编号 | V1 内容 | V2 变更 | 原因 |
| --- | --- | --- | --- |
| R1 | 直接从 Phase 1 开工 | **新增 Phase 0「契约先行」** | Phase 3 的插件 RPC 方法表、凭据边界、版本协商缺失，无法估可验 |
| R2 | Phase 1 直接移除 `AppState.adapters` | **改为双写迁移，一个版本周期后再删旧字段** | 16 处调用点 + 网关/切号内部快照捕获点，一次性替换易产生“半热更新” |
| R3 | `TargetAgentId` 全局替换为 `AgentId(String)` | **边界新类型 + 内部枚举双类型** | 实测 276 处引用，`Copy` 与穷尽 `match` 会大面积失效 |
| R4 | 启动时自动把 v1 迁移为 v2 manifest | **加 shim、迁移标记、保留旧目录与回滚** | v1/v2 manifest、信任来源、能力集合不是等价映射 |
| R5 | 7 个核心断点 | **11 个断点** | 新增 `capability_flags` 厂商硬编码、推理档硬编码、注册表自身硬编码、JSONC 注释丢失 |
| R6 | 269 处引用 / adapter 24,237 行 / 前端 125 处 | **276 处 / 23,637 行 / 实测口径见 §1.1** | 数字漂移会让进度与验收失真，后续由脚本生成 |
| R7 | 无协议版本与能力协商 | **`schemaVersion: 3` + `meta.describe` 能力协商** | 外部插件新增 ToolAdapter/ModelDiscoverer 方法后，旧内核/旧插件需可判定兼容 |

**核心目标不变**：在不破坏「单二进制、本地优先、AES-256-GCM 凭据单一真相源」安全底座的前提下，落地**分级混合插件化**与**上下游独立维护**。

---

## 1. 代码级基线（本版实测）

### 1.1 体量分布

| 模块层级 | 代表文件 | 实测行数 | 结论 |
| --- | --- | ---: | --- |
| 内置 7 个账号适配器 | `adapter/doubaowork.rs` 4,205、`trae.rs` 3,892、`codearts.rs` 3,296、`workbuddy.rs` 2,522、`lobsterai.rs` 2,474、`qoder.rs` 1,927、`minimax.rs` 1,884、`qoder_cosy.rs` 679；另有 `external.rs` 1,154、`mod.rs` 795、`common.rs` 578、`safe_storage.rs` 231 | **23,637**（7 厂商口径 20,200，含 `qoder_cosy` 为 20,879） | 与 V1 的 24,237 差 600 行，属口径/笔误；以本表为准 |
| 网关与协议层 | `gateway/mod.rs` 10,675、`ir.rs` 2,878、`doubao.rs` 2,440、`scheduler.rs` 1,222、`textcalls.rs` 802、`textguard.rs` 798、`reasoning.rs` 672 | **19,487** | 与 V1 一致 |
| Agent 挂载引擎 | `agent_wiring/mod.rs` | **4,641** | 与 V1 一致 |
| 插件底座 | `registry.rs` 952、`subprocess.rs` 870、`compat.rs` 698、`declarative.rs` 621、`installer.rs` 575、`egress/mod.rs` 378、`manifest.rs` 351、`ingress/mod.rs` 304、`mod.rs` 75 | **4,824** | 与 V1 一致 |
| 领域与平台硬编码 | `domain/pools.rs` 2,489、`storage/model_discovery.rs` 3,712、`platform/mod.rs` 3,353 | — | `domain/pools.rs` 实测 6 处 `match tool_id` + 92 处厂商 ID 字面量；`model_discovery.rs` 24 处、`platform/mod.rs` 36 处厂商 ID 字面量 |
| `TargetAgentId` 引用 | 8 个文件 | **276** | `agent_wiring` 169、`plugins/ingress` 30、`gateway` 27、`storage/pools` 22、`commands/pools` 17、`domain/pools` 9、`storage/api_providers` 1、`storage/tests` 1 |

> **基线纪律**：V2 起，上表由 `scripts/plugin-coupling-report.mjs`（Phase 0 交付）自动生成，评审以脚本输出为准，不再手写数字。上表是 Phase 0 开工前的快照；Phase 0 新增的测试与类型会改变行数/引用数，后续以脚本输出为准。

### 1.2 十一个真实断点

V1 已核实的 7 个断点全部成立，行号以本版为准：

1. **外部插件 v1 / v2 双轨分裂**：v1 [`adapter/external.rs`](../src-tauri/src/adapter/external.rs#L68-L83) 扫描 `<data_dir>/adapters/`，v2 [`plugins/subprocess.rs`](../src-tauri/src/plugins/subprocess.rs) 扫描 `<data_dir>/plugins/`；两者信任来源、manifest schema、能力集合均不同，且 v1 同样是 JSON-RPC 子进程。
2. **`AppState.adapters` 不可变导致热更新断层**：[`lib.rs`](../src-tauri/src/lib.rs#L269-L303) 启动一次性构造；16 处调用点（`accounts`、`switch`、`pools`、`profile`、`settings`、`gateway`、`lib`）。安装/热覆盖只更新 `state.plugins`。
3. **外部 Ingress 运行时未接通**：[`DeclarativeIngressPlugin`](../src-tauri/src/plugins/declarative.rs#L184) 未实现 `IngressPlugin`；[`get_ingress_plugin` / `list_enabled_ingress_plugins`](../src-tauri/src/plugins/registry.rs#L521-L537) 仅单测调用；启动与安装路径只注册 Egress。
4. **声明式入口能力不足**：仅 `detect` / `apply_patch_to_disk` / `check_drift`；缺 Stash、Unwire、Clear、Diff、TOML、进程 PID 与重启；另有 `apply_dotted_json_patch` 对含 `.` 键名的拆分错误。
5. **`SubprocessPluginHost` 闭环残缺**：[`auth_patch`](../src-tauri/src/plugins/subprocess.rs#L640-L670) 被解析后丢弃；`Daemon` 未实现；`discover_models` 未接入存储；能力探针仅静态回显。
6. **内置 Egress 逻辑散落**：厂商私有协议仍在 `gateway/mod.rs` / `doubao.rs`；`model_discovery.rs`、`domain/pools.rs`、`platform/mod.rs` 仍有厂商 `match`；[`commands/plugins.rs`](../src-tauri/src/commands/plugins.rs#L155) 硬编码禁止停用内置 Egress。
7. **前端元数据双端维护**：`toolRegistry.ts`、`agentToolRail.ts`、`AgentBrandIcon.tsx`、`ToolBrandIcon.tsx` 维护独立名称/排序/图标/品牌色；按 6 个 Agent + 7 个工具 ID 实测：`usePoolPrototypeStore.tsx` 55 处、`toolRegistry.ts` 37 处、`AgentBrandIcon.tsx` 13 处、`agentToolRail.ts` 7 处。

V2 新增 4 个断点（均会直接阻断“外部插件全生命周期”或造成误判）：

8. **账号能力判定被厂商硬编码**：[`CredentialEnvelope::capability_flags`](../src-tauri/src/domain/mod.rs#L279-L312) 用 `match self.tool_id` 决定 `can_switch` / `has_api_token`；`LocalSnapshot` 分支对未知 ID 直接 `_ => true`，外部插件会被**误判为可查额/可签到**。该结果被账号合并逻辑消费：[`storage/mod.rs`](../src-tauri/src/storage/mod.rs#L464-L490)（另有 L541、L672-L678），错误能力会写坏合并结果。
9. **思考档位映射硬编码**：[`gateway/reasoning.rs`](../src-tauri/src/gateway/reasoning.rs#L40-L159) 按 `tool_id` 分支。内置厂商符合既有规范，但外部插件没有任何 manifest 字段可声明自己的思考档位，接入后客户端不显示思考强度。
10. **注册表自身仍是厂商硬编码源**：[`builtin_default_manifests`](../src-tauri/src/plugins/registry.rs#L109)、[`canonical_tool_lookup_key`](../src-tauri/src/plugins/registry.rs#L753-L759)、[`is_registered_egress_id` 兜底列表](../src-tauri/src/plugins/registry.rs#L865-L882)；且 [`global_egress_transport`](../src-tauri/src/plugins/registry.rs#L829-L837) 每次 miss 都重建整张 transport 表。
11. **JSONC 写回丢注释**：[`apply_patch_to_disk`](../src-tauri/src/plugins/declarative.rs#L303-L333) 为“剥注释 → `serde_json` → pretty 全量重写”。V1 宣称支持 JSONC，但未处理注释与键序保真，实际会造成用户配置体验回退。

---

## 2. 架构裁定（沿用 V1 结论）

### 2.1 为什么不照搬 Magpie

| 维度 | Magpie | Qwitch 现实 | 裁定 |
| --- | --- | --- | --- |
| 凭据 | `plugin-auth.json` 独立维护 | `qwitch.db` AES-256-GCM 单一真相源 | **绝不引入独立插件 auth 文件** |
| 桌面能力重量 | 轻，靠 CDP/CLI | 7 厂商约 2 万行 Rust（DPAPI/Keychain/safeStorage/冷切/回滚/签到） | **不把内置厂商拆成外部脚本** |
| 运行时假设 | Node/Bun 可用 | 桌面用户开箱即用 | 80% 轻量插件走**零运行时声明式** |
| 调度范式 | 订阅 × 模型散装 | 号池 + 星型 IR + 兼容性引擎 | 内核保留号池与 IR，上下游走标准契约 |

### 2.2 六个内置 Agent 三档分化（不变）

- **重度专有**：`claude_desktop`（3p、白名单伪装、双开镜像）、`codex_desktop`（TOML 保表、模型目录合并、WS 426 回退）——留内置原生。
- **中等特定格式**：`zcode`（双文件数组 upsert + `optionSpecs`）、`dsh`（YAML + `cordis` + 双凭据）——留内置 `IngressPlugin`，不膨胀 DSL。
- **轻型标准 JSON/JSONC**：`opencode` / `mimo`——可抽独立模块并与声明式共享解析/渲染；新增外部 Agent 优先 Layer 0。

### 2.3 内置厂商暂不拆独立 Cargo crate

单 crate 下 `adapter/`、`gateway/`、`domain/`、`platform/`、`storage/` 多向互引用，第一步强拆会撞循环依赖。维持两步走：Phase 4 先在主仓按「一厂商一目录」收口并去掉 `match tool_id`；边界稳定后再按需升格 crate。

---

## 3. 目标架构与核心设计

```text
┌──────────────────────────────────────────────────────────────────────────────┐
│  Ingress 层                                                                   │
│  • 外部 Layer 0 声明式 JSON：qoder / cursor / continue / cline ...            │
│  • 外部 Layer 1 子进程（Phase 3 后再评估）                                     │
│  • 内置原生：claude_desktop · codex_desktop · dsh · zcode · opencode · mimo    │
└───────────────────────────────┬──────────────────────────────────────────────┘
                                │ IngressPlugin（开放 AgentId）
                                ▼
┌──────────────────────────────────────────────────────────────────────────────┐
│  Qwitch Thin Core Kernel                                                      │
│  1. PluginRegistry（写锁）+ RegistrySnapshot（原子只读快照）                    │
│     ├─ ingress_plugins: HashMap<String, Arc<dyn IngressPlugin>>               │
│     └─ RegisteredEgress { manifest, adapter?, transport?, discoverer? }       │
│  2. Star IR Bus + 约束整形 + CompatibilityEngine                              │
│  3. Vault & Scheduler：qwitch.db 单一凭据源 + 单飞刷新 + 水位/亲和调度         │
└───────────────────────────────┬──────────────────────────────────────────────┘
                                │ ToolAdapter + EgressTransport + ModelDiscoverer
                                ▼
┌──────────────────────────────────────────────────────────────────────────────┐
│  Egress 层                                                                    │
│  • 主仓内聚模块 providers/<vendor>/：trae_cn · workbuddy · qoder_cn · ...      │
│  • 用户级 API 资产 api_<slug>：SQLite api_providers 热同步                      │
│  • 外部 Layer 0/1/2：codex_sub · 热修覆盖包                                    │
└──────────────────────────────────────────────────────────────────────────────┘
```

### 3.1 设计一：统一注册表 + 原子快照

**问题**：V1 只提出「合并 adapters 与 plugins」，但当前读路径依赖 4 个独立 `GLOBAL_*` 静态表，依次写入，存在“新 profile + 旧 transport”的撕裂读窗口。

**V2 规格**：用**单一快照**替代多张全局表。

```rust
pub struct RegistrySnapshot {
    pub generation: u64,
    pub records: HashMap<String, PluginRecord>,
    pub egress_profiles: HashMap<String, EgressProfile>,
    pub egress_transports: HashMap<String, Arc<dyn EgressTransport>>,
    pub tool_adapters: HashMap<String, Arc<dyn ToolAdapter>>,
    pub model_discoverers: HashMap<String, Arc<dyn ModelDiscoverer>>,
    pub ingress_plugins: HashMap<String, Arc<dyn IngressPlugin>>,
    pub display_names: HashMap<String, String>,
    pub disabled: HashSet<String>,
}

static GLOBAL_SNAPSHOT: RwLock<Option<Arc<RegistrySnapshot>>> = RwLock::new(None);
```

- 写路径：修改 `PluginRegistry` 后一次性构建新 `RegistrySnapshot`，`generation += 1`，单次 `*guard = Some(Arc::new(snapshot))`。
- 读路径：`global_snapshot()` 只在锁内 `Arc::clone` 后立刻释放；高频调用零拷贝读 `Arc`。
- **锁纪律**：严禁跨 `await` 持有 `PluginRegistry` 或全局快照的 `RwLock`；所有 async 命令先取 `Arc` 再进入异步逻辑。
- 不新增依赖：用 `std::sync::RwLock<Option<Arc<_>>>` 即可；若后续读写竞争明显，再评估 `arc-swap`。

**必须同步修改的捕获点**（V1 未点名）：

| 位置 | 现状 | V2 处理 |
| --- | --- | --- |
| [`GatewayRuntime::start_server`](../src-tauri/src/gateway/mod.rs#L442-L447) | 参数 `adapters: Arc<HashMap<...>>` 被启动闭包捕获 | 改为从 `global_snapshot()` 取 adapter；或每次 401 刷新时实时查 |
| [`commands/switch.rs`](../src-tauri/src/commands/switch.rs#L689-L740) | 内部结构另持一份 `adapters` | 删除字段，统一走快照 |
| [`commands/accounts.rs`](../src-tauri/src/commands/accounts.rs#L791) / `settings.rs` / `pools.rs` | 从 `state.adapters` 克隆 | 改为 `global_tool_adapter(tool_id)` |
| 所有启停/安装/卸载命令 | 已调用 `sync_global_registry_snapshot` | 迁移为 `publish_snapshot()`，并补单测防漏 |

**双写迁移**：Phase 1 保留 `AppState.adapters` 一个版本周期，但所有**读**先切到快照；新安装/覆盖同时写旧表与快照；Phase 1 收尾时删字段。这样任何遗漏只会退化为“旧行为”，不会直接崩。

### 3.2 设计二：`AgentId` 边界开放化（双类型）

**问题**：`TargetAgentId` 是 `Copy` 枚举，且被穷尽 `match` 使用（[`BuiltinIngressPlugin`](../src-tauri/src/plugins/ingress/mod.rs#L90-L283) 的 `display_name`/`protocol`/`default_options`/`restart_client`）。直接换成 `String` 会破坏 276 处引用中的 `Copy`、`[Self; 6]` 与穷尽匹配。

**V2 方案**：

```rust
// 内核内部：保留 Copy 与穷尽匹配
pub enum BuiltinAgentId { CodexDesktop, ClaudeDesktop, Dsh, Opencode, Mimo, Zcode }

// 边界：注册表、命令 DTO、SQLite、前端
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AgentId(String);

impl From<BuiltinAgentId> for AgentId { /* ... */ }
impl TryFrom<&str> for AgentId { /* 复用 is_valid_plugin_id 校验 */ }
```

- 存量 `agent_wiring`、`plugins/ingress` 内部继续用 `BuiltinAgentId`；命令/存储/注册表边界用 `AgentId`。
- **AAD 铁律**：`stash_aad` 必须使用落库时的原始 `agent_id.as_str()`，**禁止**经过 `canonical_tool_lookup_key` 或任何别名归一化，否则存量密文解不开。
- 新增回归测试：对 6 个内置 ID，`format!("stash:{}:{path}")` 的字节流与旧实现逐字节相等。
- 外部 Agent ID 复用 [`is_valid_plugin_id`](../src-tauri/src/plugins/manifest.rs#L302-L315) 校验，拒绝大写、斜杠、`..`。

### 3.3 设计三：内置上下游收口（抽取，不重写）

- 上游：新建 `src-tauri/src/providers/<vendor>/`，每目录内聚 Manifest、`ToolAdapter`、`EgressTransport`、`ModelDiscoverer` + `wire_id` 映射、客户端路径 spec。
- 下游：`agent_wiring/mod.rs` 拆为 `plugins/ingress/common.rs`（Stash/JSONC/TOML/原子写/进程快照）+ 6 个模块。
- `gateway/mod.rs` 瘦身为 HTTP/SSE 服务器 + IR 总线 + 鉴权/调度。
- **先录后搬**：Phase 4 开始前，先用现有实现录制 SSE transcript / 挂载 diff 的 golden fixtures；搬迁只允许“移动代码 + 改调用”，不允许顺手重写逻辑。
- 注册表自身硬编码同时收口：`builtin_default_manifests` 改为由 `providers/*` 汇总；`is_registered_egress_id` 删除 7 厂商字面量兜底，改为查快照；`global_egress_transport` 的 miss 兜底用 `OnceLock` 缓存，避免每次重建。

### 3.4 设计四：前端元数据单一真相源

- 后端扩展 `PluginItemDto`：`brand`、`accountCapabilities`、`egressProfile` 摘要、`ingressProfile` 摘要、`reasoningEfforts`、`minQwitchVersion`。
- 外部图标：≤ 256 KiB、格式白名单；禁用未净化 SVG；优先返回受控资源 URL 或 Base64 Data URL。
- 前端 `toolRegistry.ts`、`agentToolRail.ts`、`AgentBrandIcon.tsx`、`ToolBrandIcon.tsx`、`usePoolPrototypeStore.tsx` 全部改为消费后端列表。
- 外部插件若未声明 `reasoningEfforts`，前端不得显示思考强度控件（对应断点 9）。

---

## 4. Phase 0：契约先行（新增，前置门禁）

**目标**：把 Phase 3 无法开工的接口一次性定死，并把回归基线建好；本阶段**只新增类型/文档/测试，不改变任何生产行为**。

### 4.1 插件 RPC 协议 v2（`schemaVersion: 3`）

**传输与限制**

- stdio + NDJSON，一行一帧 UTF-8 JSON-RPC 2.0。
- 单帧上限沿用 1 MiB；单次调用超时取 [`PluginEntry.timeoutMs`](../src-tauri/src/plugins/manifest.rs#L41-L51)（默认 30s）。
- 子进程 `env_clear()` + 现有白名单；stderr 仅作脱敏日志，不得承载凭据。
- 一请求一响应；`Daemon` 模式允许多路复用，但必须按 `id` 关联。

**方法表（内核 → 插件）**

| 域 | 方法 | 入参要点 | 返回要点 | 失败语义 |
| --- | --- | --- | --- | --- |
| 元信息 | `meta.describe` | — | `protocolVersion`、`capabilities[]`、`brand` | 未知版本 → 安装阶段拦截 |
| 元信息 | `ping` | — | `ok` | 探针/保活 |
| Egress | `egress.sendStream` | `member`、`credential`、`irRequest`、`upstreamModel` | 流式帧 + 终帧 | `auth_expired` / `rate_limited` / `upstream_error` |
| Egress | `egress.callBuffered` | 同上 | `{ status, body }` | 同上 |
| 账号 | `account.importLocal` | `host` 只读能力 | `credential` | `not_installed` / `no_login` / `decrypt_failed` |
| 账号 | `account.parseToken` | `rawInput` | `credential` | `invalid_input` |
| 账号 | `account.inspectQuota` | `credential` | `quota` | `auth_expired` / `unsupported` |
| 账号 | `account.claimDaily` | `credential`、`precheck?`、`idempotencyKey` | `claimResult` | `already_claimed` / `unsupported` / `rate_limited` |
| 账号 | `account.refresh` | `credential`、`force: bool` | `credential?` | `auth_expired` |
| 账号 | `account.fetchProfile` | `credential` | `{ name?, email? }` | 可空 |
| 账号 | `account.applySession` / `backupSession` / `restoreSession` | `credential` / `host` | `{ ok }` / `backup` | `client_running` / `write_failed` |
| 账号 | `account.detectLocalActiveUid` / `detectLocalLoggedOut` / `dailyClaimDeviceKey` | — / `credential` | `uid?` / `bool?` / `key?` | 只读，不得联网 |
| 模型 | `models.discover` | `credential` | `[{ id, wireId, contextWindow, ... }]` | `auth_expired` / `unsupported` |
| Ingress（Phase 3 后再启用） | `ingress.detect` / `buildSnippets` / `applyWiring` / `clearWiring` / `unbindRestore` / `processSnapshot` / `restartClient` | 与 `IngressPlugin` trait 对齐 | 与 trait 返回对齐 | 明确错误码 |

**凭据边界（红线）**

- 凭据只允许出现在单次调用的 `params.credential` 中；**禁止**通过 argv、环境变量、临时文件传递。
- 插件不得自行持久化凭据；所有刷新结果必须通过返回值或 `auth_refreshed` 事件回传内核，由内核单飞锁加密写回 `qwitch.db`。
- 错误体必须脱敏；若检测到错误体含疑似 Token，内核按 `redact_secrets` 处理并记录。

**错误模型**

统一映射到 `UnifiedErrorCode`：`auth_expired`、`rate_limited`、`unsupported`、`invalid_input`、`client_running`、`upstream_error`、`internal`。未知错误码一律降级为 `internal`，不得猜测成功。

**版本与能力协商**

- `meta.describe.capabilities` 必须显式声明实现了哪些方法域；内核只调用已声明的方法。
- 旧插件缺 `meta.describe` → 视为 `protocolVersion: 2` 的 Egress-only 插件，安装时提示“仅推理转发”。
- 插件声明了内核不认识的**必需**能力 → 安装阶段拦截；可选能力 → 忽略并提示。

**幂等与单飞**

- `account.claimDaily` 必须携带 `idempotencyKey = account_id + date + device_key`；内核按账号单飞，插件侧仍需幂等。
- `account.refresh` / `account.forceRefresh` 与网关 401 刷新共用同一按账号单飞锁。

### 4.2 `RegistrySnapshot` 与读写 API

按 §3.1 落地类型与 `publish_snapshot()`；提供 `global_snapshot()`、`global_tool_adapter()`、`global_model_discoverer()`、`global_ingress_plugin()`。本阶段只加新 API，旧静态表暂留，二者读取同一 registry 状态。

### 4.3 `AgentId` 边界类型

按 §3.2 落地 `BuiltinAgentId` 与 `AgentId`；存量类型不动。新增 AAD 字节等价测试。

### 4.4 v1 → v2 迁移矩阵

| v1（`ExternalManifestFile`） | v2（`PluginManifest`） | 处理 |
| --- | --- | --- |
| `id` / `name` / `version` / `platforms` | 同名字段 | 直接映射 |
| `entry.command` / `entry.args` | `entry.command` / `entry.args` | 直接映射 |
| `timeout_ms` | `entry.timeoutMs` | 直接映射，默认 30s |
| `entry.mode`（无） | `entry.mode = oneshot` | 固定 oneshot |
| `capabilities.*` | `egressProfile.accountCapabilities.*` | 逐项映射；无法映射的能力置 `false` |
| 无 | `egressProfile.provides` | **不伪造**，全部置 `false`，由真实探针覆盖 |
| `settings.trusted_adapters` / `trusted_adapter_hashes` | `plugin_states.pinned_hash` + 启用状态 | 一次性迁移并写 `migrated_from_v1=true` 标记 |

**迁移规则**：

1. 只在启动时执行一次，且 `plugin_states` 中 `migrated_from_v1` 不存在才执行。
2. 旧目录 `<data_dir>/adapters/` **只读保留，不删除**；新目录写入失败时回滚标记，不影响 v1 继续加载。
3. v1 插件以 `RegisteredEgress { adapter: Some, transport: None, discoverer: None }` 的 shim 形式接入，不强行生成 Egress 能力。
4. 任何哈希校验失败 → 跳过迁移并记录日志，不弹窗、不阻断启动。

### 4.5 能力解析改为 manifest 驱动（解决断点 8）

- 删除 [`capability_flags`](../src-tauri/src/domain/mod.rs#L279-L312) 中的 `match self.tool_id`；改为 `capability_resolver(tool_id) -> AccountCapabilities`，数据来源为 `RegistrySnapshot.records[id].manifest.egressProfile.accountCapabilities`。
- 内置 7 厂商的能力在 `providers/<vendor>/manifest` 中声明；外部插件由 manifest 声明。
- 对未知 ID：`can_switch = false`、`has_api_token = payload 形态可判定时才为 true`，**禁止** `_ => true` 的乐观兜底。
- 同步替换 [`storage/mod.rs`](../src-tauri/src/storage/mod.rs#L464-L490) 的合并判定；补“未知插件 + LocalSnapshot”回归测试，断言不会被误判为可查额。

### 4.6 回归基线（先录后改）

| 基线 | 内容 | 用途 |
| --- | --- | --- |
| AAD 字节等价 | 6 个内置 Agent 的 `stash_aad` / `credential_aad` 输出快照 | 保证 `AgentId` 改造不解不开存量密文 |
| SSE transcript | 7 个内置 Egress 的请求 → 上游 SSE → 下游 SSE 全链路 fixture | Phase 4 搬迁零行为变化 |
| 挂载 diff | 6 个内置 Agent 的 apply/clear/before/after 快照 | Phase 2/4 挂载回归 |
| wiremock 7 态 | 成功 / 401 / 429 / 5xx / 空体 / 错误体 / 截断 | 网关错误语义；Phase 0 已有 adapter wiremock 套件，另补错误分类矩阵断言 |
| 统计脚本 | 模块行数、`TargetAgentId` 引用、厂商字面量、前端硬编码 | §1.1 数字不再手写 |

### 4.7 Phase 0 交付物与门禁

- 文档：本文件 §4 + [`ADAPTER_SPEC.md`](../ADAPTER_SPEC.md) 增补「插件 RPC v2」章节。
- 代码：仅新增 `RegistrySnapshot`、`AgentId`/`BuiltinAgentId`、协议 serde 结构与测试。
- 门禁：`cd src-tauri && cargo test && cargo clippy -- -D warnings`；`npx tsc --noEmit && npm test`；基线快照入库。

---

## 5. 分期实施路线图

```mermaid
flowchart LR
    P0["Phase 0: 契约先行<br/>(RPC v2 / Snapshot / AgentId / 基线)"] --> P1["Phase 1: 统一注册表<br/>(双写迁移)"]
    P1 --> P2["Phase 2: Ingress 闭环<br/>(declarative-only)"]
    P1 --> P3["Phase 3: 外部 Egress 闭环<br/>(auth_patch / Daemon / 能力解析)"]
    P2 --> P4["Phase 4: 内置收口<br/>(providers + 拆巨石)"]
    P3 --> P4
    P4 --> P5["Phase 5: 前端去硬编码<br/>+ 独立插件仓"]
```

> **MVP 里程碑**：Phase 0 + Phase 1 + Phase 2。完成后即可实现“新增外部 Agent 零代码独立维护”与“外部出口插件全生命周期热插拔”。

### Phase 1：统一注册表底座（双写迁移）

- **目标**：消除 `AppState.adapters` 孤岛与 v1/v2 双轨，让快照成为唯一插件源。
- **任务**：
  1. `plugins/registry.rs` 增加 `RegisteredEgress`、`tool_adapters`、`model_discoverers` 与 `publish_snapshot()`。
  2. 启动/安装/启停/卸载全部改为发布快照；保留旧 `state.adapters` 写入。
  3. 读路径迁移：`commands/{accounts,switch,pools,profile,settings}.rs`、`gateway/mod.rs`（含 401 刷新）、`switch.rs` 内部结构。
  4. v1 shim：`ExternalAdapter` 包装为 `RegisteredEgress`，不删除 v1 目录。
- **验收**：安装/覆盖/停用外部插件后，无需重启即可在账号查询与网关转发同时生效；`cargo test` / `clippy` 全绿；新增“热更新一致性”单测。

### Phase 2：Ingress 运行时闭环（declarative-only）

- **目标**：`examples/plugins/ingress-qoder/manifest.json` 导入后可用。
- **任务**：
  1. `DeclarativeIngressPlugin` 实现完整 `IngressPlugin`：Stash、Unwire、Clear、Diff、TOML、`operations: [{ path: [...] }]`、进程快照/PID。
  2. JSONC 写入策略：优先按字节区间保留注释；无法安全补丁时**中止并给出可操作提示**，禁止静默全量重写丢注释。TOML 使用 `toml_edit`（新增依赖，仅 Phase 2 引入）。
  3. 启动与安装路径注册外部 Ingress；卸载/停用前若处于 `bound`/`drifted`，强制 `unbind_and_restore`。
  4. `AgentId` 切换：边界用 `AgentId`，内部 `BuiltinAgentId` 不动；`commands/pools.rs` 遍历改为 `list_enabled_ingress_plugins()`。
  5. **Hybrid / `SubprocessIngressPlugin` 不在本阶段**：安装时明确返回“暂不支持”，不得静默降级。
- **验收**：端到端跑通 `detect → apply（含 stash）→ drift → unbind → 卸载`；6 个内置 Agent 密文 Stash 回归全绿；`tsc` / `npm test` / `build` 全绿。

### Phase 3：外部 Egress 全链路闭环

- **目标**：外部子进程具备账号、模型、刷新、Daemon 与真实能力探针。
- **顺序（先收益最高、风险最低）**：
  1. `auth_patch` 回传：扩展 `EgressTransport` 返回或回调，网关收到后经单飞锁落盘。
  2. `Daemon` 进程池：按 `(plugin_id, pinned_hash)` 分组，并发上限 + 60s 空闲回收 + `abort` 帧。
  3. `ModelDiscoverer` 接入 `probe_models_for_account`，结果落 `live_model_registries`。
  4. **能力解析 manifest 化**（§4.5）：替换 `capability_flags` 与账号合并逻辑。
  5. `SubprocessPluginHost` 实现 `ToolAdapter`（依赖 §4.1 协议）。
  6. 能力探针：真实轻量请求，失败覆盖静态 `provides`，结果缓存 7 天。
  7. 权限授权：外部插件执行冷切/签到前需用户显式授权该能力；记录审计日志；限流。
- **非目标**：外部 OAuth 登录（[`commands/oauth.rs`](../src-tauri/src/commands/oauth.rs#L56-L410) 仍按内置工具硬编码）。外部插件只能走 Token 导入或本机导入，Phase 3 不开放 OAuth 回调。
- **验收**：`auth_refreshed` 落盘、`discover_models` 入库、Daemon 回收、探针失败降级、未知插件能力不被误判，均有单测/集成测试。

### Phase 4：内置收口与内核瘦身

- **目标**：`providers/<vendor>/` 收口 7 厂商；拆 `agent_wiring`；消灭 `match tool_id`。
- **任务**：
  1. 先固化 §4.6 的 SSE / 挂载 fixtures。
  2. 7 个 `providers/<vendor>/`：Manifest + Adapter + Egress + Discoverer + 路径 spec。
  3. `agent_wiring/mod.rs` 拆为 `plugins/ingress/common.rs` + 6 模块。
  4. 注册表硬编码收口：`builtin_default_manifests`、`canonical_tool_lookup_key`、`is_registered_egress_id`、`global_egress_transport` 兜底。
  5. 解除 [`commands/plugins.rs`](../src-tauri/src/commands/plugins.rs#L155) 内置 Egress 停用限制；停用前账号只读归档 + 定时任务豁免。
- **验收**：全量 `cargo test`（含 wiremock 7 态）与 `clippy` 全绿；`gateway/mod.rs`、`agent_wiring/mod.rs`、`domain/pools.rs` 不再按内置厂商/Agent 做业务分发；transcript fixtures 零 diff。

### Phase 5：前端去硬编码 + 独立插件仓

- **任务**：
  1. `PluginItemDto` 下发 `brand` / `accountCapabilities` / `egressProfile` / `ingressProfile` / `reasoningEfforts` / `minQwitchVersion`。
  2. 前端 5 个文件改为动态消费；删除硬编码表。
  3. `installer.rs` 用已有 `semver` 校验 `minQwitchVersion`，不匹配时弹窗前拦截。
  4. 独立仓 `qwitch-plugins`：`ingress/`、`egress/`、`wrappers/`、`registry.json`、`scripts/`；manifest 校验与打包脚本纳入 CI。
- **验收**：仅导入 `.json` / `.zip`，未重编译 Qwitch 即可完成新 Agent 接入与新订阅推理；`tsc` / `npm test` / `build` / `cargo test` 全绿。

---

## 6. 任务清单（执行跟踪）

| ID | 任务 | 交付物 | 依赖 | 验收 |
| --- | --- | --- | --- | --- |
| T0.1 | 插件 RPC v2 协议文档 | `ADAPTER_SPEC.md` 增补 + 方法表 | — | 评审通过 |
| T0.2 | `RegistrySnapshot` 类型与读写 API | 新类型 + 单测 | — | 快照原子替换单测 |
| T0.3 | `AgentId` / `BuiltinAgentId` 边界类型 | 新类型 + From/TryFrom | — | AAD 字节等价 |
| T0.4 | 回归基线（AAD/SSE/挂载/wiremock） | fixtures + 测试 | T0.2/T0.3 | CI 全绿 |
| T0.5 | 耦合度统计脚本 | `scripts/plugin-coupling-report.mjs` | — | §1.1 自动生成 |
| T1.1 | `RegisteredEgress` + 快照字段 | registry 改造 | T0.2 | 单测 |
| T1.2 | 启动/安装/启停/卸载发布快照 | 命令改造 | T1.1 | 热更新一致性测试 |
| T1.3 | 读路径迁移（命令 + 网关 401 + switch） | 调用点替换 | T1.2 | 无 `state.adapters` 读 |
| T1.4 | v1 shim 与一次性迁移标记 | 迁移逻辑 | T1.1 | 回滚测试 |
| T1.5 | 删除 `AppState.adapters` 旧字段（Phase 1 收尾） | 字段与构造清理 | T1.3 | 全仓无残留读取 |
| T2.1 | `DeclarativeIngressPlugin` 实现 trait | Stash/Unwire/Clear/Diff/TOML/PID | T1.1 | e2e 全流程 |
| T2.2 | JSONC 保注释补丁 | 补丁器 + 失败中止 | T2.1 | 注释不丢失测试 |
| T2.3 | 外部 Ingress 注册与卸载保护 | 启动/安装/卸载路径 | T2.1 | bound 态先 unbind |
| T2.4 | `AgentId` 边界切换 | 命令/存储/前端 DTO | T0.3/T1.3 | 存量密文回归 |
| T2.5 | 前端 Agent 列表动态化 | 5 个文件 | T2.4 | 无硬编码残留 |
| T3.1 | `auth_patch` 回传与落盘 | Egress 签名/回调 | T0.1 | 刷新落库测试 |
| T3.2 | Daemon 进程池 | 池 + 回收 + abort | T0.1 | 空闲回收测试 |
| T3.3 | `ModelDiscoverer` 接入 | 存储接入 | T3.2 | 入库测试 |
| T3.4 | 能力解析 manifest 化 | 替换 `capability_flags` | T1.2 | 未知插件不误判 |
| T3.5 | `SubprocessPluginHost` 实现 `ToolAdapter` | 全方法 RPC | T0.1/T3.4 | 导入/查额/签到/冷切 |
| T3.6 | 真实能力探针 | 探针 + 缓存 + 覆写 | T3.1 | 失败降级测试 |
| T3.7 | 外部插件权限授权与审计 | 授权 UI/日志/限流 | T3.5 | 未授权拒绝 |
| T4.1 | SSE/挂载 golden fixtures | 录制脚本 + 数据 | T0.4 | 零 diff |
| T4.2 | `providers/<vendor>/` 收口 | 7 目录 | T3.5/T2.1 | `match tool_id` 清零 |
| T4.3 | 拆 `agent_wiring` | common + 6 模块 | T2.1 | 挂载回归 |
| T4.4 | 注册表硬编码收口 | manifest 汇总 | T4.2 | 无厂商字面量 |
| T4.5 | 内置 Egress 可停用 | 只读归档 + 豁免 | T3.4 | 停用/恢复测试 |
| T5.1 | 插件元数据下发 | DTO 扩展 | T4.2 | 前端可渲染 |
| T5.2 | 前端动态消费 | 5 个文件 | T5.1 | 无硬编码 |
| T5.3 | `minQwitchVersion` 校验 | installer | T5.1 | 版本拦截 |
| T5.4 | 独立插件仓规范 | 仓结构 + CI 脚本 | T5.1 | 未编译接入 |

---

## 7. 非目标与风险防控

### 7.1 非目标（防止范围膨胀）

- 不把 7 个内置厂商拆成独立 Cargo crate（Phase 4 之后按需评估）。
- 不引入任何独立插件 auth 文件；凭据仍只存 `qwitch.db`。
- 声明式 DSL 不图灵完备；复杂逻辑归入 Layer 1 或内置原生。
- Phase 3 不开放外部 OAuth 登录。
- 不在 Phase 1–2 重写 `gateway/mod.rs` 的私有协议；Phase 4 只做抽取。

### 7.2 风险矩阵（V2 增补）

| 风险类别 | 核心不变量 | 防护与验证 |
| --- | --- | --- |
| 存量数据兼容 | `qwitch.db` 密文与 `agent_stashes` 100% 可解密 | `AgentId` 边界不改 AAD 原始字符串；字节等价回归测试 |
| 凭据安全边界 | 零明文落盘；插件不可自建 auth 文件 | 凭据仅单次调用注入；`auth_refreshed` 单飞写回；日志脱敏 |
| **外部插件权限放大（新增）** | 插件不得在未授权时执行冷切、查杀客户端、签到 | 能力授权 + 审计 + 限流 + 默认关闭写操作 |
| **快照撕裂读（新增）** | 读侧不得看到新旧混合的插件元数据 | 单一 `Arc<RegistrySnapshot>` 原子替换；generation 校验 |
| **协议版本漂移（新增）** | 旧内核/旧插件行为可预期 | `schemaVersion: 3` + `meta.describe` 协商；未知必需能力拦截 |
| **JSONC 注释丢失（新增）** | 用户配置注释与格式不被静默破坏 | 字节补丁优先；失败中止并提示 |
| **卸载孤儿数据（新增）** | 卸载后无残留账号/池/模型/缓存 | 卸载清理清单 + 单测（账号、专属池、`live_model_registries`、探针、stash） |
| 供应链与沙箱 | 防路径穿越、Symlink、Zip Bomb | 现有 ZIP 限制 + SHA-256 钉扎 + `env_clear`；图标白名单 |
| 热路径性能 | 网关高频请求不被写锁/全量哈希阻塞 | 快照读 + TTL 缓存 + Daemon 并发上限 |
| 启停与卸载安全 | 不静默破坏客户端配置或误删账号 | bound/drifted 先 unbind；Egress 停用保留只读归档 |
| DSL 防膨胀 | 声明式不演变为脚本语言 | 复杂需求强制 Layer 1/内置 |
| 质量门禁 | 每阶段全绿才可推进 | §8 统一门禁 |

---

## 8. 统一验收门禁

每个 Phase 结束必须全部满足，缺一不可：

| 门禁 | 命令 / 检查 |
| --- | --- |
| Rust 类型与测试 | `cd src-tauri && cargo test` |
| Rust 静态检查 | `cd src-tauri && cargo clippy -- -D warnings` |
| Rust 格式 | `cd src-tauri && cargo fmt --check` |
| 前端类型 | `npx tsc --noEmit` |
| 前端测试 | `npm test` |
| 前端构建 | `npm run build` |
| 兼容性基线 | AAD 字节等价、SSE transcript 零 diff、挂载 diff 零 diff |
| 耦合度报表 | `scripts/plugin-coupling-report` 输出与 §1.1 对齐，硬编码只降不升 |

---

## 9. 立即行动

1. **先做 Phase 0**（T0.1–T0.5），产出协议文档与回归基线；这一步不改变生产行为，是后续所有阶段的前置条件。
2. **再做 Phase 1 + Phase 2**（T1.x、T2.x），完成“注册表统一 + 声明式 Agent 闭环”的 MVP。
3. Phase 3 按 T3.1 → T3.7 顺序推进；其中 T3.4（能力解析 manifest 化）必须在 T3.5 之前完成，否则外部账号会被错误判定能力。
4. Phase 4 必须先完成 T4.1 的 fixtures，再开始搬迁。
5. 每完成一个任务 ID 即提交一次，提交信息带上任务 ID，确保门禁始终全绿。

> **一句话原则**：V2 不以“拆多少代码”衡量进度，而以“契约是否闭环、存量是否零回归、门禁是否全绿”衡量进度。

---

## 10. Phase 0 落地记录（2026-12-04）

| 任务 | 状态 | 交付物 |
| --- | --- | --- |
| T0.1 | 完成 | [`ADAPTER_SPEC.md`](../ADAPTER_SPEC.md) 新增 §3「外部插件 RPC 协议 v2（`schemaVersion: 3`）」：方法表、凭据边界、错误映射、版本协商、幂等单飞 |
| T0.2 | 完成 | [`src-tauri/src/plugins/snapshot.rs`](../src-tauri/src/plugins/snapshot.rs)：`RegistrySnapshot` + `ModelDiscoverer` + 原子发布/读取 API；生产路径仍走旧静态表 |
| T0.3 | 完成 | [`src-tauri/src/domain/agent_id.rs`](../src-tauri/src/domain/agent_id.rs)：`BuiltinAgentId` + `AgentId(String)` + 双向转换/校验；`TargetAgentId` 未替换 |
| T0.4 | 完成 | AAD 字节基线、6 Agent 挂载 diff（`src-tauri/tests/fixtures/agent_wiring/`）、Trae/Qoder SSE 语义快照（`src-tauri/tests/fixtures/sse/`）、上游错误分类矩阵 |
| T0.5 | 完成 | [`scripts/plugin-coupling-report.mjs`](../scripts/plugin-coupling-report.mjs)：行数、`TargetAgentId`、厂商硬编码、前端硬编码统计 |

**门禁结果**：`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`（521 + 3）、`npx tsc --noEmit`、`npm test`（251）、`npm run build` 全部通过。

**范围约束确认**：Phase 0 未删除 `AppState.adapters`、未切换任何生产读取路径、未修改 `TargetAgentId` 与 AAD 格式。基线更新方式见 `PHASE0_UPDATE_GOLDEN=1 cargo test phase0_`。

---

## 11. Phase 1 进度

| 任务 | 状态 | 说明 |
| --- | --- | --- |
| T1.1 `RegisteredEgress` + 快照字段 | 完成 | `registry.rs` 新增 `RegisteredEgress { manifest, adapter?, transport?, discoverer? }`；内置 Egress 初始化即登记；新增 `register_tool_adapter` / `register_model_discoverer` / `get_registered_egress`；`build_snapshot` 开始从句柄填充 `tool_adapters` 与 `model_discoverers` |
| T1.2 发布快照 | 完成 | `sync_global_registry_snapshot` 末尾统一发布 `RegistrySnapshot`；启动、安装、启停、卸载与 API Provider 同步全部经由该函数，旧静态表暂时保留 |
| T1.3 读路径迁移 | 完成 | 启动期注册全部内置/受信外部适配器；命令、网关 401、`switch.rs`、设置与后台保活统一走快照优先、legacy 兜底 |
| T1.4 v1 shim 与迁移标记 | 完成 | v1 外部适配器包装为 adapter-only `RegisteredEgress` + 诚实 shim manifest；`plugin_states.migrated_from_v1` 一次性落库；v1 目录只读保留 |
| T1.5 删除旧字段 | 完成 | 删除 `AppState.adapters` 与 `AppStateClientSwitcher.adapters`；所有读路径只依赖插件快照 |

**T1.1 双写约束**：生产读路径仍走 `AppState.adapters` 与旧静态表；`registered_egress` 只是并行维护的新句柄。外部插件同 ID 热覆盖时会先丢弃旧句柄，避免继续持有上一版 ability 对象。`cargo fmt` / `cargo clippy --all-targets -- -D warnings` / `cargo test` 全绿。

**T1.2 发布收口**：`sync_global_registry_snapshot` 成为唯一快照发布入口；启动、安装、启停、卸载与 API Provider 同步全部复用，后续新增的注册表写操作必须同样调用它。新增单测验证禁用插件后 `global_tool_adapter` 返回 `None`。

**T1.3 读路径收口**：启动期把内置与受信外部适配器注册进插件注册表；命令、网关 401 刷新、`AppStateClientSwitcher`、设置页与后台保活统一使用 `tool_adapter` / `tool_adapter_map`（快照优先、legacy 兜底）。`global_tool_adapter_handle` 不过滤停用状态，以保持旧 `AppState.adapters` 的账号操作行为。外部插件同 ID 覆盖时保留内置 adapter、摘除旧 transport，避免能力泄漏；恢复内置时再按需重新注册 transport。

**T1.4 v1 迁移**：仅存在于 `<data_dir>/adapters/` 的 v1 外部适配器在启动时包装为 adapter-only `RegisteredEgress`，并生成诚实的 v2 shim manifest（`provides` 全 false，账号能力按 `AdapterCapabilities` 映射）。首次迁移写入 `plugin_states.migrated_from_v1 = 1`，后续启动复用已落库的启用状态，不重复迁移；v1 目录保持只读，不删除、不移动。

**T1.5 Phase 1 收口**：删除 `AppState.adapters` 与 `AppStateClientSwitcher.adapters`；`tool_adapter` / `tool_adapter_map` 只读插件快照，OAuth、切号、网关 401 刷新、批量任务不再持有启动期 legacy 映射。网关 `start_server` / `handle_http_connection` 的旧参数暂以 `_adapters` 保留以缩小测试改动面，Phase 4 拆分网关时删除。`cargo fmt` / `cargo clippy --all-targets -- -D warnings` / `cargo test`（526 + 3）全绿。

---

## 12. Phase 2 进度

| 任务 | 状态 | 说明 |
| --- | --- | --- |
| T2.1 `DeclarativeIngressPlugin` 实现 trait | 完成 | 实现 `IngressPlugin`：snippet 预览、apply/clear/unbind、JSON/JSONC 点分补丁、stash 还原、进程匹配与 PID 解析；stash 存储边界改为 `&str` |
| T2.2 JSONC 保注释补丁 | 完成 | 新增字节区间 JSONC 解析/补丁器：已有配置只替换目标值区间，缺失键按缩进插入；重复键/语法异常/路径穿数组时中止且不写盘；force 清理同样按区间删除 |
| T2.3 外部 Ingress 注册与卸载保护 | 完成 | 启动/安装路径注册 declarative Ingress；停用/卸载前检测绑定并强制 `unbind_and_restore`；Hybrid/Subprocess 入口明确拒绝 |
| T2.4 `AgentId` 边界切换 | 完成 | `AgentBinding.agent_id`、`StoredAgentBinding.agent_id` 切到 `AgentId`；`get_stored_agent_bindings` 不再丢弃合法外部 ID；命令入参放宽为 `AgentId`，再经 `require_builtin_agent` 收窄给内置 `agent_wiring`；网关按字符串比对绑定 |
| T2.5 前端 Agent 列表动态化 | 完成 | 后端 `inspect_all_agent_bindings` 追加注册表中的外部入口；新增 `requiresRestartOnGatewayChange` DTO 字段，前端删除 Agent ID 白名单与 `TARGET_AGENT_ORDER`，全部按绑定数据渲染/同步 |

**T2.1 声明式入口闭环**：`DeclarativeIngressPlugin` 现在可直接作为 `dyn IngressPlugin` 使用。`apply_wiring` 先按原始 ID 加密 stash 目标配置，再按 manifest 的 `setKeys` 渲染 `{{baseUrl}}/{{port}}/{{gatewayToken}}/{{defaultModel}}/{{modelsMap}}` 并原子写入；`clear_wiring("restore")` 逐字节还原 stash，`force` 仅删除 Qwitch 写入的点分键；`unbind_and_restore` 与内置语义一致。`stash_aad` 保持 `stash:{agent_id}:{path}` 字节格式，外部 ID 直接参与 AAD。新增 e2e 测试覆盖 apply → stash → restore 全流程（528 + 3 全绿）。

**T2.2 JSONC 保注释**：新增轻量 JSONC 语法树（记录对象成员与字节区间）与两类操作：`patch_jsonc_preserving_comments` 只替换命中的值区间、缺失键按现有缩进插入；`remove_jsonc_keys_preserving_comments` 按成员区间删除并保留其余键与注释。解析失败、重复键、路径穿过数组/标量一律返回 `Err`，`apply_patch_to_disk` 在写盘前传播错误，文件保持原样。新增注释保留、嵌套插入、重复键中止、失败不落盘、force 删除保注释 5 组测试；`cargo test` 533 + 3 全绿。

**T2.3 外部入口闭环**：启动扫描与安装命令在 `register_external` 后同步注册 `DeclarativeIngressPlugin`；`remove_external` 会摘下外部入口并在同 ID 内置插件存在时恢复内置入口。停用与卸载入口插件前统一走 `unbind_ingress_before_removal`：只要绑定已挂载或非 `Unbound`，先执行 `unbind_and_restore`，失败则中止停用/删除。安装阶段提前构建入口插件，Hybrid 与 Subprocess/Builtin 入口明确返回「暂不支持」，不静默降级。新增绑定清理与 transport 拒绝测试；`cargo test` 535 + 3 全绿。

**T2.5 列表动态化**：`IngressPlugin::binding_dto` 让内置与声明式入口共用同一套 DTO 渲染；`inspect_all_agent_bindings` 在内置 6 个之后追加注册表中已启用的外部入口（按 ID 排序）。新增 `requiresRestartOnGatewayChange` 字段替代前端 4 组 Agent ID 白名单；移除 `TARGET_AGENT_ORDER` 与默认 `"dsh"` 回退，同步/重启用 `agentBindings` 实际列表。前端门禁：`npx tsc --noEmit` / `npm test`（39 文件）/ `npm run build` 全绿；Phase 2 收口。

---

## 13. Phase 3 进度

| 任务 | 状态 | 说明 |
| --- | --- | --- |
| T3.1 auth_patch 回传与落盘 | 完成 | `EgressTransport` 新增带通道的流式/非流式方法；Subprocess 插件转发 `auth_refreshed.authPatch`；网关在账号单飞锁内合并 Token 字段并加密落盘 |
| T3.2 Daemon 进程池 | 完成 | 按 `(plugin_id, pinned_hash)` 复用进程；并发上限 4；60s 空闲回收；`abort` 帧取消单个请求 |
| T3.3 `ModelDiscoverer` 接入 | 完成 | `probe_models_for_account` 优先查注册表 discoverer；结果映射为 `source=live` 并登记 wire ID / 上下文档位；外部 Subprocess 插件在启动与安装路径注册 |
| T3.4 能力解析 manifest 化 | 完成 | 新增 `AccountCapabilities` 与 `resolve_account_capabilities`；`capability_flags` 去除 `match tool_id`；未知插件不再乐观兜底；`storage` 合并判定改用解析结果 |
| T3.5 `SubprocessPluginHost` 实现 `ToolAdapter` | 完成 | 由 `PluginManifest` 派生 `AdapterManifest`；账号域全方法走 JSON-RPC（Oneshot 一请求一进程、Daemon 复用池），同步本地探针按契约返回 `None`；错误码映射 `UnifiedErrorCode`；新增 `SessionBackup` 不透明句柄支持外部插件冷切回滚；启动与安装路径注册外部 Subprocess 适配器 |
| T3.6 真实能力探针 | 完成 | `probe_egress_capabilities_cmd` 改为经 `EgressTransport` 发送「流式 + 极简 ping tool + system prompt」轻量请求；2xx 实测三项可用、400/404/405/415/422 按错误语义只降级对应能力、其余状态保留静态声明并标记错误；成功结果 7 天缓存，失败保留重试；兼容性引擎把全空探针视为 `Unverified` |
| T3.7 外部插件权限授权与审计 | 完成 | `plugin_states.permissions` 持久化显式授权（`client_switch` / `daily_claim`），默认空；冷切与签到在命令/调度器入口统一校验，未授权返回 `UnsupportedCapability` 并写审计日志；每插件每能力 60 次/分钟限流；插件中心新增授权勾选，覆盖安装保留授权 |

**T3.1 凭据刷新闭环**：`EgressTransport::send_stream_with_patch` / `call_buffered_with_patch` 默认委托原方法，仅 Subprocess 插件覆写；流式路径在 head 前置与流式循环内都能捕获 `auth_refreshed`，非流式路径在 `done` 后回传。网关用 `spawn_auth_patch_sink` 异步消费，`persist_egress_auth_patch` 先取 `refresh_lock_for(account_id)` 单飞锁，再读加密凭据、合并 `accessToken/refreshToken/expiresAt`（兼容秒/毫秒及 RFC3339），仅在发生变化时 `bind_account_credential` 回写，避免无意义重写密文。新增落盘与 no-op 回归测试；`cargo test` 536 + 3 全绿。

**T3.2 Daemon 进程池**：`SubprocessPluginHost` 在 `entry.mode == daemon` 时走进程池：按 `(plugin_id, pinned_hash)` 共享一个长驻进程，stdin 写请求、stdout 按帧 `id` 分发到对应请求通道，支持 `head/chunk/done/error/auth_refreshed` 多路复用。并发上限 4（`Semaphore`），60s 空闲由后台 reaper 回收；请求超时或客户端断开时发送 `abort` JSON-RPC 通知并清理 pending。新增 node daemon 测试覆盖进程复用、并发多路复用、空闲回收后重启；`cargo test` 537 + 3 全绿。

**T3.3 ModelDiscoverer 接入**：`probe_models_for_account` 先查 `global_registry_snapshot().model_discoverers`，命中则调用插件 `discover_models`；结果映射为 `UpstreamModelOption { source: "live" }` 并 `register_live_wire_ids`，空列表/错误仍回退本机缓存或静态目录且不写权威缓存。为便于测试新增可注入的 `probe_models_for_account_with(cred, Option<&dyn ModelDiscoverer>)`。`SubprocessPluginHost` 实现 `ModelDiscoverer`（`wire_id` 取 vendor wire id）；启动扫描与外部插件安装路径为 Egress/Hybrid Subprocess 插件构造并注册 discoverer，与 egress host 共用同一 daemon 池 key。新增测试覆盖 live 映射 + wire ID/上限登记、空列表非权威回退，以及探测结果写入 `account_discovered_models` 的入库闭环。

**T3.4 能力解析 manifest 化**：删除 `CredentialEnvelope::capability_flags` 中的 `match tool_id`，改为 `plugins::resolve_account_capabilities(tool_id, payload)`：能力声明来自注册表快照的 `egressProfile.accountCapabilities`，快照未建立时回退内置清单；返回 `AccountCapabilities { has_local_snapshot, can_switch, has_api_token }`。清单新增 `tokenSwitch`（`never/always/requires_session_snapshot`）与 `localSnapshotTokenFiles`，内置 7 厂商与 v1 shim 按原行为声明。未知插件 `can_switch=false`、`has_api_token` 仅由 Token/Cookies 形态判定（LocalSnapshot 不再 `_ => true`）；`storage` 的 upsert/bind 合并判定改用解析结果。新增未知插件不误判、内置能力随清单与凭据形态变化、外部清单独立驱动能力三组测试。

**T3.6 真实能力探针**：`probe_egress_capabilities_cmd` 不再静态回显 `profile.provides`：先取该出口首个活跃在线凭据（`get_account_credential`），构造「`stream=true` + 极简 `qwitch_probe_ping` tool + system prompt」的 `IrRequest`，经注册表 `EgressTransport::send_stream` 真正发往上游并读取响应（30s 总超时 / 10s 读体超时）。2xx 视为 streaming/tools/system prompt 三项实测可用；400/404/405/415/422 按错误正文只把命中的能力置 `false`（覆写静态 `provides`）；401/403/429/5xx 与网络错误返回全空能力 + `error_summary`，保留静态声明。成功探针命中 7 天缓存直接复用，失败探针不缓存以便重试。兼容性引擎把「全空但非 None」的探针修正为 `Unverified`，避免探针失败被误判为 `Verified`。新增成功、能力级降级、瞬时失败回退三组单测与全空探针兼容性回归；`cargo test` 548 + 3 全绿。

**T3.7 外部插件权限授权与审计**：`plugin_states` 新增 `permissions TEXT NOT NULL DEFAULT '[]'`（含旧库 `ALTER TABLE` 迁移），`StoredPluginState.permissions: Vec<PluginCapability>` 承载 `client_switch` / `daily_claim`，默认空表示全部拒绝；覆盖安装（`upsert_plugin_state`）不覆盖该列，避免升级重置授权。新增 `plugins::permissions` 统一闸门 `authorize_external_write`：内置适配器直接放行，外部插件未授权返回 `UnsupportedCapability`、超限返回 `RateLimited`，并写 `action_logs`（`plugin_permission` / `denied|rate_limited|allowed`）；限流为每 `(插件, 能力)` 60 次/60 秒滑动窗口，满足批量签到同时限制失控写操作。冷切在 `switch_account_cmd` 解析适配器后、拉起客户端前统一拦截；签到在调度器两条领取路径校验，未授权直接失败且不进入冷切重试。新增 `set_plugin_permissions_cmd` 与 `PluginItemDto.permissions`，插件中心为外部出口插件渲染「桌面端冷切 / 每日签到」授权勾选并即时回写。`build.rs`、`capabilities/default.json`、`capabilities/tray.json` 同步登记新命令；新增授权/拒绝审计、覆盖安装保留授权、限流三组单测；`cargo test` 550 + 3 全绿。

**T2.4 边界收敛**：`agent_wiring` / `stash_aad` / `TargetAgentId` 内部穷尽匹配保持不变，只在命令、SQLite、前端 DTO 边界使用 `AgentId`。写入 `agent_bindings.agent_id` 与 `stash:` AAD 的字节完全沿用 `as_str()`，存量密文无需迁移；新增 `agent_binding_roundtrips_external_agent_id` 锁定外部 ID 可往返。门禁：`cargo fmt` / `cargo clippy --all-targets -- -D warnings` / `cargo test`（527 + 3）/ `npx tsc --noEmit` / `npm test`（251）/ `npm run build` 全绿。

---

## 14. Phase 4 进度

| 任务 | 状态 | 说明 |
| --- | --- | --- |
| T4.1 SSE/挂载 golden fixtures | 完成 | `scripts/record-plugin-golden.sh` 统一录制；7 个内置 Egress 各有一份上游 SSE 样本与语义 golden，6 个内置 Agent 挂载 diff 沿用既有基线；`PHASE0_UPDATE_GOLDEN` 回放零 diff |
| T4.2 `providers/<vendor>/` 收口 | 完成 | 7 个厂商目录各含 `manifest.rs` / `adapter.rs` / `egress.rs` / `discoverer.rs` / `paths.rs`；adapter 与豆包协议文件物理迁入（`#[path]` 保持模块路径）；注册表 manifest、适配器与 Egress 工厂、`domain/pools`、`gateway` 冷却、`platform` 客户端路径、`model_discovery` 探针均改为 provider 查表 |
| T4.3 拆 `agent_wiring` | 完成 | `agent_wiring/mod.rs` 收敛为门面 `pub use`；公共编排迁入 `plugins/ingress/common.rs`，6 个 Agent 各自成模块并实现 `IngressPlugin` + 内部 `BuiltinAgentLogic`；`create_builtin_ingress_plugins` 显式注册 6 个结构体，按内置 Agent 的业务分发由 trait 查表替代；挂载 golden 零 diff |
| T4.4 注册表硬编码收口 | 完成 | `canonical_tool_lookup_key` 委托 `providers::canonical_id`（别名单一真相源）；`is_registered_egress_id` 的 7 厂商字面量兜底改为 `providers::find`；`global_egress_transport` 的 miss 兜底用 `OnceLock` 缓存内置 transport 表；Egress manifest 已全部由 `providers/*` 汇总 |
| T4.5 内置 Egress 可停用 | 完成 | 移除 `toggle_plugin_cmd` 对内置 Egress 的禁用拦截；内置插件保持只读归档（不可物理删除，manifest 记录保留），停用后从 enabled 列表与 transport 快照移除，重新开启即恢复；注册表测试覆盖停用/恢复 |
| T5.1 插件元数据下发 | 完成 | `PluginItemDto` 新增 `brand` / `accountCapabilities` / `egressProfile` / `ingressProfile` / `reasoningEfforts` / `minQwitchVersion`；manifest 新增同名可选字段；内置 Egress 默认下发四档思考，外部插件未声明则为空 |
| T5.2 前端动态消费 | 完成 | `PluginItemDto` 增加稳定 `order`（内置 manifest 声明顺序 + 外部插件）；新增 `domain/pluginCatalog` 应用级目录并首帧前装载；`toolRegistry` / `agentToolRail` / `ToolBrandIcon` / `AgentBrandIcon` / `usePoolPrototypeStore` 改为消费目录；删除 `TOOL_BRAND_META`、`BUILTIN_TOOL_ORDER`、`DEFAULT_TOOL_ORDER`、`AGENT_ICON_SRC`、`TOOL_SHORT_LABELS` 五张硬编码表；内置文案仍走 i18n |
| T5.3 `minQwitchVersion` 校验 | 完成 | `validate_plugin_dir` 在落盘前用 `semver` 校验 `minQwitchVersion`（语义：当前 Qwitch >= 要求版本）；不满足直接拒绝安装，非法版本号也拒绝；内置插件不声明该字段 |
| T5.4 独立插件仓规范 | 完成 | 新增 `qwitch-plugins/` 自包含子目录（`ingress/`、`egress/`、`wrappers/`、`registry.json`、`scripts/`）；零依赖 `validate-manifests.mjs` 校验 manifest 与 registry，`package-plugins.mjs` 产出可直接导入的 `.zip`；新增 `plugins-ci.yml` 在 CI 中校验并上传打包产物 |

**T4.1 回归基线固化**：新增 `tests/fixtures/sse/upstream/{trae_cn,workbuddy,qoder_cn,minimax_code_cn,lobsterai,doubaowork,codearts}.txt` 固定输入，测试分别经 Trae/Qoder 专用转换器、OpenAI 兼容 SSE 解析、Anthropic Messages SSE 解析、豆包原生事件解析后，统一渲染为下游 OpenAI `chat.completion.chunk` 语义快照（剥离随机 `id`/`created`）。新增 `phase4_goldens_cover_all_builtin_egress_vendors` 门禁，防止后续搬迁漏掉任一厂商；录制入口 `scripts/record-plugin-golden.sh` 同时覆盖 6 个内置 Agent 的挂载 diff。门禁：`cargo fmt` / `cargo clippy --all-targets -- -D warnings` / `cargo test`（556 + 3）/ `npx tsc --noEmit` / `npm test`（251）/ `npm run build` 全绿。

**T4.2 厂商目录收口**：`src/providers/mod.rs` 提供 `Provider` 静态描述（manifest / adapter / egress / paths / 探针 / wire 映射 / 默认目录 / 展示名 / 冷却上限 / 别名），7 个厂商目录补齐五件套。适配器与豆包协议文件用 `#[path]` 物理迁入并保持 `super::` 语义，行为零改动；`builtin_default_manifests`、`create_all_adapters_with_overrides`、`create_builtin_egress_transports` 改为遍历 providers。`domain/pools.rs` 的展示名、通道、wire 映射与默认目录，`gateway/mod.rs` 的厂商冷却上限，`platform` 的客户端 spec/配置目录，`model_discovery` 的 magpie provider 与实时探针均改为 provider 查表；历史别名（`trae`/`qoder`）在 provider 内单独保留，避免行为漂移。门禁：`cargo fmt` / `cargo clippy --all-targets -- -D warnings` / `cargo test`（557 + 3）/ `npx tsc --noEmit` / `npm test`（251）/ `npm run build` 全绿，SSE golden 零 diff。

**T4.3 agent_wiring 拆分**：`agent_wiring/mod.rs` 从 4,789 行收缩为门面，仅 `pub use crate::plugins::ingress::common::*`，既有 15+ 调用点无需改动。`plugins/ingress/common.rs` 承载公共编排（stash/事务回滚/状态落库/DTO/进程快照/令牌/JSONC）与 `BuiltinAgentLogic` 契约；`claude_desktop` / `codex_desktop` / `dsh` / `opencode` / `mimo` / `zcode` 六个模块各自实现路径解析、片段渲染、漂移检测、写入、落盘校验、还原与重启，并各自实现 `IngressPlugin`。`create_builtin_ingress_plugins` 从 `TargetAgentId::all()` 循环改为显式注册 6 个结构体；`builtin(agent_id)` 是唯一的枚举到实现查表入口，原先散落在 `apply/inspect/clear/restart` 的 `match agent_id` 分支全部下沉为模块方法。逻辑为纯搬迁，未改行为。门禁：`cargo fmt` / `cargo clippy --all-targets -- -D warnings` / `cargo test`（558 + 3）/ `npx tsc --noEmit` / `npm test`（251）/ `npm run build` 全绿，6 个 Agent 挂载 golden 零 diff。

**T4.4 注册表硬编码收口**：注册表不再维护任何厂商字面量表。`canonical_tool_lookup_key` 直接委托 `providers::canonical_id`，历史别名（`trae`/`qoder`）只保留在 provider 描述里；`is_registered_egress_id` 的兜底从 7 个手写 ID 改为 `providers::find`（自动覆盖别名）；`global_egress_transport` 在注册表快照尚未发布时的 miss 兜底改为 `OnceLock` 缓存 `create_builtin_egress_transports()`，避免高频请求路径每次重建整张表。Egress manifest 的汇总仍由 `providers::all()` 驱动，6 个内置 Ingress manifest 属于 Agent 定义而非厂商数据，保持不变。门禁：`cargo fmt` / `cargo clippy --all-targets -- -D warnings` / `cargo test`（558 + 3）/ `npx tsc --noEmit` / `npm test`（251）/ `npm run build` 全绿。

**T4.5 内置 Egress 可停用**：删除 `toggle_plugin_cmd` 中「`PluginSource::Builtin` + `PluginKind::Egress` + 禁用」即报错的硬编码拦截，内置与外部插件走同一条启停路径。内置插件仍是只读归档：`remove_plugin_cmd` 继续拒绝物理删除，停用只改 `enabled` 标志并保留 manifest 记录；`sync_global_registry_snapshot` 会把停用插件从 enabled 列表、adapter/transport 快照中剔除，重新开启即恢复。账号与池数据不做任何删除，停用期间自然成为只读归档。注册表测试 `disabling_plugin_hides_it_from_enabled_lists_and_transports` 扩展为「停用 → 记录仍在、transport/列表移除 → 重新开启 → transport/列表恢复」。门禁：`cargo fmt` / `cargo clippy --all-targets -- -D warnings` / `cargo test`（558 + 3）/ `npx tsc --noEmit` / `npm test`（251）/ `npm run build` 全绿。

**T5.1 插件元数据下发**：`PluginManifest` 新增 `minQwitchVersion`（可选 semver）与 `reasoningEfforts`（可选档位列表）；`PluginItemDto` 完整下发 `brand`、`accountCapabilities`、`egressProfile`、`ingressProfile`、`reasoningEfforts`、`minQwitchVersion`，不再让前端靠硬编码表推断品牌与能力。内置 Egress 由 `egress_manifest` 统一声明 `low/medium/high/xhigh` 四档（路由期仍按模型裁剪），内置 Ingress 与未声明档位的外部插件 `reasoningEfforts` 为空，前端据此隐藏思考强度控件；内置插件 `minQwitchVersion` 为空（随主程序发布）。新增 DTO 单测覆盖品牌图标/品牌色、账号能力、档位与最低版本透传。门禁：`cargo fmt` / `cargo clippy --all-targets -- -D warnings` / `cargo test`（559 + 3）/ `npx tsc --noEmit` / `npm test`（251）/ `npm run build` 全绿。

**T5.2 前端动态消费**：新增 `src/domain/pluginCatalog.ts` 作为插件目录的运行时单一真相源，`main.tsx` 在首帧前 `await loadPluginCatalog()`（浏览器预览使用 DEV 夹具），插件中心安装/启停/删改后同步内存目录。`toolRegistry` 的 `TOOL_BRAND_META`、`BUILTIN_TOOL_ORDER` 与 `agentToolRail` 的 `DEFAULT_TOOL_ORDER` 删除，名称/标语对内置插件继续走 i18n（`tools.<camelId>.*`，缺失回落 manifest），图标/品牌色/排序/能力全部读 DTO；`ToolBrandIcon` / `AgentBrandIcon` 分别按 egress / ingress manifest 的 `brand.icon` 渲染并订阅目录；`usePoolPrototypeStore` 与台账/路由视图的 `TOOL_SHORT_LABELS` 删除，统一用 `getToolBrandMeta(id, adapters).name`。后端 `list_dtos_from_registry` 按 `builtin_default_manifests()` 声明顺序（7 Egress + 6 Ingress）排序并写入 `order`，外部插件按 id 排后。门禁：`cargo fmt` / `cargo clippy --all-targets -- -D warnings` / `cargo test`（560 + 3）/ `npx tsc --noEmit` / `npm test`（252）/ `npm run build` 全绿。

**T5.3 `minQwitchVersion` 校验**：`installer::validate_plugin_dir` 解析 manifest 后立即校验 `minQwitchVersion`（精确 semver，语义为「当前 Qwitch >= 要求版本」）。版本号非法或低于要求都会在解包/落盘前返回明确错误，避免用户装入一个内核不支持的插件后运行时才失败。内置插件 `minQwitchVersion` 为空，永远通过。单测覆盖「未来版本拒绝 / 低版本放行」。门禁：`cargo fmt` / `cargo clippy --all-targets -- -D warnings` / `cargo test`（560 + 3）/ `npx tsc --noEmit` / `npm test`（251）/ `npm run build` 全绿。

**T5.4 独立插件仓规范**：新增 `qwitch-plugins/` 自包含子目录（可整体拆成独立仓，不嵌套 `.git`）：`ingress/qoder` 与 `egress/codex-sub` 两个样例插件、`registry.json` 索引、`wrappers/` 约定与 `scripts/` 工具链。`validate-manifests.mjs` 零依赖复用 Rust 侧硬约束（ID 正则、schemaVersion=2、external 禁 builtin、subprocess 解释器白名单、entry 越界检查、semver、profile/wireProtocols、brand.icon 大小与路径、registry 与目录双向一致性）；`package-plugins.mjs` 校验后把每个插件目录打成 zip（manifest 位于包根），并支持 `--check` 仅校验。新增 `.github/workflows/plugins-ci.yml`：仅当 `qwitch-plugins/**` 变更时触发，执行校验、打包并上传 artifact，保证「仅导入 `.json` / `.zip`，无需重编译 Qwitch 即可接入」。新增 Rust 集成测试 `qwitch_plugins_repo_samples_install_without_recompile`：把 `qwitch-plugins/` 两个样例走真实 `stage_dir_plugin → commit_staged_plugin → scan_external_plugins_v2 → PluginRegistry::register_external` 流程，断言落盘后无需重编译即可出现在启用列表并提供 ingress/egress profile。本地已验证：`node scripts/validate-manifests.mjs` 与 `npm run pack` 通过，`dist` 内 zip 结构正确；门禁 `cargo fmt` / `cargo clippy --all-targets -- -D warnings` / `cargo test`（561 + 3）全绿。
