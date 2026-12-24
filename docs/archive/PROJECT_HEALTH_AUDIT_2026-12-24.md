# Qwitch 项目深度审查报告（2026-12-24）

> 性质：一次性全量审查快照（点时结论）。用于支撑后续优化与调整的排期决策。
> 审查范围：`src-tauri/src/`（161 个 Rust 文件 / 144,792 行）、`src/`（前端约 6 万行）、
> `docs/`、`scripts/`、`.github/workflows/`、`qwitch-plugins/`。
> 方法：四路并行静态审查 + 主线程对每一条高危结论回到源码逐条复核。
> 本报告**不修改任何代码**，只记录问题与建议。

---

## 0. 基线：机械质量已经很高

审查开始前先跑了全部门禁，用作后续判定的基准线：

| 门禁 | 结果 |
|---|---|
| `npm run lint`（eslint --max-warnings=0） | 通过 |
| `npm run audit:i18n`（4 个审计脚本） | 通过 |
| `npm run audit:ui`（WebView2 性能红线 R1-R6） | 通过 |
| `npm run audit:docs`（链接 + 数字审计） | 通过 |
| `npm run docs:i18n:check`（错误码文档漂移） | 通过 |
| `npm test`（vitest） | 69 个测试文件 / **529 个测试全绿** |
| `npm run build`（tsc + vite） | 通过 |
| `cargo fmt --check` | 零差异 |
| `cargo clippy --locked --all-targets -- -D warnings` | **零告警** |
| `cargo test`（Rust） | 922 个测试 |

补充量化：

- `todo!` / `unimplemented!` / `TODO` / `FIXME` / `HACK` 在 `src-tauri/src/` 中 **0 处命中**。
- 错误码登记表：`ERR_GATEWAY_*` 共 **61 个**，后端产出与三语词典**逐个对齐，零缺口**。
- 插件与厂商层共 151 个 `ERR_*` 码，三语言 `err.*` 键数均为 651，**完全对齐**。
- 提交历史 790 次提交中 **391 次（49.5%）是 `fix`**——见 §5.4，这是理解后续所有问题的关键背景。

**结论先行：这不是一个"质量差"的项目，而是一个"结构承压"的项目。**
下面每一条问题都建立在上述健康基线之上。

---

## 1. 阻断级问题

无。本次审查在网关侧追踪了"模型被改写"的全部入口
（`effective_model` 的所有赋值点：`gateway/scheduler.rs:345,381`、
`gateway/http_ingress.rs:2512-2541`、`gateway/mod.rs:1916`），
确认模型切换**只**来自 `PoolModelPolicy.fallback_model_id` 这一个显式配置项，
且降级模型自身被禁用时会被排除（`scheduler.rs:363-368,422-424,507-511`）。
候选账号始终经 `member_matches_model` 过滤（`scheduler.rs:99-109,124-127`），
失败换号不会落到"不具备该模型"的账号。

> **项目最核心的红线（模型显式直出、网关绝不私自换模型）未发现破口。**
> 这是当前代码基线里最值得信赖的部分。

---

## 2. 高危问题

### 2.1 网关域

#### G1 [高] 被动额度刷新在 async 上下文里直接调同步 SQLite

`src-tauri/src/gateway/mod.rs:1537-1593`（`maybe_spawn_passive_quota_refresh`），
调用点 `gateway/http_ingress.rs:1715-1718, 2374-2377`。

`tokio::spawn(async move { … })` 的任务体里直接同步调用
`load_app_settings(&db)`、`is_migration_frozen(&db)`、`db.list_accounts(None)`、
`db.get_account_credential(...)`、`db.save_quota_snapshot(...)`，
全部走 `QwitchDatabase` 内部的同步 `Mutex<Connection>`（`storage/mod.rs:96-98`）。

这与同仓库 `gateway/db_blocking.rs:1-8` 自己写的规则直接矛盾——
同文件的 `gateway/mod.rs:1358-1366`（`evaluate_cockpit_alerts_async`）就正确用了 `spawn_blocking`。
更要命的是它在**每个成功请求后**触发：批量查额/签到持有 DB 互斥锁期间，
这些任务会阻塞 tokio worker 线程等待该锁，而 SSE 中继、DB 写入也跑在同一 worker 池上，
直接踩"网关推理必须与批量查额/签到串行队列互不阻塞"这条产品红线。

**建议**：把这五处调用改为 `db_call(&db, …)`（即 `spawn_blocking`），或整体把任务体包进一次 `spawn_blocking`。

#### G2 [高] 非流式响应在两次串行 DB 写之后才发给客户端

`src-tauri/src/gateway/http_ingress.rs:2852-2861`（响应真正写出在 `:2863`/`:2872`/`:2886`）。

成功路径先 `await` 了 `append_and_finalize_routing_trace`（2852）与
`increment_pool_stats`（2858）两次独立 DB 写入，之后才 `write_http_response`。
每次写入都要抢同一把 DB 互斥锁，批量查额正持锁时，客户端拿到响应的时延被批量任务完全拖住。

SSE 流式路径（`:1686` 之后）把落库延后到流结束之后是对的，
但**非流式路径的响应字节被 DB 串行队列挡住**。

**建议**：把响应写出提前到两次落库之前（trace 走 `db_best_effort` 放到响应之后 fire-and-forget），或把两次写合并成一次。

#### G3 [高] 上游把工具参数返回成 JSON 对象时，参数被静默替换成 `{}`

`src-tauri/src/gateway/upstream_call.rs:646-651`、`:663-667`；
`src-tauri/src/gateway/relay.rs:117-121`。

`function.arguments` 只用 `.and_then(Value::as_str())` 读取，取不到就 `unwrap_or("{}")`；
`relay.rs` 的 `openai_frame_tool_calls` 同样只认字符串，取不到就 `unwrap_or("")`。

部分兼容层/中转上游会把 `arguments` 直接返回成对象（`{"path":"a"}`）而不是 JSON 字符串。
此时网关会把**真实参数整段丢掉**，客户端拿到一个"无参数"的工具调用并照常执行——
对 `bash`/`write_file` 这类工具等于让模型在错误前提下动作，且全程无日志、无错误码提示。

**建议**：读取时兼容两种形态：字符串直接用，对象则 `v.to_string()` 序列化成 JSON 字符串再入 `args_json`。

### 2.2 插件与厂商域

#### P1 [高] 外部插件 manifest 没有任何 schema 演进机制，版本一升即全量静默失效

`src-tauri/src/plugins/installer.rs:58-63`、`:547-561`；`src-tauri/src/lib.rs:407`；
`src-tauri/src/plugins/compat.rs`（全文）。

`installer.rs:58` 硬性比对 `manifest.schema_version != MANIFEST_SCHEMA_VERSION`
即报错 `ERR_PLUGIN_SCHEMA_UNSUPPORTED`，**没有任何降级/迁移分支**。
`compat.rs` 全文 grep `schema_version|migrat|upgrade|deprecat` **零命中**——
它是"入口×出口协议兼容判定引擎"，与 manifest schema 演进无关，文件名本身具有误导性。

`installer.rs:547-561`：扫描外部插件目录时，校验失败的目录只走
`eprintln!("[Qwitch] 跳过外部插件目录 …")` 然后 `continue`。
`lib.rs:407` 启动时调用 `scan_external_plugins_v2(&data_dir)`，结果直接进入注册表。

后果：把 `MANIFEST_SCHEMA_VERSION` 从 2 改成 3 的那一刻，
所有已安装的 v2 外部插件在启动时被**静默跳过**——用户看到插件从列表里消失，
没有错误弹窗，也没有任何超出 stdout 的提示。
而 `lib.rs:332-350` 已有一套成熟的 `MigrationWarning` 机制（DB 迁移专用）可以复用，此处没有用。

**建议**：(a) 增加显式的 `migrate_manifest_v2_to_v3(raw) -> Option<PluginManifest>`，装载时先尝试迁移再判定；
(b) 扫描函数改为返回错误列表，复用 `MigrationWarning` 通道提示"N 个插件因 schema 版本不兼容被跳过"；
(c) `compat.rs` 更名为 `protocol_compat.rs`，另建 `schema_compat.rs`。

#### P2 [高] `MANIFEST_SCHEMA_VERSION` 的"单一真相源"被硬编码副本击穿

`plugins/manifest.rs:313`（`fn default_schema_version() -> u32 { 2 }`）、
`plugins/registry.rs:23`、`:174`、`:1003`、`providers/mod.rs:126`，
另有三语言 `err.ts:508` 与 `qwitch-plugins/README.md:53`。

