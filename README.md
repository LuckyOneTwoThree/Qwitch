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

</div>

<details>
<summary>目录</summary>

- [Qwitch 适合你吗](#qwitch-适合你吗) · [快速开始](#快速开始) · [支持的账号与 Agent](#支持的账号与-agent)
- [它怎么工作](#它怎么工作) · [能做什么](#能做什么) · [安全与隐私](#安全与隐私)
- [常见问题](#常见问题) · [开发](#开发) · [文档](#文档) · [当前限制](#当前限制)

</details>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screenshots/dashboard-dark.png">
  <img src="docs/assets/screenshots/dashboard-light.png" width="900" alt="Qwitch 主窗口：账号额度、签到状态与桌面登录切换">
</picture>

<p align="center"><sub>主窗口 · 账号额度与签到总览（跟随系统明暗主题）</sub></p>

> **关于版本**：本 README 描述 `main` 分支当前代码状态。CHANGELOG 中列在「未发布」下的改进尚未进入最新安装包（v0.9.9）；下方截图取自当前代码的浏览器 Mock 预览，账号与额度均为示例数据。

## Qwitch 适合你吗？

同一个 AI 工具开了多个账号，额度、签到和登录状态分散在不同地方；Codex、Claude、OpenCode 又各自需要一套配置。Qwitch 把这些事情放到一个桌面应用里：

- 在一个窗口里查看多个工具的账号、额度和签到状态。
- 需要时手动领取每日积分或 Credits，不用逐个打开客户端。
- 一键切换桌面客户端的登录账号，失败会回滚到原来的账号。
- 在本机启动一个模型网关，把已有订阅账号接到不同的 Agent。
- 修改 Agent 配置前先备份，随时可以还原。
- 账号工具与 Agent 接入在内部统一以插件清单管理，也可以安装外部插件扩展入口与出口（实验性）。

它适合同时使用多个工具、多个账号，或者多个 Agent 的人。如果你只有一个账号、只用一个官方客户端，Qwitch 不会带来太多帮助。它也不提供云端同步、团队共享、远程访问网关或自动批量注册账号，不会绕过平台的计费或限制，也不会在后台无人值守地操作账号。

这里的 Agent 指 Codex 桌面版、Claude 桌面版、OpenCode、DeepSeek Harness、MiMo Code、ZCode 这类会调用模型的应用。

## 快速开始

**1. 安装。** 从 [Releases](https://github.com/LuckyOneTwoThree/Qwitch/releases/latest) 下载对应平台的安装包。macOS 选 Apple Silicon（11+）或 Intel（10.15+）版本，Windows 选 x64（10+）。

**2. 导入账号。** 打开「账号资产 → 导入账号」，选择工具。可以按提示完成内置登录，也可以读取本机已登录的客户端，或直接粘贴登录令牌（Token）。

**3. 查看额度和签到。** 账号卡片会显示当前额度、套餐周期和今日签到状态。需要时点「领取」，或用顶部按钮批量查额、批量领取。

**4. 切换桌面账号。** 点卡片上的「切换」。Qwitch 会关闭客户端、备份当前登录、写入目标账号，再重新打开。过程中失败会自动恢复原账号。

**5. 接入 Agent（可选）。** 打开「Agent 接入与调度」，启动本地网关，选择要开放的模型，设置默认模型和主备顺序，然后重启对应的桌面客户端。网关默认关闭，需要你手动启动。写入前会显示配置差异，写入后会自动复核关键字段，不通过就按备份回滚。

> macOS 安装包目前没有 Apple Developer 签名。首次打开如果被 Gatekeeper 拦截，按 [FAQ](#常见问题) 里的步骤放行。Windows 首次安装时 SmartScreen 可能提示，选择「更多信息 → 仍要运行」。

软件更新会在启动后查询 GitHub Releases。Windows 会下载安装包并校验 SHA256 后自动升级；macOS 会下载对应架构的安装包，并给出 Gatekeeper 放行步骤。

## 支持的账号与 Agent

### 订阅账号与 API 资产

Qwitch 将上游资产分为两类：7 个内置桌面客户端「订阅账号」适配器，以及独立管理的「API 资产」（支持 34 组内置厂商预设，按国内官方 / Coding Plan / 国际官方 / 聚合与中转 / 本地自定义五类组织；也支持任意 OpenAI / Anthropic / Responses 兼容中转与同厂商多 Key 号池调度）。界面按「厂商目录 + 详情」主从布局，可搜索、按分类筛选；多把 Key 支持批量粘贴录入和逐把测通。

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

- **全部 7 个内置账号工具均已通过 Rust 原生协议接入本地网关调度**；v0.9.0 起它们与 Agent 接入统一以插件清单管理，可在「设置与环境 → 插件中心」里统一启停。
- **豆包工作**：已接入原生 HTTP/SSE 网关上游（支持流式与非流式对话、自动会话初始化与临时会话清理），模型目录支持从本机缓存目录读取。
- **豆包工作切号**：需要该账号在本机登录过一次并做过「关联本机」（Qwitch 会保存整份 profile 快照，切号时写回）。**只写 Cookie 不够**：实测客户端还依赖分区 Cookie 属性与自身登录记录，单靠 passport Cookie 无法让它进入登录态（详见 [`docs/archive/QUOTA_SWITCH_AND_MODEL_PLAN_2026-11-26.md`](docs/archive/QUOTA_SWITCH_AND_MODEL_PLAN_2026-11-26.md)）。
- **码道 CodeArts**：支持 `USER_LOGIN` 每日签到一键领取；使用华为云 `SDK-HMAC-SHA256` 签名上游（支持 `.myhuaweicloud.cn` 回退与并发限流短冷却），模型目录从本机客户端配置读取；本机导入的 `client_readonly` 凭据可直接参与网关调度，但绝不主动消耗客户端一次性 `refreshToken`（STS 到期时尝试从本机磁盘只读重同步）；如需网关内自动刷新，可在号池入口单独完成一次 `isolated_oauth` 授权；macOS 支持本机登录态实时检测与双向切号（切号前自动回吸被切走账号最新轮换的 `refreshToken`）。
- **API 资产测通**：除读取模型目录外，还会发一次极小补全做真实推理校验，避免「目录公开可读、但 Key 无余额或无权限」的假阳性；首个候选模型报 400/404 会自动换下一个。只有上游明确拒绝这把 Key（401/402/403）才会降级账号状态，弱网、5xx 或「模型未开通」只标记本次测试失败，不会把可用 Key 悄悄移出路由。
- Trae 和 Qoder 的国际版没有每日签到，暂未内置适配器。

<details>
<summary>API 资产页：厂商目录 + 详情（深色）</summary>

<img src="docs/assets/screenshots/api-assets-dark.png" alt="API 资产页：左侧厂商目录，右侧当前厂商的 Key、模型与端点配置" />

</details>

### 接入的 Agent

Qwitch 可以写入 6 个桌面客户端的配置，另外提供通用 OpenAI / Anthropic 端点。

| Agent | 接口 | Qwitch 会做什么 |
| --- | --- | --- |
| **Codex 桌面版** | OpenAI Responses | 写入独立的 `qwitch` provider 和模型清单；没有匹配的模型时，仍走 Codex 自己的登录。 |
| **Claude 桌面版** | Anthropic Messages | 写入网关配置；非 Anthropic 模型会换成 `mythos-qwitch-*` 名称通过白名单；macOS 使用独立副本，不影响原客户端。 |
| **DeepSeek Harness (DSH)** | OpenAI Chat | 修改 profile 里的 `llm-pi-ai` 段和凭据文件，只动 Qwitch 自己写入的部分。 |
| **OpenCode** | OpenAI Chat | 写入 `opencode.jsonc` / `opencode.json` 的 provider，兼容 v1 和 v2 两种结构。 |
| **MiMo Code** | OpenAI Chat | 写入 `~/.mimocode/settings.json`，重启后生效。 |
| **ZCode** | Anthropic Messages | 写入 `~/.zcode/settings.json`，重启后生效。 |
| **通用端点** | OpenAI / Anthropic | 给出 `BASE_URL` 和 Key，供任意兼容客户端使用。 |

所有写入都会先做加密备份（Stash），修改前会显示配置差异。原文件解析失败时，Qwitch 会中止写入，不会用空配置覆盖你的文件。写入后还会按目标客户端的真实约束做一次落盘自检：枚举取值（Claude `deploymentMode` / `inferenceGatewayAuthScheme`、ZCode `kind`、Codex `wire_api`）、关键字段（`baseURL`、模型清单、凭据环境变量）与 provider 段代际（OpenCode 的 `provider` / `providers`）；任一项不通过就按备份回滚并报出具体字段，不再静默写坏配置。

需要接入其它 OpenAI / Anthropic 兼容客户端（如 IDE、CLI 工具）时，可以编写声明式「入口插件」扩展，不用改 Qwitch 本体，见[插件扩展](#插件扩展实验性)。

<details>
<summary>各 Agent 的配置文件位置</summary>

| Agent | 文件 |
| --- | --- |
| Codex 桌面版 | `~/.codex/config.toml` + `~/.codex/qwitch_models.json` |
| Claude 桌面版 | `Claude/claude_desktop_config.json` + `Claude-3p/` |
| DeepSeek Harness | `~/.dsh/profiles/*/cordis.patch.yml` + `.env` + `.credentials.yaml` |
| OpenCode | `opencode.jsonc` / `opencode.json` |
| MiMo Code | `~/.mimocode/settings.json` |
| ZCode | `~/.zcode/settings.json` |

</details>

## 它怎么工作

Qwitch 由四部分组成。

**账号库。** 导入的账号、加密后的凭据、额度快照和操作日志保存在本机 SQLite 数据库。主密钥优先放在系统钥匙串，同时保留一份权限受限的备份，方便重装或迁移。

**本地网关。** 一个只监听 `127.0.0.1:8187` 的小服务，支持 OpenAI Chat、OpenAI Responses 和 Anthropic Messages 三种主流接口格式，并能在它们之间转换。Agent 把请求发给它，它按模型和号池规则选择一个账号，再转发到对应工具的上游。号池就是同一个工具的一组账号。

**Agent 接入。** Qwitch 直接修改 Codex、Claude、DSH、OpenCode、MiMo、ZCode 的配置文件，把网关地址、令牌和模型清单写进去。修改前会备份，解绑时会还原。

**插件底座（实验性）。** 入口插件声明客户端协议与配置写入方式，出口插件声明上游协议与能力供给，两类插件都经过同一个兼容引擎评估后参与路由。内置的账号工具与 Agent 接入也走这套清单，外部插件可从本地插件中心安装，默认不加载。

```mermaid
flowchart LR
    subgraph agents["Agent 客户端"]
        A1["Codex · Claude · DSH<br/>OpenCode · MiMo · ZCode"]
    end
    subgraph local["Qwitch 本机"]
        GW["本地网关<br/>127.0.0.1:8187"]
        POOL["号池调度<br/>选账号 · 冷却 · 刷新"]
        VAULT[("账号库<br/>SQLite + 钥匙串")]
    end
    subgraph upstream["上游资产"]
        SUB["7 个订阅工具"]
        API["API 厂商 Key"]
    end
    A1 -->|"OpenAI / Anthropic"| GW
    GW --> POOL
    POOL <--> VAULT
    POOL --> SUB
    POOL --> API

    classDef client fill:#eef2ff,stroke:#6366f1,color:#312e81
    classDef core fill:#ecfdf5,stroke:#10b981,color:#065f46
    classDef data fill:#fef3c7,stroke:#f59e0b,color:#92400e
    class A1 client
    class GW,POOL core
    class VAULT,SUB,API data
```

网关只接受本机请求。每个 Agent 使用独立令牌，没有令牌或令牌不匹配会返回 401；浏览器发起的跨站请求也会被拒绝。

号池只会在同一个工具内部选账号。不同工具的模型不会互相顶替，请求也会锁定你选择的模型，不会偷偷换成别的模型。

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

- 三种账号视图：**列表**（水位台账：行 × 列同列对齐，可直接横向比较，表头按风险 / 水位 / 同步时间排序，列随窗口宽度自动收敛）、**分组**（默认，按工具模块化展示）、**平铺**（卡片墙）。
- 侧栏可收起为图标栏（`⌘\` / `Ctrl+\`，命令面板里也有入口）；订阅工具切换从横向标签改为下拉，窄窗口不再挤压标题与操作区。
- 账号详情抽屉：`Enter` 或双击账号行，右侧滑出面板，展示全部额度桶、设备身份、续期方式、凭据剩余有效期与最近操作。
- `⌘K` 命令面板：输入即搜账号（按风险排序），也可一键领取、刷新全部额度、导入账号、启停网关、跳转页面。
- 单卡查额、单卡领取；行首勾选 + `Shift` 连选后，用底部浮动条批量查额、批量领取、批量停用，批量操作会显示进度和失败原因；其中豆包工作支持串行冷切批量领取（结束后自动切回原账号），不干扰其它纯网络工具的并发领取。
- 支持签到的工具会区分「可领 / 已领 / 待核实 / 不支持」，避免把不支持签到的账号算进待领。
- 额度只报服务端真正给出的数字：只有百分比水位时不再伪装成「剩余 100%」，只有剩余值（如 LobsterAI 跨池积分）时只显示余额、不画百分比进度条。
- 侧栏按工具分组导航，带账号计数与客户端运行状态；操作日志记录每次查询、领取和切换，支持归档、恢复、筛选和导出，保留策略可配置。

### 切换桌面账号

切换过程是事务式的：要么成功，要么恢复原样。批量切号会串行执行，并加入随机等待，避免短时间内连续请求。

```mermaid
flowchart TD
    S([开始切换]) --> G{"排队锁<br/>无其它切号 / 批量任务?"}
    G -->|否| W["关闭客户端"]
    G -->|是| E1(["拒绝: 任务进行中"])
    W --> B["备份当前会话"]
    B --> CB{"备份成功?"}
    CB -->|否| R1["重新拉起原客户端"]
    CB -->|是| C["码道: 回吸旧账号<br/>轮换的 refreshToken"]
    C --> WR["写入目标账号会话"]
    WR --> L["拉起客户端"]
    L --> A{"12 秒内<br/>连续两次探测存活?"}
    A -->|是| OK(["落盘活跃账号 · 完成"])
    A -->|否| RB["恢复原会话快照"]
    RB --> RL["尽力重新拉起原客户端"]
    R1 --> E2(["失败: 已回滚"])
    RL --> E2

    classDef ok fill:#ecfdf5,stroke:#10b981,color:#065f46
    classDef bad fill:#fef2f2,stroke:#ef4444,color:#991b1b
    classDef step fill:#f8fafc,stroke:#94a3b8,color:#1e293b
    class S,OK ok
    class E1,E2,R1,RB,RL bad
    class G,W,B,C,WR,L,A step
```

> 存活确认刻意不依赖 `ps` 主进程名：Electron 客户端的主二进制有时识别不出，兜底用「任意客户端进程存在」判断——此时**不回滚**，避免把已经生效的切换撤销。这套链路被单卡切号和批量冷切领取共用，不会出现两套行为分叉。

### 本地网关与号池

- 支持 OpenAI Chat、OpenAI Responses、Anthropic Messages，包含流式返回和工具调用。工具调用指 Agent 读写文件、执行命令时使用的那类请求。
- 全部 7 个内置订阅工具均走 Rust 原生上游协议（含 Qoder CN Cosy 签名与工具调用、Trae CN SSE、豆包工作原生 HTTP/SSE、码道 CodeArts 华为云签名与 `APIG.0602` 自动刷新/本机只读重同步、`TM.00001041` 并发限流短冷却）。
- 同一个工具的多个账号可以组成号池，按主备顺序、剩余额度、单号耗尽或轮询选择。
- 主账号返回 429 时自动冷却并换下一个；401 时按账号刷新 Token 并写回加密库；502/503 响应会透传真实上游错误摘要便于排查；可以配置一个通用 API Key 作为最后兜底。
- 同一会话会尽量留在同一个账号，利用上游的 Prompt Cache，也就是同一会话的缓存。**「跳过桌面端活跃账号」默认开启**，但只在该工具的桌面客户端进程确实运行时才避让（进程探测 + 5 秒缓存）；`lobsterai`、`qoder_cn` 这类可与桌面端并行的工具免除跳过，避免互相踢下线。
- Trae CN 等上游如果把工具调用写进正文（DeepSeek DSML 标记），网关会反解成结构化 `tool_calls`、剥净标记并修正 `finish_reason`；同协议透传、Qoder 与 Trae 转换都接入了这层护栏。流式响应的 `usage` 帧会回填到路由日志，token 用量不再恒为 0。
- 外部出口插件可以加入同一套号池调度，参与统一的兼容评估、冷却与凭据刷新。

一次请求在网关内的决策路径（路由日志会逐步记录每一跳）：

```mermaid
flowchart TD
    IN([Agent 请求]) --> AUTH{"令牌 / Host / Origin<br/>校验通过?"}
    AUTH -->|否| E401(["401 / 403 拒绝"])
    AUTH -->|是| IR["解析为统一 IR<br/>Chat / Responses / Messages"]
    IR --> SEL["选号: 同工具号池内<br/>按策略与能力过滤"]
    SEL --> CAND{"有可用候选?"}
    CAND -->|否| WAIT["全冷却时等待最早恢复<br/>≤15s 或 429 + Retry-After"]
    CAND -->|是| FWD["转发上游"]
    FWD --> RESP{"上游响应"}
    RESP -->|2xx| OK(["透传 / 协议转换后返回"])
    RESP -->|429| COOL["置入冷却 · 换下一号"]
    RESP -->|401| REF["单飞刷新凭据 · 写回加密库"]
    RESP -->|5xx| NEXT["透传错误摘要 · 换下一号"]
    COOL --> SEL
    REF --> FWD
    NEXT --> SEL

    classDef ok fill:#ecfdf5,stroke:#10b981,color:#065f46
    classDef bad fill:#fef2f2,stroke:#ef4444,color:#991b1b
    classDef step fill:#f8fafc,stroke:#94a3b8,color:#1e293b
    class IN,OK ok
    class E401 bad
    class AUTH,IR,SEL,CAND,WAIT,FWD,RESP,COOL,REF,NEXT step
```

### Agent 接入与还原

- 按工具勾选要开放的模型，设置 `★` 默认模型和主备顺序，一次同步到所有已挂载的 Agent。
- 模型方案可以整套复用，按作用范围分两层：**订阅工具区**的「全部订阅方案」负责跨订阅的批量复制/同步；**当前订阅面板**里的「复制本订阅 / 同步本订阅」只作用于这一个工具。新挂载 Agent 时不用逐个订阅重勾。
- 订阅工具的多档位上下文窗口（`dev` / `max` 等）会在模型徽标与悬浮提示中区分展示，并标注来源（上游实时探测 / 理论上限）；写入 OpenCode / DSH / MiMo / ZCode / Codex 配置与 `/v1/models` 时采用解析后的真实上下文与输出上限，避免上下限倒挂。
- Agent 接入页只列出有可用资产、或该 Agent 已经配过模型的订阅工具；读取工作区时显示骨架与「读取中」，一个可用资产都没有时给出引导空态，而不是指向一堆选了也无法路由的模型。
- 支持自动探测上游真实模型目录（含 `trae_cn`、`minimax_code_cn`、`qoder_cn`、`lobsterai` 实时探测，以及 `doubaowork` / `codearts` 本机缓存目录），在界面标注目录来源（上游实时 / 本机缓存目录 / 推荐目录），并支持按「已勾选 / 免费低倍率 / 主力旗舰」筛选。
- 修改前显示配置差异，原文件加密备份；支持配置漂移检测（配置文件被其他程序改动）、一键修复、解绑还原（同时清理休眠专属号池的残留模型，防止跨工具串选）、按 Agent 或全部强制清除 Qwitch 写入。还原时会移除 Claude 的非法 `deploymentMode`、摘除 DSH 悬空的默认模型引用，并按探测到的主版本为 OpenCode 写 `provider` / `providers`，避免还原后客户端弹「无法加载应用设置」。
- 写入 Agent 配置时会记录当时运行中的客户端进程；用户随后关闭或重启客户端后，「待重启生效」状态自动恢复为已生效，无需手动确认。
- 每个订阅工具在接入面板上显示协议兼容徽章（兼容 / 降级可用 / 不兼容），跨协议调度时的降级策略一目了然。
- 修改网关端口后，可以一键重启 Claude、Codex、MiMo Code、ZCode 等正在运行的客户端。
- 可以重新探测本机 Agent 的安装路径和运行状态；未安装的客户端不会显示重启按钮。

<p align="center">
  <img src="docs/assets/screenshots/agents-dark.png" alt="Agent 接入与号池调度：左侧 Agent 列表，右侧订阅工具下拉与模型勾选" />
  <br><sub>Agent 接入与号池调度 · 模型方案可按订阅复制 / 同步</sub>
</p>

### 插件扩展（实验性）

v0.9.0 起提供本地插件中心（「设置与环境 → 插件中心」），支持两类插件：

- **入口插件**：把更多客户端接入本地网关，声明它讲的协议（OpenAI Chat / Anthropic Messages / OpenAI Responses）、硬性能力需求与配置文件写法。
- **出口插件**：把订阅或 API Key 变成号池出口，声明上游协议与能力（流式 / 工具调用 / 视觉 / 思考等）。

两种形态：

- **声明式插件**：纯 JSON 清单、零代码。入口按模板改写客户端配置文件（JSON / JSONC），出口按声明直发标准 HTTP/SSE。
- **脚本插件**：任意语言脚本，经 stdin/stdout 的 NDJSON JSON-RPC 与 Qwitch 通信，适合私有协议上游；凭据不落盘，只经内存单次注入。

安全边界：

- 外部插件默认不加载。安装需要系统原生对话框确认（名称、ID、版本、内容指纹）；覆盖内置插件会额外警告。
- 插件目录按内容计算 SHA-256 钉扎，启动和每次调用前重新校验，篡改即拒绝执行。
- 入口命令走白名单（仅常见脚本解释器，禁止系统 Shell 与内联求值参数），执行前清洗环境变量。
- 声明式入口的配置路径仅允许 `.json` / `.jsonc`，且不得指向 Qwitch 自身数据目录；脚本插件子进程单行输出上限 8 MB，状态码只接受 100–599。
- 同 ID 覆盖内置插件需二次确认，卸载后自动恢复内置版本。

兼容性：入口与出口的每个组合都会实时评估，并标注 🟢 兼容 / 🟡 降级可用 / 🔴 不兼容；自动整形（如流式合成、系统提示词净化）会在徽章说明里列出。

示例插件见 [`examples/plugins/`](examples/plugins/)（把 Qoder IDE 接成入口、把 ChatGPT 订阅变出口），完整设计见 [`docs/PLUGIN_ARCHITECTURE_DESIGN.md`](docs/PLUGIN_ARCHITECTURE_DESIGN.md)。

### 路由观测

每次经过网关的请求（含 503 无可用候选账号，且准确归因目标订阅工具）都会记录来源 Agent、订阅工具、请求模型、最终账号、协议转换、每一跳的尝试结果、耗时和 token 用量。时间统一按北京时间（UTC+8）显示，非今日记录自动附带日期；支持按来源 Agent、订阅工具、关键词、「只看失败」或「只看 Failover」筛选，支持自动轮询与手动刷新，点开任意一条可查看完整链路。

内置一个连通性测试：正常直连、注入首号 429、注入 401 刷新，以及同一会话连续发包，用来确认冷却跳过和缓存亲和是否符合预期。排查 Trae 上游字段时可设 `QWITCH_TRACE_TRAE_RAW=/tmp/trae.sse` 落一份原始事件流；该文件含完整对话内容，只应在本地排障时临时开启。

<p align="center">
  <img src="docs/assets/screenshots/routing-dark.png" alt="路由观测：请求列表、KPI 统计与单条请求的决策链路" />
  <br><sub>路由观测 · 每次请求的来源、模型、账号与每一跳决策都留痕</sub>
</p>

### 托盘

关闭主窗口后默认收进系统托盘。左键打开弹层，右键打开原生菜单。

托盘弹层有两个页签：

- 「账号与签到」：查额、领取、切换账号。
- 「Agent 接入」：查看网关状态和各 Agent 的接入情况，启停网关、重新探测环境、热切默认模型、修复漂移、启动或重启客户端、解绑，也可以跳到主面板继续配置。

右键菜单提供打开主面板、Agent 接入与调度、启动或停止本地网关、退出。点击「去接入」或「配置」会打开主面板并定位到对应 Agent；底部的近期路由采样可以直接跳到路由观测。

| 账号与签到（浅色） | 账号与签到（深色） | Agent 接入（深色） |
| :---: | :---: | :---: |
| <img src="docs/assets/screenshots/tray-light.png" width="240" alt="托盘账号与签到 浅色" /> | <img src="docs/assets/screenshots/tray-dark.png" width="240" alt="托盘账号与签到 深色" /> | <img src="docs/assets/screenshots/tray-agents-dark.png" width="240" alt="托盘 Agent 接入 深色" /> |

### 设置与环境

常用选项包括语言（简体中文 / 繁體中文 / English / 跟随系统，覆盖主界面、托盘菜单与 tooltip、系统弹窗，切换后即时生效）、主题、关闭窗口行为、开机自启、本地网关端口、自动刷新、自动签到、日志保留和客户端路径。修改网关端口时会先检测占用，成功后同步所有已挂载 Agent，并可以一键重启正在运行的桌面客户端。「插件中心」负责安装 / 启停 / 卸载外部插件，「关于与更新」提供适配器清单与版本更新。

<p align="center">
  <img src="docs/assets/screenshots/settings-dark.png" alt="设置与环境：主题、语言、网关端口、占用检测与客户端路径" />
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

Qwitch 默认不自动操作账号动作。查询、领取、切号和启动网关都由你手动触发。

可选的后台能力默认关闭：启动时刷新一次额度、主窗口可见时按间隔刷新、自动后台签到。自动签到属于无人值守动作，开启前会二次确认。

另有一条**无法从界面关闭的凭据保活**：启动 45 秒后首次巡检，之后每 20 分钟一次，跳过停用 / 风控暂停 / API 资产账号。它优先从本机活跃客户端静默回吸已刷新的凭据，其余账号调用适配器的续期逻辑（OAuth 临期续期、豆包 Cookie 保活）；鉴权失效退避 6 小时，网络或服务端瞬时错误退避 10 分钟。它只维护登录态，不会查额度、签到或切号；保活与网关 401 刷新共用按账号单飞锁，避免轮换型 `refreshToken` 被并发消费。

批量操作严格串行，带随机抖动。遇到 401 会标记凭据过期；403 或 429 会暂停并熔断对应工具（暂时停用）；连续 3 次 5xx 也会熔断，避免平台异常时逐个账号硬打。

## 安全与隐私

Qwitch 没有云端账号，也不收集使用统计。账号、凭据、会话快照、号池配置和操作日志都保存在本机。

**离开本机的内容**

- 查额度、签到、切号或通过网关发起模型请求时，Qwitch 会访问对应工具的服务器，使用的就是该账号的登录凭据。
- 后台凭据保活会定期访问对应工具的鉴权 / 续期端点（首次在启动 45 秒后，此后每 20 分钟，详见「自动化与边界」）。本机活跃客户端优先静默回吸，其余账号走 OAuth 续期或 Cookie 保活；该循环没有界面开关。
- 接入 Agent 后，Agent 的模型请求会经过本机网关转发到上游。Qwitch 只记录路由信息，例如模型、账号、耗时和 token 用量，不保存提示词（Prompt）或模型回复。
- 启动后主窗口与托盘会各自静默查询一次 GitHub Releases 新版本。这个请求不包含账号、凭据或使用数据，也可以在「关于与更新」里手动检查。

**保存在本机的内容**

- 业务凭据和 Agent 原文件备份使用 AES-256-GCM 加密，密文绑定账号上下文（AAD），账号标识以主密钥 HMAC 哈希落库；删除数据时数据库页同步清零（SQLite `secure_delete`）。
- 主密钥优先存放在 macOS 钥匙串 / Windows 凭据管理器（Linux 走 Secret Service）。Windows / Linux 在钥匙串可用时**不写明文副本**，只在钥匙串不可用时才落盘 `master.key`；macOS 因为当前发布包不做 Apple Developer 签名、覆盖升级会让钥匙串 ACL 失效，额外保留一份 `0600` 镜像用于恢复。重装或迁移前请先备份系统凭据条目。
- 检测到已有加密数据但找不到可验证匹配的主密钥时（指纹与密文样本双重校验），应用会拒绝启动并弹原生提示，**不会**生成新密钥把旧数据变成永久乱码。密钥文件与数据库都会保留，按「启动时提示密钥不匹配」恢复。
- 数据库和导出文件默认只有当前用户可读。macOS / Linux 上通过 `0600` / `0700` 权限位强制；Windows 上依赖 `%APPDATA%` 本身的用户专属 ACL（代码不会额外调用 `icacls` 收紧），因此同一台机器上的其他管理员账户仍可能读取数据目录。SQLite 开启 WAL。
- 默认日志会脱敏邮箱、手机号、UID、Cookie 和 Token 片段。启动时若历史安全迁移（凭据指纹加盐、AAD 绑定、历史 PII 脱敏）未完成，会以原生弹窗告知降级项，但不阻断启动。

**网关和配置文件的保护**

- 网关只监听 `127.0.0.1`，默认关闭；所有路由都校验每个 Agent 独立的随机令牌，没有令牌或令牌错误返回 401。
- 校验 `Host` 头，拒绝携带跨站 `Origin` 或 `Sec-Fetch-Site` 的浏览器请求，降低 DNS Rebinding 和 CSRF 风险。
- 上游 `base_url` 走白名单，请求体限制 16 MB，非流式响应限制 64 MB，并设置连接读超时；非法 `Content-Length` 直接返回 400，更新校验文件下载限制 256 KiB 且强制 UTF-8。
- 自定义 API 厂商只跟随**同主机**重定向（如 `http` → `https`、补 `/v1` 尾斜杠），跨主机直接拒绝，避免 `x-api-key` 等自定义认证头被带到其它主机。
- 修改 Agent 配置前先加密备份；原文件解析失败时中止写入；多文件写入失败会按备份回滚。原子写入中断留下的 `.qwitch-tmp-*` 临时文件会在下次挂载前清理（超过 60 秒），避免明文凭据副本残留。
- 外部适配器与外部插件默认不加载。外部插件的信任通过系统原生对话框确认：确认时签发一次性信任票据（与插件内容哈希绑定、120 秒内有效，保存设置时消费）；启动和每次调用前按钉扎的内容哈希重新校验插件目录，篡改即拒绝执行；插件入口命令走白名单并清洗执行环境。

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

这是保护机制：检测到已有加密数据，但找不到能通过指纹与密文样本双重校验的主密钥。应用会**拒绝启动**并弹原生提示，不会生成新密钥把旧数据变成永久乱码。常见于备份恢复、钥匙串条目丢失或迁移 profile。请恢复正确的系统钥匙串条目：macOS 还可以用数据目录里的 `master.key`（`0600`）镜像；Windows / Linux 在钥匙串可用时不保留明文副本，需要从「凭据管理器 / Secret Service」恢复对应条目。确实无法恢复时，只能清空数据目录重新导入账号（旧凭据不可解密）。密钥文件和数据库都还在，先不要删除。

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

CI 在 macOS 和 Windows 双平台运行 `npm audit --omit=dev`、ESLint、前端构建与测试、Rust fmt / clippy / 全量测试（Rust 步骤均带 `--locked`），以及 Tauri `--no-bundle` 构建冒烟；另在 Linux 上运行 shellcheck 与 `cargo audit`（显式豁免 Tauri GTK 传递依赖 glib 的一条已知告警）。

发布由 `v*` 标签触发，先校验三处版本号与 CHANGELOG 段落一致，再生成 macOS Apple Silicon、macOS Intel 和 Windows x64 三个安装包并附 SHA256SUMS。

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
├─ docs/                     # 架构、契约、适配器规范、插件架构、号池网关设计及 archive/ 历史归档
└─ .github/workflows/        # CI 双平台门禁 + Release 流水线
```

后端注册了 91 个 IPC 命令，全部在 `build.rs` 与 `capabilities/default.json`、`capabilities/tray.json` 中显式白名单授权（`main` 与 `tray` 加载同一份前端 bundle，两者权限清单保持 1:1 对齐，并由 `tests/command_acl.rs` 集成测试守护，防止运行时被 ACL 拒绝）。

发布前手工检查：空数据目录首装；备份恢复到冲突钥匙串环境；慢启动客户端切号；托盘和 Dock 行为；本地网关端到端路由与目标 Agent 重启生效。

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

- macOS 安装包尚未签名和公证，首次打开需要手动放行。Windows 安装包也没有代码签名。
- OpenAI Responses 的跨协议增量流式默认关闭（带工具调用的跨协议请求即使开启也会缓冲）。需要时设置 `QWITCH_GATEWAY_RESPONSES_STREAMING=1`；关闭时会把完整回复收完再返回，功能不受影响，只是首字节更慢。
- 插件系统为 v0.9.0 引入的实验性能力：能力探针目前基于插件清单声明，尚未做真实网络探测；声明式配置写入仅支持 JSON / JSONC；脚本插件当前仅支持出口方向（入口仅支持声明式）。
- 后台凭据保活目前没有界面开关；若不想让某个账号访问上游续期端点，需要在账号列表里停用该账号。
- 自定义 API 厂商只跟随同主机重定向；依赖跨主机跳转（例如中转把请求分发到另一个域名）的端点会直接报错。
- 暂不支持云端同步、团队共享、远程访问网关或无人值守批量注册。
- 码道 CodeArts 切号依赖「本机会话快照」：只有在该账号登录过码道客户端并做过一次「本机导入」后才会出现切号按钮，切号时 Qwitch 用 safeStorage 重新加密 `authSession` 写回 `secretStorage`（仅 macOS；Windows 因 DPAPI 限制暂不支持），并在切走前自动回吸原在登账号最新轮换的 `refreshToken`、支持本机登录/登出实时检测。独立 OAuth 授权的账号没有这份快照，无法切号，但可参与网关调度且不会消耗客户端一次性 refreshToken（到期时自动重读本机缓存）。
- 豆包工作的签到发放校验绑定「设备 + 桌面端当前登录账号」：网页登录导入的其他账号即使显示可领，写接口也只会返回 `710010702`。因此这类账号的「领取」按钮会禁用并提示先切到桌面端。另经真机实证，该活动**按设备限制每日一次**——同一设备上任一账号完成今日签到后，其他账号当天无法再领（在豆包客户端内手动签到同样被拒）；Qwitch 会在领取成功后记住设备标记，同设备其他账号当天自动跳过，不再反复冷切。
- 豆包客户端**退出登录**后，Qwitch 会在下一轮校准里清掉该工具的「本机使用中」标记，卡片恢复「切至桌面端 / 关联本机」入口（此前会卡在既不能关联也不能切的死胡同）。
- 豆包客户端**自带多账号**（每个账号一个 Chromium profile）：Qwitch 以 `Local State.profile.last_used` 为准判断当前账号，关联本机会跟随你在客户端里切到的那个账号，切号写回时也会把「当前 profile」一起改过去。

## 贡献

欢迎 Issue 和 PR。提交前请确保 `npm test`、`cargo test` 和 `cargo clippy --all-targets -- -D warnings` 通过。提交信息使用 `feat:`、`fix:`、`docs:` 等前缀，并在 PR 里说明改动和验证方式。

遇到问题、发现某个工具或 Agent 不工作，或者想讨论新功能，请到 [Issues](https://github.com/LuckyOneTwoThree/Qwitch/issues) 反馈。

## 致谢

感谢 [LINUX DO](https://linux.do/) 社区对本项目的开源推广支持与交流反馈。

## 许可证与免责声明

[MIT](LICENSE) © Qwitch Contributors

Qwitch 只用于管理你本人合法持有的账号。不要用它批量注册、倒卖账号、绕过计费或规避平台限制。使用本工具产生的账号异常或合规风险由你自行承担。

Qwitch 与 Trae、WorkBuddy、Qoder、MiniMax、LobsterAI、豆包、华为云、OpenAI、Anthropic、Codex、Claude 等产品的所属公司没有关联。
