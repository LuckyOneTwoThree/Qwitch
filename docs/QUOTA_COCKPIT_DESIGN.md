# Qwitch 额度常驻感知与网关驾驶舱：需求与技术设计

> **文档状态**：现行（M1 与 M2 已实现，2026-12-21）
> **基线代码版本**：`v0.14.0`（最后核对 2026-12-24；`SCHEMA_VERSION` 见 `src-tauri/src/storage/mod.rs`，`tauri v2`）
> **关联文档**：`docs/POOL_GATEWAY_DESIGN.md`、`docs/ARCHITECTURE.md`、`docs/UI_SYSTEM.md`、`docs/I18N_GUIDE.md`

---

## 1. 产品定位、硬约束与已拍板边界

### 1.1 一句话定位
不用打开主窗口，余光知道额度够不够、瓶颈在哪、几点恢复，并能就地一步处置：切调度、停异常、回切恢复。**悬浮胶囊不是纯额度显示器，而是网关的驾驶舱。**

### 1.2 产品判断
- **留存与日常曝光，而非获客差异化**：同类工具（Token Monitor、Claude Usage Tracker 等）已验证余光感知是重度用户的真实刚需；Qwitch 的核心差异化仍在多账号管理、事务切号、三协议网关与本地优先信任设计。
- **改变的具体决策**：开重任务前选账号/模型；额度将尽时手动切号、换模型或等恢复；Agent 异常失控消耗时立即叫停。
- **形态克制**：重度用户高频使用、轻度用户几乎不看 → 常驻悬浮形态**默认关闭、主动开启、一键隐藏**；只放「余光感知 + 一步处置」，阅读详情、复杂配置、长流程确认（含桌面端冷切）一律回主窗口。

### 1.3 四条不可突破的硬约束
1. **数据新鲜度与克制（零默认轮询）**
   - 保持「查额手动、自动化默认关闭」（`AppSettingsDto.auto_refresh_on_startup = false`、`auto_refresh_interval_minutes = 0`）的产品底线不变。
   - 常驻表面只展示已有缓存（`quota_snapshots`）并标注数据时间戳（`fetched_at`），绝不为常驻显示开启默认后台轮询。
   - 低频自动刷新只能由用户主动开启，且必须明示频率与上游风控风险。
   - 「网关流量顺带刷新」严格收口为两级边界（详见 §4.5）：异常/429 即时感知 + 仅针对刚服务流量的单个账号做强节流被动查额。
2. **瓶颈口径（单出口真实数字）**
   - 以当前活跃路由计划（`AccountPool`）为上下文，报计划内下一个最先耗尽的出口；无活跃计划时退化为最近恢复 / 最快到期账号。
   - **绝不跨工具聚合百分比**，只报单一出口的真实数字。
   - 多周期桶账号（如 5h 窗 + 周窗）取最紧迫活跃桶作为瓶颈并标明窗口名；无总量余额型账号（`QuotaBucket.has_total == false`，如 LobsterAI 跨池积分）跳过百分比阈值，仅当 `remaining <= 0.0` 时判为 `critical`。
3. **严守同模型锁（不静默换模型）**
   - 所有快捷切换动作只在**同模型可用出口**之间进行。
   - 无同模型可用备用出口时仅做提示，绝不提供静默降级或跨模型快捷键。
4. **纯手动触发与配置隔离**
   - 切换、暂停、回切全部由用户手动点击触发，绝不自动执行。
   - 桌面端事务切号（冷切）不进通知或胶囊，一律回主窗口确认。
   - 快捷切换作用于网关运行期 `ManualRouteOverride` 层，**不改写** SQLite 中用户配置好的 `pool_members.priority`。