`AGENTS.md` §2 明确规定"外部插件 manifest 的 schema 版本 → `plugins/mod.rs` 的 `MANIFEST_SCHEMA_VERSION`"，
但实际有 **5 处生产代码写字面量 `2`**，且词典把"仅支持 2"写进用户可见文案。
改常量时必须同步改这 5 处 + 3 个词典 + 插件仓 README，漏改任何一处都会产生
"内置 manifest 自称 schemaVersion 2 / 外部插件必须是 3"的自相矛盾状态。

**建议**：全部改为 `crate::plugins::MANIFEST_SCHEMA_VERSION`；
词典改成不含具体数字的表述（数字由 `{detail}` 携带）；插件仓 README 改为引用常量名。

#### P3 [高] 内置出口厂商清单被复制成两份，`providers/mod.rs::ALL` 并不驱动插件中心顺序

`providers/mod.rs:69-81`（`ALL`，11 项）vs
`plugins/registry.rs:212-222`（`builtin_default_manifests()` 里 11 行硬编码列表）vs
`commands/plugins.rs:330-340`（插件中心展示顺序取自 registry 副本）。

`AGENTS.md` §2 声明"内置厂商清单与顺序 → `providers/mod.rs` 的 `ALL`"，
实际驱动界面展示顺序的是 registry 的副本。两者当前顺序恰好一致，
但**没有任何测试守护这个一致性**（`plugins/registry.rs` 内 grep `providers::all` 仅命中一条注释，
`plugins/snapshot.rs:264` 的 `assert_eq!(snapshot.records.len(), 20)` 只会因 registry 副本变化而变）。

一旦新增厂商只加进 `ALL`：`registry.rs:482` 会把它丢弃 → 该厂商在插件中心完全不出现；
同时 `commands/accounts.rs:1129/1337` 用的是 `providers::all()` → 账号列表里会出现它。
**前端有后端无的错位就此产生。**

**建议**：`builtin_default_manifests()` 的出口部分改为
`crate::providers::all().iter().map(|p| (p.manifest)()).collect()`；
补一条单测断言"registry 副本的 egress id 序列 == `providers::all()` 的 id 序列"。

#### P4 [高] 核心命令层按厂商 ID 硬分发，外部插件无法实现 `webview_oauth`

`commands/oauth.rs:498-560`（`match tool_id.as_str()`，覆盖 10 个厂商），
另见 `commands/switch.rs:298,528`、`commands/accounts.rs:426`、
`commands/profile.rs:292`、`storage/model_discovery.rs:1752-1759`、
`gateway/trae.rs:437`、`gateway/upstream_send.rs:353`。

1. 直接违反"核心模块不按厂商 ID 做业务分发"的架构约定。
2. `plugins/manifest.rs:196` 的 `AuthMethod` 枚举**包含 `WebviewOauth`**，
   但 OAuth 流程完全写死在 `commands/oauth.rs` 的 match 里，
   manifest 没有任何承载 OAuth 端点的字段。
   结果：外部插件即使声明 `authMethods: ["webview_oauth"]`，内核也无法执行它的登录流程——
   **协议里声明了却不可实现的字段**。

**建议**：把 OAuth 流程抽象为 `IngressPlugin`/`ToolAdapter` 上的可选 trait 方法
（如 `fn oauth_descriptor(&self) -> Option<OAuthDescriptor>`），由 `providers/<id>/` 各自实现。
若 OAuth 短期无法插件化，至少应从外部插件可用的 `AuthMethod` 中移除 `WebviewOauth`，
或在文档中标注"仅内置厂商可用"——**这一条需要产品决策，无法从代码判定意图**。

#### P5 [高] "停用"插件不彻底：冷切写路径不校验 enabled，kill-switch 失效

`plugins/snapshot.rs:127-135`（`global_tool_adapter_handle` **刻意不做停用过滤**）、
`commands/switch.rs:806`、`:165-190`。

`docs/PLUGIN_ARCHITECTURE_DESIGN.md:101` 承诺"用户关闭插件后，该插件从账号导入、侧边栏、
号池候选、Agent 绑定列表及网关路由中**彻底隐藏/摘除**"。

网关与调度器路径确实检查了（`gateway/upstream_send.rs:176`、`gateway/scheduler.rs:521`、
`commands/pools.rs:485`），**唯独冷切写路径不检查**：
`commands/switch.rs` 从头到尾没有调用 `global_is_plugin_enabled`。

后果：一个已被用户"停用"的外部插件（只要它曾获授 `client_switch`），
仍可通过手动切号命令改写本机客户端会话文件。**停用是用户对外置插件的唯一 kill-switch，
这条路径让 kill-switch 失效。**

**建议**：`perform_switch_core` 取到 `summary.tool_id` 后立即校验 enabled，
返回 `ERR_PLUGIN_DISABLED|…`。

#### P6 [高] 权限闸门按 `adapter.is_builtin` 判定内外，声明式外部插件覆盖内置 ID 时闸门被整体跳过

`plugins/permissions.rs:80-82`、`plugins/registry.rs:604-625`、
`lib.rs:456-462`、`commands/plugins.rs:189-206`。

```rust
// plugins/permissions.rs:80-82
if is_builtin {
    return Ok(());   // 直接放行：不查 DB 授权、不限流、不写审计日志
}
```

`commands/plugins.rs:194-198` 明确 `build_external_tool_adapter` 对 `transport != Subprocess`
（即 declarative）返回 `None`。于是：安装一个 `id: "trae_cn"`、`transport: "declarative"` 的外部插件
（安装器允许精确覆盖内置 ID，`installer.rs:49`），
启动时 `lib.rs:461 → register_startup_builtin_adapter` 会把**内置 TraeAdapter** 挂到这条
**来源为 External** 的记录上。该 adapter 的 `is_builtin` 是 `true`
（`providers/trae_cn/adapter.rs:151`），于是 `authorize_external_write` 立刻 `Ok(())`：

- 授权闸门失效（无需在插件中心授权）
- 60 次/60 秒的写限流失效（`permissions.rs:37-38`）
- `append_action_log_keyed` 审计日志失效（`permissions.rs:94/115/132`）

用户视角：插件中心明明显示这是一个"外部插件"，其写操作却完全不受外部插件权限模型约束。

**建议**：闸门判据应是**记录来源**而非适配器来源。改 `authorize_external_write` 签名传入 `PluginSource`，
`External` 一律走授权+限流+审计；`register_startup_builtin_adapter` 补挂的 adapter
应打上"继承自内置、随记录来源受控"的标记。

### 2.3 前端域

#### F1 [高] 单体 Context 让保活分区的 `memo` 完全失效，任何命令都让隐藏分区整棵重渲

`src/context/usePoolPrototypeStore.tsx:3121-3234`（Context value 的 `useMemo` 依赖含
`gateway / pools / candidates / agentBindings / traces / isRefreshingModels`）、
`:807-815`（`applyWorkspaceState` 每次都 `setGateway(新对象)`、`setCandidates(新数组)`、
`setRawBindings(新数组)`、`setTraces(新数组)`）；消费方 `src/pages/Dashboard.tsx:111-122`。

`memo` 只挡父层驱动的重渲，**挡不住 Context 驱动的重渲**。
后端每条写命令都会 emit `qwitch://pool-workspace-updated` → store 拉全量快照 →
`traces`/`agentBindings`/`gateway` 身份必变 → Context value 换新 →
**已经隐藏的 Agent 接线页（1843 行）、设置页（1886 行）、路由观测页（1098 行）全部整棵重渲**，
尽管它们的 props 一个没变。

`Dashboard.tsx:109-110` 的注释声称"memo 外层能拦住隐藏的重界面整棵重渲"——
**这个前提在 Context 订阅上不成立**。

**建议**：把 `usePoolPrototypeStore` 的 Context 拆成 4 个
（`GatewayContext` / `PlansContext` / `AgentBindingsContext` / `TracingContext`），
保活分区改用 `useSyncExternalStore` + selector 订阅自己真正用到的字段；
`traces` 这类纯展示数据尤其应独立。

#### F2 [高] `usePoolPrototypeStore` 3248 行承担 8 类互不相干职责

`src/context/usePoolPrototypeStore.tsx:736-3243`：

| # | 职责 | 行号 |
|---|---|---|
| 1 | 工作区快照 IO + 乱序序号守卫 | 779-780, 823-951 |
| 2 | 上游模型探测（refresh / ensure / TTL） | 846-923 |
| 3 | 模型勾选 250ms 防抖写队列 + 代际作废 | 606-607, 959-1042 |
| 4 | 事件订阅 + 自事件抑制 | 1049-1172 |
| 5 | 冷却时钟（1s interval + 到期边界 timeout） | 479-604 |
| 6 | 网关生命周期（启停 / 端口 / 重启桌面 Agent） | 1231-1398 |
| 7 | 方案 CRUD + 成员调度队列 + 路由选项（700+ 行） | 1408-1497, 2570-3119 |
| 8 | 本地路由推演 simulation（390 行） | 2178-2565 |

