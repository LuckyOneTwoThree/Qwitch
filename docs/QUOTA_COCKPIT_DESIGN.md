# Qwitch 额度常驻感知与网关驾驶舱：需求与技术设计

> **文档状态**：设计（2026-12-21 定稿并完成首轮工程复核修订；M1 与 M2 已实现）
> **基线代码版本**：`v0.12.3`（`SCHEMA_VERSION` 见 `src-tauri/src/storage/mod.rs`，`tauri v2`）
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
   - 「网关流量顺带刷新」严格收口为三级边界（详见 §4.5）：响应头零成本解析 + 异常/429 即时感知 + 仅针对刚服务流量的单个账号做强节流被动查额。
2. **瓶颈口径（单出口真实数字）**
   - 以当前活跃路由计划（`AccountPool`）为上下文，报计划内下一个最先耗尽的出口；无活跃计划时退化为最近恢复 / 最快到期账号。
   - **绝不跨工具聚合百分比**，只报单一出口的真实数字。
   - 多周期桶账号（如 5h 窗 + 周窗）取最紧迫活跃桶作为瓶颈并标明窗口名；无总量余额型账号（`QuotaBucket.has_total == false`，如 LobsterAI 跨池积分）跳过百分比阈值，仅做耗尽或低绝对值提醒。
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

M1 与 M2 共享 Rust 侧单一真相源模块，推荐落位：`src-tauri/src/gateway/cockpit.rs`（挂载在 `GatewayRuntime` 之上，对外由 `src-tauri/src/commands/cockpit.rs` 暴露 IPC）。

### 4.1 核心数据模型补齐
当前 `src-tauri/src/domain/pools.rs` 中的 `PoolMember` 仅含 `quota_percent`、`quota_text`、`quota_sort_value`、`cooldown_until_ms`，缺少计算瓶颈与周期去重所需的字段；`QuotaSnapshot` / `QuotaBucket`（`src-tauri/src/domain/mod.rs`）已具备 `fetched_at`、`reset_at`、`has_total`。

在 `cockpit` 投影计算时，直接联合读取 `AccountPool`、`AccountSummary.latest_quota` 与 `GatewayRuntime` 运行态，生成单一结构 `CockpitSnapshot`（通过 `cockpit://snapshot` 事件按 `200ms` 节流推送；**仅在胶囊窗口存在或主窗口可见时广播**，避免无消费者空转）：

- `health_level`: `"ok" | "warn" | "critical" | "error" | "idle"`
- `bottleneck`: `Option<BottleneckSummary>`
  - `pool_id` / `pool_name` / `model_id`（有活跃计划时填充）
  - `account_id` / `tool_id` / `account_label`
  - `bucket_key` / `bucket_label`（多桶时标明窗口）
  - `has_total: bool`、`remaining_percent: Option<u8>`、`quota_text: String`
  - `reset_at: Option<String>`、`fetched_at: Option<String>`
  - `consecutive_failures: u32`、`cooldown_until_ms: Option<i64>`
  - `same_model_alternatives: Vec<QuickSwitchCandidate>`（仅同模型可用出口，受启用/未过期/未冷却/能力兼容过滤）
- `active_overrides`: `Vec<ManualRouteOverrideDto>`（含 `pool_id`、`model_id`、`pinned_account_id`、`previous_account_id`、`previous_recovered: bool`）
- `in_flight_requests`: `Vec<InFlightRequestSummary>`（`request_id`、`agent_id`、`pool_id`、`model`、`account_id`、`account_label`、`tool_id`、`started_at_ms`）
- `paused_agents`: `Vec<String>`
- `mini_accounts`: `Vec<MiniAccountItem>`（供 M2 展开层：各账号迷你条 + `claim_status` 可领积分标记）

### 4.2 瓶颈计算口径（`BottleneckEngine`）
1. **上下文选择**：多活跃计划时按以下优先级自动选中：① 正在飞请求的计划 → ② 最近 5 分钟内有流量的计划 → ③ 最先出现 `error`/`critical`/`warn` 告警的活跃计划 → ④ 按顺序首个已启用且已绑定 Agent 的计划；展开态驾驶舱允许用户手动切换当前观察的计划；若无活跃计划，退化为所有已启用账号中「最早恢复 / 最快到期」的单一出口。
2. **多桶账号收敛**：对单账号 `latest_quota.buckets` 遍历：
   - 对 `has_total == true && total > 0.0` 的桶，计算剩余比例 `remaining / total`；取剩余比例最低者（并列时取 `reset_at` 最早者）。
   - 若所有桶均为 `has_total == false`（余额型），不参与百分比阈值判定，仅当 `remaining <= 0.0` 或低于用户配置的低余额绝对值时标记为瓶颈。
