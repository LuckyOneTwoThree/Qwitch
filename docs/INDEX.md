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
| `CONTRIBUTING.md` | 贡献指南：参与方式、开发环境、工程红线、提交前门禁与 PR 规范 |
| `SECURITY.md` | 安全策略：支持版本、私密漏洞报告渠道、本地信任边界与签名说明 |
| `CODE_OF_CONDUCT.md` | 社区行为准则与项目合规红线（参考 Contributor Covenant v2.1） |
| `.github/PULL_REQUEST_TEMPLATE.md` | PR 描述模板与提交前自查清单（配套 `.github/ISSUE_TEMPLATE/` 表单） |
| `docs/I18N_GUIDE.md` | 词典按域拆分后的组织方式、审计命令、新增文案规范（2026-12-12 重写） |
| `docs/UI_SYSTEM.md` | 设计 token、动效约定、Windows 性能红线，与 `npm run audit:ui` 一一对应 |
| `docs/ADAPTER_SPEC.md` | 各工具本地存储路径、错误码语义、额度解析、切号约束——厂商知识最细的一份；厂商清单指向 `providers/mod.rs::ALL` |
| `docs/PROTOCOL_FIXTURES.md` | 厂商协议录制样本库：SSE/JSON/错误/目录/额度/凭据样本的 CI 回放、录制脱敏流程与覆盖边界 |
| `docs/ARCHITECTURE.md` | 四层架构 + 代码落位 + 路由方案取代 Agent 专属池（2026-12-12 补齐） |
| `docs/PLUGIN_ARCHITECTURE_DESIGN.md` | **外部插件协议的唯一权威源**：Kernel + Ingress/Egress 模型、manifest 契约、信任与安装流程、兼容引擎（2026-12-12 升格为现行） |
| `docs/BRAND_IDENTITY.md` | 品牌色、图标形态与导出规范 |
| `docs/QUOTA_COCKPIT_DESIGN.md` | 额度常驻感知与网关驾驶舱（M1 低额度/恢复回切通知与共享底座 + M2 跨平台悬浮胶囊）需求边界与技术设计（已实现） |
| `qwitch-plugins/README.md` | 官方插件目录结构、manifest 硬约束与校验 / 打包命令 |
| `qwitch-plugins/wrappers/README.md` | 子进程插件包装入口脚本约定 |

## 参考（以代码为准，正文只写指针）

| 文档 | 说明 |
|---|---|
| `docs/CORE_DESIGN.md` | 领域状态机、防风控与切号流转、冷切换取舍；命令与表结构一律指向 `lib.rs` 与 `storage/mod.rs`（2026-12-12 精简，不再手抄清单与 DDL） |
| `docs/POOL_GATEWAY_DESIGN.md` | 三协议网关、路由方案、上游接入矩阵与 Agent 挂载规范；产品原则见 §1.3 |
| `docs/API_ASSETS_DESIGN.md` | API 资产模型、预设来源与安全边界 |

## 设计（目标态，待实现）

当前无。

## 已归档的产品与策略件

产品策略、指标口径、交互稿与已落地的技术方案统一放在归档区，**不作为开发依据**（详见文末归档说明）：

| 位置 | 内容 |
|---|---|
| `docs/archive/strategy-2026-12/` | 2026-12 节点的战略复盘：需求证据、路线图三档、指标口径、包内自洽、决策包，以及 P0-A/P0-B 技术方案与 v0.11+ 迭代规划 |
| `docs/archive/POOL_GATEWAY_PRD_UX.md` | 号池交互稿（导航结构与 Agent 数量已过时；其中两条产品原则已提炼进 `POOL_GATEWAY_DESIGN.md` §1.3） |

下一轮真正立项新规划时，从 `docs/archive/strategy-2026-12/` 启封，新建的活文档再登记到本索引。

## 生成物（禁止手改）

| 文档 | 生成命令 | 校验 |
|---|---|---|
| `docs/ERROR_CODES.md` | `npm run docs:i18n` | CI 用 `npm run docs:i18n:check` 校验生成物与词典一致 |

## 已归档（`docs/archive/`，不再维护）

一次性审计报告、历史问题诊断、UI 提案快照、已完成的技术方案与策略复盘。
归档件是**当时快照**，正文含当时的状态声明与数字，不代表现状；仅在追溯「当时为什么这么定」时查阅，正文若与现行文档或代码冲突，一律以现行文档与代码为准。