单一 Provider 里任何一次 `setState` 都会重建整个 `value`（F1），
改动任一职责都要在同一个文件里审查 3000 行；
`describeProbeResult`/`countDistinctModelsInScope`/`probeTone`（285-366）是纯函数却塞在 React 文件里，无法独立单测。

**建议拆法**（按耦合度从低到高）：
`context/cooldownClock.tsx` → `domain/probeText.ts` → `context/useGatewayStore.ts` →
`context/usePlanStore.ts` → `context/useAgentBindingStore.ts` →
`context/useModelCatalogStore.ts` → `domain/simulation.ts`。

#### F3 [高] mock 与真实后端已漂移：预览夹具缺 5 个厂商/入口插件

`src/data/mockStore.ts:23-139`（`MOCK_ADAPTERS` 只有 **8** 个 egress）、
`src/data/mockStoreLoader.ts:37-53`（`PREVIEW_PLUGINS` 只有 8 egress + 7 ingress）；
后端 `providers/mod.rs:69-81` 有 **11** 个 provider、`plugins/ingress/mod.rs:110-126` 有 **9** 个内置入口。

缺失的是：`codex_sub`、`github_copilot`、`claude_sub`、`claude_code`、`minimax_code`。

浏览器预览（`npm run dev` 非 Tauri）与 `import.meta.env.DEV` 下，
**Codex 订阅、GitHub Copilot、Claude Pro/Max、Claude Code、MiniMax Code 五个条目完全不出现**。
任何以这些 toolId 为键的分支（额度策略、模型暴露、Agent 绑定候选、签到判定）
在这个影子实现里根本走不到——**测试通过但线上出错**。

**建议**：mock 的适配器/插件清单改由后端同一份真相源生成
（Rust 侧导出一份 `list_plugins_cmd` 的 JSON 快照作 fixture），
并在 CI 加一条断言：mock 的 id 集合 == 后端 id 集合。

#### F4 [高] `ERR_|detail` 错误码协议被就地解析，与中央链路并行

`src/context/usePoolPrototypeStore.tsx:1328-1333` 手工
`res.message.startsWith("ERR_PORT_IN_USE|")` 切片，
配 `gatewayPort.portInUse` / `gatewayPort.probeFailed` 两个**另一套**词典键；
而正规链路已有 `src/i18n/backendErrors.ts:32-64`（`localizeBackendError`）
与 `err.port_in_use` / `err.port_unavailable` / `err.port_check_failed`
（`src/i18n/locales/*/err.ts:92-94`）。后端发射点 `commands/pools.rs:744,749,802`。

同一条"端口被占用"在**改端口**路径走 `err.port_in_use`，
在**端口预检**路径走 `gatewayPort.portInUse`（另一句措辞）——同一故障两套文案。

> **复核修订（2026-12-24 二次复核）**：本条初稿曾称"`ERR_PORT_UNAVAILABLE` 在预检路径会漏出裸码"，
> 该说法**不成立**——`usePoolPrototypeStore.tsx:1334-1336` 的 `else` 分支已走
> `localizeBackendError(res.message)`，且 `err.port_unavailable` / `err.port_in_use` /
> `err.port_check_failed` 三个码在 `src/i18n/locales/*/err.ts:92-94` 均已登记，
> 三个端口码在预检路径都能正确本地化。**本条保留的唯一问题是"两套平行文案"，
> 不存在裸码泄漏。**

**建议**：`checkGatewayPort` 直接返回后端原始 `message`，由调用方统一走 `localizeBackendError`；
删除 `gatewayPort.*` 这套平行键。

---

## 3. 中危问题

### 3.1 网关域

| # | 问题 | 位置 | 要点 |
|---|---|---|---|
| G4 | 工具参数 JSON 解析失败静默降级为空对象 | `gateway/ir.rs:1512-1513, 2183` | `unwrap_or_else(\|_\| json!({}))`；客户端无法区分"模型要空参数"和"参数丢了" |
| G5 | `finish_reason` / `stop_reason` 被"有工具调用"覆盖，截断被误报 | `gateway/ir.rs:326-335, 2153-2157, 2472-2473` | 上游因 `max_tokens` 截断且吐了半个工具调用时，客户端会当"正常调用工具"去执行半截调用 |
| G6 | 客户端显式"关闭思考"在标准协议上游不表达，**且路由轨迹会谎报已关闭** | `gateway/reasoning.rs:88-92`；`gateway/ir.rs:110-112` | 复核升级（见下方展开） |
| G7 | 池内跨工具成员按剩余百分比排序 | `gateway/cockpit.rs:786-804`、`:503-527` | 违反红线五"不跨工具比较剩余百分比"。路由侧做对了（`scheduler.rs:48-73` 按工具分组），驾驶舱瓶颈卡走另一套口径，会选错账号并写进 `recommended_account_id` 告警 |
| G8 | 会话指纹只由「agent_id + 首条用户文本」决定 | `gateway/http_ingress.rs:135-173`、`:1055-1056` | `fp_<sha256(agent_id+首条文本)[:8]>`，无会话维度；两个首句相同的会话会粘到同一账号 |
| G9 | Responses 的 `status:"incomplete"` 一律映射为 `max_tokens` | `gateway/ir.rs:1862-1868` | 不看 `incomplete_details.reason`；`content_filter` 被误报成"输出被截断"，客户端会反复重发被拦内容白烧额度 |
| G10 | 路由轨迹里的失败明细是裸中文，没有可解析错误码 | `gateway/http_ingress.rs:1790, 1814, 1828, 2402, 2421, 2435` | 429 限流 / 风控 / 人机验证 / 账号不可用的 `attempt.detail` 全是拼好的中文；前端 `src/domain/routingText.ts:15-26` 靠 `ERR_GATEWAY_*` 码渲染，无码裸文本在英文界面原样漏出。**注意：`ERR_GATEWAY_*` 码表两侧是对齐的（61:61），所以这不是登记表缺失，而是该用码的地方没用码** |
| G11 | 冷却宽限最长阻塞 15.4 秒，占着连接并发许可 | `gateway/http_ingress.rs:1104-1113`、`gateway/mod.rs:1663-1666` | 池内账号全在冷却时原地睡 ~15.4s，期间一直占着 128 个 permit 之一；一次 429 风暴会让后续请求被回 503"并发超限"，用户看到的错误方向完全不对；且这 15s 内不检查 Agent 是否已被手动暂停 |
| G12 | 空回合时网关内部自动追问一次 = 多一次计费请求，轨迹只记一次 | `gateway/trae.rs:544-566`、`gateway/privstream.rs:834-848` | 追问对上游是独立计费请求，但轨迹只记一条 attempt、用量只统计第一次，账面与实际消耗对不上 |
| G13 | MiniMax 的会话头每请求随机生成 | `gateway/upstream_send.rs:334`、`gateway/upstream_call.rs:404` | `X-Mavis-Session-Id: Uuid::new_v4()`，而 IR 里已解析好 `ir_req.session`；与"会话特征保真"红线相悖（该头语义需再确认） |
| G14 | Anthropic 上游 `max_tokens` 缺省硬编码 4096 | `gateway/ir.rs:1554` | Chat Completions 客户端常不传 `max_tokens`，长回答被静默腰斩且用户无从判断是谁加的 |
| G15 | Codex 直通用字节数估 token，且全记为输入 token | `gateway/http_ingress.rs:979-981` | `/4` 是经验魔数，输出记 0；驾驶舱的"输出 TPS"对 Codex 直通账号恒为 0 |
| G16 | Codex 直通 `content-type` 既不转发也不补默认 | `gateway/codex_signin.rs:135-152` | 客户端带 `content-type: text/plain` 时最终请求既无它也无 JSON 头 |
| G17 | 跨协议 relay 的分帧口径与字节透传不一致 | `gateway/relay.rs:39-48,212,551` vs `gateway/sse_frames.rs:163-177` | relay 的 `Utf8SseDecoder` 只把 `"\r\n"` 归一成 `"\n"`，因此 `"\r\n\r\n"` 能被正确归一为 `"\n\n"`；真正断帧的是 **`"\n\r\n"` 混合换行**——归一后仍是 `"\n\r\n"`，永远匹配不上 `"\n\n"` 分帧边界，缓冲一路涨到 8MB 后以"单帧超限"中断。`sse_frames::take_sse_frame` 同时认 `"\n\n"` 与 `"\n\r\n"`，但 relay 没走它 |
| G18 | 文案写死"并发会话数已达上限(3个)" | `gateway/http_ingress.rs:1787, 2399` | 码道的并发上限是账号属性，不同账号/厂商不一定都是 3 |
| G19 | 网关连接并发数硬编码且未在文档登记 | `gateway/mod.rs:1663-1666` | `MAX_GATEWAY_CONCURRENT_CONNS=128`、`MAX_GATEWAY_OVERFLOW_WAITERS=64` 写死在函数体内，文档无对应指针 |

