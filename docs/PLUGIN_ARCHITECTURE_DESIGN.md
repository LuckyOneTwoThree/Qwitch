# Qwitch 双端插件化与入口/出口自动适配架构设计方案

> **状态**：现行 · 外部插件协议的唯一权威源（最后核对 2026-12-24）
> **关联文档**：[架构与基线设计](ARCHITECTURE.md) · [号池网关与 Agent 指向架构设计](POOL_GATEWAY_DESIGN.md) · [内置适配器规范](ADAPTER_SPEC.md)

---

## 1. 设计动机摘要

出口侧曾只做了「半截插件化」：外部子进程插件只覆盖账号生命周期（导入、查额、每日签到、桌面冷切），真正承接流量的推理分发、模型目录探测与模型映射仍是按 `tool_id` 手写 `match`；入口侧则完全写死在 `enum TargetAgentId` 里。结果是每新增一个订阅出口或 Agent 入口，都要同时改网关、调度器、领域模型与前端，改错一处就是全线降级。

现状的 Agent 标识分两层：内置 Agent 的封闭枚举仍是 `TargetAgentId`（保留穷尽匹配，清单以 `TargetAgentId::all` 为准），注册表 / 命令 / 存储 / 网关边界统一使用开放 `AgentId`，两者定义与互转见 `src-tauri/src/domain/agent_id.rs`。

内核因此只保留三件不可外包的东西：**注册表**（内置与外部平权、可热启停）、**星型 IR 总线**（三协议双向转换 + 约束自动整形）、**号池与加密凭据库**（`qwitch.db` 单一凭据源、按账号单飞刷新）。其余全部下沉为插件：

- **Ingress 插件**声明「客户端要什么」：线协议、硬性需求、可选特性与客户端怪癖；
- **Egress 插件**声明「上游能给什么」：线协议、能力供给与上游约束；
- 两者能否配对，由内核按「入口需求 × IR 桥接能力 × 出口供给」三跳推导，**不维护 N × M 手写适配矩阵**，因此新增一侧不需要改另一侧。

这条边界也解释了为什么不把 Magpie/OpenCode 的 npm 生态直接塞进内核（见 2.2）：`node_modules` 的体积会击穿内容哈希钉扎，且 npm 插件只能「拦 fetch」，覆盖不了本机账号文件读取、桌面端冷切与入口挂载。

v0.8.0 基线的逐条痛点审计、量化体量与 Phase 分期排期已完成使命，作为历史证据归档在 [插件化深度解耦与独立维护优化方案（V2）](archive/PLUGIN_DECOUPLING_OPTIMIZATION_PLAN_V2.md)；**不得据其施工**，现状一律以本文所列代码为准。

---

## 2. 总体架构与核心边界（Kernel vs Ingress Plugin vs Egress Plugin）

参考 Magpie 的入口/出口解耦思想，同时守住 Qwitch 的本地安全与轻量定位，主仓收口为**「薄内核 + 星型 IR 总线 + 双端统一插件」**：

```text
┌────────────────────────────────────────────────────────────────────────────┐
│  Ingress Plugins（入口 / Agent 接入插件）                                   │
│  • 内置：以 plugins/ingress/mod.rs 的 create_builtin_ingress_plugins() 为准 │
│  • 外部扩展：纯声明式 manifest（零代码）或受控子进程（复杂客户端）           │
└──────────────────────────┬─────────────────────────────────────────────────┘
                           │ 声明 IngressProfile（协议/硬性需求/可选特性/怪癖）
                           ▼
┌────────────────────────────────────────────────────────────────────────────┐
│                       Qwitch Core Kernel（Rust 稳定内核）                   │
│  1. PluginRegistry (Arc<RwLock<...>>) — 内置/外部平权、热启停、SHA-256 验签│
│  2. CompatibilityEngine — 三跳自动判定（Ingress → IR Bridge → Egress）     │
│  3. Star IR Bus (gateway/ir.rs) — 三协议全双向互转 + 约束自动整形           │
│  4. Pool Scheduler & Vault — qwitch.db 单一凭据源、单飞刷新、探针结果缓存  │
└──────────────────────────┬─────────────────────────────────────────────────┘
                           │ 声明 EgressProfile（协议/能力供给/上游约束）
                           ▼
┌────────────────────────────────────────────────────────────────────────────┐
│  Egress Plugins（出口 / 订阅与上游插件）                                    │
│  • 内置：以 providers/mod.rs 的 ALL 为准（每个厂商一个自包含目录）           │
│  • 用户级声明式 API 资产（api_<slug>，存 SQLite api_providers 热同步）      │
│  • 外部扩展：社区订阅插件、单文件打包的 OpenCode 薄包装插件                  │
└────────────────────────────────────────────────────────────────────────────┘
```

