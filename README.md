<div align="center">

<img src="docs/assets/qwitch-icon.png" alt="Qwitch" width="112" />

# Qwitch

### 多个 AI 账号，一个本地入口。

查额度、领签到、切换桌面登录，再把订阅模型接进 Codex、Claude、OpenCode。<br>
账号、凭据和日志保存在本机，不上传到云端。

<sub>Qwitch is a local-first desktop app for managing multiple AI tool accounts and serving their subscription models through a local gateway.</sub>

[![Release](https://img.shields.io/github/v/release/LuckyOneTwoThree/Qwitch?label=release&color=111111)](https://github.com/LuckyOneTwoThree/Qwitch/releases/latest)
[![CI](https://github.com/LuckyOneTwoThree/Qwitch/actions/workflows/ci.yml/badge.svg)](https://github.com/LuckyOneTwoThree/Qwitch/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-MIT-111111)](LICENSE)
![macOS](https://img.shields.io/badge/macOS-000000?logo=apple&logoColor=white)
![Windows](https://img.shields.io/badge/Windows-0078D4?logo=windows&logoColor=white)

**[⬇ 下载安装包](https://github.com/LuckyOneTwoThree/Qwitch/releases/latest)**

**简体中文** · [English](README.en.md)

</div>

<details>
<summary>目录</summary>

- [Qwitch 适合你吗](#qwitch-适合你吗) · [快速开始](#快速开始) · [支持的账号与 Agent](#支持的账号与-agent)
- [它怎么工作](#它怎么工作) · [能做什么](#能做什么) · [安全与隐私](#安全与隐私)
- [常见问题](#常见问题) · [开发](#开发) · [文档](#文档) · [当前限制](#当前限制)

</details>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screenshots/dashboard-dark.png?v=2">
  <img src="docs/assets/screenshots/dashboard-light.png?v=2" width="900" alt="Qwitch 主窗口：账号额度、签到状态与桌面登录切换">
</picture>

<p align="center"><sub>主窗口 · 账号额度与签到总览（跟随系统明暗主题）</sub></p>

> **关于版本**：本 README 描述 `main` 分支当前代码状态。CHANGELOG 中列在「未发布」下的改进尚未进入最新安装包（v0.9.9）；下方截图取自当前代码的浏览器 Mock 预览，账号与额度均为示例数据。

## Qwitch 适合你吗？

同一个 AI 工具开了多个账号，额度、签到和登录状态分散在不同地方；Codex、Claude、OpenCode 又各自需要一套配置。Qwitch 把这些事情放到一个桌面应用里：

- 一个窗口查看多个工具的账号、额度与签到。
- 手动领取每日积分或 Credits，不用逐个打开客户端。
- 一键切换桌面登录，失败自动回滚。
- 本机网关把已有订阅模型接给多个 Agent，改配置前先备份。
- 账号工具与 Agent 接入统一以插件清单管理，也可安装外部插件扩展（实验性）。

适合同时使用多个工具、多个账号或多个 Agent 的人；如果你只有一个账号、只用一个官方客户端，Qwitch 帮助不大。它不做云端同步、团队共享、远程网关或批量注册，也不绕过平台计费与限制。

这里的 Agent 指 Codex、Claude、OpenCode、DeepSeek Harness、MiMo Code、ZCode 这类会调用模型的桌面应用。

## 快速开始

1. **安装**：从 [Releases](https://github.com/LuckyOneTwoThree/Qwitch/releases/latest) 下载对应平台安装包（macOS Apple Silicon 11+ / Intel 10.15+，Windows x64 10+）。
2. **导入账号**：「账号资产 → 导入账号」选择工具，按提示登录、读取本机客户端，或粘贴 Token。
3. **查看额度与签到**：账号卡片显示额度、套餐周期与今日签到；点「领取」或顶部按钮批量操作。
4. **切换桌面账号**：点「切换」，自动关闭客户端 → 备份 → 写入 → 重启，失败自动恢复。
5. **接入 Agent（可选）**：启动本地网关，选模型、设默认与主备顺序，然后重启客户端。网关默认关闭。

> macOS 安装包未签名，首次打开若被 Gatekeeper 拦截，按 [FAQ](#常见问题) 放行；Windows 首次安装 SmartScreen 可能提示「仍要运行」。软件更新在启动后查询 GitHub Releases，Windows 校验 SHA256 后自动升级，macOS 给出对应架构安装包与放行步骤。

## 支持的账号与 Agent

### 订阅账号与 API 资产

上游资产分两类：7 个内置桌面客户端「订阅账号」，以及独立管理的「API 资产」——34 组厂商预设（国内官方 / Coding Plan / 国际官方 / 聚合中转 / 本地自定义），也支持任意 OpenAI / Anthropic / Responses 兼容中转与同厂商多 Key 号池。API 资产页按「厂商目录 + 详情」布局，支持搜索、分类与多 Key 批量录入、逐把测通。

| 工具 | 额度与签到 | 导入方式 | 切换桌面登录 | 加入号池 |
| --- | --- | --- | --- | --- |
| **Trae CN** | 额度与套餐；每日签到 Credits | 内置网页登录 / 本机读取 / Token | 支持 | 支持 |
| **WorkBuddy** | 签到状态；每日签到与积分领取 | 内置登录 / 本机凭据 / Token | 支持 | 支持 |
| **Qoder CN** | 活动 Credits；一键领取 | 本机读取 / 内置 OAuth（PKCE）授权 / PAT | 支持 | 支持 |
| **MiniMax Code CN** | 积分水位；每日签到 | 本机读取 / 内置设备码授权 / Token | 支持 | 支持 |
| **LobsterAI（有道龙虾）** | 积分水位；每日签到 | 内置 OAuth 授权 / 本机读取 / Token | 支持 | 支持 |
| **豆包工作** | 多类额度与额度包；每日签到（绑定桌面端登录账号） | 内置网页登录（Cookie） / 本机读取 / Cookie 或 cURL | 支持（需本机登录快照） | 支持 |
| **码道 CodeArts** | 积分水位；每日签到一键领取 | 本机读取 / 独立 OAuth / Token | 支持（仅 macOS，需本机会话快照） | 支持（本机只读 / 独立 OAuth） |
| **API 资产（多厂商）** | 连通性与延迟探测（不模拟进度条） | 34 组预设或自定义 Base URL + 多 Key 批量导入 / 逐把测通 | — | 支持（T1 平权，多 Key 主备/轮询） |

说明：

- 7 个内置工具均以 **Rust 原生协议**接入网关；v0.9.0 起与 Agent 接入统一走插件清单，可在插件中心启停。
- **豆包工作**：原生 HTTP/SSE 上游，支持流式 / 非流式与临时会话清理；切号需先「关联本机」（保存整份 profile 快照），只写 Cookie 不足以进入登录态。
- **码道 CodeArts**：华为云签名上游，支持 `USER_LOGIN` 每日签到；本机只读凭据可直接参与调度且不消耗一次性 `refreshToken`；macOS 支持双向切号并自动回吸轮换令牌。
- **API 资产测通**：除模型目录外会发一次极小补全，避免「Key 无余额 / 无权限」假阳性；只有上游明确拒绝（401/402/403）才降级账号状态。
- Trae / Qoder 国际版无每日签到，暂未内置。

<details>
<summary>API 资产页：厂商目录 + 详情（深色）</summary>

<img src="docs/assets/screenshots/api-assets-dark.png?v=2" alt="API 资产页：左侧厂商目录，右侧当前厂商的 Key、模型与端点配置" />

</details>

### 接入的 Agent

Qwitch 可以写入 6 个桌面客户端的配置，另外提供通用 OpenAI / Anthropic 端点。

| Agent | 接口 | Qwitch 会做什么 |
| --- | --- | --- |
| **Codex 桌面版** | OpenAI Responses | 写入独立的 `qwitch` provider 和模型清单；没有匹配的模型时，仍走 Codex 自己的登录。 |
| **Claude 桌面版** | Anthropic Messages | 写入网关配置；非 Anthropic 模型会换成 `mythos-qwitch-*` 名称通过白名单；macOS 使用独立副本，不影响原客户端。 |
| **DeepSeek Harness (DSH)** | OpenAI Chat | 修改 profile 里的 `llm-pi-ai` 段和凭据文件，只动 Qwitch 自己写入的部分。 |
| **OpenCode** | OpenAI Chat | 写入 `opencode.jsonc` / `opencode.json` 的 provider，兼容 v1 和 v2 两种结构。 |
| **MiMo Code** | OpenAI Chat | 写入 `~/.config/mimocode/mimocode.jsonc`，重启后生效。 |
| **ZCode** | Anthropic Messages | 写入 `~/.zcode/v2/config.json` 与 `provider_config.json`，重启后生效。 |
| **通用端点** | OpenAI / Anthropic | 给出 `BASE_URL` 和 Key，供任意兼容客户端使用。 |

所有写入都会先加密备份并显示配置差异；原文件解析失败即中止，不会用空配置覆盖。写入后会按目标客户端的真实约束做落盘自检（枚举取值、关键字段、provider 段代际），不通过就回滚并报出具体字段，避免静默写坏配置。

需要接入其它 OpenAI / Anthropic 兼容客户端（如 IDE、CLI 工具）时，可以编写声明式「入口插件」扩展，不用改 Qwitch 本体，见[插件扩展](#插件扩展实验性)。

<details>
<summary>各 Agent 的配置文件位置</summary>

| Agent | 文件 |
| --- | --- |
| Codex 桌面版 | `~/.codex/config.toml` + `~/.codex/qwitch_models.json` |
| Claude 桌面版 | `Claude/claude_desktop_config.json` + `Claude-3p/` |
| DeepSeek Harness | `~/.dsh/profiles/*/cordis.patch.yml` + `.env` + `.credentials.yaml` |
| OpenCode | `opencode.jsonc` / `opencode.json` |
| MiMo Code | `~/.config/mimocode/mimocode.jsonc` |
| ZCode | `~/.zcode/v2/config.json` + `~/.zcode/v2/provider_config.json` |

</details>

## 它怎么工作

Qwitch 由四部分组成：

- **账号库**：账号、加密凭据、额度快照与操作日志存于本机 SQLite；主密钥优先放系统钥匙串。
- **本地网关**：只监听 `127.0.0.1:8187`，在 OpenAI Chat / Responses / Anthropic Messages 之间互转，按模型与号池规则选号后转发上游。
- **Agent 接入**：直接写入 6 个客户端的配置（网关地址、令牌、模型清单），改前备份、解绑还原。
- **插件底座（实验性）**：入口 / 出口插件经同一兼容引擎评估后参与路由；内置工具也走这套清单，外部插件默认不加载。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/diagrams/architecture-dark.svg">
    <img src="docs/assets/diagrams/architecture-light.svg" width="900" alt="Qwitch 整体架构：Agent 客户端经本地三协议网关与号池调度接入订阅账号、API 资产与双端插件">
  </picture>
  <br><sub>整体架构 · Agent 客户端经本地三协议网关与号池调度接入订阅账号、API 资产与双端插件</sub>
</p>

网关只接受本机请求，每个 Agent 使用独立令牌；号池只在同一工具内选账号，不会跨工具顶替，也不会偷换模型。

## 能做什么

| 能力 | 一句话 | 详见 |
| --- | --- | --- |
| 账号与额度 | 多工具账号集中查看额度、签到状态，手动领取 | [↓](#账号额度和签到) |
| 桌面切号 | 事务式切换登录，失败自动回滚 | [↓](#切换桌面账号) |
| 本地网关 | 三协议互转 + 号池选号、冷却、凭据刷新 | [↓](#本地网关与号池) |
| Agent 接入 | 6 个客户端配置写入，改前备份、可还原 | [↓](#agent-接入与还原) |
| 插件扩展 | 声明式 / 脚本插件扩展入口与出口（实验性） | [↓](#插件扩展实验性) |
| 路由观测 | 逐跳记录模型、账号、耗时与 token 用量 | [↓](#路由观测) |
| 托盘 | 不打开主窗口也能查额、领取、切号、管网关 | [↓](#托盘) |

### 账号、额度和签到

- **三种视图**：列表（水位台账，同列对齐、可排序）、分组（默认）、平铺（卡片墙）；侧栏可收起为图标栏（`⌘\`）。
- **账号详情**：`Enter` 或双击打开抽屉，查看额度桶、设备身份、续期方式与最近操作；`⌘K` 命令面板可搜账号、领取、刷新、启停网关。
- **批量操作**：勾选后用浮动条批量查额、领取、停用，显示进度与失败原因；豆包工作支持串行冷切领取后自动切回。
- **签到与额度**：区分「可领 / 已领 / 待核实 / 不支持」；只展示服务端真实数值，不把百分比伪装成余额。
- **操作日志**支持归档、恢复、筛选与导出，保留策略可配置。

### 切换桌面账号

切换是事务式的：关闭客户端 → 备份当前会话 → 写入目标账号 → 拉起并确认存活；任一步失败都会恢复原会话。批量切号串行执行并带随机等待。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/diagrams/switch-flow-dark.svg">
    <img src="docs/assets/diagrams/switch-flow-light.svg" width="900" alt="桌面切号事务管线：关闭客户端、加密备份、写入凭据、拉起客户端、存活确认，任一步失败自动回滚">
  </picture>
  <br><sub>切号事务管线 · 五步串行落盘，第 02–05 步任一异常自动回滚恢复原会话</sub>
</p>

### 本地网关与号池

- **三协议互转**：OpenAI Chat / Responses / Anthropic Messages，支持流式与工具调用。
- **7 个内置订阅工具**全部走 Rust 原生上游协议，不经过第三方桥接。
- **号池**：同工具多账号按主备顺序、剩余额度或轮询选择；同一会话优先留在同一账号，复用上游 Prompt Cache。
- **故障转移**：429 冷却换号、401 单飞刷新凭据并写回加密库、502/503 透传上游错误摘要；可配置通用 API Key 兜底。
- **防互踢**：「跳过桌面端活跃账号」默认开启，仅在客户端进程确实运行时避让；LobsterAI、Qoder CN 免除跳过。
- 文本形式的工具调用（DeepSeek DSML）会反解为结构化 `tool_calls`，流式 `usage` 会回填到路由日志。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/diagrams/gateway-flow-dark.svg">
    <img src="docs/assets/diagrams/gateway-flow-light.svg" width="900" alt="本地网关请求与故障转移链路：入站鉴权、三协议 IR 转译、号池选号、上游转发及 429/401/5xx 自动回流处理">
  </picture>
  <br><sub>网关决策链路 · 鉴权、三协议 IR 转译、号池选号与 429 / 401 / 5xx 自动故障转移</sub>
</p>

### Agent 接入与还原

- **模型方案**：按工具勾选模型、设默认与主备顺序，一套方案可跨订阅复制 / 同步。
- **真实模型目录**：自动探测上游模型（实时与本地缓存），标注来源，可按「已勾选 / 免费低倍率 / 主力旗舰」筛选；多档位上下文窗口会区分展示并写入配置。
- **安全写入**：改前显示差异、加密备份；支持漂移检测、一键修复、解绑还原与强制清除。还原会清理 Claude 非法 `deploymentMode`、DSH 悬空默认模型，并按版本写 OpenCode 的 `provider` / `providers`。
- **生效跟踪**：记录写入时的运行进程，客户端重启后「待重启生效」自动转为已生效。
- **兼容徽章**：每个工具显示兼容 / 降级可用 / 不兼容，跨协议降级一目了然。
- 修改网关端口后可一键重启正在运行的客户端；未安装的客户端不显示重启按钮。

<p align="center">
  <img src="docs/assets/screenshots/agents-dark.png?v=2" alt="Agent 接入与号池调度：左侧 Agent 列表，右侧订阅工具下拉与模型勾选" />
  <br><sub>Agent 接入与号池调度 · 模型方案可按订阅复制 / 同步</sub>
</p>

### 插件扩展（实验性）

本地插件中心（「设置与环境 → 插件中心」）支持两类插件，均有声明式与脚本两种形态：

- **入口插件**：把更多客户端接入网关，声明协议、能力需求与配置写法。
- **出口插件**：把订阅或 API Key 变成号池出口，声明上游协议与能力。

安全边界：外部插件默认不加载，安装需系统原生对话框确认；插件目录按内容 SHA-256 钉扎，启动与每次调用前校验，篡改即拒绝；入口命令走白名单并清洗环境变量；声明式配置路径仅限 `.json` / `.jsonc`。入口与出口的每个组合都会实时评估，标注兼容 / 降级可用 / 不兼容。

示例见 [`examples/plugins/`](examples/plugins/)，完整设计见 [`docs/PLUGIN_ARCHITECTURE_DESIGN.md`](docs/PLUGIN_ARCHITECTURE_DESIGN.md)。

### 路由观测

每次经过网关的请求（含 503 无可用账号）都会记录来源 Agent、订阅工具、模型、最终账号、协议转换、每一跳结果、耗时与 token 用量，时间按北京时间显示。支持按 Agent / 工具 / 关键词 / 只看失败 / 只看 Failover 筛选，点开可看完整链路。

内置连通性测试：正常直连、注入 429、注入 401 刷新、同会话连续发包，用来确认冷却跳过与缓存亲和。排障可设 `QWITCH_TRACE_TRAE_RAW` 落上游原始事件流（含完整对话，仅本地临时开启）。

<p align="center">
  <img src="docs/assets/screenshots/routing-dark.png?v=2" alt="路由观测：请求列表、KPI 统计与单条请求的决策链路" />
  <br><sub>路由观测 · 每次请求的来源、模型、账号与每一跳决策都留痕</sub>
</p>

### 托盘

关闭主窗口后默认收进托盘。左键打开弹层，右键打开原生菜单。弹层分「账号与签到」和「Agent 接入」两个页签：前者查额、领取、切号；后者查看网关与接入状态，启停网关、热切模型、修复漂移、启动 / 重启客户端或解绑。右键菜单可打开主面板、Agent 接入、启停网关或退出。

| 账号与签到（浅色） | 账号与签到（深色） | Agent 接入（深色） |
| :---: | :---: | :---: |
| <img src="docs/assets/screenshots/tray-light.png?v=2" width="240" alt="托盘账号与签到 浅色" /> | <img src="docs/assets/screenshots/tray-dark.png?v=2" width="240" alt="托盘账号与签到 深色" /> | <img src="docs/assets/screenshots/tray-agents-dark.png?v=2" width="240" alt="托盘 Agent 接入 深色" /> |

### 设置与环境

常用选项：语言（简中 / 繁中 / English / 跟随系统，覆盖界面、托盘与系统弹窗）、主题、关闭窗口行为、开机自启、网关端口、自动刷新、自动签到、日志保留与客户端路径。改端口会先检测占用，成功后同步所有已挂载 Agent。插件中心负责插件安装 / 启停，关于与更新提供适配器清单与版本检查。

<p align="center">
  <img src="docs/assets/screenshots/settings-dark.png?v=2" alt="设置与环境：主题、语言、网关端口、占用检测与客户端路径" />
  <br><sub>设置与环境 · 五个分区，网关端口修改会检测占用并重启已挂载 Agent</sub>
</p>

<details>
<summary>常用设置与默认值</summary>

| 设置 | 默认值 | 说明 |
| --- | --- | --- |
| 界面语言 | 跟随系统 | 简体中文 / 繁體中文 / English / 跟随系统（含原生托盘菜单与系统弹窗） |
| 主题 | 跟随系统 | 浅色 / 深色 / 跟随系统 |
| 关闭主窗口 | 收起至托盘 | 可选直接退出 |
| 开机自启 / 启动最小化 | 关 | 按需开启 |
| 本地网关端口 | `8187` | 只监听 `127.0.0.1`，支持占用检测和持久化 |
| 启动时自动刷新 | 关 | 开启后只在启动时巡检一次（托盘窗口不执行） |
| 后台定时刷新 | 关闭 | 可选 15 / 30 / 60 / 120 分钟；仅在主窗口可见时执行 |
| 自动后台签到 | 关 | 开启前需要二次确认 |
| 抖动间隔 | 1500–3500ms | 后端下限 500ms |
| 日志归档 / 活跃上限 | 14 天 / 200 条 | 超期自动归档，可恢复或导出 |
| 自定义客户端路径 | 自动探测 | 按工具覆盖 |
| 外部插件信任 | 默认不信任 | 需要系统原生对话框确认 |

</details>

### 自动化与边界

账号动作默认全手动：查询、领取、切号、启动网关都由你触发。启动刷新、定时刷新、自动签到默认关闭，自动签到开启前会二次确认。

唯一的自动行为是**凭据保活**（无界面开关）：启动 45 秒后开始，每 20 分钟巡检可用账号，优先从本机客户端回吸最新凭据，其余走 OAuth 续期 / Cookie 保活；失效退避 6 小时、瞬时错误 10 分钟。它只维护登录态，不查额度、不签到、不切号。

批量操作严格串行并带随机抖动；401 标记过期，403 / 429 暂停并熔断对应工具，连续 3 次 5xx 也熔断。

## 安全与隐私

Qwitch 没有云端账号，也不收集使用统计。账号、凭据、会话快照、号池配置和操作日志都保存在本机。

**离开本机的内容**

- 查额度、签到、切号或经网关请求模型时，会访问对应工具的服务器，使用该账号的登录凭据；后台凭据保活也会定期访问鉴权 / 续期端点（启动 45 秒后开始，每 20 分钟一次，无界面开关）。
- Agent 的模型请求经本机网关转发上游；Qwitch 只记录模型、账号、耗时与 token 用量，不保存提示词或回复。
- 启动后主窗口与托盘各静默查询一次 GitHub Releases，不包含账号或使用数据。

**保存在本机的内容**

- 凭据与 Agent 原文件备份使用 AES-256-GCM 加密，密文绑定账号上下文（AAD），删除时数据库页同步清零。
- 主密钥优先存系统钥匙串；Windows / Linux 钥匙串可用时不落明文，macOS 额外保留一份 `0600` 镜像用于恢复。找不到匹配主密钥时**拒绝启动**，不会生成新钥覆盖旧数据。
- 数据库与导出文件默认仅当前用户可读；日志默认脱敏邮箱、手机号、UID、Cookie 与 Token。
- 启动时若历史安全迁移未完成，会弹窗告知降级项，但不阻断启动。

**网关与配置保护**

- 只监听 `127.0.0.1`，默认关闭；每个 Agent 使用独立令牌，缺失或错误返回 401；校验 `Host` 并拒绝跨站请求。
- 上游 `base_url` 走白名单，请求体 16 MB、非流式响应 64 MB；自定义厂商只跟随同主机重定向。
- 改 Agent 配置前加密备份，解析失败即中止，多文件失败按备份回滚；临时凭据文件会在下次挂载前清理。
- 外部插件默认不加载，信任需系统原生对话框确认；插件目录按内容哈希钉扎，篡改即拒绝。

**数据目录**

| 平台 | 路径 |
| --- | --- |
| macOS | `~/Library/Application Support/qwitch` |
| Windows | `%APPDATA%\qwitch` |

从旧版 Quiver 升级时，数据目录和钥匙串密钥会自动迁移。

## 常见问题

<details>
<summary><b>macOS 提示「已损坏」或「无法验证开发者」</b></summary>

先把 `Qwitch.app` 拖进 `/Applications`，不要在下载目录或挂载的 DMG 里直接运行。

如果提示「无法验证开发者」：打开「系统设置 → 隐私与安全性」，在「安全性」区域点「仍要打开」，再双击应用确认。

如果提示「已损坏」：这是下载隔离属性导致的，执行：

```bash
xattr -dr com.apple.quarantine /Applications/Qwitch.app
```

</details>

<details>
<summary><b>启动时提示密钥不匹配</b></summary>

应用检测到已有加密数据，但找不到能通过指纹与密文样本校验的主密钥，因此**拒绝启动**并弹窗，不会生成新钥把旧数据变成乱码。请恢复正确的钥匙串条目：macOS 可用数据目录的 `master.key`（`0600`）镜像，Windows / Linux 从凭据管理器 / Secret Service 恢复。确实无法恢复时，只能清空数据目录重新导入账号（旧凭据不可解密）。密钥与数据库文件先不要删除。

</details>

<details>
<summary><b>启动时提示「安全升级未完全生效」</b></summary>

说明历史数据迁移没走完：凭据指纹加盐、密文 AAD 绑定或历史 PII 脱敏中至少有一项失败，或仍有账号停留在无 AAD 的旧密文格式。应用仍可正常使用，但对应防护处于降级状态。提示里会列出具体项；若是旧密文格式，按提示重新导入这些账号即可补齐。不要删除数据库或密钥文件。

</details>

<details>
<summary><b>修改网关端口后，已经打开的 Agent 怎么生效</b></summary>

修改端口时，Qwitch 会检测端口占用、重启网关，并重新写入所有已挂载 Agent 的配置。Claude、Codex、MiMo Code、ZCode 这类启动时读取配置的客户端，可以在「设置与环境 → 客户端环境」里确认一键批量重启，也可以回到「Agent 接入与调度」单独重启某个客户端。

</details>

<details>
<summary><b>会触发平台风控吗</b></summary>

查询、领取、切号默认全手动触发，批量操作串行并带随机抖动，遇到限流会冷却或熔断；自动刷新、自动签到和网关都默认关闭。后台凭据保活仍会定期访问上游鉴权端点（见「自动化与边界」）。但任何自动化或代理辅助都存在平台策略风险，请遵守目标平台的用户协议，风险自负。

</details>

## 开发

需要 Node.js 22+、Rust 1.88+，以及 macOS 或 Windows 桌面环境。

> Windows 注意：Rust 安装后请确认 `cargo --version` 在**新开的终端**里可用，
> 否则 `npm run tauri dev` / `npm run tauri build` 会报
> `failed to run 'cargo metadata' ... program not found`。
> 另外建议把 `src-tauri/target` 加入杀软实时扫描排除项，可显著减少首次编译卡顿。

```bash
npm install
npm run dev          # 浏览器 Mock 预览
npm run tauri dev    # 桌面应用开发模式
npm run build        # 类型检查 + 生产构建
npm run lint         # ESLint，--max-warnings=0
npm test             # 前端单测与 i18n / 组件测试
cd src-tauri && cargo test   # 后端单测与 ACL 集成测试
cargo fmt --check && cargo clippy --all-targets -- -D warnings
```

CI 在 macOS / Windows 双平台跑 `npm audit`、ESLint、前端构建与测试、Rust fmt / clippy / 全量测试，以及 Tauri `--no-bundle` 构建冒烟；Linux 上额外跑 shellcheck 与 `cargo audit`。

发布由 `v*` 标签触发：先校验三处版本号与 CHANGELOG 段落，再生成 macOS（Apple Silicon / Intel）与 Windows x64 安装包，附 SHA256SUMS。

<details>
<summary>技术栈与项目结构</summary>

| 层 | 技术 |
| --- | --- |
| 桌面框架 | Tauri v2（tray-icon、macOS private API、single-instance） |
| 前端 | React 18、TypeScript strict、Tailwind CSS 4、Vite 6、Vitest |
| 后端 | Rust 1.88+、tokio、rusqlite、reqwest（rustls）、keyring、aes-gcm |
| 工程质量 | cargo fmt / clippy `-D warnings` / test、cargo audit、tsc、ESLint、Vitest、wiremock、npm audit |

```
Qwitch/
├─ src/                      # 前端
│  ├─ pages/                 # Dashboard 主窗口 / TrayPopover 托盘
│  │  └─ dashboard/          # ApiAssetsView / AgentBindingsView / RoutingTraceView / LogsView / SettingsView
│  ├─ components/            # 账号台账与抽屉、导入/切号/API 弹窗、命令面板、插件中心、ui/ 基座
│  ├─ context/               # 账号 / API 资产 / 日志 / 设置 / 反馈 / 号池网关工作区
│  ├─ domain/                # 统计口径与工具注册表
│  ├─ i18n/                  # 三语本地化引擎与词典（zh-CN / zh-TW / en）
│  └─ data/                  # 开发态浏览器 Mock
├─ src-tauri/                # Rust 后端
│  └─ src/
│     ├─ commands/           # Tauri IPC 命令（accounts / api_providers / plugins / pools / settings ...）
│     ├─ gateway/            # 本地多协议网关（ir.rs 三协议 IR / scheduler.rs 号池调度 / textcalls.rs 文本工具调用反解）
│     ├─ plugins/            # 双端插件架构：清单 / 注册表 / 兼容引擎 / 安装器 / 子进程宿主
│     ├─ agent_wiring/       # Agent 探测、事务写入、备份还原、漂移检测与进程对账
│     ├─ adapter/            # 7 个内置适配器 + JSON-RPC 外部协议
│     ├─ scheduler/          # 防风控串行调度器
│     ├─ platform/           # 钥匙串 / 进程 / 路径 / 自启
│     ├─ storage/            # SQLite / 加密 / 号池 / 模型发现 / 插件状态 / 迁移
│     ├─ domain/             # 领域模型、API 厂商与设置
│     └─ i18n.rs             # 原生托盘菜单与系统对话框三语本地化
├─ examples/plugins/         # 入口 / 出口插件示例
├─ scripts/                  # macOS Trae CN 排障与迁移辅助脚本
├─ docs/                     # 设计文档、assets/（图标/截图/架构图）及 archive/ 历史归档
└─ .github/workflows/        # CI 双平台门禁 + Release 流水线
```

后端注册 91 个 IPC 命令，全部在 `build.rs` 与 `capabilities/*.json` 中显式白名单授权；`main` 与 `tray` 权限 1:1 对齐，由 `tests/command_acl.rs` 守护，避免运行时被 ACL 拒绝。

</details>

## 文档

| 文档 | 内容 |
| --- | --- |
| [变更记录](CHANGELOG.md) | 每个版本的 新增 / 修复 / 破坏性变更 / 升级注意（发布说明据此自动生成） |
| [插件架构设计](docs/PLUGIN_ARCHITECTURE_DESIGN.md) | 双端插件模型、manifest 契约、信任与安装流程、兼容引擎 |
| [API 资产设计](docs/API_ASSETS_DESIGN.md) | 多厂商 API 资产、34 组预设与同厂商多 Key 号池设计 |
| [架构与基线设计](docs/ARCHITECTURE.md) | 项目定位、模块划分、防风控规范、非目标与路线图 |
| [核心契约与数据模型](docs/CORE_DESIGN.md) | 领域模型、Rust trait、JSON-RPC 协议、SQLite Schema、IPC 契约 |
| [内置适配器规范](docs/ADAPTER_SPEC.md) | 各工具的本机路径、加密格式、服务端接口与幂等约定 |
| [号池网关架构](docs/POOL_GATEWAY_DESIGN.md) | 号池、协议转换、上游凭据接入与 Agent 挂载 |
| [产品形态与 UX](docs/POOL_GATEWAY_PRD_UX.md) | 信息架构、Agent 接入与调度、路由观测、托盘交互 |
| [历史归档](docs/archive/) | 阶段性发版审查、排障诊断、优化路线图与 UI 评审记录 |

更多设计记录见 [`docs/`](docs/)。

## 当前限制

- macOS / Windows 安装包均未签名，首次打开需手动放行。
- OpenAI Responses 的跨协议增量流式默认关闭；需要时设置 `QWITCH_GATEWAY_RESPONSES_STREAMING=1`。
- 插件系统仍是实验性能力：能力探针基于清单声明，声明式写入仅 JSON / JSONC，脚本插件仅出口方向。
- 后台凭据保活没有界面开关；自定义 API 厂商只跟随同主机重定向。
- 不支持云端同步、团队共享、远程访问网关或无人值守批量注册。

<details>
<summary>工具特定限制</summary>

- **码道 CodeArts 切号**依赖本机会话快照：账号登录过客户端并做过一次「本机导入」后才出现切号按钮；用 safeStorage 重加密写回（仅 macOS，Windows 受 DPAPI 限制），切走前会回吸原账号最新 `refreshToken`。独立 OAuth 账号无快照、不能切号，但可参与调度。
- **豆包工作签到**绑定「设备 + 桌面端登录账号」：网页导入的其他账号会提示先切到桌面端；活动按设备每日一次，同设备其他账号当天自动跳过。
- **豆包客户端多账号**以 `Local State.profile.last_used` 判断当前账号，关联本机会跟随客户端里切到的账号，切号写回时一并更新当前 profile。

</details>

## 贡献

欢迎 Issue 和 PR。提交前请确保 `npm test`、`cargo test` 和 `cargo clippy --all-targets -- -D warnings` 通过。提交信息使用 `feat:`、`fix:`、`docs:` 等前缀，并在 PR 里说明改动和验证方式。

遇到问题、发现某个工具或 Agent 不工作，或者想讨论新功能，请到 [Issues](https://github.com/LuckyOneTwoThree/Qwitch/issues) 反馈。

## 致谢

感谢 [LINUX DO](https://linux.do/) 社区对本项目的开源推广支持与交流反馈。

## 许可证与免责声明

[MIT](LICENSE) © Qwitch Contributors

Qwitch 只用于管理你本人合法持有的账号。不要用它批量注册、倒卖账号、绕过计费或规避平台限制。使用本工具产生的账号异常或合规风险由你自行承担。

Qwitch 与 Trae、WorkBuddy、Qoder、MiniMax、LobsterAI、豆包、华为云、OpenAI、Anthropic、Codex、Claude 等产品的所属公司没有关联。