### 1.4 已拍板的四项关键边界（2026-12-21 确认）
1. **悬浮胶囊确认纳入交付**：不是「仅视反馈决定」，而是明确规划为 M2 核心交付物；从 M1 起按两阶段共享同一套 `gateway_cockpit` 后端引擎设计，避免返工。
2. **托盘边界**：现有 `src/pages/TrayPopover.tsx`（`384×500` 双 Tab 轻面板）保持不动；约束落点是**系统状态栏图标本身保持干净**（至多状态色角标，不在系统状态栏常驻铺额度文字/面板，也不往 `TrayPopover` 塞实时活动流、快捷切路由或熔断控件）。
3. **恢复回切提示纳入 M1**：当被手动切走的原账号冷却结束或配额重置时，M1 就在通知层给出一次「切回原账号」手动提示，与 `consume-first` 形成完整闭环；M2 悬浮胶囊复用同一状态机。
4. **一键暂停异常 Agent 同步中止在途 SSE 流**：点击暂停后，不仅拦截该 Agent 的后续新请求，同时主动取消该 Agent 当前正在飞的在途流式连接，彻底叫停单次长上下文失控消耗。

---

## 2. 表面职责划分

| 表面 | 职责定位 | 允许承载 | 明确禁止 |
| :--- | :--- | :--- | :--- |
| **系统状态栏 / 托盘** | 控制入口 | 干净图标、至多状态色角标；点击弹出的现有 `TrayPopover` 保持原状 | 系统状态栏常驻额度文字/面板；向托盘塞实时活动流、快捷切路由或熔断控件 |
| **系统通知** | 独立触达与轻处置（M1） | 低额度/恢复回切通知（含账号、剩余量/窗口、恢复时间、数据时间戳）+ 1 步切换入口 | 同周期重复轰炸；桌面端冷切；复杂配置 |
| **悬浮胶囊** | 独立可选网关驾驶舱（M2） | 默认关闭、主动开启、可拖动、贴边收起、会议共享一键隐藏/防截屏；余光感知 + 一步处置 | 默认开启；接入/配置/插件管理；费用热力图；桌面端冷切 |
| **进驻形态** | 编辑器 / CLI 嵌入（M3） | Claude Code `statusLine` 先行；OpenCode 插件待官方 API 稳定 | 在上游 API 未稳定前提前耦合 |

---

## 3. 功能清单与明确不做

### 3.1 感知能力
1. **瓶颈状态**（M1 后端 + 通知，M2 胶囊常驻）：计划健康色 + 下一个先耗尽出口（账号 / 剩余量与窗口 / 恢复时间）+ 数据时间戳。
2. **当前出口实时活动**（M1 后端追踪，M2 胶囊展示）：哪个 Agent 在跑、走哪个出口与模型、有无请求在飞（网关独有视角）。
3. **展开层总览**（M2 胶囊展开态）：各账号迷你额度条、到期 / 可领积分提示（点击拉起主窗口对应页面手动领取）。

### 3.2 一步处置能力
4. **快捷切换账号调度**（M1 通知/轻处置条，M2 胶囊）：同模型可用出口列表，点选即写入运行期 Override，即时回显新瓶颈，支持一键切回。
5. **一键暂停 / 熔断异常 Agent**（M1 后端与基础命令，M2 胶囊直接入口）：暂停异常 Agent 的网关 token 并中止其在途 SSE 流，不改动客户端本地配置文件、不触发配置漂移，支持一键恢复。
6. **恢复回切提示**（M1 通知闭环，M2 胶囊置顶提示）：瓶颈账号恢复（冷却结束或配额重置）后提示并支持一键切回。
7. **上游故障处置**（M1 连续失败计数，M2 胶囊红态动作）：出口连续失败变红，给出切备用出口按钮，与快捷切换共用动作面。

### 3.3 后置项（依赖其他大件先立项）
- 出站密钥拦截的确认表面（依赖出站密钥扫描/拦截本身先立项）。
- 隐私路由状态指示（依赖隐私路由先存在）。
- Claude Code `statusLine`、OpenCode GUI 插件（M3，OpenCode 需等 API 稳定并核验 slot 与本地状态读取）。

### 3.4 明确不做（永久 Out-of-Scope 红线）
- 默认后台自动轮询；
- 额度面板塞进系统状态栏 / 托盘；
- 跨账号 / 跨工具聚合百分比；
- 消耗速率预测（Burn-rate）；
- 今日费用统计 / 热力图进胶囊；
- 续费提醒占常驻表面；
- 接入 / 配置 / 插件管理 / 桌面端冷切进胶囊；
- 吉祥物与玩具化玩法。