- **内置入口插件清单**以 `src-tauri/src/plugins/ingress/mod.rs` 的 `create_builtin_ingress_plugins()` 为准，当前注册 `claude_code`、`claude_desktop`、`codex_desktop`、`dsh`、`hermes`、`minimax_code`、`mimo`、`opencode`、`zcode`。
- **内置出口厂商清单与顺序**以 `src-tauri/src/providers/mod.rs` 的 `ALL` 为准；每个厂商一个自包含目录 `src-tauri/src/providers/<tool_id>/`，对外示例插件在 `qwitch-plugins/`。

### 2.1 不可妥协的 4 条内核铁律
1. **内置与外部平权**：内置出口（`providers/mod.rs::ALL`）、用户级声明式 API 出口（`api_<slug>`）与内置入口（`create_builtin_ingress_plugins()`）全部统一受 `PluginRegistry` 管理，共用同一套 `PluginManifest` 与 Trait 契约。
2. **热生效注册表**：`AppState` 持有可变的插件注册表，增删/启停/覆盖插件及变更 `api_providers` 无需重启应用；每次写操作后发布全局不可变快照（`src-tauri/src/plugins/snapshot.rs`），网关与调度器零锁读取最新快照（API 厂商由「API 资产」页独立管理，不与插件中心混淆）。
3. **零明文凭据落盘**：严禁外部插件自建明文 auth 文件；所有凭据由 Rust 内核从 AES-256-GCM 加密的 `qwitch.db` 按需解密后通过内存通道单次注入，刷新后的新 Token 通过 `auth_refreshed` 事件回传 Rust 单飞落盘。
4. **安全基线继承**：所有可执行子进程插件强制走目录 SHA-256 哈希钉扎（每次调用实时校验目录哈希，不缓存）、原生系统弹窗一次性信任票据、受控解释器白名单与环境变量白名单。

### 2.2 三层插件运行时策略（为什么不把 Magpie/OpenCode npm 宿主耦合进内核）
OpenCode/Magpie 的 npm 插件生态仅解决「获取 Token + 拦截 `fetch` 发推理请求」，无法覆盖 Qwitch 的本机导入、查额、每日防风控签到、桌面端冷切与 `IngressProfile`/`EgressProfile` 声明；且 `node_modules` 动辄数千文件会击穿 SHA-256 哈希钉扎的文件数与字节数上限（阈值见 `src-tauri/src/plugins/installer.rs` 的 `MAX_PLUGIN_*` 常量）。因此 Qwitch 内核只认**一套统一插件契约**，按复杂度分三层运行：

| 层级 | 插件形态 | 适用场景 | 核心优势 |
| --- | --- | --- | --- |
| **Layer 0：纯声明式** | 零代码 `manifest.json`（`transport: "declarative"`） | • **多数简单入口**：仅需修改 JSON/JSONC 配置的 Agent（当前声明式挂载仅支持 `json` / `jsonc`，TOML/YAML 未实现；外部插件形态示例：Qoder、Cursor 等；内置入口如 OpenCode、MiMo、ZCode 由 Rust 内置插件实现，不走外部插件通道）<br>• **标准协议出口**：兼容 OpenAI / Anthropic / Responses 的 API Key 或中转站 | 零外部运行时、零安全风险、Rust 原生执行、维护成本最低 |
| **Layer 1：受控子进程** | NDJSON 流式 RPC + SHA-256 钉扎（`transport: "subprocess"`） | • **私有协议出口**：需特殊签名、Cookie、加密头、查额/签到/冷切的订阅（外部插件形态示例：Codex 订阅、豆包、Trae、Qoder 等；内置实现由 `providers/<tool_id>/` 提供，不走外部插件通道）<br>• **复杂入口**：需镜像目录或双开隔离（如 Claude Desktop 3p） | 语言无关（Python/Node/Bun/单文件二进制）、单插件包内聚账号与推理全闭环、支持 `daemon` 空闲回收池 |
| **Layer 2：生态薄包装**（可选，不进内核） | 用 `bun build` / `esbuild` 打包成单文件的 Layer 1 插件 | 快速复用现成 `@magpie-community/opencode-*-auth` 社区插件 | 无 `node_modules` 污染、外壳套一层极薄的 Qwitch NDJSON 适配器并补齐 `egressProfile`，对内核完全透明 |

---

## 3. 最终裁定的两项关键协议决策

### 3.1 决策 A：外部插件导入与卸载协议（支持目录 + `.zip` 压缩包 + 单文件 `.json`）

**落地状态**：已落地。实现见 `src-tauri/src/plugins/installer.rs`（三轨导入、staging 与安全校验）、`src-tauri/src/commands/plugins.rs`（原生确认与信任票据）、`src-tauri/src/plugins/registry.rs`（注册与启用状态）。