以下归档件含当时状态声明，仅作历史快照：`PROJECT_COGNITION_SUMMARY.md`（早期版本快照）、`BACKEND_ARCH_REVIEW.md` / `FRONTEND_UX_AUDIT.md`（「仍待处理」多数已落地）、`OVERSEAS_P0_PLAN.md`（「Next Round onboarding Planned」已实现）、`PROJECT_HEALTH_AUDIT_2026-12-24.md`（修复状态见 CHANGELOG）。

其中较有价值的几份：

| 文档 | 为什么还值得留 |
|---|---|
| `PROJECT_UNDERSTANDING_REPORT.md` | 项目早期完整认知快照；`PROJECT_AUDIT_REPORT.md` 里 reqwest 锁 0.12 的理由也靠这条链追溯 |
| `PERF_AND_CODEARTS_FIX_2026-11-25.md` | 一次性能与领取链路排障的完整证据链 |
| `PLUGIN_DECOUPLING_OPTIMIZATION_PLAN_V2.md` | 插件解耦的执行计划（已执行完），也是插件内核的动机来源 |
| `观测数据生命周期审查与优化方案_2026-12-11.md` | 0.11.2 观测数据清理的设计依据 |
| `Trae思考档位采集与映射.md` / `豆包思考档位实现.md` | 厂商侧逆向结论，不可再生 |
| `strategy-2026-12/` | 2026-12 节点的战略与指标复盘，下一轮立项的启封点 |
| `PROJECT_HEALTH_AUDIT_2026-12-24.md` | 全量工程审查快照：网关 / 插件 / 存储 / 前端 / 门禁五域的问题清单与优化路线建议（当时状态；修复状态见 CHANGELOG） |
| `DOUBAO_CODEARTS_CLAIM_FEASIBILITY_2026-11-27.md` | 豆包 / 码道签到可行性与厂商逆向结论（含 2026-12-06 更正横幅） |

## 已知待同步清单

按影响排序，完成一项删一项。

**已完成（2026-12-12）**

- ~~`docs/ADAPTER_SPEC.md` 指向已删除的豆包网关模块~~：厂商清单对齐 `providers/mod.rs`，并补 `providers/<tool_id>/` 目录职责。
- ~~`docs/POOL_GATEWAY_DESIGN.md` 三处失效模块路径~~：全部改为 `providers/` 实际落位。
- ~~`docs/ARCHITECTURE.md` 缺插件内核与方案制度~~：新增代码落位与「路由方案取代 Agent 专属池」两节。
- ~~README 的 Claude 桌面版配置路径写法含糊~~：补全为 `~/Library/Application Support/...`。
- ~~`POOL_GATEWAY_PRD_UX.md` 与现状冲突~~：两条产品原则并入 `POOL_GATEWAY_DESIGN.md` §1.3，原文归档。

**已完成（2026-12-17）**

- ~~`docs/CORE_DESIGN.md` 手写 IPC 命令表~~：已收敛为 §5 真相源索引，不再手抄命令清单。
- ~~`docs/PLUGIN_ARCHITECTURE_DESIGN.md` 决策 A/B 未标注状态~~：两节均已补「落地状态」标注。
- ~~`README.md` / `README.en.md` 缺「路由方案（共享方案）」系统说明~~：中英均已补。

**已完成（2026-12-24）**

- ~~2026-12-24 文档深度审计的同步项~~：README 中英、`ADAPTER_SPEC`、`PLUGIN_ARCHITECTURE_DESIGN`、`POOL_GATEWAY_DESIGN`、`ARCHITECTURE`、`CORE_DESIGN`、`API_ASSETS_DESIGN`、`QUOTA_COCKPIT_DESIGN`、`I18N_GUIDE`、`UI_SYSTEM`、`BRAND_IDENTITY`、`SECURITY`、`AGENTS`、`CONTRIBUTING`、PR 模板与 bug 表单已按代码现状同步。
- ~~`docs-link-audit` 按 basename 匹配导致未登记文档通过~~：改为按 `docs/INDEX.md` 中的完整路径登记匹配，并登记 `qwitch-plugins/README.md` 与 `qwitch-plugins/wrappers/README.md`。
- ~~`docs-number-audit` 漏掉 README 易变数字~~：补充内置订阅工具、provider presets、备份资产类数等规则。

**待办**

- `src-tauri/src/storage/backup.rs` 注释中的内置适配器数量与 `ROTATING_RT_TOOLS` 实际项数不符（代码注释，待后续代码波次处理）。
- `npm run docs:i18n:check` 在无 `node_modules` 的干净 worktree 需先 `npm ci`（环境提示，非文档缺陷）。

新增或改名文档时请同步本索引。