---

## 4. 后端共享底座设计（`gateway_cockpit`）

M1 与 M2 共享 Rust 侧单一真相源模块，实现位于 `src-tauri/src/gateway/cockpit.rs`（挂载在 `GatewayRuntime` 之上，对外由 `src-tauri/src/commands/cockpit.rs` 暴露 IPC）。

### 4.1 核心数据模型补齐
`src-tauri/src/domain/pools.rs` 中的 `PoolMember` 额度相关字段为 `quota_percent`、`quota_text`、`quota_sort_value`、`cooldown_until_ms`（其余成员字段见该文件）；`QuotaSnapshot` / `QuotaBucket`（`src-tauri/src/domain/mod.rs`）已具备 `fetched_at`、`reset_at`、`has_total`。

`cockpit` 投影计算直接联合读取 `AccountPool`、`AccountSummary.latest_quota` 与 `GatewayRuntime` 运行态，生成单一结构 `CockpitSnapshot`（通过 `cockpit://snapshot` 事件按 `200ms` 防抖推送；**仅在胶囊/抽屉/主窗口任一可见时广播**，避免无消费者空转）：

- `health_level`: `"ok" | "warn" | "critical" | "error" | "idle"`
- `gateway_running: bool`、`gateway_port: u16`
- `connected_agents`: `Vec<ConnectedAgentSummary>`（`agent_id`、`agent_name`、`status`、`paused`、`in_flight_count`、`mounted_pool_ids`、`active_pool_id`、`active_pool_name`、`active_model_id`、`active_account_id`、`active_account_label`、`active_tool_id`、`active_quota_text`、`active_remaining_percent`、`active_has_total`、`last_active_ms`、`last_output_tps`、`last_ttft_ms`、`client_running`、`bottleneck`）
- `selected_pool_id: Option<String>`、`selected_agent_id: Option<String>`
- `available_plans`: `Vec<CockpitPlanOption>`（`pool_id`、`pool_name`、`enabled`、`has_in_flight`、`last_traffic_ms`）
- `bottleneck`: `Option<BottleneckSummary>`
  - `pool_id` / `pool_name` / `model_id`（有活跃计划时填充）
  - `account_id` / `tool_id` / `account_label`
  - `bucket_key` / `bucket_label`（多桶时标明窗口）
  - `has_total: bool`、`remaining_percent: Option<u8>`、`quota_text: String`
  - `reset_at: Option<String>`、`fetched_at: Option<String>`
  - `consecutive_failures: u32`、`cooldown_until_ms: Option<i64>`
  - `same_model_alternatives: Vec<QuickSwitchCandidate>`（仅同模型可用出口，受启用/未过期/未冷却/能力兼容过滤）
- `active_overrides`: `Vec<ManualRouteOverrideDto>`（`pool_id`、`model_id`、`pinned_account_id`、`pinned_account_label`、`pinned_tool_id`、`previous_account_id`、`previous_account_label`、`pinned_at_ms`、`previous_reset_at_at_switch`、`previous_recovered`、`recovery_reason`、`effective`）
- `in_flight_requests`: `Vec<InFlightRequestSummary>`（`request_id`、`agent_id`、`agent_name`、`pool_id`、`model`、`account_id`、`account_label`、`tool_id`、`started_at_ms`）
- `paused_agents`: `Vec<String>`
- `mini_accounts`: `Vec<MiniAccountItem>`（`account_id`、`tool_id`、`label`、`status`、`has_total`、`remaining_percent`、`quota_text`、`reset_at`、`fetched_at`、`claim_status`、`pool_ids`）
- `active_alerts`: `Vec<CockpitAlertDto>`（`id`、`kind`、`dedup_key`、`pool_id`、`pool_name`、`model_id`、`account_id`、`tool_id`、`account_label`、`bucket_label`、`remaining_percent`、`quota_text`、`reset_at`、`fetched_at`、`recommended_account_id`、`recommended_account_label`、`previous_account_id`、`previous_account_label`、`recovery_reason`、`created_at_ms`）
- `generated_at_ms: i64`

