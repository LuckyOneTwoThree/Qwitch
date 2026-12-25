# Qwitch 项目基线与架构设计文档

> 本文档为 **Qwitch** 项目的顶层技术与产品基线，用于对齐项目定位、核心边界、系统架构、安全规范、扩展协议及分期路线图。

---

## 1. 项目定义与核心边界

### 1.1 项目定位
**Qwitch** 是一款基于 [Tauri v2](https://v2.tauri.app/)（Rust + TypeScript）构建的**开源、本地优先（Local-First）桌面端 AI 工具多账号会话与额度管理应用**。

### 1.2 解决的核心问题
1. **状态切换成本高**：主流 AI 桌面客户端（Trae、WorkBuddy、Qoder 等）同一时刻通常仅维护单账号本地会话，多账号切换需频繁登出重登或手动备份目录。
2. **额度分散与黑盒化**：各平台免费额度、每日签到积分与重置周期割裂，缺乏统一的水位监控与手动领取入口。
3. **脚本工具门槛高且不安全**：命令行脚本缺乏直观 UI、往往明文保存凭据，且容易因高频轮询触发平台风控。

### 1.3 明确的非目标（Non-Goals）
* **不做云端同步服务**：不架设任何中心化后端，不上传任何用户凭据或使用记录。
* **不做无人值守高频挂机**：不提供激进的后台自动抢跑或高并发刷接口能力，所有敏感动作均由用户手动触发（Human-in-the-Loop）。后台自动刷新与自动签到**默认关闭**，需用户显式开启（自动签到开启需二次确认）；定时刷新仅在主窗口可见时执行。
* **不默认篡改设备指纹**：常规切号与领取严禁修改系统机器码或硬件指纹，避免触发平台反欺诈封号机制。
* **不内置闭源第三方依赖**：所有核心逻辑可编译、可审计。

---

## 2. 首发平台与系统约束（macOS + Windows）

### 2.1 存储路径规范
为避开 macOS TCC（Transparency, Consent, and Control）对后台/托盘进程访问 `~/Documents`、`~/Desktop`、`~/Downloads` 的权限拦截，应用的本地数据必须存入系统标准应用数据目录。应用使用 `qwitch` 作为内部目录名（并自动兼容迁移旧版 `quiver` 目录）：

* **macOS**：`~/Library/Application Support/qwitch/`
* **Windows**：`%APPDATA%\qwitch\`

### 2.2 跨平台抽象层（`PlatformHost`）
Rust 后端通过统一的平台宿主接口屏蔽操作系统差异：
* **应用探测**：自动扫描默认安装路径（macOS `.app` Bundle / Windows 注册表与常见安装目录），并允许用户在设置中手动覆盖路径。
* **进程生命周期管理**：支持检测目标客户端是否运行、发送优雅退出信号（macOS `SIGTERM` / AppleEvents，Windows 进程关闭与超时兜底）、等待文件锁释放后再写入会话并重新拉起客户端。
* **编码与路径安全**：统一处理 Windows Unicode 用户名路径与长路径问题。

---

## 3. 总体四层架构

```text
+-------------------------------------------------------------------+
| 1. UI 交互层 (TypeScript + React + Tailwind CSS)                  |
|    - 主窗口 Dashboard (账号池管理 / 额度水位 / 日志 / 设置)       |
|    - 系统托盘 Popover / 菜单 (高频快捷切号 / 一键查额与领取)      |
+-------------------------------------------------------------------+
                                  | Tauri IPC (Typed Commands / Events)
+-------------------------------------------------------------------+
| 2. 核心调度与防风控层 (Rust Core Engine)                          |
|    - 账号状态机 (Active / Expired / RateLimited / RiskPaused)     |
|    - 防风控调度器 (单队列串行 + 随机抖动延迟 + 幂等前置校验)      |
|    - 客户端冷切换协调器 (运行检测 -> 确认 -> 停进程 -> 写态 -> 重启)|
+-------------------------------------------------------------------+
                                  | Unified Adapter Contract (JSON Schema)
+---------------------------------+---------------------------------+
| 3a. 内置订阅适配器 (Rust Native)| 3b. API 资产与外部插件扩展         |
|     - Trae CN / WorkBuddy       |     - 多厂商 API 资产 (api_<slug>) |
|     - Qoder CN / MiniMax CN     |     - 声明式 JSON / NDJSON RPC     |
|     - LobsterAI / 豆包 / 码道    |       (入口 & 出口双端统一插件底座)|
+---------------------------------+---------------------------------+
                                  |
+-------------------------------------------------------------------+
| 4. 存储与平台基础设施层 (Storage & Platform Host)                 |
|    - OS Keychain (macOS Keychain / Windows Credential Manager)    |
|    - 本地加密 SQLite (账号元数据 / 额度快照 / 脱敏操作日志)       |
|    - PlatformHost (macOS / Windows 文件、进程与钥匙串原语)        |
+-------------------------------------------------------------------+
```

---

### 3.1 代码落位（2026-12-12 对齐）

四层架构在仓库里的对应位置：

| 层 | 目录 | 说明 |
|---|---|---|
| 1 UI 交互层 | `src/pages/`、`src/components/`、`src/context/poolStore/` | 分区按需加载（设置 / API 资产 / Agent 接线 / 路由观测为独立 chunk），保活分区用 `memo` 隔离父层重渲；号池状态按职责拆到 `poolStore/`，消费方通过切片 Context hook 只订阅自身字段 |
| 2 核心调度层 | `src-tauri/src/scheduler/`、`gateway/`、`agent_wiring/`、`commands/` | 三协议 IR 转换、锁模与水位调度、客户端冷切换事务 |
| 3a 内置厂商 | `src-tauri/src/providers/<tool_id>/` | 每个厂商一个自包含包：`adapter.rs`（采集与切号）、`discoverer.rs`（模型发现）、`egress.rs`（出口能力）、`manifest.rs`（插件清单）、`paths.rs`（本机路径）、`protocol.rs`（私有协议，按需）、`edition.rs`（版本变体，按需） |
| 3b 插件底座 | `src-tauri/src/plugins/` | `registry.rs`（单一快照发布）、`declarative.rs` + `manifest.rs`（声明式 v2）、`installer.rs`（导入/卸载）、`ingress/`（`paths.rs` 统一内置入口的客户端配置路径与三级回退）与 `egress/`、`permissions.rs`、`order.rs` |
| 4 存储与平台 | `src-tauri/src/storage/`、`platform/` | 加密 SQLite（`storage/mod.rs` 建表）、钥匙串、平台原语 |

`providers/mod.rs::ALL` 是厂商注册顺序的唯一真相（完整清单以该数组为准），同时决定界面展示顺序与插件 manifest 汇总顺序；`adapter/` 只保留跨厂商共性（trait、外部适配器桥、安全存储），不再承载单个厂商实现。

Agent 标识分两层：内置 Agent 的封闭枚举 `TargetAgentId`（保留穷尽匹配，清单以 `TargetAgentId::all` 为准）与开放边界类型 `AgentId`（注册表 / 命令 / 存储 / 网关使用），两者定义与互转见 `src-tauri/src/domain/agent_id.rs`。

### 3.2 路由方案取代 Agent 专属池

旧模型是「每个 Agent 一份专属号池」（1:1）。现模型是**共享路由方案**：方案就是 `account_pools` 表中的一条记录，包含成员顺位（`pool_members`）、模型策略（`pool_model_policies`）与调度策略（`PoolStrategy`）；多个 Agent 通过 `agent_bindings` 指向同一方案。升级时旧专属池按配置内容自动合并为方案。

因此本文档及历史文档中出现的「Agent 专属池」「账号调度页」均指已被**方案工作区**取代的旧形态，不要再按 1:1 心智模型修改代码。

### 3.3 测试与门禁落位

- 前端门禁与文档/协议样本审计统一走 `npm run verify`（含 `npm run audit:fixtures`）；Rust 门禁走 `npm run verify:rust`（fmt / clippy / `cargo test --all-targets`）。
- 厂商协议样本库与 CI 回放位于 `src-tauri/tests/fixtures/sse/` 与 `src-tauri/tests/fixtures/protocol/`，录制、脱敏与 golden 更新流程见 [PROTOCOL_FIXTURES.md](PROTOCOL_FIXTURES.md)；真机探针保持 `#[ignore]`，不进入 CI。
- 新增门禁或发版流程时，同步更新本文件、`AGENTS.md` 与对应 CI workflow。

---

## 4. 适配器能力模型与外部扩展预留

### 4.1 统一适配器能力（`ToolAdapter`）
每个工具适配器不必强行实现所有功能，而是通过**能力声明（Capabilities）**向核心层注册自己支持的操作：

* `auth_methods`：支持的登录态导入方式（`webview_oauth` / `local_import` / `token_paste`）。
* `supports_quota_query`：是否支持查询剩余额度、套餐等级与重置时间。
* `supports_daily_claim`：是否支持每日签到/积分领取（如 WorkBuddy 成长中心、Qoder CN 每日 Credits）。
* `supports_client_switch`：是否支持本地桌面端一键冷切换（以及后续是否支持 `--user-data-dir` 多开隔离）。

### 4.2 内置厂商包与外部扩展插件

内置厂商不再按「第几期内置哪几个」列举，清单与顺序以 `src-tauri/src/providers/mod.rs` 的 `ALL` 为准。每个厂商是一个自包含包 `src-tauri/src/providers/<tool_id>/`，内含 `adapter.rs`（采集、查额、领取、切号）、`discoverer.rs`（实时模型目录）、`egress.rs`（出口能力）、`manifest.rs`（插件清单）、`paths.rs`（本机路径与安装探测）；核心模块只通过这张表查表，不再按厂商 ID 做业务分发。

外部扩展不写进 `providers/`，而是独立插件目录 `<data_dir>/plugins/<plugin_id>/`：`manifest.json` 声明插件 ID、方向（入口 / 出口 / 混合）、支持平台、能力清单、可执行入口与超时策略。manifest 的 schema 版本只有一个常量来源：`src-tauri/src/plugins/mod.rs` 的 `MANIFEST_SCHEMA_VERSION`。通信协议、信任模型与目录布局以 [PLUGIN_ARCHITECTURE_DESIGN.md](PLUGIN_ARCHITECTURE_DESIGN.md) 为唯一权威源，本文不重复。

Adapter 的输入输出结构体从第一天起就采用**纯 JSON 可序列化 Schema**，目的是让同一套能力既能由 Rust 内置实现，也能由外部子进程实现，避免以后搬迁实现时重写数据结构。

---

## 5. 防风控与安全基线

### 5.1 每日领取防风控四原则
1. **幂等先查后领**：执行领取前必须先调用状态查询接口，确认处于“未领取”状态才发出领取请求，避免重复发包。
2. **串行错峰执行**：一键触发“全部领取”时，按工具/账号队列**严格串行**，相邻请求之间注入随机抖动延迟（默认 `1500ms - 3500ms`，后端强制下限 500ms）。同一工具出现风控/限流错误即熔断该工具剩余账号；批量任务重入直接拒绝。
3. **错误即刻熔断**：遇到 `401`（凭据失效）、`403`（权限/风控拒绝）或验证码挑战时，立即将对应账号置为 `Expired` 或 `RiskPaused`，中止后续动作并提示人工处理，绝不循环重试。
4. **会话特征保真**：请求头与凭据格式尽量贴合本机官方客户端原生特征，不伪造异常并发或批量探测接口。

### 5.2 本地数据安全规范
* **主密钥托管**：应用首次初始化时生成随机加密主密钥，存入系统原生钥匙串（macOS Keychain / Windows Credential Manager）。
* **凭据加密存储**：所有 Token、Cookie、加密信封快照均加密后存入本地 SQLite；内存中使用完毕后及时清理，日志输出强制脱敏（UID 仅保留前后缀，严禁打印完整 Token）。
* **加密导出备份**：已实现 `.qwitch-backup` v1 导出 / 导入（`src-tauri/src/storage/backup.rs`、`src-tauri/src/commands/backup.rs`）：PBKDF2-HMAC-SHA256（600,000 次迭代）+ AES-256-GCM（Header JSON 作为 AAD）+ Deflate 压缩，不导出明文凭据。

---

## 6. UI/UX 与交互基线

### 6.1 视觉与体验原则
* **极简克制**：采用现代桌面端卡片式布局，自适应系统浅色/深色模式，信息层级清晰（工具 -> 账号 -> 额度水位 -> 状态胶囊）。
* **状态明确**：账号状态（`AccountStatus`）区分 `active` / `expired` / `risk_paused` / `disabled`；领取状态（`ClaimStatus`）区分 `unknown` / `available` / `claimed` / `unsupported`，两者不混用。

### 6.2 双端协同交互
* **系统托盘（高频场景）**：
  * 左键点击呼出轻量 Popover 面板，按工具展示当前本机活跃账号与剩余额度进度条。
  * 支持直接点击目标账号触发**一键切号**，或点击**一键领取**，操作结果通过应用内分级 Toast 轻提示反馈（主窗口与托盘均挂载）。
  * 托盘窗口（`index.html?view=tray`）只加载托盘链路：主界面 `Dashboard` 在 `src/App.tsx` 里按需加载（`React.lazy`），**不得静态引入**，否则托盘每次呼出都要解析整套主界面依赖图。
* **主窗口 Dashboard（管理场景）**：
  * 账号增删改、分组备注、三轨导入引导（本机导入 / WebView 登录 / Token 粘贴）。
  * 切换桌面端前的**安全确认弹窗**（提醒用户保存 IDE 中未保存的工作内容）。
  * 本地操作记录与诊断视图（查看失败原因、客户端路径检测状态）。

---

## 7. 演进里程碑

逐版本的交付记录属于历史事实，统一记在 [CHANGELOG.md](../CHANGELOG.md)，本文只保留阶段目标（不写版本号与日期）：

1. **核心闭环**：双平台工程骨架、钥匙串主密钥 + 本地加密 SQLite、本机导入 / Token 粘贴、查额与防风控串行领取、桌面端一键冷切换，主窗口与托盘可用。
2. **号池与网关**：账号池演进为「路由方案」（成员顺位 + 模型策略 + 调度策略），锁模的两层调度、三协议 IR 转换、Agent 挂载的 Stash / Drift / 无损还原。
3. **双端插件化**：厂商实现收口进 `providers/<tool_id>/`，Agent 接入收口进 `plugins/ingress/`，外部扩展走声明式 manifest 或钉扎子进程，配套权限、排序与兼容性评估。
4. **API 资产与可观测**：`api_*` 厂商资产与同厂商多 Key 池、网关用量日聚合与路由观测、加密备份与迁移冻结保护。