主仓已内置 `zip`（deflate）与 `rfd`（文件选择），**无需新增第三方依赖**即可直接落地三轨导入（依赖版本以 `src-tauri/Cargo.toml` 为准）：
- **目录导入**：直接选择已解压的插件目录（适合开发者本地调试）。
- **`.zip` 压缩包导入**：面向普通用户分发可执行（Layer 1）或带图标资源的插件包。
- **单文件 `.json` 导入**：面向纯声明式（Layer 0）插件，用户导入一个 `*.json` 即可自动包装生成 `<data_dir>/plugins/<id>/manifest.json`。

#### `.zip` 导入的强制安全防线
1. **Zip Slip 防护**：严格使用 `entry.enclosed_name()` 解析相对路径，拒绝一切绝对路径、`..` 父目录穿越、控制字符与非法文件名。
2. **拒绝符号链接**：检查 ZIP 条目的 Unix permission mode，凡包含 symlink 一律中止并报错拒绝。
3. **Zip Bomb 配额限制**：与 `adapter_content_hash` 的安全上限对齐——解压文件数、解压总字节数、目录层级深度、单文件大小均设上限，阈值以 `src-tauri/src/plugins/installer.rs` 的 `MAX_PLUGIN_FILES` / `MAX_PLUGIN_TOTAL_BYTES` / `MAX_PLUGIN_SINGLE_FILE_BYTES` / `MAX_PLUGIN_DEPTH` 为准；流式读取边解压边计数，超限立即中止并清理临时目录。
4. **智能单层根目录剥离**：自动兼容「直接打包 `manifest.json` 在根目录」与「外层套了一层 `<folder>/manifest.json`」（如 GitHub Release 自动打包）的两种压缩包结构；若既无根目录 `manifest.json` 也无唯一子目录 `manifest.json`，则明确报错。
5. **Staging 原子落盘与信任确认**：先解压至隔离临时目录 `<data_dir>/plugins/.staging-<uuid>/` → 完整校验 `manifest.json` Schema、入口命令合法性并计算目录 SHA-256 → 弹出系统原生确认框向用户展示插件 ID、名称、能力声明与 SHA-256 指纹（若覆盖内置插件则追加醒目警告）→ 用户确认签发一次性信任票据后，再原子重命名移入 `<data_dir>/plugins/<id>/`。
6. **卸载依赖检查与账号保护**：
   - 若卸载的**入口插件**当前仍处于 `bound` / `drifted` 状态，卸载前强制先执行 `unwire`（按 Stash 无损还原客户端配置）再删除插件目录。
   - 若卸载的**出口插件**在 `qwitch.db` 中仍有关联账号，**默认保留加密账号为只读归档**（防止用户误删插件导致辛苦导入的账号凭据丢失），同时在确认弹窗提供可选勾选「同步清理关联账号与号池成员」。
   - 启动时自动兼容扫描旧目录 `<data_dir>/adapters/` 并提示/平滑迁移至 `<data_dir>/plugins/`。

### 3.2 决策 B：默认内置插件的生命周期（逻辑停用/隐藏 + 外部同 ID 热覆盖 + 一键恢复内置）

**落地状态**：已落地。实现见 `src-tauri/src/plugins/registry.rs`（外部同 ID 热覆盖与恢复内置）、`src-tauri/src/commands/plugins.rs`（启停、覆盖快照与卸载还原）、`src-tauri/src/storage/plugins.rs`（`plugin_states` 持久化）。

- **为什么不对默认插件做物理文件删除**：内置默认插件的代码逻辑编译在 Qwitch 主二进制内，若将默认插件强行拆成磁盘外部脚本，不仅会破坏 macOS 应用签名公证、引发 Windows 杀软对释放脚本的误报，还会导致主版本升级时难以同步内置修复。
- **统一的插件管理体验**：
  1. **逻辑停用 / 隐藏**：用户在「插件中心」关闭任意默认插件后，状态写入 SQLite `plugin_states (enabled = false)`。停用后该插件从账号导入、侧边栏、号池候选、Agent 绑定列表及网关路由中**彻底隐藏/摘除**，体验上与卸载完全一致，且可随时一键重新启用。
  2. **外部同 ID 热覆盖（解除死锁）**：允许用户导入与内置插件同 ID 的外部插件（例如某厂商月底改了签名协议，用户无需等 Qwitch 发版，直接导入社区热修复 `.zip` 覆盖官方内置实现）；导入时触发**二次原生弹窗警告**，明确提示「正在覆盖内置官方插件」并展示 SHA-256 指纹。历史内置 ID 的使用规则以 `src-tauri/src/adapter/mod.rs` 的 `RESERVED_ADAPTER_IDS` 与安装器校验为准；仓库内 `qwitch-plugins/scripts/validate-manifests.mjs` 同步校验保留 ID（内置入口 ID、内置厂商历史别名、`api_*` / `custom_api_key` 保留前缀与归一化令牌冲突），与 Rust 安装器口径一致。
  3. **一键恢复内置**：删除或停用覆盖用的外部插件后，系统自动回退恢复为官方内置插件，零残留。
  4. **停用前保护**：停用已挂载/绑定的内置入口插件前，引导先执行还原（unwire）客户端配置；停用出口插件时保留已有账号数据但暂停其参与号池调度与探测。