### 4.2 瓶颈计算口径（`BottleneckEngine`）
1. **上下文选择**：多活跃计划时按以下优先级自动选中：① 用户显式 `selected_pool_id`（若同时聚焦 Agent，则校验该计划仍在其挂载列表）→ ② 正在飞请求的计划 → ③ 最近 5 分钟内有流量且已绑定 Agent 的计划 → ④ 健康最急且达到 `warn` 及以上的已绑定计划 → ⑤ 首个已绑定 Agent 的启用计划；展开态驾驶舱允许用户手动切换当前观察的计划；若无活跃计划，退化为所有 `Active` 账号中按健康等级、`reset_at` 最早、剩余比例更低依次比较选出的单一出口。
2. **多桶账号收敛**：对单账号 `latest_quota.buckets` 遍历：
   - 对 `has_total == true && total > 0.0` 的桶，计算剩余比例 `remaining / total`；取剩余比例最低者（并列时取 `reset_at` 最早者）。
   - 若所有桶均为 `has_total == false`（余额型），不参与百分比阈值判定，仅当 `remaining <= 0.0` 时判为 `critical`（无低余额绝对值配置）。
3. **跨工具严禁聚合**：展示与告警始终绑定到单个 `(account_id, bucket_key)`，绝不对多个账号或多个工具的剩余百分比求平均或求和。
4. **故障红态优先**：若某出口连续真实上游失败次数达到 `CONSECUTIVE_FAILURE_ERROR_THRESHOLD`（常量，不可配置；仅统计 5xx / 网络 / 超时 / 鉴权 / 上游中断，排除客户端 `400`、用户暂停拒绝与下游断连；任一成功请求即清零，且 15 分钟无新失败自动衰减）健康色判为 `error`；处于冷却态判为 `critical`（连续失败阈值优先）；在快捷切换区置顶故障提示与同模型备用出口。

### 4.3 运行期快捷切换与一键切回（`ManualRouteOverride`）
- **数据结构**：挂在 `GatewayInner` 中：
  `manual_overrides: HashMap<(String, String), ManualRouteOverride>`，键为 `(pool_id, canonical_model_id)`，值包含 `pinned_account_id`、`previous_account_id`、`pinned_at_ms`、`previous_reset_at_at_switch: Option<String>`、`previous_bucket_key: Option<String>`、`previous_remaining_percent: Option<u8>`、`previous_recovered: bool`、`recovery_reason: Option<String>`。
- **调度接入点**：`src-tauri/src/gateway/scheduler.rs` 的 `select_candidates_for_request_with_override` 接收 `manual_override_account_id: Option<&str>`（既有 `select_candidates_for_request_with_context` 保留兼容）：
  - 仅在 `collect_for_model` 已完成全部硬过滤（`enabled`、未过期、未冷却、同模型、作用域 `tool_id` 锁、插件启用、工具能力兼容、`skip_active_client_account`）之后的 `candidates` 中查找 `pinned_account_id`；命中则移至首位，**优先级高于 `session_affinity` 与 `PoolStrategy`**。
  - 若 `pinned_account_id` 自身失效（冷却/过期/被禁用），自动退回常规候选排序并在 `ManualRouteOverrideDto` 标记 `effective: false`，绝不造成死锁或跨模型降级。
- **一键切回与会话亲和联动**：移除 `(pool_id, model_id)` 对应的 `ManualRouteOverride`，并**同步清理该 `(pool_id, model_id)` 下的 `session_affinity` 缓存条目与该计划的 recovery 预警**（防止粘性会话继续打向备用账号）；由于 Override 位于内存 `GatewayInner`，无需调用 `invalidate_routing_snapshot()`；原 SQLite `pool_members.priority` 始终未被修改。账号被删除时，`GatewayRuntime::forget_account` 同步回收悬空 Override 及其定时器、连续失败计数、被动刷新时间戳、`active_alerts`、`session_affinity` 与 `recent_agent_activity`。
- **恢复检测（零轮询）**：当满足以下任一条件时，标记 `previous_recovered = true` 并触发一次「恢复回切提示」：
  - `previous_account_id` 处于冷却态时，仅针对该 Override 挂载一个 `tokio::time::sleep` 一次性定时任务（零轮询）；到点且账号仍为 `active` 时标记 `recovery_reason = "cooldown_ended"`；若冷却被后续 429 延长，定时器循环顺延而不提前宣告恢复；
  - `previous_account_id` 手动刷新后的 `QuotaSnapshot` 中，原瓶颈桶（`previous_bucket_key`）的 `reset_at` 发生变化，或切走时确实偏低（`previous_remaining_percent <= threshold`）且刷新后剩余比例 `>= threshold + 15`，标记 `recovery_reason = "quota_reset"`；
  - 若原账号因被切走而未再产生流量，到达 `previous_reset_at_at_switch + 30s`（等待上限 7 天）时由一次性定时器发出零请求的轻提示（`recovery_reason = "window_elapsed"`：「配额窗口应已重置，点击刷新并切回」），绝不静默发后台查额请求。