3. **跨工具严禁聚合**：展示与告警始终绑定到单个 `(account_id, bucket_key)`，绝不对多个账号或多个工具的剩余百分比求平均或求和。
4. **故障红态优先**：若某出口连续真实上游失败次数 `>= 3`（可配常量；仅统计 5xx / 网络 / 超时 / 鉴权 / 上游中断，排除客户端 `400`、用户暂停拒绝与下游断连；任一成功请求即清零，且 15 分钟无新失败自动衰减）或处于冷却态，健康色优先升为 `error` / `critical`，在快捷切换区置顶故障提示与同模型备用出口。

### 4.3 运行期快捷切换与一键切回（`ManualRouteOverride`）
- **数据结构**：挂在 `GatewayInner` 中：
  `manual_overrides: HashMap<(String, String), ManualRouteOverride>`，键为 `(pool_id, canonical_model_id)`，值包含 `pinned_account_id`、`previous_account_id`、`pinned_at_ms`、`previous_reset_at_at_switch: Option<String>`。
- **调度接入点**：在 `src-tauri/src/gateway/scheduler.rs` 新增带 `manual_override_account_id: Option<&str>` 的调度入口（保留既有 `select_candidates_for_request_with_context` 签名兼容）：
  - 仅在 `collect_for_model` 已完成全部硬过滤（`enabled`、未过期、未冷却、同模型、作用域 `tool_id` 锁、插件启用、工具能力兼容、`skip_active_client_account`）之后的 `candidates` 中查找 `pinned_account_id`；命中则移至首位，**优先级高于 `session_affinity` 与 `PoolStrategy`**。
  - 若 `pinned_account_id` 自身失效（冷却/过期/被禁用），自动退回常规候选排序并在 `ManualRouteOverrideDto` 标记 `effective: false`，绝不造成死锁或跨模型降级。
- **一键切回与会话亲和联动**：移除 `(pool_id, model_id)` 对应的 `ManualRouteOverride`，并**同步清理该 `(pool_id, model_id)` 下的 `session_affinity` 缓存条目**（防止粘性会话继续打向备用账号）；由于 Override 位于内存 `GatewayInner`，无需调用 `invalidate_routing_snapshot()`；原 SQLite `pool_members.priority` 始终未被修改。账号被删除时，`GatewayRuntime::forget_account` 同步回收悬空 Override、连续失败计数与被动刷新时间戳。
- **恢复检测（零轮询）**：当满足以下任一条件时，标记 `previous_recovered = true` 并触发一次「恢复回切提示」：
  - `previous_account_id` 处于冷却态时，仅针对该 Override 挂载一个精确的 `tokio::time::sleep_until(cooldown_until_ms)` 一次性定时任务（零轮询）；到点且账号仍为 `active` 时标记 `recovery_reason = "cooldown_ended"`；
  - `previous_account_id` 手动刷新后的 `QuotaSnapshot` 中，原瓶颈桶的 `reset_at` 发生变化或剩余比例回到安全阈值以上（`> threshold + 15%`），标记 `recovery_reason = "quota_reset"`；
  - 若原账号因被切走而未再产生流量，到达 `previous_reset_at_at_switch` 时点时由一次性定时器发出零请求的轻提示（`recovery_reason = "window_elapsed"`：「配额窗口应已重置，点击刷新并切回」），绝不静默发后台查额请求。

### 4.4 一键暂停 / 熔断异常 Agent 与在途流中止（`AgentCircuitBreaker`）
- **内存态熔断表**：在 `GatewayInner` 增加 `paused_agents: HashSet<String>`，完全独立于 `plugin_states` 与本地客户端配置文件（暂停/恢复**不写任何本地配置文件，不触发配置漂移**；仅本次运行有效，重启应用后自动清空，UI 须明示）。
- **入口拦截点**：在 `src-tauri/src/gateway/http_ingress.rs` 完成 `agent_id_from_token` 鉴权与插件启用校验后立即检查 `paused_agents.contains(&caller_agent_id)`；命中则直接返回 **`HTTP 403 Forbidden`**（避免主流 Coding Agent 对 `429` 执行自动指数退避重试），并按入站协议返回对应标准错误 JSON 形态（Anthropic `/v1/messages` 返回 `{"type":"error","error":{"type":"permission_error","message":...}}`，其余返回 OpenAI 风格 `{"error":{"message":...,"type":"agent_paused_by_user","code":"agent_paused_by_user"}}`），同时记录轻量 `Failed` 观测流水（`ERR_GATEWAY_AGENT_PAUSED`）。
- **全生命周期在途请求取消**：
  - `ActiveRequestRegistry` 为每条已鉴权的网关请求创建一条 `InFlightEntry`，内含 `tokio::sync::watch::Sender<bool>`（复用现有 `tokio` 的 `sync` feature，无需新增 crate），并通过 RAII Drop Guard 保证连接结束/panic 时必然注销并触发防抖快照广播。
  - 暂停 `agent_id` 时，遍历该 `agent_id` 下的所有在途条目发送 `cancel_tx.send(true)`：
    - 等待首字节（`send_upstream_stream`）、重试循环、缓冲调用与 Codex 直通阶段在外层 `tokio::select!` 立即取消并 drop 上游 future（同时触发外部插件 `DaemonCall::drop` 发送 `abort`）；
    - 流式转发阶段把 `cancel_rx` 传入 `relay_*` 函数，在读取 `resp.chunk()` 的 `tokio::select!` 中优雅中止，并走 `record_stream_routing_trace` 落盘 `Failed` 与**已消耗的 token / TTFT**，绝不丢弃失控请求的用量证据。