---

## 4. 统一插件契约与通信协议

### 4.1 统一 `PluginManifest` Schema（`<data_dir>/plugins/<plugin_id>/manifest.json`）

manifest 的 schema 版本只有一个真相源：`src-tauri/src/plugins/mod.rs` 的 `MANIFEST_SCHEMA_VERSION`（安装器在落盘前比对，见 `src-tauri/src/plugins/installer.rs`）。下例中的 `schemaVersion` 必须等于该常量，本文不写具体数值。

```jsonc
{
  "schemaVersion": <MANIFEST_SCHEMA_VERSION>,
  "id": "codex_sub_demo",                // 全局唯一，^[a-z0-9][a-z0-9_-]{0,63}$；示例避开内置 codex_sub
  "name": "Codex 订阅",
  "version": "1.0.0",
  "kind": "egress",                      // "egress" | "ingress" | "hybrid"
  "transport": "subprocess",             // 外部插件只能是 "declarative" | "subprocess"；"builtin" 仅内置
  "platforms": ["macos", "windows"],     // 空数组表示全平台
  "brand": {
    "shortTagline": "OpenAI Codex 订阅",
    "icon": "assets/icon.png",           // 外部插件支持插件内相对路径、data:image/ 或 https://（<=256KB）；内置插件可用 /icons/ 键
    "accentColor": "#10a37f"
  },
  "entry": {                             // 仅 transport == "subprocess" 必填
    "command": "bun",                    // 见下方入口命令规则
    "args": ["dist/plugin.bundle.js"],
    "mode": "daemon",                    // "oneshot"（短进程）| "daemon"（空闲回收池）
    "timeoutMs": 30000
  },
  "egressProfile": { /* 见 4.2 */ },
  "ingressProfile": { /* 见 4.3 */ }
}
```

`entry.command` 的合法性由 `src-tauri/src/adapter/external.rs` 的 `is_valid_entry_command` 判定：绝对路径与文件形态的相对路径必须落在插件目录内，裸命令名仅允许受控解释器白名单（`ALLOWED_BARE_INTERPRETERS`），系统壳（`sh` / `bash` / `cmd` 等）一律拒绝。`entry.args` 同样由 `is_valid_entry_args` 校验：不得含控制字符或 `..` 越界路径，裸解释器的脚本参数（`deno run` 时为第二个参数）必须是插件目录内脚本（以 `-` 开头或远程/包协议 URL 直接拒绝）；`qwitch-plugins/scripts/validate-manifests.mjs` 额外禁止内联执行参数（`-c` / `-e` / `--eval` / `-p` / `--print` / `--command`）。

### 4.2 `EgressProfile`（出口能力与约束契约）

```jsonc
{
  "wireProtocols": ["openai_responses"], // 上游支持的线协议（按优先级排序；运行时优先选择与入口协议相同的协议直通，否则取列表首个）
  "authMethods": ["local_import", "token_paste"], // 外部插件仅支持 local_import / token_paste；webview_oauth 仅内置厂商可用，外部插件声明会被安装器拒绝（ERR_PLUGIN_AUTH_METHOD_UNSUPPORTED）
  "accountCapabilities": {
    "supportsQuotaQuery": true,
    "supportsDailyClaim": false,
    "supportsClientSwitch": false,
    "claimRequiresClientSwitch": false,
    "supportsMultiInstance": false,
    "concurrentWithDesktopClient": true, // 取代 gateway/scheduler.rs 的硬编码豁免列表
    "tokenSwitch": "never",              // "never" | "always" | "requires_session_snapshot"
    "localSnapshotTokenFiles": []         // 允许从本机快照回吸的凭据文件名
  },
  "provides": {
    "streaming": true,
    "tools": true,
    "toolChoice": true,
    "vision": true,
    "thinking": true,
    "encryptedReasoning": true,          // 同源协议可透传加密推理块
    "jsonSchema": true,
    "countTokens": false,
    "compact": true                      // 如 /v1/responses/compact
  },
  "constraints": {
    "mustStream": true,                  // 非流式请求需由网关强制开流后聚合
    "requiresInstructions": true,         // 缺省 system 时由网关补默认 instructions
    "disallowStore": true,                // 强制注入 store: false
    "stripTemperatureOnReasoning": true,  // 推理模型自动剥离 temperature
    "systemPromptPolicy": "standard",     // "standard" | "sanitize_agent_openers"（如 WorkBuddy）
    "upstreamBuffersResponse": false      // 私有 SSE 上游关闭逐帧转换时只能读全量再转换
  },
  "declarativeHttp": {                   // 仅 transport == "declarative" 生效
    "baseUrl": "https://api.example.com",
    "authScheme": "bearer",              // "bearer" | "x_api_key"
    "modelsPath": "/v1/models",
    "extraHeaders": {}
  },
  "defaultModels": []                    // 可选兜底模型 ID 列表（Vec<String>，不是 vendor_wire_id 映射）
}
```