### 4.4 一键暂停 / 熔断异常 Agent 与在途流中止（`AgentCircuitBreaker`）
- **内存态熔断表**：在 `GatewayInner` 增加 `paused_agents: HashSet<String>`，完全独立于 `plugin_states` 与本地客户端配置文件（暂停/恢复**不写任何本地配置文件，不触发配置漂移**；仅本次运行有效，重启应用后自动清空，UI 须明示）。
- **入口拦截点**：在 `src-tauri/src/gateway/http_ingress.rs` 完成 `agent_id_from_token` 鉴权与插件启用校验后立即检查 `paused_agents.contains(&caller_agent_id)`；命中则直接返回 **`HTTP 403 Forbidden`**（避免主流 Coding Agent 对 `429` 执行自动指数退避重试），并按入站协议返回对应标准错误 JSON 形态（Anthropic `/v1/messages` 返回 `{"type":"error","error":{"type":"permission_error","message":...}}`，其余返回 OpenAI 风格 `{"error":{"message":...,"type":"agent_paused_by_user","code":"agent_paused_by_user"}}`），同时记录轻量 `Failed` 观测流水（`ERR_GATEWAY_AGENT_PAUSED`）。
- **全生命周期在途请求取消**：
  - `GatewayRuntime.inner.in_flight` 为每条已鉴权的网关请求创建一条 `InFlightEntry`，内含 `tokio::sync::watch::Sender<bool>`（复用现有 `tokio` 的 `sync` feature，无需新增 crate），并通过 `InFlightGuard` 的 RAII Drop 保证连接结束/panic 时必然注销并触发防抖快照广播。
  - 暂停 `agent_id` 时，遍历该 `agent_id` 下的所有在途条目发送 `cancel_tx.send(true)`：
    - 等待首字节（`send_upstream_stream`）、重试循环、缓冲调用与 Codex 直通阶段在外层 `tokio::select!` 立即取消并 drop 上游 future（同时触发外部插件 `DaemonCall::drop` 发送 `abort`）；
    - 流式转发阶段把 `cancel_rx` 传入 `relay_*` 函数（经 `drive_sse_relay` 驱动），在读取 `resp.chunk()` 的 `tokio::select!` 中优雅中止，并走 `record_stream_routing_trace` 落盘 `Failed` 与**已消耗的 token / TTFT**，绝不丢弃失控请求的用量证据。
- **一键恢复**：从 `paused_agents` 移除 `agent_id` 即可恢复放行。

### 4.5 网关流量顺带刷新（两级边界）
在 `http_ingress.rs` 收到上游响应后触发，绝不阻塞下游首字节（TTFB）与流式透传：
1. **异常 / 耗尽即时感知**：上游返回明确额度耗尽错误或 429 时，立即写入冷却/耗尽标记并通知 `QuotaWatchNotifier` 评估提醒。
2. **单账号强节流被动查额**：仅在用户已开启 `quota_alert_enabled || capsule_enabled` 时激活；若该账号刚刚成功服务了一次网关请求、账号状态为 `Active`、且距离上次 `fetched_at` 与上次被动刷新均超过冷却窗（默认 `10 分钟`，常量可调），在后台 `tokio::spawn` 仅对**这一个账号**执行一次 `inspect_quota`；严格遵守现有 `AntiRiskScheduler` 并发门禁（`scheduler.try_acquire_tool_guard`）、`backup_rwlock.try_read()`（避免阻塞备份导入写锁）与 `refresh_lock_for(account_id)`（账号级单飞锁），且在迁移冻结期自动跳过。

