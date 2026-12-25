# Qwitch 核心契约与数据模型（精简参考）

> **状态**：参考（以代码为准，最后核对 2026-12-24）
>
> 本文只保留需要人读的语义与取舍：账号状态机、防风控与切号流转、以及这些设计为什么长成这样。数据结构、表结构、命令清单与插件协议一律以代码为准，索引见文末。

---

## 1. 领域状态机

### 1.1 账号状态

账号状态（`src-tauri/src/domain/mod.rs` 的 `AccountStatus`）取值：

- `active`：凭据有效，可参与查额、领取与网关调度。
- `expired`：上游 401 或本地判定过期，需用户重新登录 / 重新导入。
- `risk_paused`：403、验证码或疑似风控，已自动熔断暂停。
- `disabled`：用户手动停用；批量动作与调度全部跳过。

「今日是否已领」是另一套语义（`ClaimStatus`：`unknown` / `available` / `claimed` / `unsupported`），只用于领取的幂等判定，**不代表账号是否可用**。两者混用会让「今天领过了」被误读成「账号废了」。

### 1.2 状态流转规则

- 只有 `active` 才进入批量查额与领取队列；`disabled` 与 `risk_paused` 不会被「重复导入同一个号」复活。
- 适配器返回 `AUTH_EXPIRED` → 置 `expired`；返回 `RISK_TRIGGERED` / `RATE_LIMITED` → 置 `risk_paused`，立即中止该账号后续请求并等人工处理，绝不自动重试。
- 连通性测试（测通）是唯一会「往回恢复」的路径：成功可把 `expired` / `risk_paused` 拉回 `active`，但 `disabled` 永不被测试结果改写——用户的手动禁用优先级最高。

### 1.3 调度侧词汇

成员梯队（`t1_primary` / `t2_backup` / `t3_fallback`）、方案调度策略（`PoolStrategy`）、会话亲和模式（`AffinityMode`）等枚举及其默认值以 `src-tauri/src/domain/pools.rs` 为准；方案的持久化形态见 `account_pools`、`pool_members`、`pool_model_policies`。

---

## 2. 防风控流转（为什么这样排队）

1. **幂等先查后领**：发领取请求前必须先查状态，确认「未领取」再领，避免重复发包被判定为刷接口。
2. **串行错峰**：一键领取按队列严格串行，相邻请求之间注入随机抖动（后端强制下限，不接受前端传任意小值）；同一工具一旦出现风控 / 限流错误就熔断该工具剩余账号；批量任务重入直接拒绝，而不是排队堆积。
3. **错误即刻熔断**：`401`（凭据失效）、`403`（权限 / 风控拒绝）与验证码挑战一律不重试——重试只会把「暂时限流」升级成「账号被封」。
4. **会话特征保真**：请求头与凭据格式尽量贴合本机官方客户端原生特征，不伪造异常并发或批量探测。

这条串行队列（`src-tauri/src/scheduler/`）与网关推理是**两条互不阻塞的通道**：SSE 长连接必须并发异步执行，既不能被批量签到阻塞，也不能反过来阻塞查额。

---

## 3. 切号流转（为什么必须冷切）

本机切号是四步事务：`探测 (Detect) → 备份原值 (Stash) → 写会话 → 重启与校验`，由 `src-tauri/src/commands/switch.rs` 编排、适配器的 `apply_session` / `backup_session` / `restore_session` 落地。

取舍理由：

- **必须先停进程**：桌面客户端运行时会持有会话文件并把内存态回写磁盘。不停进程就写，切换结果会被客户端覆盖，甚至留下半新半旧的凭据。因此先优雅退出并等待文件锁释放，再写入。
- **不偷偷杀进程**：客户端仍在运行且用户没有显式允许强杀时，直接返回 `CLIENT_RUNNING` 让用户确认（提醒先保存 IDE 里未保存的内容），而不是后台强杀。
- **失败要能回滚**：写入前备份目标文件；任一步失败用备份还原，避免把用户原本可用的登录态写坏。
- **只报「写成功」不够**：返回值包含 `switched`、`liveness_confirmed` 与 `note`，要确认进程真的重新起来了，否则用户以为切好了却打不开客户端。
- **同一账号只刷新一次**：网关并发请求与手动刷新额度共享按 `account_id` 的凭据刷新单飞，避免同一账号被并发刷新两次——不少厂商的 refresh token 是一次性的，并发刷新会互废。