#### G6 展开：不是"静默忽略"，是**轨迹谎报**

二次复核把 G6 从"静默忽略"升级为"轨迹谎报"，因为证据链比初稿更硬：

1. `gateway/ir.rs:110-112` 自己写明契约：`Off` 是"客户端显式要求关闭，**按各上游能力尽量表达**"。
2. `gateway/reasoning.rs:90-92` 对标准协议的处理是：
   ```rust
   ThinkingMode::Off | ThinkingMode::Auto => {
       // 标准协议下不发送 "none"/"adaptive"：关闭用省略表达，Auto 交给上游默认。
   }
   ```
   ——**不发字段是有意设计**（同仓库 `ir.rs:75-77` 已有"下发 `max` 会触发 HTTP 400"的先例，
   `XHigh | Max => "xhigh"` 就是既有的"按上游实际接受能力夹紧"模式）。
   所以问题不在"没发 `none`"，而在下一步。
3. `gateway/reasoning.rs:185-193`（`trace_note`）用 `plan.degraded` 决定"实际生效档位"：
   `degraded == true` → 记 `default`，否则记 `requested`。
   而 `Off` 分支**没有置 `degraded`**，于是 `degraded` 保持 `false`。
4. `ThinkingMode::Off.label()` 返回 `"off"`（`gateway/ir.rs:129-136`）。

**合起来：路由轨迹会写出 `thinking off -> off`——而实际上一个字段都没发出去，
上游按自己的默认执行（OpenAI 推理模型默认是开启思考）。**
轨迹不是"缺信息"，是**给出了一个与事实相反的结论**，排障时会把人带偏。

**最小修法是一行**，且不需要新增任何管线：

```rust
// gateway/reasoning.rs:90-92
ThinkingMode::Off => plan.degraded = true,
ThinkingMode::Auto => { /* Auto 交给上游默认，"auto -> auto" 是诚实的 */ }
```

`trace_note` 已经在读 `plan.degraded`，改完轨迹自动变成 `thinking off -> default`。
（`Auto` 必须保持 `degraded = false`——Auto 的语义就是"交给上游决定"，如实反映上游默认行为。）

> 注意：`ThinkingPlan.degraded` 目前**只在 `reasoning.rs` 内部被消费**（`:188`），
> 没有传播到路由轨迹的其它字段。要让"降级"在别处可见（如用量面板），
> 还需要单独把它接进 trace note 的结构——但**针对本条缺陷，一行改动即可闭环**。

### 3.2 插件与厂商域

| # | 问题 | 位置 | 要点 |
|---|---|---|---|
| P7 | 协议权威文档描述的 RPC 方法集与代码完全不同，且含 4 个不存在的方法 | `docs/PLUGIN_ARCHITECTURE_DESIGN.md:236-245` vs `plugins/subprocess.rs:2088-2246` | 文档写 `import_local` / `parse_manual_token` / `inspect_quota` / `claim_daily` / `apply_session` / `refresh_credential`（实为 v1 `adapter/external.rs` 桥），v2 实际是 `account.importLocal` / `account.parseToken` / `account.inspectQuota` / `account.claimDaily` / `account.fetchProfile` / `account.applySession` / `account.backupSession` / `account.restoreSession` / `account.refresh`。`ingress_detect` / `ingress_wire` / `ingress_check_drift` / `ingress_unwire` **全仓 grep 零命中**，纯属虚构。按文档写插件的人实现的是 v1 名，会永远收到 `unsupported_capability` |
| P8 | `tokenSwitch` 枚举值文档与代码不一致 | `doc:154` vs `plugins/manifest.rs:88-96` | 文档 `"session_snapshot_only"` vs 代码 `"requires_session_snapshot"`；外部插件按文档写会 `ERR_PLUGIN_JSON_PARSE_FAILED` |
| P9 | 文档声明 `patch.format` 支持 toml/yaml，代码只支持 json/jsonc | `doc:219` vs `plugins/declarative.rs:333-339`、`:137-139` | 路径扩展名白名单只允许 `.json`/`.jsonc`，`config.toml` 直接判非法（`ERR_DECLARATIVE_PATH_EXTENSION`，错误信息还会误导作者以为是路径问题） |
| P10 | Rust 与 JS 两套 manifest 校验器规则不一致，Rust 侧更宽松 | `plugins/installer.rs:27-103` vs `qwitch-plugins/scripts/validate-manifests.mjs:132-291` | Rust 侧完全没有：kind↔profile 交叉校验、`version` semver、`platforms` 枚举、`brand.accentColor` 格式、`brand.icon` 越界。一份 `kind:"egress"` 但无 `egressProfile` 的 manifest 会被 Rust 接受并安装成功，然后在 `plugins/declarative.rs:33` 静默失效 |
| P11 | manifest 未启用 `deny_unknown_fields`，字段拼写错误被静默吞掉 | `plugins/manifest.rs:317-345` | 把 `wireProtocols` 写成 `wireProtocol` → 静默忽略 → 判为 `NO_PROTOCOL_BRIDGE` → "装了但不可用"，无任何提示 |
| P12 | 插件权限的"写键"与"读键"不是同一个 key | `plugins/permissions.rs:86-88`（读 `canonical_id`）vs `commands/plugins.rs:746`（写原始 id） | 厂商别名 `trae` / `qoder`（`providers/trae_cn/mod.rs:17`、`providers/qoder_cn/mod.rs:17`）是合法插件 ID；外部插件取名 `trae` 时，用户授权写入 `trae` 行，运行时却去读 `trae_cn` 行 → **永远读到空授权**，用户被永久拒之门外且无从得知原因 |
| P13 | `plugins/ingress/` 没有 `paths.rs` 抽象，客户端配置路径全部硬编码 | `plugins/ingress/{claude_code.rs:29,32, codex_desktop.rs:177, opencode.rs:236, mimo.rs:94, zcode.rs:237, dsh.rs:328}` | 出口侧有统一 `PathSpec`（`providers/mod.rs:62-66`），入口侧完全没有对应物；`opencode.rs:238` 与 `mimo.rs:96` 是几乎同构的三级回退 |
| P14 | `declared_capabilities` 不过滤停用态 | `plugins/snapshot.rs:188-199` vs `plugins/registry.rs:1189-1199` | 同一注册表存在两个并行读模型，对"停用"的处理规则不同；与 P5 叠加放大 |
| P15 | 插件 ID 最大长度三方不一致 | `doc:117`（63）vs `validate-manifests.mjs:21`（64）vs `domain/agent_id.rs:134`（64） | 文档是"唯一权威源"，此处三方各执一词 |
| P16 | `POOL_GATEWAY_DESIGN.md` 的入口配置路径已过期 | `doc:242`（MiMo `~/.mimocode/settings.json`）vs `plugins/ingress/mimo.rs:94,96,103`（实际 `~/.config/mimocode/mimocode.jsonc`）；`doc:247`（ZCode `~/.zcode/settings.json`）vs `plugins/ingress/zcode.rs:241,243`（实际 `~/.zcode/v2/config.json`） | 按文档排查用户机器会找不到文件 |
| P17 | 子进程环境变量白名单不含 `CODEX_HOME` | `adapter/external.rs:21-38` vs `qwitch-plugins/egress/codex-sub/plugin.mjs:45` | `subprocess.rs:868` 用 `env_clear()` 后只回填白名单；插件内 `process.env.CODEX_HOME` 恒为 `undefined`，用户的多实例设置对该插件无效且插件作者无从察觉 |
| P18 | 凭据协议与清单协议的命名风格不统一且未文档化 | `plugins/manifest.rs:317-345`（camelCase）vs `domain/mod.rs:337-377`（snake_case：`tool_id`/`access_token`/`refresh_token`） | `subprocess.rs:133-136` 恰好只对 `access_token` 做了 camelCase 双写兜底，掩盖了不一致，其它字段没有 |
| P19 | 插件仓 CI 的路径过滤不含 `src-tauri/**` | `.github/workflows/plugins-ci.yml:3-11` | 校验器刻意从 Rust 常量读期望值，但 CI 只在插件目录变动时触发——主仓把 schema 常量改成 3 时插件 CI 不跑，三个样例 manifest 仍写 2，直到用户安装时才被 `installer.rs:58` 拒绝 |
| P20 | 入口插件清单与"内置 Agent"口径不一致 | `plugins/ingress/mod.rs:110-126`（9 个）vs `domain/agent_id.rs:34`（`BuiltinAgentId::ALL` 7 个） | `claude_code` 与 `minimax_code` 不在封闭枚举里；`plugins/ingress/mod.rs:155` 的测试用 `TargetAgentId::all().len() + 2` 把差异糊掉了 |

### 3.3 前端域