> 响应头周期配额解析当前未接线：没有厂商提供稳定的周期配额响应头，且 RPM/TPM 速率限制头严禁写入 `quota_snapshots`，因此不保留未使用的解析函数。

### 4.6 周期去重状态机与持久化存储
- **设置项扩展（`AppSettingsDto`，向后兼容 `#[serde(default)]`）**：
  - `quota_alert_enabled: bool`（默认 `false`）
  - `quota_alert_threshold_percent: u8`（默认 `20`，范围 `5..=50`）
  - `quota_recovery_alert_enabled: bool`（默认 `true`，随低额度通知总开关联动）
  - `capsule_enabled: bool`（默认 `false`）
  - `capsule_exclude_from_capture: bool`（默认 `false`，录屏/会议共享自动防窥）
  - `capsule_pinned: bool`（默认 `false`，抽屉固定置顶）
  - `capsule_position: Option<CapsuleWindowPos>`（`x: i32, y: i32, edge_docked: Option<String>, monitor_name: Option<String>`）
- **去重状态持久化**：
  - 独立轻量表 `quota_alert_dedup(dedup_key TEXT PRIMARY KEY, kind TEXT NOT NULL, triggered_at TEXT NOT NULL)` 及索引已存在；表结构变更时递增 `src-tauri/src/storage/mod.rs` 的 `SCHEMA_VERSION` 触发升级前自动快照与降级保护，并在启动及每日维护任务中按时间裁剪过期记录（默认保留 30 天）。
  - **去重键规则**：
    - 有 `reset_at`：`low:{account_id}:{bucket_key}:{reset_at}`
    - 无 `reset_at`：`low:{account_id}:{bucket_key}:cst:{YYYY-MM-DD}`（按 CST 自然日兜底，防止反复弹窗或永久静默）
    - 连续故障：`err:{account_id}:cst:{YYYY-MM-DD}-{HH}`
    - 恢复回切：`recover:{pool_id}:{model_id}:{previous_account_id}:{pinned_at_ms}`（每次手动切出最多提醒 1 次回切）

---

## 5. 悬浮胶囊交互与跨平台窗口工程（M2）

### 5.1 双窗口状态机（把手固定尺寸、抽屉按内容贴合）
| 窗口 / 状态 | 作用与内容 | 交互转换 |
| :--- | :--- | :--- |
| **贴边把手窗（`capsule`）** | 固定尺寸极简贴边半圆角把手（状态色竖条 + 方向箭头 + 在途脉冲），永不改变尺寸；离边拖拽自动变形为全圆角悬浮握柄 | 单击 → 直接呼出抽屉窗（不做悬停展开）；松手短防抖后按当前显示器就近磁吸滑回最近左/右边缘 |
| **展开驾驶舱窗（`capsule-drawer`）** | 面板高度随内容动态贴合不留底空（`ResizeObserver` 观测 `bodyContentRef`；macOS 原生展开动画结束后延迟 260ms 再同步）：① 网关状态与一键启停；② 未关闭预警与 Agent 聚焦条（一键暂停/恢复）；③ 实测速度（`lastOutputTps` / `lastTtftMs`）；④ 瓶颈出口、同模型快切与恢复默认；⑤ 本方案其他账号折叠图标组与单层滚动 | 未固定时点击透明区 / 收起按钮 / 外部点击（macOS 为 CoreGraphics 全局事件计数器轮询、Windows/Linux 为 `Focused(false)` / `Esc`）→ 平滑收起并就近吸附贴边把手；开启 **Pin 固定置顶**后失焦与透明区点击均不收起，支持自由拖放并跨重启保留位置 |
| **隐藏 / 防窥态** | 会议共享临时隐藏（双窗同步 `hide()`，托盘一键恢复）；彻底关闭（双窗同时 `destroy()`，零内存） | 开启防截屏后双窗同步对共享屏幕隐身 |