---

## 4. 不推翻的两条产品原则

两条产品原则（模型显式直出、禁止跨工具比较剩余百分比）的唯一权威表述见 [POOL_GATEWAY_DESIGN.md](POOL_GATEWAY_DESIGN.md) §1.3，本文不再重复。

---

## 5. 真相源索引

| 想知道什么 | 看哪里 |
| --- | --- |
| 领域模型与枚举 | `src-tauri/src/domain/`（`mod.rs`、`pools.rs`、`api_providers.rs`、`agent_id.rs`、`model_meta.rs`） |
| 表结构、索引与迁移 | `src-tauri/src/storage/mod.rs`；schema 版本常量与升级前快照策略见同文件的 `SCHEMA_VERSION` / `guard_schema_version_and_snapshot` |
| IPC 命令清单 | `src-tauri/src/lib.rs` 的 `generate_handler!`（与 `src-tauri/build.rs` 的 `APP_COMMANDS`、`src-tauri/capabilities/*.json` 对齐，`src-tauri/tests/command_acl.rs` 守护） |
| 适配器契约与平台抽象 | `src-tauri/src/adapter/mod.rs`、`src-tauri/src/platform/` |
| 插件 manifest 与执行协议 | [PLUGIN_ARCHITECTURE_DESIGN.md](PLUGIN_ARCHITECTURE_DESIGN.md)；schema 版本常量见 `src-tauri/src/plugins/mod.rs` |
| 内置厂商清单与顺序 | `src-tauri/src/providers/mod.rs` 的 `ALL` |
| 内置 Agent 接入清单 | `src-tauri/src/plugins/ingress/mod.rs` 的 `create_builtin_ingress_plugins()` |
| Agent 标识类型（内置封闭枚举 vs 开放边界） | `src-tauri/src/domain/agent_id.rs`：`TargetAgentId` 是内置 Agent 的封闭枚举（清单以 `TargetAgentId::all` 为准），`AgentId` 是注册表 / 命令 / 存储 / 网关边界使用的开放校验字符串；两者线格式均为 snake_case 字符串，通过 `AgentId::builtin` 与 `From<TargetAgentId>` 互转 |
| 对外暴露模型（`/v1/models` 与客户端配置）的跨端契约 | `src-tauri/src/domain/pools.rs` 的 `build_exposed_models_golden()` 与 `src/data/__fixtures__/exposedModels.golden.json`；前端 `src/data/mockPoolData.golden.test.ts` 用同一份输入复算比对 |
| 跨端类型形状契约（`src/types/pool.ts` ↔ `domain/pools.rs`） | `src-tauri/tests/type_contract.rs` 生成 `src/data/__fixtures__/poolTypes.golden.json`；前端 `src/types/poolTypes.golden.test.ts` 用 TypeScript AST 解析并比对 |
| 暴露模型里的厂商显示名 | 后端 `src-tauri/src/domain/pools.rs` 的 `tool_display_name()`（经 `PoolWorkspaceState.tool_display_names` 下发）；前端 `src/domain/toolRegistry.ts` 的 `getExposedVendorName()` 读取，缺失时才回退 i18n 品牌元数据 |
| 错误码目录 | [ERROR_CODES.md](ERROR_CODES.md)（生成物，禁止手改） |

早期版本的 TypeScript 工具枚举、`ToolAdapter` 手抄代码、SQLite DDL、命令清单与 JSON-RPC 协议样例已从本文删除：这些内容会随代码静默变错，需要时直接读上表指向的位置。