| # | 问题 | 位置 | 要点 |
|---|---|---|---|
| F5 | 手动领取弹窗的 5s 轮询每次都触发一次 5-IPC 全量账号同步 | `components/DoubaoManualClaimModal.tsx:111-121`、`context/useAccountStore.ts:1926-1936`、`:285-311` | 弹窗 90s 窗口内最多 18 次轮询 ≈ **108 次 IPC**，每次 `setAccounts`/`setAdapters` 换新数组 → 账号列表整表重建，界面明显"抖" |
| F6 | 托盘与主窗口是两个独立 webview，重复持有同一份数据与同一轮询 | `App.tsx:277-294`、`usePoolPrototypeStore.tsx:1123`、`useAccountStore.ts:400-407`、`pages/dashboard/useClientStatusPolling.ts:17`、`pages/TrayPopover.tsx:160-173` | 后端的客户端进程探测（要 spawn `ps`/`pgrep`）被两个窗口各做一遍；托盘常驻隐藏却持有完整 store 快照；托盘没有接自带 visibility 门控的 `useClientStatusPolling` |
| F7 | `useApiProviderStore` 在渲染体里改模块级全局注册表 | `context/useApiProviderStore.ts:64-68`、`domain/toolRegistry.ts:60-75`、`:23-25` | 渲染期写外部可变状态在 React 18 并发渲染/StrictMode 下不保证顺序；`syncApiProviderBrandRegistry` **不比较内容**就无条件 +1（对比 `syncExposedVendorNames` 在 `toolRegistry.ts:208-217` 做了短路） |
| F8 | 日志搜索用中文原文过滤，英文界面搜不到任何东西 | `pages/Dashboard.tsx:828`、`domain/logText.ts:17-37` | `messageSanitized` 是写入时的中文成品串；界面渲染走 `formatLogMessage` 本地化。英文界面输入 "refreshed" 匹配不到，输入「已刷新」反而命中 |
| F9 | `useApiProviderStore` 读取失败只 `console.warn` | `context/useApiProviderStore.ts:79-81`、`:63` | `hasApiProviderSnapshot` 因此永远 false → API 资产页显示为"没有 API 厂商"的空态，用户会以为自己的配置被删了。**把故障伪装成正常状态** |
| F10 | `refreshAgentRunning` 静默吞错 | `context/usePoolPrototypeStore.tsx:2172-2174` | 运行态徽标可能永久停在旧值，而这个徽标正是"要不要重启客户端"的判断依据（`:1752, 1596, 2728`） |
| F11 | 日志大列表无虚拟化，上限 2000 行一次性进 DOM | `context/useLogStore.ts:16`、`pages/dashboard/LogsView.tsx:575,589`、`pages/Dashboard.tsx:923-937` | `loadMoreLogs` 只把渲染上限从 200 提到 2000，不是分页渲染；在 Windows WebView2 上是明确的卡顿源，正撞项目性能红线 |
| F12 | 账号/成员列表同样无虚拟化 | `pages/dashboard/AccountsListView.tsx:403,500,523`、`components/ledger/AccountLedger.tsx:264` | `AccountCard` 虽是 `memo`，但 props 里的数组每次都是新引用，`memo` 不生效 |
| F13 | 托盘/胶囊窗口加载完整 236KB 样式表 | `main.tsx:8`、`dist/index.html` | JS 侧已做对（`App.tsx:17-19` 的 `React.lazy`，`dist/index.html` 未预载 Dashboard chunk ✓），但样式侧是漏网——托盘 WebView 每次呼出都要解析 236KB CSS 并注册全部规则到 CSSOM |
| F14 | `RoutingPlansWorkspace` 被静态 import 进 AgentBindingsView chunk | `pages/dashboard/AgentBindingsView.tsx:61` | 1802 行的工作区进主 chunk（实测 90KB），违背"重界面独立 chunk"的既定方向 |
| F15 | `useToast` 的 `resumeToast` 在剩余时间为 0 时会立刻清空 toast | `context/useToast.ts:53-62` | 用户 hover 在 toast 消失前一刻，移开鼠标后提示被吞。**需实测确认事件时序** |

### 3.4 工程门禁与文档域

| # | 问题 | 位置 | 要点 |
|---|---|---|---|
| E1 | i18n 硬编码审计的扫描范围有盲区 | `scripts/i18n-hardcoded-audit.mjs:33`（规则 1 只扫 `.tsx`）、`:88`（规则 2 只扫 `*_META` 表） | `.ts` 文件里的中文完全不在扫描范围内——这正是 F8 的成因（`useAccountStore.ts:669,806,1012,1058,1217,1364,1424,1709,1742` 全部写死中文） |
| E2 | Rust 侧硬编码中文基线仍有 793 条 | `scripts/rust-i18n-baseline.json`（63 个文件） | 棘轮机制本身设计正确（只许减少不许新增），但存量规模说明 i18n 迁移远未完成 |
| E3 | 跨端类型是手写镜像，无漂移检测 | `src/types/pool.ts`（24 个 interface）vs `src-tauri/src/domain/pools.rs` | 只有 `exposedModels` 有 golden 契约测试（`src/data/__fixtures__/exposedModels.golden.json`）。`PoolMember`/`AgentBinding`/`RoutingTraceItem` 等改字段时没有任何自动化守卫 |
| E4 | Agent ID 三套类型并存，"内置 Agent"两个口径 | `domain/agent_id.rs:22-30`（`BuiltinAgentId` 封闭枚举 7 个）、`domain/pools.rs`（`TargetAgentId`）、`domain/agent_id.rs:108`（`AgentId` 开放字符串）；`plugins/ingress/mod.rs:111-121`（实际 9 个） | `agent_id.rs` 注释自述"只新增类型，不替换既有 `TargetAgentId`"，即**一次未完成的迁移**。`TargetAgentId` 用 263 次、`AgentId` 用 408 次，两套并行 |
| E5 | 协议权威文档与代码不同步 | `docs/PLUGIN_ARCHITECTURE_DESIGN.md`（见 P7/P8/P9） | 该文档 `:3` 自称"外部插件协议的唯一权威源"，但方法集、枚举值、格式支持三处都与代码不符 |
| E6 | 文档正文写死易变数字 | `plugins/registry.rs:211`（注释写 "7 Builtin Egress Plugins"，实际 11）、`:223`（写 6，实际 9）、`qwitch-plugins/README.md:53`（写死 `schemaVersion` 为 2）、`domain/agent_id.rs` 的 `agent_wiring/mod.rs:4-5` 名单漏 `hermes` | `AGENTS.md` §6 禁止在正文写死易变数字（代码注释性质相同）；这些注释是维护者判断清单是否完整的首要线索 |
| E7 | 真机探针测试永不进 CI | 10 个 `#[ignore]`（`gateway/tests/mod.rs:2869,2941,3023,3139,3234,3910`、`providers/doubaowork/protocol.rs:3367,3468` 等） | 厂商私有协议漂移只能靠真机发现。这是产品结构性风险（见 §5.2），但当前无自动化替代 |

---

## 4. 已做对、不要动的部分

审查刻意核实了以下方面并**全部通过**，避免优化时误伤：

**安全**

- 网关只监听 `127.0.0.1`（`gateway/mod.rs:352`，不可配置），配合 Host 头校验（`urlguard.rs:26-30` 防 `127.0.0.1.evil.com` 前缀绕过）、浏览器跨源拦截（Origin / Sec-Fetch-Cross-Site）、**读 body 之前**完成 Bearer / x-api-key 鉴权（`http_ingress.rs:489-530`）、插件停用即 403。
- 备份加密：PBKDF2-HMAC-SHA256 **600,000 轮**（`storage/backup.rs:47`，符合 OWASP 对 PBKDF2-SHA256 的现行建议）+ 16 字节随机 salt + AES-256-GCM + 12 字节随机 nonce（`:575-578`）+ **header 作为 AAD**（`:748-751`，头部被篡改会导致解密失败）+ 密文/解压双尺寸上限 + `zeroize` 清零。
- 导入时强制校验 KDF 迭代次数落在 `[100_000, 5_000_000]`（`backup.rs:478`）、nonce 长度必须为 12（`:737`）。
- 主密钥托管系统钥匙串（`platform/mod.rs:2801-2844`），macOS 保留 0600 明文镜像兜底（签名构建不落明文），原子写入 + fsync + rename（`:2738-2749`）。
- 存储层**零 SQL 拼接**（全参数绑定）；日志脱敏链完整（`storage/crypto.rs:205-495`：`mask_uid`/`mask_phone`/`mask_email`/`redact_kv_secrets`/`redact_auth_schemes`/`sanitize_log_message`）。
- 外部插件启动：argv 无 shell、`env_clear()` + 白名单回填、仅允许 6 个受控解释器（明确排除 sh/bash/cmd）、拒绝 `-c/-e/--eval` 内联执行与 URL 参数、每次执行前重算目录 SHA-256 比对钉扎值（`plugins/subprocess.rs:807-861`）；zip 导入有 Zip Slip / 符号链接 / Zip Bomb 四道防线（`installer.rs:248-316`）。
- Tauri 权限白名单是**真实生效**的：`core:default` 展开后只有只读/工具类权限（`core:window:default` 27 项全是 getter、`core:webview:default` 4 项、`core:path:default` 8 项），不含任何 create/destroy/set-* 变更类权限。