- **一键恢复**：从 `paused_agents` 移除 `agent_id` 即可恢复放行。

### 4.5 网关流量顺带刷新（三级边界）
在 `http_ingress.rs` 收到上游响应后触发，绝不阻塞下游首字节（TTFB）与流式透传：
1. **响应头零成本解析**：按厂商白名单解析真正代表周期配额桶的响应头，**严禁将 RPM/TPM 速率限制头写入 `quota_snapshots`**。
2. **异常 / 耗尽即时感知**：上游返回明确额度耗尽错误或 429 时，立即写入冷却/耗尽标记并通知 `QuotaWatchNotifier` 评估提醒。
3. **单账号强节流被动查额**：仅在用户已开启 `quota_alert_enabled || capsule_enabled` 时激活；若该账号刚刚成功服务了一次网关请求、账号状态为 `Active`、且距离上次 `fetched_at` 与上次被动刷新均超过冷却窗（默认 `10 分钟`，常量可调），在后台 `tokio::spawn` 仅对**这一个账号**执行一次 `inspect_quota`；严格遵守现有 `AntiRiskScheduler` 并发门禁、`backup_rwlock.try_read()`（避免阻塞备份导入写锁）与 `refresh_lock_for(account_id)`（账号级单飞锁），且在迁移冻结期自动跳过。

### 4.6 周期去重状态机与持久化存储
- **设置项扩展（`AppSettingsDto`，向后兼容 `#[serde(default)]`）**：
  - `quota_alert_enabled: bool`（默认 `false`）
  - `quota_alert_threshold_percent: u8`（默认 `20`，范围 `5..=50`）
  - `quota_recovery_alert_enabled: bool`（默认 `true`，随低额度通知总开关联动）
  - `capsule_enabled: bool`（默认 `false`）
  - `capsule_exclude_from_capture: bool`（默认 `false`，录屏/会议共享自动防窥）
  - `capsule_position: Option<CapsuleWindowPos>`（`x: i32, y: i32, edge_docked: Option<String>, monitor_name: Option<String>`）
- **去重状态持久化**：
  - 新增独立轻量表 `quota_alert_dedup(dedup_key TEXT PRIMARY KEY, kind TEXT NOT NULL, triggered_at TEXT NOT NULL)` 及索引，递增 `src-tauri/src/storage/mod.rs` 的 `SCHEMA_VERSION` 触发升级前自动快照与降级保护，并在启动及每日维护任务中按时间裁剪过期记录（默认保留 30 天）。
  - **去重键规则**：
    - 有 `reset_at`：`low:{account_id}:{bucket_key}:{reset_at}`
    - 无 `reset_at`：`low:{account_id}:{bucket_key}:cst:{YYYY-MM-DD}`（按 CST 自然日兜底，防止反复弹窗或永久静默）
    - 连续故障：`err:{account_id}:cst:{YYYY-MM-DD}:{hour}`
    - 恢复回切：`recover:{pool_id}:{model_id}:{previous_account_id}:{pinned_at_ms}`（每次手动切出最多提醒 1 次回切）

---

## 5. 悬浮胶囊交互与跨平台窗口工程（M2）