### 5.2 Tauri v2 跨平台实现硬点（基于当前 `Cargo.toml`）
1. **双窗口按需创建，入口彻底隔离，默认关闭零内存开销**
   - **不要**将 `capsule` / `capsule-drawer` 写死在 `src-tauri/tauri.conf.json` 的 `app.windows` 中；改为在 Rust 侧通过 `WebviewWindowBuilder` 按需创建（URL 区分 `role=handle` 与 `role=drawer`），关闭时同时 `.destroy()` 释放 WebView 进程。
   - **入口隔离**：在 `src/App.tsx` 最外层先判断 `?view=capsule`，绕过 `QwitchProvider` 与 `PoolPrototypeProvider`，通过 `setGlobalLocale` / `useI18n` 加载语言与主题设置，并订阅 `qwitch://settings-updated`、`qwitch://plugins-updated` 与胶囊自身事件（`cockpit://snapshot` / `cockpit://alert`），配合最小权限 `capabilities/capsule.json`（启停网关走只返回布尔值的 `capsule_toggle_gateway`）。
2. **把手无焦点、抽屉非激活面板 + 零闪烁动效**
   - 把手窗始终保持 `set_focusable(false)` 不抢焦点；**macOS** 抽屉窗升级为非激活 `NSPanel`（检测到 KVO 子类时跳过 `object_setClass`），点击不激活主桌面窗口，展开态由 CoreGraphics 全局事件计数器监听外部点击并带代次防重入；**Windows / Linux** 展开态切为可聚焦，接收 `WindowEvent::Focused(false)` 与 `Esc` 收起。
   - **macOS**：`build_drawer_window` 追加 `&nativeAnim=1`，由 `NSAnimationContext` + `NSWindow.animator()` 驱动窗口级双向滑入/淡出（展开与收起期间零 React 重渲染、零 WebKit 失焦降频）；关闭完成后同步复位 `frame` 与 `alphaValue`。
   - **Windows / Linux**：保留纯 GPU CSS `translate3d` + `opacity` 双向动画，严禁 `backdrop-filter`、`blur-2xl`、重阴影与布局过渡，确保 `npm run audit:ui` 通过。
3. **macOS 全屏 Space 覆盖且不切回桌面**
   - 复用 `Cargo.toml` 已有的 `objc2` 与 `objc2-app-kit`（`tauri.conf.json` 已开启 `macOSPrivateApi: true`），配置 `NSFloatingWindowLevel` 与 `CanJoinAllSpaces | FullScreenAuxiliary`。
4. **工作区钳制、多屏断开回正与托盘找回入口**
   - `WorkArea::from_monitor` 使用显示器 `work_area()`（自动避让菜单栏 / Dock / 任务栏），拖动坐标以防抖任务校验模式与抑制窗后吸附持久化；断连或越界时回正至主屏默认高度。
   - 隐藏态（`hide()`）在托盘右键菜单提供「显示 / 隐藏悬浮胶囊」开关（三语同步 `src-tauri/src/i18n.rs`）。

---

## 6. 系统通知与主窗内轻处置（M1）

为避免在 M1 提前引入新依赖或同时维护「确认条小窗 + 悬浮胶囊」两套窗口栈，M1 采用零新增依赖的确定性双层方案：

1. **OS 通知触达**：通过 `platform::send_os_notification` 发出带标题、瓶颈账号、剩余量/窗口、恢复时间与数据时间戳的原生系统通知（macOS 通过 `osascript` `argv` 传参防注入；Windows 通过带 `CREATE_NO_WINDOW` 的安全环境变量传参；文案统一放在 `src-tauri/src/i18n.rs`）。
2. **主窗内轻处置条**：后端同步广播 `cockpit://alert` 与 `cockpit://snapshot`，主窗口顶部轻处置条（`CockpitActionBanner`）仅在存在暂停 Agent、活跃 Override 或未关闭预警时出现，提供一键切换同模型备用出口、一键切回原账号、一键恢复放行与关闭提示，零视觉噪音。独立悬浮窗口形态统一收敛到 M2。

---

## 7. 工程红线与分阶段实施清单