**工程纪律**

- 无 `todo!` / `unimplemented!` / `TODO` / `FIXME`（0 处）。
- 错误码登记表两侧零缺口（`ERR_GATEWAY_*` 61:61；插件+厂商 151 码三语齐全）。
- 外部插件校验器**动态解析 Rust 常量**而非复制一份（`qwitch-plugins/scripts/validate-manifests.mjs:37-49`）——这是正确的单一真相源设计。
- 近期协议修复都配了回归测试：0.13.1 的三次 fix 分别往 `gateway/tests/mod.rs` 加了 25 / 151 / 173 行测试。
- Golden 基线覆盖 7 个 egress 的 SSE 转换 + 6 个 Agent 接线 + 对外暴露模型跨端契约。
- 托盘不静态引入 Dashboard，`dist/index.html` 未预载 Dashboard chunk。
- 前端事件监听全部有卸载清理；写命令有响应乱序保护（`opSeqRef` / `accountSyncSeqRef`）；轮询有 `visibilityState` 门控。
- README 的「当前限制」章节诚实且与代码一致——抽查的三个环境变量开关（`QWITCH_GATEWAY_RESPONSES_STREAMING` / `QWITCH_GATEWAY_PRIV_STREAMING` / `QWITCH_SIGNED`）全部真实存在。
- 文档治理机制成熟：`docs/INDEX.md` 有明确状态机（现行/参考/设计/生成物/已归档），归档区按约定存放一次性审计件。

**最后一处红线的正向确认**

模型显式直出这条红线在网关侧**逐条追踪无破口**（见 §1）。

---

## 5. 系统性判断（这些比单条 bug 更值得决策）

### 5.1 "单一真相源"是规范，但代码里存在多份副本

`AGENTS.md` §2 建立了清晰的真相源表。实际有 **5 处**系统违反了它：

| 真相源 | 规范位置 | 实际副本 |
|---|---|---|
| manifest schema 版本 | `plugins/mod.rs:29` | `manifest.rs:313`、`registry.rs:23,174,1003`、`providers/mod.rs:126`、三语言 `err.ts:508`、插件仓 README |
| 内置厂商清单与顺序 | `providers/mod.rs::ALL` | `plugins/registry.rs:212-222`、`commands/plugins.rs:330`、`commands/accounts.rs:1129,1337` |
| 内置 Agent 清单 | `plugins/ingress/mod.rs::create_builtin_ingress_plugins()` | `domain/agent_id.rs:34`（7 个）、`agent_wiring/mod.rs:4-5`（漏 hermes） |
| 跨端数据类型 | `domain/pools.rs` | `src/types/pool.ts`（24 个手写 interface，无漂移检测） |
| 错误码协议 | `ERR_<CODE>|<detail>` | `ERR_UNIFIED_*` 表 + 裸 `CLIENT_RUNNING` + `gatewayPort.*` 平行键 + 裸中文轨迹明细 |

**这五条是后续所有"加一个厂商/Agent/错误码就漏改一处"类 bug 的根因。**
P3 已经演示了这条链如何实际产生"前端有后端无"的错位。

### 5.2 厂商私有协议漂移是结构性的，不会因为写代码更仔细而消失

CHANGELOG 里近几个版本反复出现同一类修复：

- MiniMax 迁移至 `code.minimax.cn`、补 `x-timestamp`/`x-signature`/`yy` 签名参数（0.13.1）
- WorkBuddy 5.13.1+ 认证目录迁移（0.12.x）
- Trae 限流 `4011` 响应识别（0.12.x）
- 豆包内容审核识别与直发策略、Codex 目录判定（0.13.1）

**11 个厂商 × N 个 Agent × 3 种协议 × 2 个平台**，乘积规模远超手工回归能覆盖的范围。
当前策略是"等用户报障 → 逆向 → 补测试"（E7：真机探针永不进 CI）。
`src-tauri/tests/fixtures/sse/` 的 golden 机制已经存在，**但只覆盖协议转换层，不覆盖厂商请求/响应形态本身**。

建议方向（不是现在就要做）：为每个厂商建立**录制的真实请求/响应样本库**，
让"上游改了协议"变成一个 CI 里可观测的 diff，而不是用户报障。

### 5.3 前端状态管理已到单体化临界点

F1 + F2 合起来是一个典型信号：**Context 变大 → memo 失效 → 隐藏分区整棵重渲 → 只能靠拆文件缓解，但重渲根因还在**。
`usePoolPrototypeStore` 的 3248 行不是"文件太大"的问题，是"一个 Provider 管 8 类状态"的必然结果。
拆成 selector 订阅（`useSyncExternalStore`）是这个阶段的关键一步，
它同时解决重渲、拆分与测试难度三件事。

### 5.4 "49.5% 的提交是 fix" 意味着什么

790 次提交里 391 次是 `fix`。结合 §5.2，这是**预期内的**——
产品要同时对抗 11 个厂商的私有协议漂移，修复率天然偏高。
但它也说明**当前形态下，每个新厂商/新 Agent 的边际成本都在上升**，
而不是下降。§5.1 的真相源收敛是唯一能扭转这个趋势的结构性动作。

---

## 6. 优化路线建议

### P0（阻断体验 / 安全边界失效，建议优先）

| 项 | 依据 | 理由 |
|---|---|---|
| P5 冷切路径补 enabled 校验 | §2.2 | 停用是用户对外置插件的唯一 kill-switch，目前在写路径失效 |
| P6 权限闸门改按记录来源判定 | §2.2 | 外部插件覆盖内置 ID 时，授权/限流/审计三条全失效 |
| G3 工具参数兼容对象形态 | §2.1 | 静默丢参数会让模型在错误前提下执行工具，且无任何提示 |
| G1 被动刷新改 `spawn_blocking` | §2.1 | 阻塞 tokio worker，踩"网关与批量任务互不阻塞"红线 |
| P10/P11 Rust 侧补齐 manifest 校验 | §3.2 | 外部插件的真正入口是 Rust，宽松校验等于没有校验 |
| P1 manifest schema 加迁移与告警通道 | §2.2 | 升版本 = 所有外部插件静默消失 |

### P1（结构性，决定后续成本）

| 项 | 依据 |
|---|---|
| 收敛 §5.1 的 5 处真相源副本（尤其 P2/P3） | 根因级改动，越晚做代价越大 |
| 拆 `usePoolPrototypeStore` + Context 改 selector 订阅（F1/F2） | 同时解决重渲、拆分、测试三件事 |
| mock 清单改由后端生成 + CI 断言 id 集合相等（F3） | "测试通过但线上出错"的直接来源 |
| 统一错误码解析链路，消灭平行键与裸中文（F4/G10） | 现有登记表已对齐，只差调用侧收口 |
| 修协议文档 P7/P8/P9/P16 | 文档是"唯一权威源"，错文档会让外部插件作者做错 |
| 跨端类型加漂移检测（E3） | 复用现成的 golden 机制即可 |

### P2（体验与可观测性）

F5/F6/F11/F12/F13（轮询与虚拟化）、F8/F9/F10（故障伪装成正常状态）、
G5/G6/G7/G9（协议语义保真）、G11/G12（延迟与计费口径）、E1（审计盲区）、
以及 P14/P15/P17/P19/P20 等一致性收尾项。

### P3（长期）

§5.2 的厂商协议样本库；
`platform/mod.rs`（5606 行）与 `providers/` 各 adapter 的公共骨架收敛
（注意：**不要**试图抽象各厂商的登录态解析——实测各厂商存储结构完全不同，
没有共同形状；真正值得收敛的只有 `hash_uid` 的 4 份复制粘贴与 5 份 `PlatformHost` 桩）。

---

## 7. 本次审查的边界

**已覆盖**：Rust 全部 161 个文件的静态阅读（重点：gateway / plugins / providers / storage /
commands / domain / scheduler / adapter / platform）、前端 context/pages/components/domain/data 全部、
文档 12 份 + 归档区、CI 三个工作流、门禁脚本 8 个、插件仓全部。

**未覆盖（需另行安排）**：
- **运行时验证**：本次全程只做静态阅读，未做压力测试与真机 trace。
  G1/G2/G11 的实际影响程度需压测量化。