### 5.1 四态窗口状态机
| 状态 | 建议尺寸 | 展示内容 | 交互转换 |
| :--- | :--- | :--- | :--- |
| **折叠胶囊态** | `248–280 × 38px` | 健康色点 + 瓶颈账号/剩余量 + 恢复/数据时间 + 实时活动脉冲/故障红标 | 单击 → 展开驾驶舱；拖拽 >4px → 移动；拖至屏幕左右边缘 → 吸附为贴边态 |
| **贴边收起态** | `12 × 56px` | 状态色竖条 + 在途活动微脉冲 | 鼠标悬停或单击 → 滑出折叠胶囊 |
| **展开驾驶舱态** | `336 × 自适应（≤420px）` | ① 实时活动与一键暂停/恢复；② 瓶颈与同模型快捷切换/一键切回；③ 各账号迷你条与可领积分跳转 | 点击窗口外失焦 → 自动收回折叠态；点积分提示 → 拉起主窗口 |
| **隐藏 / 防窥态** | 不可见 | 会议共享临时隐藏（`hide()`，托盘/快捷键秒恢复）；彻底关闭（`destroy()`，零内存） | 开启防截屏后共享屏幕时对观众隐身 |

### 5.2 Tauri v2 跨平台实现硬点（基于当前 `Cargo.toml`）
1. **按需创建，入口彻底隔离，默认关闭零内存开销**
   - **不要**将 `capsule` 写死在 `src-tauri/tauri.conf.json` 的 `app.windows` 中；改为在 Rust 侧通过 `WebviewWindowBuilder::new(app, "capsule", WebviewUrl::App("index.html?view=capsule".into()))` 按需构建，关闭时 `.destroy()` 彻底释放 WebView2 / WKWebView 进程。
   - **入口隔离**：在 `src/App.tsx` 最外层先判断 `?view=capsule`，绕过 `QwitchProvider` 与 `PoolPrototypeProvider`，只挂轻量 `I18nProvider` 并订阅 `cockpit://snapshot` / `cockpit://alert`，配合最小权限 `capabilities/capsule.json`（避免像托盘一样被迫开放全量命令白名单）。
2. **折叠态无激活、展开态可激活 + 跨平台 PoC 先行**
   - 折叠/贴边态保持无激活（不抢编辑器焦点）；展开驾驶舱态切换为可激活窗口，从而原生接收 `WindowEvent::Focused(false)` 失焦收回与 `Esc` 关闭。
   - M2 开工前先完成 macOS `NSPanel` 全屏 Space（含 `acceptsFirstMouse`）与 Windows `WS_EX_NOACTIVATE` + 自定义拖拽/多屏混排 DPI 的最小 PoC 验证。
3. **macOS 全屏 Space 覆盖且不切回桌面**
   - 复用 `Cargo.toml` 已有的 `objc2 = "0.6"` 与 `objc2-app-kit = "0.3"`（补开 `NSWindow` / `NSPanel` features；`tauri.conf.json` 已开启 `macOSPrivateApi: true`）。
   - 配置 `NSFloatingWindowLevel`、`NSWindowCollectionBehaviorCanJoinAllSpaces | NSWindowCollectionBehaviorFullScreenAuxiliary` 与 `NonactivatingPanel` 语义，确保在全屏 IDE/终端上方点击按钮**不把 macOS 切回主桌面**；防截屏调用 `NSWindow::setSharingType(NSWindowSharingNone)`。
4. **Windows 防抢焦点 + WebView2 性能红线**
   - 在 `[target.'cfg(target_os = "windows")'.dependencies]` 仅新增轻量 `windows-sys`（只启用 `Win32_UI_WindowsAndMessaging`），折叠态设置 `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`；防截屏调用 `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)`。
   - **WebView2 性能红线（对齐 `docs/UI_SYSTEM.md`）**：胶囊内严禁 `backdrop-filter`、`blur-2xl`、重阴影与高频重排；统一使用实色/高不透明度表面 + 1px 描边 + 纯 `transform / opacity` 过渡，确保 `npm run audit:ui` 100% 通过。
5. **展开方向自适应、多屏断开回正与托盘找回入口**
   - 展开前通过当前所在显示器 `work_area` 计算象限：靠下向上展开，靠右向左展开。
   - 启动或显示器变化时校验 `(x, y)` 是否落入活跃显示器可见工作区；越界时回正至主屏右下角安全区；拖动坐标以 `500ms` 防抖写入 `app_settings`。
   - 隐藏态（`hide()`）必须在托盘右键菜单提供「显示 / 隐藏悬浮胶囊」开关（三语同步 `src-tauri/src/i18n.rs`）。

---

## 6. 系统通知与主窗内轻处置（M1）

为避免在 M1 提前引入新依赖或同时维护「确认条小窗 + 悬浮胶囊」两套窗口栈，M1 采用零新增依赖的确定性双层方案：