字段全集与默认值以 `src-tauri/src/plugins/manifest.rs` 的结构体定义为准；内置厂商的实例见 `src-tauri/src/providers/<tool_id>/manifest.rs`。

### 4.3 `IngressProfile`（入口需求与声明式挂载契约）

```jsonc
{
  "wireProtocols": ["openai_chat"],      // 客户端发往 Qwitch 网关的协议
  "requires": {                          // 硬性依赖（缺一项即判 ❌ 不兼容）
    "streaming": true,
    "tools": true,
    "vision": false,
    "thinking": false
  },
  "optional": {                          // 增强特性（缺失时判 ⚠️ 降级可用并提示）
    "vision": true,
    "thinking": true,
    "toolChoice": true,
    "countTokens": false,
    "compact": false
  },
  "quirks": {
    "supportsCustomBaseUrl": true,       // false 表示该客户端本身无法接入网关
    "modelIdPolicy": "scoped",           // "scoped" | "anthropic_whitelist_alias"（Claude 伪装）
    "requiresWs426Fallback": false,      // Codex Desktop 专有
    "supportsOwnAuthPassthrough": false  // Codex Desktop 自有登录透传
  },
  "declarativeWiring": {                 // 仅 transport == "declarative" 生效
    "detect": {
      "macosConfigPaths": ["~/.qoder/config.json"],
      "windowsConfigPaths": ["%USERPROFILE%\\.qoder\\config.json"],
      "macosProcessPatterns": ["/Applications/Qoder.app/"],
      "windowsExeNames": ["Qoder.exe"]
    },
    "patch": {
      "format": "json",                  // "json" | "jsonc"（当前仅支持这两种；toml/yaml 未实现）
      "targetFileIndex": 0,
      "setKeys": {
        "providers.qwitch.baseURL": "{{baseUrl}}/v1",
        "providers.qwitch.apiKey": "{{gatewayToken}}",
        "providers.qwitch.models": "{{modelsMap}}"
      },
      "driftAssertContains": ["qwitch", ":{{port}}"]
    }
  }
}
```

### 4.4 子进程 NDJSON 流式 RPC 协议

**协议版本与 manifest schema 版本是两件事**：manifest 的 `schemaVersion` 以 `MANIFEST_SCHEMA_VERSION` 为准；RPC 的方法集、帧格式与超时属于执行协议，唯一真相源是 `src-tauri/src/plugins/subprocess.rs`，本文只说明语义。

子进程 RPC 的方法集与参数由 `src-tauri/src/plugins/subprocess.rs` 唯一决定，下表仅列当前存在的方法与参数语义。

**账号生命周期方法**（下面这组 `account.*` 名称属于 v2 子进程插件协议，由 `plugins/subprocess.rs` 调用）：
（旧 v1 外部适配器桥 `src-tauri/src/adapter/external.rs` —— 即旧 `adapters/` 目录的外部适配器 —— 仍沿用 v1 方法名 `import_local` / `parse_manual_token` / `inspect_quota` / `claim_daily` / `apply_session`；该桥未实现 `refresh_credential` / `backup_session` / `restore_session` / `detect_local_active_uid`，这些能力沿用 trait 默认实现。两套协议并存，新插件请按 v2 的 `account.*` 实现。）

| 方法 | 传入 | 说明 |
| --- | --- | --- |
| `account.importLocal` | `{ host }` | 从本机客户端读取凭据，返回 `CredentialEnvelope` |
| `account.parseToken` | `{ rawInput }` | 解析手工令牌，返回 `CredentialEnvelope` |
| `account.inspectQuota` | `{ credential }` | 查询额度，返回额度快照 |
| `account.claimDaily` | `{ credential, idempotencyKey, precheck? }` | 每日签到 / 领取 |
| `account.fetchProfile` | `{ credential }` | 拉取账号资料，返回 `{ name, email }` |
| `account.applySession` | `{ credential, host }` | 写回客户端会话 |
| `account.backupSession` | `{ host }` | 备份客户端会话 |
| `account.restoreSession` | `{ host, backup }` | 恢复客户端会话 |
| `account.refresh` | `{ credential, force }` | 刷新凭据，返回新 `CredentialEnvelope` 或 `null` |