- **Windows 侧行为**：只做了静态核对，Windows WebView2 的真实性能表现未实测。
- **多平台竞态**：macOS/Windows 双端文件锁与进程时序差异未做交叉验证。
- **产品决策项**：P4（外部插件近期是否需要 `webview_oauth`）、
  G7（驾驶舱是否允许跨工具比百分比）——这两项是产品定义问题，不是代码问题。
  （G6 原列于此，二次复核后已移出：它是**明确的代码缺陷**而非产品选择，见 §8.4。）

---

## 8. 二次复核：外部评审反馈的处理结论

本报告提交后收到一份外部评审反馈，逐条回到源码核验，结论如下。
**接受 3 条、修正 2 条、反驳 1 条、补强 1 条。**

### 8.1 接受（评审正确，原报告需修订）

| 评审意见 | 处置 |
|---|---|
| **F4 细节被夸大**："`ERR_PORT_UNAVAILABLE` 在预检路径会漏出裸码"不成立——`usePoolPrototypeStore.tsx:1334-1336` 的 `else` 分支已走 `localizeBackendError`，且三个端口码在 `err.ts:92-94` 均已登记 | **已修订报告**（F4 条目内加复核说明）。该条只剩"两套平行文案"问题，不存在裸码泄漏 |
| **P11 不宜在 Rust 运行时直接 `deny_unknown_fields`**：会破坏前向兼容（旧版 Qwitch 装不上带新字段的插件） | **接受**，但**改判落点**（见 8.3） |
| **P1 不必现在写 v2→v3 迁移函数**：属于过度设计，先做"跳过外部插件要走告警通道"即可 | **接受**，路线调整为 P1(b) 优先 |

### 8.2 反驳：P12 的修法会引入更严重的问题

评审建议"权限写入与读取**统一走 `canonical_id`**"。**这条不能采纳。**

核验到的三个事实：

1. `providers::canonical_id`（`providers/mod.rs:93-95`）按**厂商别名表**归一：
   `canonical_id("trae")` → `"trae_cn"`（别名声明见 `providers/trae_cn/mod.rs:17`、
   `providers/qoder_cn/mod.rs:17`）。
2. 写入路径 `commands/plugins.rs:746` 用**原始 plugin_id**；
   展示路径 `commands/plugins.rs:126-139`（`apply_plugin_permissions`）也用**原始 `dto.id`**；
   只有运行时读取 `plugins/permissions.rs:86-88` 用了 `canonical_id`。
   → 三条路径里两条用原始 id、一条用归一 id，**读写错位正是 P12 的成因**。
3. `plugins/installer.rs:40-57` 的 ID 冲突检查**只比对内置 ingress ID**（且做 `_`→`-` 归一），
   **完全不检查内置 egress 厂商 ID 及其别名**。
   → 外部插件**可以合法地叫 `trae`**，P12 是可达路径，不是理论问题。

**为什么"统一走 canonical_id"更糟**：若把写入也改成 `canonical_id`，
外部插件 `trae` 的授权就会写进 `trae_cn` 那一行——而展示路径仍按 `dto.id`（`trae`）读，
结果是**用户点了授权、界面显示为空、运行时却已生效**：
一个看不见、撤不掉的授权。比现在的"永远被拒"更危险。

**正确修法（建议采纳）**：

- **主修（推荐）**：在 `plugins/installer.rs` 的 ID 冲突检查里，
  增加"外部插件 ID 不得等于任何内置 egress 厂商 ID 或其别名"，
  沿用现有 `ERR_PLUGIN_ID_TOKEN_CONFLICT` 的模式，新增一个错误码。
  一旦杜绝 ID 撞车，写入/展示用原始 id、运行时用 `canonical_id` 就永远一致——
  **因为归一化不再有歧义**。
- **辅修（防御性）**：运行时读权限时，先用**精确 id** 查注册表记录；
  命中且 `source == External` 就用该精确 id 读权限，未命中才回退 `canonical_id`。

### 8.3 改判：P11 的正确落点

评审主张"严格报错放 `validate-manifests.mjs` CI"。**落点不对。**

`validate-manifests.mjs` 只在 `.github/workflows/plugins-ci.yml` 里跑，
而该工作流的 `paths` 只有 `qwitch-plugins/**` 与工作流自身——
**它只保护仓库自带的 3 个样例插件**。
用户从外部安装的第三方插件**永远不会经过这个校验器**。
把"严格"放在那里，等于把运行时唯一的入口（`plugins/installer.rs`）继续放空。

**建议的分工（既尊重评审的前向兼容顾虑，又守住运行时入口）**：

| 层 | 该做什么 | 该不该拒绝 |
|---|---|---|
| Rust 运行时安装器 | 补齐**语义硬校验**：`kind ↔ egressProfile/ingressProfile` 必填、`version` 合法 semver、`platforms` 取值在已知集合内、`entry` 安全（已有） | **拒绝**——这些都是内核的硬前置条件，加新可选字段不会影响它们 |
| Rust 运行时安装器 | 未知键检测：解析时保留原始 JSON key 集合，与已知字段集合求差 | **只告警不拒绝**（`ERR_PLUGIN_UNKNOWN_FIELD` 走 warning 通道） |
| JS CI 校验器 | 保持严格，作为仓库自检的第一道网 | 拒绝（现状即可） |

这样既不破坏前向兼容（未来新增可选字段不会被旧版 Qwitch 拒绝），
又让"字段拼写错误"在**用户安装的那一刻**就被看见，而不是等到"装了但不可用"。

> 注：当前 `plugins/installer.rs:76-103` 的 `validate_plugin_dir` 拿到的是已解析的
> `PluginManifest` 结构体，原始 JSON 已丢失。要做未知键检测，
> 需要在更早的读文件处保留 `serde_json::Value`——这是一处小改动，不是重写。

### 8.4 补强：G6 的性质比评审设想的更严重

评审把 G6 列进"需产品拍板"的问题（"是否要显式发关闭参数"）。**这个二分法问错了问题。**

代码其实已经做过决定：`gateway/reasoning.rs:90-92` 的注释写明"标准协议下不发送 `none`"，
而同仓库 `gateway/ir.rs:75-77` 已有"下发 `max` 会触发 HTTP 400、需夹紧到 `xhigh`"的先例——
**不发送 `none` 是正确的**，评审担心的 400 风险是真实的。

真正的缺陷是：**`degraded` 没被置位，导致路由轨迹输出 `thinking off -> off`——
一个与事实相反的结论**（详见 §3.1 的 G6 展开）。
修法是一行：`ThinkingMode::Off => plan.degraded = true`，`trace_note` 会自动改写成
`thinking off -> default`。**不需要产品决策，是明确的缺陷。**

G6 因此从"产品决策项"移出，升级为**可直接修的代码缺陷**。

### 8.5 接受但需精确化：G17 的故障形态

评审写"兼容 `\r\n\r\n`"。**精确形态是 `"\n\r\n"`（LF + CRLF 混合）**：
`relay.rs` 的 `Utf8SseDecoder` 会把 `"\r\n"` 归一成 `"\n"`，
所以 `"\r\n\r\n"` → `"\n\n"` 是**能正常工作的**；断帧的是归一后仍为 `"\n\r\n"` 的混合序列。
按错误的症状去修会漏掉真正的断帧路径。修法不变（让 relay 复用 `sse_frames::take_sse_frame`），
但落点要照 `"\n\r\n"` 找。

### 8.6 评审的批次划分：接受，并补一条

三批划分（安全边界+网关红线 → 真相源收敛+文档 → 专项重构）与本报告 §6 的 P0/P1/P2 优先级一致，**接受**。
但 P12 的修法需按 8.2 改判后再进入第一批——否则会把"用户被永久拒绝"换成"用户被隐形授权"。

另补：评审把 `G9`（Responses `incomplete` 区分 `content_filter` 与 `max_tokens`）放进第一批，
本报告原列中危。**同意上调**——`content_filter` 被误报成"输出被截断"会让客户端
反复重发被拦内容，属于会烧额度的行为缺陷，不是显示问题。

### 8.7 评审未涉及、但仍然成立的高优先级项

评审只覆盖了 61 条中的约 20 条。以下几条**未被讨论、但优先级不低**，建议一并进入排期：

| 项 | 为什么不能漏 |
|---|---|
| **P3** 内置厂商清单双副本 | 已在演示"新增厂商只加进 `ALL` → 插件中心消失、账号列表出现"这条实际故障链，是**唯一一条已产生过真实错位**的结构性缺陷 |
| **P2** `MANIFEST_SCHEMA_VERSION` 的 5 处字面量 | 与 P3 同源；改常量必漏改 |
| **F1 / F2** 前端单体 Context | 评审说"切忌与 bugfix 混在一起"——**同意**，所以它属于第三批专项；但需注意它同时是 F3（mock 漂移）与 F5/F6（重复轮询）的共同放大器 |
| **F3** mock 与后端清单漂移 | "测试通过但线上出错"的直接来源；且修复成本低（后端导出快照 + CI 断言 id 集合相等） |
| **G1** 被动刷新在 async 里调同步 SQLite | 评审归入第一批，**同意**；这条踩的是"网关与批量任务互不阻塞"这条产品红线，后果比单纯的性能问题严重 |
| **E1** i18n 审计只扫 `.tsx` 的盲区 | 是 F8（日志搜索英文界面失效）的根因；补 `.ts` 扫描是低成本高收益的门禁改动 |