### 7.1 必须遵守的仓库红线
- **IPC 多处 ACL 同步**：新增 `cockpit_*` 命令须同步登记在 `src-tauri/src/lib.rs`（`generate_handler!`）、`src-tauri/build.rs`（`APP_COMMANDS`）与 `src-tauri/capabilities/default.json`（覆盖 `main` 与 `tray` 窗口）；`capabilities/tray.json` 只保留托盘额外窗口权限，供胶囊使用的命令再同步最小权限 `capabilities/capsule.json`（不含高危命令），由 `src-tauri/tests/command_acl.rs` 强校验；前端 `src/components/cockpit/cockpitApi.ts` 同步更新（确保浏览器 DEV 预览可用）。
- **Schema 与备份安全**：表结构变更时递增 `src-tauri/src/storage/mod.rs` 的 `SCHEMA_VERSION`；在 `src-tauri/src/storage/backup.rs` 的 `sanitize_settings_for_export` 中清空本机瞬态 `custom_client_paths`、`trusted_client_paths`、`trusted_client_path_hashes`、`trusted_adapters`、`trusted_adapter_hashes`、`launch_at_login_warning`、`capsule_position`，并重置 `launch_at_login = false`、`capsule_enabled = false`、`capsule_pinned = false`（运行期 Override、熔断态、坐标等不进加密迁移包）。
- **i18n 与错误码**：新增前端文案按 `docs/I18N_GUIDE.md` 同步 `zh-CN` / `zh-TW` / `en` 三语；原生通知/托盘文案放 `src-tauri/src/i18n.rs`；新增错误码遵循 `ERR_*` 协议并运行 `npm run docs:i18n` 重新生成 `docs/ERROR_CODES.md`。
- **质量门禁**：每个里程碑交付前必须通过 `npm run verify:all`（含 lint、三语审计、UI 性能审计、文档审计、协议样本审计 `audit:fixtures`、单测、构建、`cargo fmt --check`、`clippy -D warnings` 与 `cargo test`）；依赖安全审计另跑 `npm run verify:audit`。

### 7.2 里程碑拆解

**M1：共享底座 + 低额度与恢复回切通知闭环**
1. 实现 `src-tauri/src/gateway/cockpit.rs`（`BottleneckEngine`、`ManualRouteOverride` 含清亲和、`AgentCircuitBreaker` + 全生命周期取消、连续失败计数与衰减、`ActiveRequestRegistry`）。
2. 接入 `scheduler.rs` 运行期 Override 置顶逻辑与 `http_ingress.rs` / `relay.rs` / `upstream_call.rs` 的 `403` 熔断拦截 + 在途取消（保留已消耗 trace）+ 三级顺带刷新。
3. 补齐 `AppSettingsDto` 配置项、备份脱敏规则、`quota_alert_dedup` 表（递增 `SCHEMA_VERSION`）与完整 ACL 同步的 `cockpit_*` 命令。
4. 落地原生 OS 通知 + `cockpit://alert` + 主窗轻处置条，并在设置页提供开关与阈值配置（明示零默认轮询与风险提示）。
5. 补齐 Rust 与前端单测（瓶颈计算、多桶/无总量兜底、同模型锁、Override 优先与回切清亲和、暂停返回 `403` 及在途流中止留痕、失败计数衰减、周期去重）。

**M2：悬浮胶囊驾驶舱**
1. 先行完成 macOS `NSPanel` 全屏覆盖（含 `acceptsFirstMouse`）与 Windows 下 `Focused(false)` / `Esc` 收起的最小 PoC 验证（未采用 `WS_EX_NOACTIVATE`）。
2. 实现按需窗口生命周期管理器（`WebviewWindowBuilder` 启停、折叠无激活/展开可激活切换、多屏回正、防抖坐标持久化、托盘菜单显隐开关）及最小权限 `capabilities/capsule.json`。
3. 实现绕过主外壳的独立前端入口 `?view=capsule`（`CapsuleWindow.tsx`）：折叠胶囊态、贴边收起态、展开驾驶舱态（多计划切换、实时活动与一键熔断、瓶颈与同模型快捷切换/回切、迷你条与可领积分跳转）、会议共享一键隐藏。
4. 完成三语补齐、Windows WebView2 性能审计（`npm run audit:ui`）及跨平台真机冒烟验证。