> 现状说明：v2 子进程插件的 `detect_local_active_uid` / `detect_local_logged_out` 目前恒返回 `None`（同步上下文无法发起子进程 RPC，见 `src-tauri/src/plugins/subprocess.rs`），因此外部插件账号不会显示「本机使用中」；v1 桥同样未实现该钩子。

**网关推理、模型发现与中止**：

| 方法 | 方向 | 说明 |
| --- | --- | --- |
| `discover_models` | Rust → Plugin | 传入 `{ credential }`，返回 `UpstreamModelOption[]`（含 `vendorWireId` 与可选模型级能力覆写） |
| `invoke_stream` | Rust → Plugin | 传入 `{ requestId, credential, protocol, wireModel, body, stream }`；插件按行流式回传：`{ event: "head", status, headers }` → 多个 `{ event: "chunk", dataBase64 }` → 可选 `{ event: "auth_refreshed", authPatch }` → `{ event: "done" }` 或 `{ event: "error", code, message }` |
| `abort` | Rust → Plugin | 传入 `{ requestId }`，客户端断开或首字节前超时立即中止上游请求，避免浪费额度 |

**用量与缓存口径**：上游返回的 `usage` 载荷由内核统一解析（`gateway/ir.rs`）。当插件/厂商的上游不统计提示缓存时，可在 `usage` 中携带 `magpie_cache_unknown: true`（与 magpie 同名同义）；内核将其记为 `cache_unknown`，从缓存命中率分母中剔除，而不是显示成 0% 命中。内置厂商的同类能力由 `providers/mod.rs` 的 `Provider.counts_no_cache` 声明。

**复杂入口（Ingress）的实现方式**：当前子进程 RPC 不提供 `ingress_detect` / `ingress_wire` / `ingress_check_drift` / `ingress_unwire` 这类入口方法（旧文档曾列出，实际不存在）；内置入口插件通过 `IngressPlugin` trait 在 Rust 侧实现，外部入口插件目前仅支持声明式 `declarativeWiring`。`hybrid` 外部插件同时声明 `egressProfile` 与 `ingressProfile`，其入口侧同样只支持声明式 `declarativeWiring`（`transport: declarative`）；`subprocess` 的入口侧在安装期会被明确拒绝，不会静默降级。需要新增入口类 RPC 时须同步更新本节与 `subprocess.rs`。

**凭据对象的命名风格**：manifest 顶层字段是 camelCase；而 RPC 往返的 `CredentialEnvelope` / `CredentialPayload` 采用 snake_case（`tool_id`、`access_token`、`refresh_token`、`expires_at`、`extra`、`cookies`、`user_agent`、`files`），由 `domain/mod.rs` 的 serde 定义决定。插件实现 `account.*` 方法时须按 snake_case 返回凭据对象（`auth_refreshed` 事件里的 `authPatch` 除外，它用 camelCase 字段名）。

---

## 5. 入口 × 出口自动适配与兼容性判定引擎（`CompatibilityEngine`）

不维护 `N × M` 手工适配矩阵，而是由 Rust 内核 `src-tauri/src/plugins/compat.rs` 基于**「入口需求 × 内核 IR 桥接能力 × 出口供给与约束」**三跳自动推导。

### 5.1 核心数据结构

```rust
pub enum CompatibilityLevel {
    Compatible,   // 🟢 完全兼容（原生直通或无损翻译）
    Degraded,     // 🟡 降级可用（列出具体降级项与影响）
    Incompatible, // 🔴 不兼容（列出阻断原因与修复建议）
}

pub enum TransportMode {
    Passthrough,          // 同协议直通
    IncrementalTranslate, // 跨协议增量流式翻译
    BufferedTranslate,    // 跨协议全量缓冲翻译（如带 tools）
    Unsupported,          // 无可用桥接路径
}

pub enum ProbeStatus {
    Unverified,
    Verified,
    ProbeFailed,
}

pub struct CompatibilityIssue {
    pub severity: IssueSeverity, // Blocker | Warning | AutoShaped
    pub code: String,            // 稳定码，如 "NO_PROTOCOL_BRIDGE", "MISSING_TOOLS", "BUFFERED_TEXT_STREAM"
    pub title: String,           // 词典未命中时的回落原文（中文）
    pub detail: String,
    pub suggestion: Option<String>,
    pub params: Option<BTreeMap<String, String>>, // 语言无关渲染参数（如协议 wire slug）
}

pub struct CompatibilityReport {
    pub level: CompatibilityLevel,
    pub selected_ingress_protocol: Option<WireProtocolKind>,
    pub selected_egress_protocol: Option<WireProtocolKind>,
    pub transport_mode: TransportMode,
    pub auto_shapers: Vec<String>,
    pub issues: Vec<CompatibilityIssue>,
    pub probe_status: ProbeStatus,
}
```