---

## 9. 三次复核补遗：同期回源码核对的结果

本节在主报告的 61 条结论与 §8 二次复核之上，对**逐条抽样回源码**后的补充与修订。
抽样覆盖 §2 全部高危项（G1/G2/G3/G6/P1-P6/F1/F3/F4）、§3 约半数中危项、
§4 的安全基线、§5 的结构性判断；并重跑了门禁基线（`vitest` 529 通过、
`cargo` 未重跑、`todo!` 0 处、`rust-i18n-baseline` 793 条 / 63 文件、mock 8 egress + 7 ingress）。
**除下文列出的修订外，主报告引用的行号与结论全部复核无误。**

### 9.1 漏报：G1 同类「async 上下文直接调同步 SQLite」还有三处

G1 只指出了 `gateway/mod.rs:1536` 一处。同一模式还存在：

| 位置 | 说明 |
|---|---|
| `src-tauri/src/scheduler/mod.rs`（全文 `spawn_blocking` / `db_call` 命中 **0**） | `run_daily_claim_batch`、`run_daily_claim_switch_batch`、`run_quota_refresh_batch` 都是 `async fn`，在 `.await` 之间同步调 `db.get_account_credential` / `db.save_quota_snapshot` / `db.append_action_log_keyed` / `db.bind_account_credential`（`:482,486,518,592,722,844` 等）。**这是本类里规模最大的一处**，而且正是报告论证 G1 时所指的「批量查额/签到持锁」一侧 |
| `gateway/mod.rs:831-846` 的守护定时器 | `set_manual_override` 内 `tokio::spawn` 睡完后调 `mark_override_recovered`（`:866`）→ `previous_account_is_active`（`:853`）→ `db.list_accounts(None)`（`:860`）。生产已 `set_cockpit_sink`（`lib.rs:567`），真实会打到库 |
| `commands/mod.rs:569` `schedule_import_quota_check` | `tokio::spawn` 体内直接 `db_bg.get_account_credential(...)`（`:570-574`），同步调用 |

**建议**：G1 的修法从「单点改 `maybe_spawn_passive_quota_refresh`」扩为「把 `scheduler/mod.rs` 的批量引擎一并纳入 `db_call/spawn_blocking`」，否则「网关与批量任务互不阻塞」这条红线仍被批量侧自己踩。

### 9.2 漏报：批量领取 / 查额不校验插件停用态（与 P5 同源）

`commands/accounts.rs` 的 `claim_daily_batch`（`:1018` 起）与 `refresh_quota_batch`（`:899` 起）
拿到 `account_ids` 后只做 `dedup` / 上限校验 / `prioritize_active_trae_account_on_client`，
**没有一行 `global_is_plugin_enabled`**；`tool_adapter_map`（`commands/mod.rs:234`）用的是
不过滤停用的 `global_tool_adapters()`；`scheduler` 批循环对每账号也只判
`status != Active || !has_api_token`（`scheduler/mod.rs:482` 之后），
`authorize_external_write` 只查授权、不查 enabled。

后果与 P5 同级：被停用的外部插件，只要账号 ID 仍出现在 IPC 请求里（旧客户端、
复制列表、脚本），仍会被领取/查额。对比 `commands/pools.rs:485` 是主动过滤的，行为不一致。
**建议**：在 `claim_daily_batch` / `refresh_quota_batch` 入口按 `scheduler` 同样口径
过滤 `global_is_plugin_enabled(tool_id)`，或统一收口到调度器循环内。

### 9.3 细节更正（不影响结论，建议改对）

| 处 | 原文 | 实际（回源码核对） |
|---|---|---|
| §0 错误码 | 「`ERR_GATEWAY_*` 共 61 个」 | 去重后 **57** 个：Rust 唯一码值 57、三语 `err.gateway_*` 键 57、`docs/ERROR_CODES.md` 的 `gateway_*` 条目 57，三处一致 |
| P4 | 「`plugins/manifest.rs:196` 的 `AuthMethod` 枚举包含 `WebviewOauth`」 | `AuthMethod` 定义在 `domain/mod.rs:15-19`；`manifest.rs:196` 只是 `EgressProfile.auth_methods: Vec<AuthMethod>` 字段 |
| E3 | 「`src/types/pool.ts`（24 个 interface）」 | 该文件为 **16 个 `export interface` + 9 个 `export type`**（25 个导出）；「手写镜像无漂移检测」的实质成立，数字需改 |
| G1 定位 | 「`gateway/mod.rs:1537-1593`」 | 函数体从 `:1536` 到约 `:1598`；区间略保守，不影响定位 |

> §0 的门禁命令名 `npm run docs:i18n:check` 在 `package.json` 中**确实存在**（`i18n-error-docs.mjs`），无需更正。

### 9.4 已复核确认无误（择要，供修复时直接引用）

- G2 响应写出在 `:2863` 之后、两次 `db_best_effort(...).await` 已先 await（`:2852,2858`）。
- G3 `upstream_call.rs:646` 与 `relay.rs:117` 只认 `Value::as_str()`，对象形态参数被 `unwrap_or("{}")` / `""` 吞掉。
- G6 `reasoning.rs:88-92` 的 `Off | Auto` 分支未置 `degraded`，`:188` 的 `trace_note` 读它 → 轨迹写 `off -> off`；而 `reasoning.rs:80-84` 的早退路径用 `degraded: mode.is_enabled()` 反而置位了，**修时两处语义需一致**。
- G7 `compute_pool_bottleneck` 的 `candidate_members` 未按工具分组，`:786` 跨工具比 `remaining_percent`；红线见 `docs/CORE_DESIGN.md:62`。
- G11 `COOLDOWN_GRACE_MS = 15_000`（`gateway/routing.rs:98`）+ 60ms + 0-400ms 抖动 ≈ 15.4s。
- G17 `relay.rs:212,551,1125` 用 `find("\n\n")`；`sse_frames::take_sse_frame` 已兼容 `\n\r\n`。
- P1 `installer.rs:58-63` 硬比对 schema、`:547-561` 仅 eprintln；P2 五处字面量 `2`（`manifest.rs:313`、`registry.rs:23,174,1003`、`providers/mod.rs:126`）确认。
- P3 `registry.rs:212` 手抄 11 个 egress；`new_with_builtins` 的 `records.get(id)` 会把只在 `ALL` 新增的厂商丢掉。
- P4 `oauth.rs:498` 的 `match tool_id` + `_ => ERR_OAUTH_WEBVIEW_UNSUPPORTED`；`AuthMethod` 含 `WebviewOauth` 但无插件化承载。
- P6 `permissions.rs:80` 按 `adapter.manifest().is_builtin` 放行；`lib.rs:457` 会为声明式外部记录补挂内置 adapter（`is_builtin=true`）。
- P7/P8/P9 文档与代码三处不符；P10/P11 Rust 校验器缺 kind↔profile / semver / platforms，`declarative.rs:33` 无 profile 即静默 `None`。
- P12 写权限用原始 `plugin_id`、读用 `canonical_id`；`trae`/`qoder` 是合法外部 ID。
- P17 白名单无 `CODEX_HOME`；P19 `plugins-ci.yml` 的 `paths` 不含 `src-tauri/**`；P20 9 ingress vs 7 `TargetAgentId`，测试 `+2` 抹平差异。
- F1 `applyWorkspaceState` 每次 `setGateway/setCandidates/setRawBindings/setTraces` 新对象，Context `useMemo` 依赖含它们。
- F3 mock 缺 5 个（3 egress：`codex_sub`/`github_copilot`/`claude_sub`；2 ingress：`claude_code`/`minimax_code`）。
- F4 平行键确认（复核修订正确）；F15 `resumeToast` 在 `remaining <= 0` 时 `startTimer(..., 0)` → 立即 `setToast(null)`；E1 规则 1 只扫 `.tsx`；E2 793/63 精确。

### 9.5 对修复排期的建议

- 9.1 的三处并入 G1 同级，作为「红线级」第一批处理（批量调度器那处应优先）。
- 9.2 归入 P0 批次的「停用即摘除」条目，与 P5 一起改。
- P6 改按记录来源判闸门时，必须与 P12 主修（安装器 ID 冲突检查 + 运行时精确 id 优先）一起落地，否则仍有「外部记录 + 内置 adapter」绕过。
