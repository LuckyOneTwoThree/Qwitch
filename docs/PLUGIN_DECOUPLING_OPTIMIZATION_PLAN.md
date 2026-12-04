# Qwitch 双端插件化深度解耦与独立维护优化方案

> **文档状态**：已被 [V2 执行版](./PLUGIN_DECOUPLING_OPTIMIZATION_PLAN_V2.md) 取代，本文件仅保留只读追溯。  
> **原始状态**：可执行架构优化规划（基于 `v0.9.14` / `ccbdffd` 代码级深度审计）  
> **关联基线**：[双端插件化架构设计基线（v0.8.0）](PLUGIN_ARCHITECTURE_DESIGN.md) · [号池网关与 Agent 指向架构设计](POOL_GATEWAY_DESIGN.md) · [内置适配器规范](ADAPTER_SPEC.md)  
> **核心目标**：在不破坏 Qwitch「单二进制、本地优先、AES-256-GCM 凭据单一真相源」安全底座的前提下，消除当前「外部插件半截接入、账号与推理两张皮、Ingress 运行时断层、内置上下游高度耦合」的 7 处真实断点，落地**分级混合插件化**与**上下游独立维护**体系。

---

## 1. 背景与代码级基线审计（基于 `v0.9.14` / `ccbdffd`）

自 `v0.8.0` 确立插件化基线以来，Qwitch 已建成 `src-tauri/src/plugins/` 骨架（Manifest v2、SHA-256 目录钉扎、ZIP/目录/单文件 JSON 安全导入器、`CompatibilityEngine` 与前端「插件中心」），并在 `gateway/mod.rs` 推理转发路径接入了 `global_egress_transport`。但在对 `v0.9.14` 全仓进行逐文件审计后，确认**当前尚未达到“上下游独立维护”状态**。

### 1.1 当前真实代码体量分布

| 模块层级 | 代表文件 | 实测行数 | 核心职责与耦合现状 |
| --- | --- | ---: | --- |
| **内置 7 个账号适配器**<br>（`src-tauri/src/adapter/`） | `doubaowork.rs` (4,205)、`trae.rs` (3,892)、`codearts.rs` (3,296)、`workbuddy.rs` (2,522)、`lobsterai.rs` (2,474)、`qoder.rs` (1,927) + `qoder_cosy.rs` (679)、`minimax.rs` (1,884)<br>另有 `external.rs` (1,154)、`mod.rs` (795)、`common.rs` (578)、`safe_storage.rs` (231) | **24,237**<br>（7 厂商占 **~20,879**） | 深度依赖 Keychain/DPAPI/Electron `safeStorage` 解密、桌面进程查杀冷切、备份回滚、防风控签到与 WebView OAuth |
| **网关与协议层**<br>（`src-tauri/src/gateway/`） | `mod.rs` (10,675)、`ir.rs` (2,878)、`doubao.rs` (2,440)、`scheduler.rs` (1,222)、`textcalls.rs` (802)、`textguard.rs` (798)、`reasoning.rs` (672) | **19,487** | `mod.rs` 仍混杂大量厂商私有报文构造与 SSE 翻译（WorkBuddy / Trae / Qoder / CodeArts / MiniMax） |
| **Agent 挂载引擎**<br>（`src-tauri/src/agent_wiring/mod.rs`） | `mod.rs` | **4,641** | 6 个内置 Agent 配置探测、Stash、Patch、Drift、进程识别与重启全部集中在此文件 |
| **插件底座**<br>（`src-tauri/src/plugins/`） | `registry.rs` (952)、`subprocess.rs` (870)、`compat.rs` (698)、`declarative.rs` (621)、`installer.rs` (575)、`egress/mod.rs` (378)、`manifest.rs` (351)、`ingress/mod.rs` (304)、`mod.rs` (75) | **4,824** | 契约、导入器、兼容性引擎已较完整，但与 `adapter/`、`agent_wiring/`、`commands/` 尚未完成闭环打通 |

### 1.2 已核实的 7 个核心断点

1. **外部插件 v1 / v2 双轨分裂**
   - v1 `src-tauri/src/adapter/external.rs` 扫描 `<data_dir>/adapters/`，依赖 `AppSettingsDto.trusted_adapters` / `trusted_adapter_hashes` 与 `AppState.plugin_trust_tickets`，仅实现 `ToolAdapter`（账号导入、查额、签到、冷切），不走网关推理。
   - v2 `src-tauri/src/plugins/subprocess.rs` 扫描 `<data_dir>/plugins/`，依赖 SQLite `plugin_states` 与安装时 `rfd` 原生弹窗，仅实现 `EgressTransport`（推理转发），不走账号管理。