**诊断文案走词典，不走后端。** `code` 是唯一稳定契约：前端 `src/domain/compatIssue.ts` 按 `compat.issue.<code>.{title,detail,suggestion}` 查词典渲染，未登记的 code（未来新增、或外部插件自造）回落后端原文，绝不显示裸键。需要带入动态值的 code 不许把值拼进中文串，而是放进 `params`（语言无关 slug），由前端换成当前语种词汇——`NO_PROTOCOL_BRIDGE` 的入口/出口协议即此范式。`src/domain/compatIssue.test.ts` 直接读 Rust 源码里的 code 清单，校验每个 code 都有三语 title/detail。

### 5.2 内核 `BridgeMatrix`（协议转换能力表）

内核已补齐三协议全双向 IR（`src-tauri/src/gateway/ir.rs`），因此 `BridgeMatrix::default_kernel()` 只区分两种情况，不再存在「某方向缺失」：

- **同协议**：`Passthrough`，原生直通、始终增量。
- **任意跨协议**：`IncrementalTranslate`；工具调用一律末尾整块给出，推理签名剥离。文本能否逐块下发由运行时开关决定（见下面的 `RuntimeStreamingProfile`），不在此处判定。

### 5.3 自动判定算法（Step 0 探针覆写 + Step 1–3）
1. **Step 1：协议桥接寻路**：在 `ingress.wireProtocols × egress.wireProtocols` 中寻找最优路径（`直通 > 跨协议增量流式 > 跨协议缓冲`）。若 `ingress.quirks.supportsCustomBaseUrl == false`，直接返回 `Incompatible(CLIENT_NO_CUSTOM_ENDPOINT)`；若无合法桥接路径，返回 `Incompatible(NO_PROTOCOL_BRIDGE)`。
2. **Step 2：硬性能力求交**：核对 `ingress.requires`（`streaming`、`tools`、`vision`、`thinking`）。若出口 `provides` 为 `false` 且内核无法模拟（如 `tools` 无法凭空模拟，而 `streaming: false` 可由内核聚合模拟），追加 `Blocker` → `Incompatible`：`MISSING_TOOLS` / `MISSING_VISION` / `MISSING_THINKING`；`streaming: false` 且出口 `must_stream` 为 `Blocker(CONTRADICTORY_STREAMING)`，否则为 `Warning(SYNTHESIZED_STREAMING)`。
3. **Step 3：软降级与约束自动整形（Auto-Shaping）**：
   - 跨协议文本未增量下发（如 Responses 上游 + 非 Responses 客户端，或 Responses 跨协议增量流式关闭）→ `Warning(BUFFERED_TEXT_STREAM)`；
   - 跨协议带 `tools` → `AutoShaped(CROSS_PROTOCOL_TOOL_BLOCKED)`（工具调用末尾整块给出，正文仍逐块流出）；
   - 跨协议推理 → `AutoShaped(REASONING_SIGNATURE_STRIPPED)`；
   - `optional` 特性缺失（`vision` / `thinking` / `compact`）→ `AutoShaped(OPTIONAL_VISION_UNSUPPORTED / OPTIONAL_THINKING_UNSUPPORTED / OPTIONAL_COMPACT_UNSUPPORTED)`；
   - 出口上游为读全量再转换且私有上游逐帧转换关闭 → `AutoShaped(UPSTREAM_BUFFERS_RESPONSE)`；
   - 探针检测到系统提示词易触发上游风控 → `Warning(SYSTEM_PROMPT_BLOCKED_BY_UPSTREAM)`；
   - 命中内核已实现的 `constraints`（`mustStream`、`requiresInstructions`、`disallowStore`、`stripTemperatureOnReasoning`、`systemPromptPolicy`）与入口 `quirks.modelIdPolicy == "anthropic_whitelist_alias"` → 记录为 `AutoShaped`（`AUTO_SHAPE_*`），不影响绿灯。
4. **Step 0：运行时能力探针覆写（Active Preflight Probe，先于协议寻路执行）**：
   - `ProbeCapabilities` 中 `streaming` / `tools` 实测为 `false` 会**降权**静态声明中的 `provides` 并记 `ProbeFailed`；`vision == false` 同样降权 `provides.vision`；`systemPromptOk == false` 记 `ProbeFailed`；全空表示「未能得出结论」，保持 `Unverified`，不因「没有 false」就误判为绿灯。
   - 探针结果的存取与覆盖语义见 `src-tauri/src/plugins/compat.rs` 与 `src-tauri/src/storage/plugins.rs`；探针的生产链路是否启用、何时失效，一律以代码为准。