1. **OS 通知触达**：通过 `platform::send_os_notification` 发出带标题、瓶颈账号、剩余量/窗口、恢复时间与数据时间戳的原生系统通知（macOS 通过 `osascript` `argv` 传参防注入；Windows 通过带 `CREATE_NO_WINDOW` 的安全环境变量传参；文案统一放在 `src-tauri/src/i18n.rs`）。
2. **主窗内轻处置条**：后端同步广播 `cockpit://alert` 与 `cockpit://snapshot`，主窗口顶部轻处置条（`CockpitActionBanner`）仅在存在暂停 Agent、活跃 Override 或未关闭预警时出现，提供一键切换同模型备用出口、一键切回原账号、一键恢复放行与关闭提示，零视觉噪音。独立悬浮窗口形态统一收敛到 M2。

---

## 7. 工程红线与分阶段实施清单

### 7.1 必须遵守的仓库红线
- **IPC 多处 ACL 同步**：新增 `cockpit_*` 命令须同步登记在 `src-tauri/src/lib.rs`（`generate_handler!`）、`src-tauri/build.rs`（`APP_COMMANDS`）、`src-tauri/capabilities/default.json`、`src-tauri/capabilities/tray.json`（由 `src-tauri/tests/command_acl.rs` 强校验；M2 额外同步最小权限 `capabilities/capsule.json`），以及前端 `src/components/cockpit/cockpitApi.ts`（确保浏览器 DEV 预览可用）。
- **Schema 与备份安全**：新增 `quota_alert_dedup` 表时递增 `src-tauri/src/storage/mod.rs` 的 `SCHEMA_VERSION`；在 `src-tauri/src/storage/backup.rs` 的 `sanitize_settings_for_export` 中清空本机瞬态 `capsule_position` 并重置 `capsule_enabled = false`（运行期 Override、熔断态、坐标等不进加密迁移包）。
- **i18n 与错误码**：新增前端文案按 `docs/I18N_GUIDE.md` 同步 `zh-CN` / `zh-TW` / `en` 三语；原生通知/托盘文案放 `src-tauri/src/i18n.rs`；新增错误码遵循 `ERR_*` 协议并运行 `npm run docs:i18n` 重新生成 `docs/ERROR_CODES.md`。
- **质量门禁**：每个里程碑交付前必须通过 `npm run verify:all`（含 lint、三语审计、UI 性能审计、文档审计、单测、构建、`cargo fmt --check`、`clippy -D warnings` 与 `cargo test`）。

### 7.2 里程碑拆解

**M1：共享底座 + 低额度与恢复回切通知闭环**
1. 实现 `src-tauri/src/gateway/cockpit.rs`（`BottleneckEngine`、`ManualRouteOverride` 含清亲和、`AgentCircuitBreaker` + 全生命周期取消、连续失败计数与衰减、`ActiveRequestRegistry`）。
2. 接入 `scheduler.rs` 运行期 Override 置顶逻辑与 `http_ingress.rs` / `relay.rs` / `upstream_call.rs` 的 `403` 熔断拦截 + 在途取消（保留已消耗 trace）+ 三级顺带刷新。
3. 补齐 `AppSettingsDto` 配置项、备份脱敏规则、`quota_alert_dedup` 表（递增 `SCHEMA_VERSION`）与完整 ACL 同步的 `cockpit_*` 命令。
4. 落地原生 OS 通知 + `cockpit://alert` + 主窗轻处置条，并在设置页提供开关与阈值配置（明示零默认轮询与风险提示）。
5. 补齐 Rust 与前端单测（瓶颈计算、多桶/无总量兜底、同模型锁、Override 优先与回切清亲和、暂停返回 `403` 及在途流中止留痕、失败计数衰减、周期去重）。

**M2：悬浮胶囊驾驶舱**
1. 先行完成 macOS `NSPanel` 全屏覆盖（含 `acceptsFirstMouse`）与 Windows `WS_EX_NOACTIVATE` 拖拽/DPI 最小 PoC 验证。
2. 实现按需窗口生命周期管理器（`WebviewWindowBuilder` 启停、折叠无激活/展开可激活切换、多屏回正、防抖坐标持久化、托盘菜单显隐开关）及最小权限 `capabilities/capsule.json`。
3. 实现绕过主外壳的独立前端入口 `?view=capsule`（`CapsuleWindow.tsx`）：折叠胶囊态、贴边收起态、展开驾驶舱态（多计划切换、实时活动与一键熔断、瓶颈与同模型快捷切换/回切、迷你条与可领积分跳转）、会议共享一键隐藏。
4. 完成三语补齐、Windows WebView2 性能审计（`npm run audit:ui`）及跨平台真机冒烟验证。