2. **`AppState.adapters` 不可变导致热更新断层**
   - [commands/mod.rs](../src-tauri/src/commands/mod.rs) 中的 `AppState.adapters: Arc<HashMap<String, Arc<dyn ToolAdapter>>>` 在 [lib.rs](../src-tauri/src/lib.rs#L269-L274) 启动时一次性构造。
   - 通过 `install_external_plugin_cmd`（[commands/plugins.rs](../src-tauri/src/commands/plugins.rs#L181-L346)）安装或热覆盖外部插件时，只更新 `state.plugins` 注册表，**不会热更新 `state.adapters`**。外部 Egress 插件或同 ID 热覆盖插件只能接管网关推理，无法同步接管账号导入、查额、签到、冷切与 401 刷新。
3. **外部 Ingress 插件运行时完全未接通**
   - [DeclarativeIngressPlugin](../src-tauri/src/plugins/declarative.rs#L184) 未实现 `IngressPlugin` trait，在生产路径从未被实例化。
   - `lib.rs` 启动加载与 `commands/plugins.rs` 安装命令中只调用了 `build_external_egress_transport` 与 `register_egress_transport`，**未构建或注册任何外部 `IngressPlugin`**；`PluginRegistry::get_ingress_plugin` 和 `list_enabled_ingress_plugins` 目前仅在单元测试中被调用。
   - `enum TargetAgentId`（[domain/pools.rs](../src-tauri/src/domain/pools.rs#L300)）在 Rust 仍有 **269 处**引用（`agent_wiring/mod.rs` 168、`plugins/ingress/mod.rs` 27、`gateway/mod.rs` 25、`storage/pools.rs` 21、`commands/pools.rs` 17、`domain/pools.rs` 9、`storage/api_providers.rs` 1、`storage/tests.rs` 1），[commands/pools.rs](../src-tauri/src/commands/pools.rs#L175) 等处直接遍历 `TargetAgentId::all()`；前端 `src/context/usePoolPrototypeStore.tsx` 仍有 125 处硬编码 Agent 引用。
4. **`DeclarativeIngressPlugin` 能力不足以支撑完整挂载闭环**
   - 目前仅实现了 `detect`、`apply_patch_to_disk`（仅支持 `json`/`jsonc` 的 `setKeys`）与 `check_drift`。
   - 缺少：**Stash 加密备份与 Unwire 无损还原**、**`clear_wiring` 精确清除**、**Before/After Diff 片段生成**、**`toml` 格式支持**、**进程 PID 提取与重启**；且 `apply_dotted_json_patch` 遇到本身包含 `.` 的 JSON 键名（如含域名的配置键）会错误拆分层级。
5. **`SubprocessPluginHost` 闭环残缺**
   - `discover_models`（[plugins/subprocess.rs](../src-tauri/src/plugins/subprocess.rs#L200)）已实现 RPC 调用，但未接入 `storage/model_discovery.rs::probe_models_for_account` 流程。
   - `invoke_stream_raw` 解析了 `auth_refreshed` 事件并暂存于 `SubprocessStreamOutput.auth_patch`，但 `EgressTransport::send_stream` / `call_buffered` 返回签名未将其回传给网关/存储层，导致**刷新后的 Token 被丢弃未落盘 `qwitch.db`**。
   - `PluginEntryMode::Daemon` 仅定义于 `manifest.rs`，实际仍每次请求 `spawn_command()`，未实现常驻空闲回收池。
   - `probe_egress_capabilities_cmd`（[commands/plugins.rs](../src-tauri/src/commands/plugins.rs#L449-L505)）目前仅根据“是否有活跃账号”静态回显 `profile.provides`，尚未发送真实的轻量探针请求。
6. **内置 7 个 Egress 逻辑散落在 4 个巨石模块**
   - `adapter/<vendor>.rs` + `gateway/mod.rs`（WorkBuddy 净化与防封、Trae 构造与 SSE 翻译、Qoder、CodeArts、MiniMax）+ `storage/model_discovery.rs`（62 处厂商硬编码）+ `domain/pools.rs`（94 处厂商硬编码，如 `resolve_vendor_wire_model_id`、`default_model_options_for_tool`、`tool_display_name`）+ `platform/mod.rs`（37 处客户端路径与可执行文件校验硬编码）。
   - 同时 [commands/plugins.rs](../src-tauri/src/commands/plugins.rs#L151-L156) 硬编码拒绝停用内置 Egress 插件。（注：`gateway/scheduler.rs` 生产路径已改为读取 `global_egress_concurrent_with_desktop_client`，其 34 处命中均在 `#[cfg(test)]` 单测中。）
7. **前端元数据双端维护**
   - [src/domain/toolRegistry.ts](../src/domain/toolRegistry.ts)、[src/pages/dashboard/agentToolRail.ts](../src/pages/dashboard/agentToolRail.ts)、[src/components/AgentBrandIcon.tsx](../src/components/AgentBrandIcon.tsx) 与 `ToolBrandIcon.tsx` 仍在前端维护一份独立名称、排序、图标与品牌色表，外部插件无法携带自己的完整展示元数据。

---

## 2. 对照 Magpie 的深度合理性考究（为什么选择「分级混合插件化」）

### 2.1 Magpie 的架构动机与适用边界
`yetone/magpie` + `magpie-community/plugins` 采用「Go 薄内核 + 独立 npm 包（`@magpie-community/opencode-*-auth`）」架构，成功解决了**协议高频变更**与**主仓合规隔离**问题。但照搬 Magpie“把所有上下游都拆成外部 npm/JS 插件”对 Qwitch 并不合理，原因在于双方有 4 个本质差异：

| 对比维度 | Magpie（Go + OpenCode npm 插件） | Qwitch 现实条件 | 合理性裁定 |
| --- | --- | --- | --- |
| **凭据存储与安全** | `host.js` (~4,000 行) + `plugin-auth.json` 独立维护插件凭据 | AES-256-GCM 加密 `qwitch.db` 单一真相源；外部插件 SHA-256 钉扎 + 原生信任弹窗 | **绝不引入独立插件 auth 文件**；所有凭据由 Rust 内核按需解密注入，刷新回写走内核单飞锁 |
| **上游桌面能力重量** | 仅覆盖“拿 Token + 拦截 `fetch` 发请求”（豆包插件甚至无签到，靠 CDP 驱动桌面端） | 7 个内置订阅包含 ~20,879 行 Rust 代码（DPAPI/Keychain/safeStorage 解密、进程查杀冷切、回滚、防风控签到） | **不可强拆 7 个内置订阅为外部脚本**（重写代价极高、强依赖 Node/Bun、引发杀软误报与公证风险） |
| **外部运行时假设** | 面向 CLI 开发者，默认用户环境存在 Bun/Node | 面向桌面端用户，需开箱即用 | 80% 轻量插件走**纯声明式 JSON（零运行时）**；重度自定义/生态包才走 Layer 1/2 子进程 |
| **核心调度范式** | 订阅 × 模型散装 | 号池做账号高可用底座，模型显式直出 → M:N Agent | 内核保留号池调度、星型 IR 与 `CompatibilityEngine`，上下游通过标准契约接入 |

### 2.2 六个内置 Agent 的代码级复杂度精确拆解

在 `agent_wiring/mod.rs`（4,641 行）的实测基础上，6 个内置 Agent 并非简单的“2 重 4 轻”，而是呈现**三档分化**：

1. **重度专有客户端（2 个，必须留在内置原生模块）**：
   - `claude_desktop`：涉及 `deployment_mode = 3p`、Anthropic 白名单模型伪装（`claudeAliasId`）、双开镜像目录（`claudeIsolatedTwin`）与定制应用重启。
   - `codex_desktop`：涉及 TOML 局部保表（`codexPreserveTable`）、合并客户端内置模型目录、WS 426 回退与自有登录态透传。
2. **中等特定格式客户端（2 个，保留内置原生模块，切忌为此膨胀 DSL）**：
   - `zcode`：同时修改 `config.json` 与 `3.14+` 的 `provider_config.json`（数组按 `providerId == "qwitch"` upsert + `optionSpecs.reasoningLevel` 规则生成）。
   - `dsh`：生成 YAML 模型块与推理档、`cordis` 补丁、以及 `credentials.yaml` + `.env` 双凭据写入。
   - **裁定**：不要为了把 `zcode` / `dsh` 塞进 JSON 声明式引擎而把声明式 DSL 做成“图灵完备的配置文件编程器”；维持它们为简洁的内置 `IngressPlugin` 模块，代码最清晰、最不易出错。
3. **轻型标准 JSON/JSONC 客户端（2 个内置 + 未来 80% 外部 Agent）**：
   - `opencode` / `mimo`：单 JSON/JSONC 文件写入，仅区分 v1/v2 schema 与 `variants` 字段。可先作为独立内置模块抽离，并与 `DeclarativeIngressPlugin` 共享底层 JSONC 解析与模型映射渲染器。
   - **所有新增外部/社区 Agent（如 Qoder、Cursor、Continue、Windsurf、Cline 等）**：统一用**纯声明式 `manifest.json`（Layer 0）**独立维护，零代码、零外部运行时、Rust 原生执行；极少数需要复杂脚本的外部 Agent 可走 Layer 1 `SubprocessIngressPlugin`。

### 2.3 内置 7 个厂商为何建议“先主仓内聚目录，暂不拆独立 Cargo Crates”

当前 `src-tauri/Cargo.toml` 为单 crate 结构，`adapter/`、`gateway/`、`domain/`、`platform/`、`storage/` 之间存在多向互引用。如果第一步就强行将 7 个内置厂商拆成 7 个独立 Cargo workspace crates，会立刻撞上循环依赖墙（trait 与 domain DTO 归属不清），导致改造周期成倍放大。

**务实两步走**：
1. **第一步（本方案 Phase 4）**：在主仓内按**「一厂商一目录」**（`src-tauri/src/providers/<vendor>/`）收口，并从 `gateway/mod.rs`、`model_discovery.rs`、`domain/pools.rs`、`platform/mod.rs` 彻底消除 `match tool_id`。
2. **第二步（按需演进）**：当目录边界稳定、全部通过 Trait 与内核通信后，若未来因合规隔离或独立发版需要剥离某厂商，此时将其机械升格为独立 Cargo crate 或外部 `subprocess` 插件包的成本将降至最低。

---

## 3. 目标架构与四项核心技术设计

```text
┌──────────────────────────────────────────────────────────────────────────────┐
│  Ingress 层（下游 Agent 接入）                                                │
│  • 独立外部仓 (Layer 0 声明式 JSON)：qoder / cursor / continue / cline ...    │
│  • 复杂外部扩展 (Layer 1 子进程)：需镜像目录或特殊脚本的客户端                  │
│  • 内置原生模块：claude_desktop · codex_desktop · dsh · zcode · opencode · mimo│
└───────────────────────────────┬──────────────────────────────────────────────┘
                                │ 统一实现 Trait: IngressPlugin + IngressProfile
                                ▼
┌──────────────────────────────────────────────────────────────────────────────┐
│  Qwitch Thin Core Kernel（Rust 稳定内核）                                     │
│  1. 统一 PluginRegistry (Arc<RwLock<...>>)                                    │
│     ├─ IngressPlugin 映射（开放 String AgentId，废弃枚举硬编码）              │
│     └─ RegisteredEgress（统一封装 ToolAdapter + EgressTransport + ModelDiscoverer）│
│  2. 全局零锁读快照（sync_global_registry_snapshot）供网关/调度器高频调用       │
│  3. Star IR Bus（gateway/ir.rs）+ 约束自动整形 + CompatibilityEngine          │
│  4. Vault & Scheduler（qwitch.db 单一凭据源 + 单飞刷新落盘 + 水位/亲和调度）  │
└───────────────────────────────┬──────────────────────────────────────────────┘
                                │ 统一实现 Trait: ToolAdapter + EgressTransport + ModelDiscoverer
                                ▼
┌──────────────────────────────────────────────────────────────────────────────┐
│  Egress 层（上游订阅与 API 资产）                                             │
│  • 主仓内聚模块（providers/<vendor>/）：trae_cn · workbuddy · qoder_cn · ...  │
│  • 用户级 API 资产（api_<slug>）：SQLite api_providers 热同步 StandardHttpEgress│
│  • 独立外部仓（Layer 0/1/2）：codex_sub · 热修覆盖包 · Magpie 社区包薄包装    │
└──────────────────────────────────────────────────────────────────────────────┘
```

### 3.1 设计一：统一 `PluginRegistry`，消除 `adapters` 与 `plugins` 两张皮

1. **合并运行时注册表**：
   - 在 `PluginRegistry` 中以 `RegisteredEgress` 结构统一持有每个已启用 Egress 的能力句柄：
     - `manifest: PluginManifest`
     - `adapter: Option<Arc<dyn ToolAdapter>>`（负责导入、Token 解析、查额、每日签到、冷切、Refresh）
     - `transport: Option<Arc<dyn EgressTransport>>`（负责流式/缓冲推理转发）
     - `discoverer: Option<Arc<dyn ModelDiscoverer>>`（负责模型目录探测）
   - 废除 [commands/mod.rs](../src-tauri/src/commands/mod.rs#L124) 中不可变的 `AppState.adapters`。所有命令（`accounts.rs`、`switch.rs`、`pools.rs`、`profile.rs`、`settings.rs`）与 `gateway/mod.rs` 的 401 自动刷新均通过 `state.plugins`（或轻量读快照 `global_tool_adapter(tool_id)`）实时获取最新适配器。
   - 结果：**安装、启用、停用、卸载或同 ID 热覆盖外部插件，立刻在账号管理与网关推理两条链路同时生效**，无需重启应用。
2. **收口 v1 与 v2 外部插件体系**：
   - 启动时扫描旧目录 `<data_dir>/adapters/`（v1）：若发现尚未迁入 `<data_dir>/plugins/` 的 v1 插件，在验证既有 `trusted_adapter_hashes` 后自动平滑迁移生成 v2 `manifest.json`（保留原 SHA-256 信任状态写入 `plugin_states`，不打断老用户）。
   - `SubprocessPluginHost` 同时实现 `ToolAdapter`、`EgressTransport` 与 `ModelDiscoverer` 三个 Trait，彻底取代 `adapter/external.rs` 中的 `ExternalAdapter` 孤岛。
3. **补齐 `SubprocessPluginHost` 全链路闭环**：
   - **Token 刷新回写**：扩展 `EgressTransport` 调用上下文，引入 `AuthRefreshCallback`（或返回结构携带 `auth_patch`），在网关侧收到 `auth_refreshed` 事件后复用单飞刷新锁加密回写 `qwitch.db`。
   - **模型探测接入**：`storage/model_discovery.rs::probe_models_for_account` 优先查询 `global_model_discoverer(tool_id)`，外部插件直接触发 `discover_models` JSON-RPC 方法并落库 `live_model_registries`。
   - **`Daemon` 模式进程池**：为 `PluginEntryMode::Daemon` 维护按 `(plugin_id, pinned_hash)` 分组的常驻进程槽位，支持并发上限控制、请求级 `abort` 帧透传与 60s 空闲自动回收。
   - **真实能力探针**：升级 `probe_egress_capabilities_cmd`，实际构造极轻探针请求（基础流式 + 极简 `ping` tool + system prompt 测试）通过 `EgressTransport` 发往上游并缓存结果 7 天，实测失败时覆写静态 `provides` 声明。

### 3.2 设计二：`TargetAgentId` 开放化与 `IngressPlugin` 完整运行时闭环

1. **零迁移兼容的开放类型 `AgentId`**：
   - 将 [domain/pools.rs](../src-tauri/src/domain/pools.rs#L300) 的 `enum TargetAgentId` 替换为透明包装类型：
     ```rust
     #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
     #[serde(transparent)]
     pub struct AgentId(String);
     ```
   - 提供内置常量（`AgentId::CLAUDE_DESKTOP`、`AgentId::CODEX_DESKTOP` 等）与 `as_str()` 方法。
   - **加密兼容性铁律**：SQLite `agent_bindings.agent_id` 列本身已是 `TEXT`；[storage/pools.rs](../src-tauri/src/storage/pools.rs#L209-L211) 中的 `stash_aad` 使用 `format!("stash:{}:{file_path}", agent_id.as_str())`，改为 `AgentId(String)` 后对已有 6 个内置 ID 生成的 AAD 字节流**完全不变**，100% 兼容存量 AES-256-GCM 密文。
2. **消灭网关与存储层的 Agent 枚举分支**：
   - `gateway/mod.rs`：Bearer Token 鉴权识别 `caller_agent` 时，从 `PluginRegistry` 动态获取所有已启用的 `Ingress` 插件 ID 列表传入 `agent_id_str_from_token`；原本对 `ClaudeDesktop` / `CodexDesktop` 的硬编码分支改为查询 `IngressProfile.quirks`（`model_id_policy`、`requires_ws_426_fallback`、`supports_own_auth_passthrough`）。
   - `storage/pools.rs`：专用号池名称生成（第 1345 行）改为读取 `global_plugin_display_name(agent_id.as_str())`。
   - `commands/pools.rs` 与 `agent_wiring/mod.rs`：不再遍历固定数组 `TargetAgentId::all()`，改为遍历 `PluginRegistry::list_enabled_ingress_plugins()`。
3. **完善 `DeclarativeIngressPlugin` 并接入运行期**：
   - 实现 `IngressPlugin` Trait 全部方法：
     - **`apply_wiring`**：写入前自动调用通用 `stash_original_files` 将原配置文件加密存入 `agent_stashes`；支持 `json` / `jsonc` / `toml`（最小侵入表补丁，避免覆盖用户原有配置段）；Patch 指令除兼容现有 `setKeys` 外，新增无点号歧义的 `operations: [{ path: ["providers", "qwitch"], value }]`；模板引擎提供 `{{modelsMap}}`（对象型）与 `{{modelsList}}`（数组型）两种通用模型目录插值。
     - **`clear_wiring` / `unbind_and_restore`**：优先按 `agent_stashes` 无损还原；无 Stash 或仅清除 Qwitch 节时，支持 Manifest 声明 `removeKeys`（缺省自动清理 `setKeys` 注入的根键如 `providers.qwitch`）。
     - **`build_snippets`**：在内存中读取目标文件原文并应用同一套 Patch 逻辑，生成真实可读的 Before / After Diff 预览。
     - **`is_running_in_snapshot` / `pids_in_snapshot`**：基于 `detect.macosProcessPatterns` / `windowsExeNames` 从系统进程快照中提取运行状态与 PID。
   - **接入生命周期**：在 `lib.rs` 启动加载外部插件与 `commands/plugins.rs::install_external_plugin_cmd` 中，对 `kind` 为 `Ingress` / `Hybrid` 的外部插件构建 `DeclarativeIngressPlugin`（或未来的 `SubprocessIngressPlugin`）并注册到 `PluginRegistry`；卸载或停用外部 Ingress 插件前，若其当前处于 `bound` / `drifted` 状态，**强制先执行 `unbind_and_restore` 还原客户端配置**。

### 3.3 设计三：内置上下游模块内聚收口（“一厂商一目录”）

1. **上游 7 个内置 Egress 收口**：
   - 新建 `src-tauri/src/providers/`，为每个内置厂商建立独立内聚目录（如 `providers/trae_cn/`、`providers/doubaowork/`、`providers/workbuddy/`、`providers/qoder_cn/`、`providers/minimax_code_cn/`、`providers/lobsterai/`、`providers/codearts/`）。
   - 每个目录内部通过 `mod.rs` 统一注册 5 项能力：**Manifest 声明**、**`ToolAdapter` 实现**（原 `adapter/<vendor>.rs`）、**`EgressTransport` 实现**（原 `gateway/mod.rs` / `gateway/doubao.rs` 私有协议代码）、**`ModelDiscoverer` + 默认兜底模型与 `wire_id` 映射**（原 `storage/model_discovery.rs` 与 `domain/pools.rs` 硬编码）、**客户端路径探测规格**（原 `platform/mod.rs` 硬编码）。
   - `gateway/mod.rs` 瘦身为纯本地 HTTP/SSE 服务器 + IR 总线 + 鉴权/故障转移调度，不再包含任何厂商特定逻辑。
2. **下游 6 个内置 Ingress 收口**：
   - 将 `agent_wiring/mod.rs`（4,641 行）拆分为通用工具库（`plugins/ingress/common.rs`：Stash、JSONC/TOML/YAML 读写、原子写、进程快照与重启）+ 6 个独立文件（`claude.rs`、`codex.rs`、`dsh.rs`、`opencode.rs`、`mimo.rs`、`zcode.rs`）。
3. **开放内置插件逻辑停用与同 ID 热覆盖**：
   - 移除 `commands/plugins.rs:151-156` 对停用内置 Egress 的硬编码限制。停用前做二次安全确认：保留 `qwitch.db` 中已有账号为只读归档，暂停其参与号池调度、网关转发与后台定时签到/刷新；重新启用或删除覆盖用外部插件后即刻无损恢复官方内置实现。

### 3.4 设计四：前端元数据单一真相源与独立插件仓（`qwitch-plugins`）规范

1. **后端下发完整 UI 元数据**：
   - 扩展 `PluginItemDto`（或新增 `get_plugin_catalog_cmd`），由 `PluginRegistry` 下发 `brand: { name, shortTagline, tagline, icon, accentColor }`、`accountCapabilities`、`egressProfile` 摘要、`ingressProfile` 摘要与 `minQwitchVersion`。
   - 外部插件目录内的图标资源（如 `assets/icon.png` / `assets/icon.webp`）经大小限制（如 ≤ 256 KiB）与格式白名单校验后，由后端安全读取为受控资源或 Base64 Data URL 下发（禁用未净化的外部原始 SVG `<script>` 注入风险）。
   - 前端 `toolRegistry.ts`、`agentToolRail.ts`、`AgentBrandIcon.tsx`、`ToolBrandIcon.tsx` 与 `usePoolPrototypeStore.tsx` 全面转为动态消费后端下发的插件列表，彻底取消对固定 Agent/Tool 集合的硬编码。
2. **独立外部插件仓 `qwitch-plugins` 规范**：
   - 建议独立仓库结构：
     ```text
     qwitch-plugins/
     ├── ingress/                 # Layer 0 纯声明式 Agent 规则（单文件 .json 即可导入）
     │   ├── qoder/manifest.json
     │   ├── cursor/manifest.json
     │   └── continue/manifest.json
     ├── egress/                  # 独立/热修订阅包（打包为 .zip 导入）
     │   └── codex-sub/
     ├── wrappers/                # Layer 2 薄包装脚手架（单文件 bundle 复用 @magpie-community/*）
     ├── registry.json            # 可选索引清单（id, version, minQwitchVersion, sha256, downloadUrl）
     └── scripts/
         ├── validate-manifests.mjs
         └── pack-zips.mjs
     ```
   - 安装校验增加 `minQwitchVersion` 检查：利用 `Cargo.toml` 已内置的 `semver = "1"` 在 `installer.rs` 中校验插件兼容的主程序最低版本，版本不匹配时在弹窗前明确提示拦截。

---

## 4. 五阶段分期实施路线图与验收门禁

```mermaid
flowchart LR
    P1["Phase 1: 统一注册表底座<br/>(合并 adapters 与 plugins)"] --> P2["Phase 2: Ingress 运行时闭环<br/>(AgentId + 声明式挂载)"]
    P1 --> P3["Phase 3: 外部 Egress 闭环<br/>(Subprocess 全能力 + 探针)"]
    P2 --> P4["Phase 4: 内置模块内聚瘦身<br/>(一厂商一目录 + 拆巨石)"]
    P3 --> P4
    P4 --> P5["Phase 5: 前端去硬编码 +<br/>独立插件仓规范落地"]
```

> **推荐 MVP 里程碑**：先完成 **Phase 1 + Phase 2**，即可立刻实现“新增外部 Agent 零代码独立维护”与“外部出口插件全生命周期热插拔”，无需等待庞大的内置模块拆分。

### Phase 1：统一注册表底座（合并 `adapters` 与 `PluginRegistry`，收口 v1/v2）
- **目标**：消除 `AppState.adapters` 不可变孤岛与 v1/v2 双轨分裂，让注册表成为全系统唯一插件源。
- **涉及文件与关键符号**：
  - `src-tauri/src/plugins/registry.rs`（新增 `RegisteredEgress`、适配器注册/查询方法与 `global_tool_adapter` 快照）
  - `src-tauri/src/commands/mod.rs`、`src-tauri/src/lib.rs`（移除 `AppState.adapters`，统一走 `state.plugins`）
  - `src-tauri/src/commands/{accounts,switch,pools,profile,settings}.rs`、`src-tauri/src/gateway/mod.rs`（替换 `state.adapters.get`）
  - `src-tauri/src/plugins/installer.rs`（增加 `<data_dir>/adapters/` 向 `<data_dir>/plugins/` 的启动一次性迁移）
- **验收门禁**：
  - `cd src-tauri && cargo test && cargo clippy -- -D warnings` 全绿；
  - 新增单测：外部插件安装/覆盖后，无需重启即可同时生效于 `ToolAdapter` 查询与 `EgressTransport` 转发。

### Phase 2：彻底打通 Ingress 运行时（`AgentId` 开放化 + 声明式挂载闭环）
- **目标**：让 `examples/plugins/ingress-qoder/manifest.json` 这类纯声明式外部 Agent 插件导入后立即可用。
- **涉及文件与关键符号**：
  - `src-tauri/src/domain/pools.rs`（`TargetAgentId` → `pub struct AgentId(String)`）
  - `src-tauri/src/storage/pools.rs`（验证 `stash_aad` 字节等价性，号池命名改为查 `global_plugin_display_name`）
  - `src-tauri/src/plugins/declarative.rs`（`DeclarativeIngressPlugin` 实现 `IngressPlugin`，补齐 Stash/Unwire/Clear/Diff/TOML/`operations`）
  - `src-tauri/src/plugins/ingress/mod.rs`、`src-tauri/src/agent_wiring/mod.rs`、`src-tauri/src/commands/pools.rs`、`src-tauri/src/gateway/mod.rs`（去掉固定枚举遍历，改读 `PluginRegistry` 与 `IngressProfile.quirks`）
  - `src-tauri/src/lib.rs`、`src-tauri/src/commands/plugins.rs`（加载/安装/卸载外部 Ingress 插件并绑定 `unwire` 保护）
  - `src/types/pool.ts`、`src/context/usePoolPrototypeStore.tsx`、`src/pages/dashboard/AgentBindingsView.tsx`（动态渲染后端下发的 Agent 列表）
- **验收门禁**：
  - `cd src-tauri && cargo test && cargo clippy -- -D warnings`；
  - `npx tsc --noEmit && npm test && npm run build`；
  - 端到端集成测试：在临时目录导入 `examples/plugins/ingress-qoder/manifest.json`，完整跑通 `detect → apply_wiring (含 stash) → check_drift → unbind_and_restore → remove_external_plugin_cmd` 全流程，且存量 6 个内置 Agent 密文 Stash 回归测试全绿。

### Phase 3：补齐外部 Egress 全链路闭环
- **目标**：外部 `SubprocessPluginHost` 具备账号导入/查额/签到/冷切、模型发现、Token 刷新回写、Daemon 进程池与真实能力探针。
- **涉及文件与关键符号**：
  - `src-tauri/src/plugins/subprocess.rs`（实现 `ToolAdapter`、`ModelDiscoverer`，落地 `Daemon` 进程池与 `abort` 帧透传，回传 `auth_refreshed`）
  - `src-tauri/src/storage/model_discovery.rs`（接入 `global_model_discoverer`）
  - `src-tauri/src/gateway/mod.rs`（收到外部插件 `auth_patch` 后经单飞刷新锁落盘 `qwitch.db`）
  - `src-tauri/src/commands/plugins.rs`（`probe_egress_capabilities_cmd` 改为发送真实极轻探针请求并写入 `plugin_capability_probes`）
- **验收门禁**：
  - `cd src-tauri && cargo test && cargo clippy -- -D warnings`；
  - 新增单测/集成测试覆盖：外部子进程 `auth_refreshed` 落盘、`discover_models` 入库、`Daemon` 空闲回收与真实探针失败降级覆写。

### Phase 4：内置上下游模块内聚与内核瘦身
- **目标**：按「一厂商一目录」拆解巨石文件，消灭内核对内置 ID 的 `match` 硬编码。
- **涉及文件与关键符号**：
  - 新建 `src-tauri/src/providers/<vendor>/`（收口 `adapter/<vendor>.rs` + `gateway` 私有协议 + `model_discovery` 解析器 + `domain/pools.rs` 模型表 + `platform/mod.rs` 路径 specs）
  - 拆分 `src-tauri/src/agent_wiring/mod.rs` 至 `src-tauri/src/plugins/ingress/`
  - 解除 `commands/plugins.rs` 禁用内置 Egress 的限制，补齐只读账号归档与定时任务豁免保护
- **验收门禁**：
  - 全量 `cargo test`（含 `wiremock` 7 态矩阵）与 `cargo clippy -- -D warnings` 全绿；
  - `gateway/mod.rs`、`agent_wiring/mod.rs`、`domain/pools.rs` 内不存在针对具体内置厂商/Agent 的 `match tool_id` 业务分发。

### Phase 5：前端彻底去硬编码 + 独立插件仓落地
- **目标**：前端零改动支持任意上下游新插件，独立仓 `qwitch-plugins` 可独立构建、校验与分发。
- **涉及文件与关键符号**：
  - `src-tauri/src/commands/plugins.rs`、`src-tauri/src/plugins/installer.rs`（扩展 `PluginItemDto` 品牌与图标下发、`minQwitchVersion` semver 校验）
  - `src/domain/toolRegistry.ts`、`src/pages/dashboard/agentToolRail.ts`、`src/components/AgentBrandIcon.tsx`、`src/components/ToolBrandIcon.tsx`、`src/components/plugins/PluginCenterCard.tsx`
- **验收门禁**：
  - `npx tsc --noEmit && npm test && npm run build` 与 `cd src-tauri && cargo test` 全绿；
  - 独立验证：仅通过导入 `qwitch-plugins` 产出的 `.json` / `.zip`，在未重新编译 Qwitch 的前提下完成新 Agent 接入与新订阅推理全流程。

---

## 5. 不可妥协的红线与风险防控矩阵

| 风险类别 | 核心不变量（红线） | 落地防护与验证措施 |
| --- | --- | --- |
| **存量数据兼容** | 升级后用户已有 `qwitch.db` 加密账号与 `agent_stashes` 必须 100% 可解密还原 | `AgentId` 保持 `#[serde(transparent)]`，`stash_aad` 与 `credential_aad` 格式零字节变动；强制保留旧密文解密回归测试 |
| **凭据安全边界** | 零明文凭据落盘；外部插件不可自建持久化 auth 文件 | 所有凭据仅存 `qwitch.db`，运行期按需解密内存注入；`auth_refreshed` 强制经 Rust 单飞锁写回；日志统一经过 `redact_secrets` |
| **供应链与沙箱** | 防止恶意插件越权读写、路径穿越与篡改执行 | ZIP 严格防 Zip Slip / Symlink / Zip Bomb（≤500 文件 / ≤32 MiB）；目录 SHA-256 钉扎 + 短 TTL 缓存；`declarativeWiring` 仅允许受控路径 anchor（拒绝对齐外部符号链接）；子进程 `env_clear()` 白名单；外部图标禁传未净化 SVG；安装/覆盖必弹系统原生 `rfd` 确认框 |
| **热路径性能** | 网关高频请求不能被写锁或全量磁盘哈希阻塞 | 沿用 `sync_global_registry_snapshot` 读快照模式；子进程完整性校验保留 TTL 缓存；`Daemon` 池限制最大并发进程数与空闲超时回收 |
| **启停与卸载安全** | 不允许静默破坏用户客户端配置或误删付费/签到账号 | 卸载或停用处于 `bound` / `drifted` 状态的 Ingress 插件前，强制先执行 `unbind_and_restore`；卸载或停用 Egress 插件默认保留加密账号为只读归档 |
| **DSL 防膨胀红线** | 声明式 JSON 引擎绝不演变为图灵完备脚本语言 | 若某个新 Agent 需要条件循环、跨多文件复杂数组重组或自定义加密计算，直接归入 Layer 1 `SubprocessIngressPlugin` 或内置原生模块，不污染 `declarative.rs` |
| **质量门禁** | 每个 Phase 结束必须全量绿灯方可进入下一阶段 | 后端：`cd src-tauri && cargo test && cargo clippy -- -D warnings`<br>前端：`npx tsc --noEmit && npm test && npm run build` |

---

## 6. 立即行动建议

建议立即以 **Phase 1（统一注册表底座）+ Phase 2（Ingress 运行时闭环）** 作为首个落地里程碑：
- 这两阶段不触碰 2 万余行的内置厂商协议与桌面适配细节，风险高度可控；
- 完成后即可立刻解决**“新增下游 Agent 必须改主仓发版”**与**“外部出口插件无法接管账号生命周期”**两个最痛的日常维护问题，为后续 Phase 3–5 铺平道路。