### 5.4 端到端走查：`Codex 订阅（Egress） × Qoder（Ingress）`
1. **协议路径**：示例插件 `qoder_ingress` 讲 `openai_chat`，`codex_sub_demo` 讲 `openai_responses`（内置 `codex_sub` 同协议），自动命中跨协议翻译路径（`IR → OpenaiResponses` 编码与 Responses SSE 反向翻译均由 `src-tauri/src/gateway/ir.rs` 提供）。
2. **刚需校验**：`qoder_ingress` 要求 `tools: true` + `streaming: true`，`codex_sub_demo` 均满足（探针实测通过后标为 `Verified`）。
3. **自动整形**：内核根据 `codex_sub_demo.constraints` 自动把 `system` 转为 `instructions`、强制 `store: false`、补齐 `stream: true`，并将 Responses SSE 转回 OpenAI Chat SSE。
4. **体验提示**：图片是否可透传由 `provides.vision` 与入口 `requires.vision` 求交决定；不满足时给 🟡 提示，而非静默丢图。全程无需任何手工适配表。

### 5.5 运行期调度器与 UI 联动
- **调度器过滤**：`src-tauri/src/gateway/scheduler.rs` 的 `RequestFeatures { has_tools, has_images, stream, incoming_protocol }` 传入候选选择；`collect_for_model` 当前用 `has_tools` / `has_images` 跳过不满足硬性特征的成员并记录 `RoutingAttemptOutcome::SkippedIncompatible`，`stream` 与 `incoming_protocol` 用于上游协议选择与自动整形。
- **UI 提示规范**：
  - 号池挂载到 Agent 时，按模型展示 🟢 **完全兼容** / 🟡 **降级可用** / 🔴 **不兼容** 徽章；不兼容模型默认灰显不可选，Hover/点击展示具体原因与修复建议（高级/调试模式下允许强制勾选）。
  - 路由观测（Routing Trace）清晰展示 `SkippedIncompatible` 原因与自动整形记录。

---

## 6. 代码解耦地图与 SQLite 增量 Schema

### 6.1 各关注点的代码落点

| 关注点 | 落点 |
| --- | --- |
| 插件注册表、热启停、同 ID 覆盖 | `src-tauri/src/plugins/registry.rs` |
| 插件注册表全局不可变快照 | `src-tauri/src/plugins/snapshot.rs` |
| manifest 结构与 schema 版本 | `src-tauri/src/plugins/manifest.rs`、`src-tauri/src/plugins/mod.rs` |
| 导入与安全校验（Zip Slip / Zip Bomb / 符号链接 / 哈希钉扎） | `src-tauri/src/plugins/installer.rs` |
| 子进程宿主（`discover_models` / `invoke_stream` / `abort`） | `src-tauri/src/plugins/subprocess.rs` |
| 声明式入口/出口 | `src-tauri/src/plugins/declarative.rs` |
| 内置入口插件 | `src-tauri/src/plugins/ingress/`，清单见 `create_builtin_ingress_plugins()` |
| 内置出口厂商 | `src-tauri/src/providers/<tool_id>/`，清单见 `providers/mod.rs::ALL` |
| 模型探测编排与厂商 discoverer | `src-tauri/src/providers/probe.rs`、`src-tauri/src/providers/<tool_id>/discoverer.rs` |
| 保留适配器 ID 清单 | `src-tauri/src/adapter/mod.rs` 的 `RESERVED_ADAPTER_IDS` |
| 兼容判定与桥接矩阵 | `src-tauri/src/plugins/compat.rs` |
| 三协议 IR 编解码与 `IrPart::Image` | `src-tauri/src/gateway/ir.rs` |
| 模型 ID 的作用域前缀解析 | `src-tauri/src/domain/pools.rs` 的 `split_scoped_model_id`（按已注册出口 ID 集合判定） |
| 路由候选过滤与 `SkippedIncompatible` | `src-tauri/src/gateway/scheduler.rs` |

### 6.2 新增 SQLite 表（向后兼容，不改动现有表结构）

表与索引的完整定义以 `src-tauri/src/storage/mod.rs` 为准，下面只保留语义说明：

```sql
-- 1. 插件生命周期与启停/覆盖状态表（覆盖内置默认插件与外部插件）
--    plugin_states：kind（egress | ingress | hybrid）、source（builtin | external）、
--    enabled、pinned_hash（外部插件目录 SHA-256）、overrides_builtin、时间戳等。
-- 2. 运行时能力探针缓存表
--    plugin_capability_probes：以 (egress_plugin_id, model_id) 为主键，
--    存实测 streaming / tools / system_prompt / vision 结果与 verified_at、error_summary。
```

读写接口见 `src-tauri/src/storage/plugins.rs`。
