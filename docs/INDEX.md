# 文档索引与状态

> 这份索引的唯一目的：**让读者在打开任何一份文档前，先知道它还能不能信。**
> 新增或改名文档时请同步登记；状态过期比文档缺失更危险。

## 状态定义

| 状态 | 含义 | 能不能照着改代码 |
|---|---|---|
| **现行** | 与当前代码/产品一致，随变更同步维护 | 可以 |
| **参考** | 主体仍成立，但有已知待同步点（见文末清单） | 可参考，涉及待同步点以代码为准 |
| **设计** | 目标态设计，部分已落地、部分未落地 | 不能，先确认落地状态 |
| **生成物** | 脚本生成，禁止手改 | 改脚本后重新生成 |
| **已归档** | 一次性产物或已被取代，**不再维护** | 不能，仅作历史证据 |

## 现行（可直接依据）

| 文档 | 说明 |
|---|---|
| `README.md` / `README.en.md` | 产品门面：能力矩阵、快速开始、支持的工具与 Agent。中英需成对更新 |
| `CHANGELOG.md` | 按版本倒序的发布说明；发版时补段落 |
| `docs/I18N_GUIDE.md` | 词典按域拆分后的组织方式、审计命令、新增文案规范（2026-12-12 重写） |
| `docs/UI_SYSTEM.md` | 设计 token、动效约定、Windows 性能红线，与 `npm run audit:ui` 一一对应 |
| `docs/ADAPTER_SPEC.md` | 各工具本地存储路径、错误码语义、额度解析、切号约束——厂商知识最细的一份；厂商清单与目录已于 2026-12-12 对齐 `providers/` |
| `docs/ARCHITECTURE.md` | 四层架构 + 代码落位（3.1）+ 路由方案取代 Agent 专属池（3.2），2026-12-12 补齐 |
| `docs/BRAND_IDENTITY.md` | 品牌色、图标形态与导出规范 |

## 参考（有已知待同步点）

| 文档 | 待同步点 |
|---|---|
| `docs/CORE_DESIGN.md` | 手写的 IPC Commands 清单只覆盖 94 个注册命令中的 14 个，建议改为「以 `lib.rs` 的 `generate_handler!` 为准」+ 保留核心分组 |
| `docs/POOL_GATEWAY_DESIGN.md` | 消费端 Agent 清单待与 `agent_wiring/` 现状核对（模块路径已于 2026-12-12 对齐 `providers/`） |
| `docs/API_ASSETS_DESIGN.md` | 与 `api_providers` / 凭据复用现状基本一致，细节以代码为准 |

## 设计（目标态，落地程度不一）

| 文档 | 落地状态 |
|---|---|
| `docs/PLUGIN_ARCHITECTURE_DESIGN.md` | 插件中心、外部插件导入与同 ID 覆盖**已落地**；「一键恢复内置」等细节见 `plugins/registry.rs`。正文尚未逐节标注落地状态 |
| `docs/POOL_GATEWAY_PRD_UX.md` | **已过时**：仍写「5 个一级功能域」与「账号调度」，现状为侧栏两段（4+2）且调度并入方案工作区。待同步或并入 `POOL_GATEWAY_DESIGN.md` |

## 策略与规划（当前轮）

第一轮文档已并入各自第二轮的「附：第一轮保留要点」小节后删除，**只保留下表 5 份合并版**：

| 文档 | 说明 |
|---|---|
| `docs/strategy/需求清单与用户证据卡（第二轮·全景）.md` | 用户原话证据与需求候选（含第一轮证据卡附录） |
| `docs/strategy/路线图三档与优先级矩阵（第二轮·合并重排）.md` | F 编号功能的三档排序与晋级信号 |
| `docs/strategy/指标口径表（第二轮·合并）.md` | M 编号指标的定义、公式、数据源与校验等式 |
| `docs/strategy/包内自洽检查（第二轮）.md` | 上述三件之间的对齐结论与待补项 |
| `docs/strategy/产品战略决策包（第二轮·增补）.md` | 结构性缺口视角与决策依据（含第一轮现状诊断附录） |
| `docs/strategy/P0-A_全资产加密备份与换机迁移技术方案.md` | 已实现，留作设计依据 |
| `docs/strategy/P0-B_网关用量与性能面板技术方案.md` | 已实现主体，留作设计依据 |
| `docs/strategy/v0.11+功能迭代规划与深度审查.md` | 上一轮迭代范围界定 |

## 生成物（禁止手改）

| 文档 | 生成命令 | 校验 |
|---|---|---|
| `docs/ERROR_CODES.md` | `npm run docs:i18n` | CI 会重新生成并 `git diff --exit-code` |

## 已归档（`docs/archive/`，不再维护）

一次性审计报告、历史问题诊断、UI 提案快照、已完成的一次性计划，共 26 份。
仅在追溯「当时为什么这么定」时查阅；其中较有价值的几份：

| 文档 | 为什么还值得留 |
|---|---|
| `PROJECT_UNDERSTANDING_REPORT.md` | 项目早期完整认知快照 |
| `PERF_AND_CODEARTS_FIX_2026-11-25.md` | 一次性能与领取链路排障的完整证据链 |
| `PLUGIN_DECOUPLING_OPTIMIZATION_PLAN_V2.md` | 插件解耦的执行计划（已执行完） |
| `观测数据生命周期审查与优化方案_2026-12-11.md` | 0.11.2 观测数据清理的设计依据 |
| `Trae思考档位采集与映射.md` / `豆包思考档位实现.md` | 厂商侧逆向结论，不可再生 |

其余归档件按日期与主题命名，无外部引用。

## 已知待同步清单

按影响排序，完成一项删一项。

**已完成（2026-12-12）**

- ~~`docs/ADAPTER_SPEC.md` 指向已删除的豆包网关模块~~：厂商清单 7 → 10，并补 `providers/<tool_id>/` 目录职责。
- ~~`docs/POOL_GATEWAY_DESIGN.md` 三处失效模块路径~~：全部改为 `providers/` 实际落位。
- ~~`docs/ARCHITECTURE.md` 缺插件内核与方案制度~~：新增 3.1「代码落位」与 3.2「路由方案取代 Agent 专属池」。
- ~~README 的 Claude 桌面版配置路径写法含糊~~：补全为 `~/Library/Application Support/...`。

**待办**

1. `docs/CORE_DESIGN.md`：IPC Commands 手写清单只覆盖 94 个注册命令中的 14 个。建议改为「完整清单以 `src-tauri/src/lib.rs` 的 `generate_handler!` 为准」并把表格降级为核心命令分组说明，同时补 `gateway_usage_daily`、插件三张表与索引变更。
2. `docs/POOL_GATEWAY_PRD_UX.md`：一级导航需改为现状两段（账号资产 4 项 + 系统管理 2 项），「账号调度」表述改为方案工作区；与 `POOL_GATEWAY_DESIGN.md` 有重叠，可考虑合并。
3. `docs/PLUGIN_ARCHITECTURE_DESIGN.md`：决策 A（导入/卸载协议）与决策 B（内置插件生命周期）均已落地，需逐节标注状态，否则读者无法区分设计与现状。
4. `README.md` / `README.en.md`：尚无「路由方案（共享方案）」概念的系统说明，只有零散提及；补一小节并中英同步。
