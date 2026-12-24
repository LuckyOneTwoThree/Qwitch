<div align="center">

<img src="docs/assets/qwitch-icon.png" alt="Qwitch" width="112" />

# Qwitch

### 多个 AI 账号，一个本地入口。

管理 5h/7d 滑动窗口与月度/签到额度、安全切换桌面与 CLI 登录，用常驻悬浮驾驶舱查看瓶颈与实测速度，再通过本地多协议网关与号池把订阅模型和 API Key 接进 Claude Code、Codex、OpenCode、MiniMax Code 等客户端。<br>
账号、凭据、用量与日志保存在本机加密库，不上传到云端。

<sub>Qwitch is a local-first desktop app for managing multiple AI tool accounts and serving their subscription models and API keys through a local multi-protocol gateway.</sub>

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

- [它怎么工作](#它怎么工作) · [快速开始](#快速开始) · [核心能力](#核心能力)
- [支持的账号与 Agent](#支持的账号与-agent) · [安全与隐私](#安全与隐私) · [常见问题](#常见问题)
- [开发](#开发) · [文档](#文档) · [当前限制](#当前限制)

</details>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screenshots/dashboard-dark.png?v=3">
  <img src="docs/assets/screenshots/dashboard-light.png?v=3" width="900" alt="Qwitch 主窗口：账号额度、签到状态与桌面登录切换">
</picture>

<p align="center"><sub>主窗口 · 账号额度与签到总览（跟随系统明暗主题）</sub></p>


## 它怎么工作

Qwitch 把多工具账号资产、本地多协议网关与 Agent 配置接入收进一个桌面应用，所有请求仅在 `127.0.0.1` 本机回环流转。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/diagrams/architecture-dark.svg">
    <img src="docs/assets/diagrams/architecture-light.svg" width="900" alt="Qwitch 整体架构：Agent 客户端经本地三协议网关与号池调度接入订阅账号、API 资产与双端插件">
  </picture>
  <br><sub>整体架构 · Agent 客户端经本地三协议网关与号池调度接入订阅账号、API 资产与双端插件</sub>
</p>

- **账号库**：账号、AES-256-GCM 加密凭据、额度快照、用量统计与操作日志存于本机 SQLite；主密钥优先放系统钥匙串，支持加密备份与跨机迁移。
- **本地网关**：只监听 `127.0.0.1:8187`（默认关闭），在 OpenAI Chat / Responses / Anthropic Messages 之间双向互转，按号池规则选号转发并具备长流保活；每个 Agent 独立令牌，同工具内选号、不跨工具顶替、不偷换模型。
- **悬浮驾驶舱与额度预警**：可选的边缘贴边把手 + 抽屉式驾驶舱（默认关闭、主动开启），余光查看当前瓶颈出口、各 Agent 实测速度与在途状态，并就地完成同模型快捷切号、暂停异常 Agent 与启停网关；低额度、恢复回切与上游连续异常可选系统通知与主窗口轻处置条。
- **Agent 接入**：直接写入内置桌面/CLI 客户端（Claude Code CLI、Codex、OpenCode、Claude Desktop、DeepSeek Harness、MiMo Code、MiniMax Code、ZCode、Hermes Agent）的配置，并支持声明式入口插件（如 Zed、Qoder），改前加密备份、落盘自检、可一键还原。
- **插件架构 V2**：内置订阅工具与内置 Agent 接入统一走插件清单与同一兼容引擎，可在插件中心按需添加、停用、移除与排序；支持导入目录 / `.zip` / 声明式 `.json` 外部插件，默认不加载。

适合同时使用多个 AI 工具、多个账号或多个桌面/CLI Agent 的人；如果只用一个账号、一个官方客户端，帮助不大。Qwitch 不做云端同步、团队共享、远程网关或批量注册，也不绕过平台计费与限制。

## 快速开始

1. **安装**：从 [Releases](https://github.com/LuckyOneTwoThree/Qwitch/releases/latest) 下载对应平台安装包（macOS Apple Silicon 11+ / Intel 10.15+，Windows x64 10+）。
2. **首次引导**：首次启动进入三步全屏引导向导（国际 / 国内 / 自动探测 / 全部预设 → 订阅工具 → 接入 Agent），右侧实时预览本机 `127.0.0.1:8187` 路由拓扑；换机用户可在第一步直接导入加密备份恢复，后续也可在「设置与环境 → 插件中心」随时重开。
3. **导入账号**：「账号资产 → 导入账号」选择工具，按提示完成 OAuth / 网页登录、读取本机客户端，或粘贴 Token。
4. **查看额度与签到**：账号卡片显示 5h/7d 滑动窗口、月度配额、套餐周期或今日签到；点「领取」或顶部按钮批量操作。
5. **切换桌面 / CLI 账号**：点「切换」，自动关闭客户端（或安全回吸最新令牌）→ 备份 → 写入 → 重启，失败自动恢复。
6. **接入 Agent（可选）**：启动本地网关，选模型、设默认与主备顺序，然后重启客户端（CLI 客户端下次启动直接生效）。网关默认关闭。
7. **常驻驾驶舱与额度提醒（可选）**：在「设置 → 常规与外观 → 桌面常驻与启动 → 悬浮驾驶舱」开启贴边驾驶舱；在「设置 → 自动化与日志 → 低额度预警与驾驶舱通知」开启低额度 / 恢复回切 / 上游连续异常提醒并调整阈值。两者默认关闭，均不会开启默认后台轮询。

> macOS 安装包未签名，首次打开若被 Gatekeeper 拦截，按 [FAQ](#常见问题) 放行；Windows 首次安装 SmartScreen 可能提示「仍要运行」。软件更新在启动后查询 GitHub Releases，Windows 校验 SHA256 后自动升级，macOS 给出对应架构安装包与放行步骤。

## 核心能力

### 账号、额度和签到

- **三种视图**：列表（水位台账，同列对齐、可排序）、分组（默认）、平铺（卡片墙）；侧栏可收起为图标栏（`⌘\`）。
- **账号详情**：`Enter` 或双击打开抽屉，查看额度桶、设备身份、续期方式与最近操作；`⌘K` 命令面板可搜账号、领取、刷新、启停网关。
- **批量操作**：勾选后用浮动条批量查额、领取、停用，显示进度与失败原因；豆包工作仅支持在账号卡片/详情抽屉内手动引导打开客户端签到，不参与批量/自动领取，避免打断当前工作。
- **签到与额度**：区分「可领 / 已领 / 待核实 / 不支持」；支持 5h/7d 滑动窗口（Codex、Claude Pro/Max）、月度 Premium Requests（GitHub Copilot）与国内版每日签到积分；只展示服务端真实数值，不把百分比伪装成余额。
- **操作日志**支持归档、恢复、筛选与导出，保留策略可配置。

### 切换桌面与 CLI 账号

桌面客户端切号是事务式的：关闭客户端 → 备份当前会话 → 写入目标账号 → 拉起并确认存活；任一步失败都会恢复原会话。Codex 与 Claude Pro/Max 等 CLI/订阅凭据切号会在刷新与写回前先从磁盘回吸最新令牌并原子落盘，降低跨进程覆盖与互踢风险。批量切号串行执行并带随机等待。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/diagrams/switch-flow-dark.svg">
    <img src="docs/assets/diagrams/switch-flow-light.svg" width="900" alt="桌面切号事务管线：关闭客户端、加密备份、写入凭据、拉起客户端、存活确认，任一步失败自动回滚">
  </picture>
  <br><sub>切号事务管线 · 五步串行落盘，第 02–05 步任一异常自动回滚恢复原会话</sub>
</p>

### 本地网关与号池

- **路由方案（共享方案）**：号池以「路由方案」为单位组织——一条方案包含成员梯队（主 / 备 / 兜底）、模型策略（开放模型、默认模型与降级模型）以及调度策略（会话亲和、冷却时长、401 自动刷新、跳过活跃账号等）。方案可被多个 Agent 共用：每个 Agent 通过绑定指向一条方案，改绑或解绑只影响该 Agent，不会改动方案本身或其他 Agent。
- **三协议互转**：OpenAI Chat / Responses / Anthropic Messages，支持流式、多模态视觉与工具调用。
- **内置订阅工具**（清单以 `src-tauri/src/providers/mod.rs` 的 `ALL` 为准）：全部走 Rust 原生上游协议，不经过第三方桥接（Claude Pro/Max 默认合规模式不入池代理）。
- **号池**：同工具多账号按主备顺序、剩余额度或轮询选择；同一会话优先留在同一账号，复用上游 Prompt Cache。
- **故障转移**：429 冷却换号、401 单飞刷新凭据并写回加密库、502/503 透传上游错误摘要；可配置通用 API Key 兜底。
- **长流稳定与企业网络**：所有流式上游禁用总超时，启用 TCP keepalive 与 180 秒首包/空闲超时，并每 15 秒向下游发送 SSE 保活帧（Anthropic `event: ping` / OpenAI `: keep-alive`）；自动展开底层断链错误链并脱敏凭据；支持 `SSL_CERT_FILE` / `CURL_CA_BUNDLE` 自定义企业 CA 证书。
- **防互踢**：「跳过桌面端活跃账号」默认开启，仅在客户端进程确实运行时避让；是否免除跳过由插件 manifest 的 `concurrent_with_desktop_client` 决定（当前为 `true` 的是 LobsterAI、Qoder CN、豆包工作、码道 CodeArts、Codex 订阅、GitHub Copilot、Claude 订阅，以各 `providers/*/manifest.rs` 为准）。
- 文本形式的工具调用（DeepSeek DSML）会反解为结构化 `tool_calls`，流式 `usage` 会回填到路由日志与用量看板。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/diagrams/gateway-flow-dark.svg">
    <img src="docs/assets/diagrams/gateway-flow-light.svg" width="900" alt="本地网关请求与故障转移链路：入站鉴权、三协议 IR 转译、号池选号、上游转发及 429/401/5xx 自动回流处理">
  </picture>
  <br><sub>网关决策链路 · 鉴权、三协议 IR 转译、号池选号与 429 / 401 / 5xx 自动故障转移</sub>
</p>

### 额度预警与悬浮驾驶舱

- **额度预警与主窗口轻处置**：开启「低额度预警与驾驶舱通知」后，低额度、恢复回切与上游连续异常会触发三语系统通知与主窗口顶部轻处置条；轻处置条支持一键切到同模型备用出口、一键切回原账号、暂停/恢复 Agent 与关闭提示。阈值默认 20%（5%–50% 可调），低额度按账号 / 额度桶 / 重置周期去重，无重置时间按自然日兜底，429 冷却不会误报低额度。
- **默认关闭、主动开启**：在「设置 → 常规与外观 → 桌面常驻与启动 → 悬浮驾驶舱」开启后，屏幕边缘出现贴边把手；单击一步呼出抽屉，`Esc`、失焦或点击透明区收起，支持左右边缘就近吸附与多显示器工作区钳制（显示器断连自动回正）；展开后抽屉顶部锚定、高度随内容实时贴合，无底部透明遮挡。
- **固定置顶常驻**：抽屉可一键 Pin 住并自由拖放，重启后恢复位置；在所有桌面空间与全屏应用之上保持置顶且不抢主窗口焦点，取消固定后回到边缘把手形态。
- **余光感知**：展示网关运行状态与一键启停、当前聚焦 Agent 的瓶颈出口（剩余量 / 重置时间 / 数据时间戳）、各 Agent 实测输出速度（`tok/s` 与首字耗时）与在途请求数；以当前活跃路由方案与单个出口为口径，绝不跨工具聚合百分比。
- **一步处置**：同模型可用出口间手动快捷切换与一键恢复默认（运行期 Override，不改号池配置）；一键暂停/恢复异常 Agent 并中止其在途 SSE 流（仅本次运行有效，不写本地客户端配置）；瓶颈恢复后的切回提示；可领徽标跳转主窗口对应账号列表。
- **展开层总览**：本方案其他账号按厂商分组折叠展示，支持可领标记；多 Agent 并发时按 Agent 聚焦或全部总览，离线 Agent 折叠收纳。
- **隐私与克制**：支持防截屏/录屏保护（会议共享时对观众隐藏）；会议中可在托盘右键菜单临时隐藏 / 恢复悬浮胶囊（不改变启用开关）。关闭功能即销毁窗口释放内存。常驻表面只展示已有额度缓存并标注数据时间，**不开启默认后台轮询**（网关顺带刷新边界见「自动化与边界」）。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screenshots/capsule-dark.png">
    <img src="docs/assets/screenshots/capsule-light.png" width="352" alt="悬浮驾驶舱展开态：Agent 聚焦条、当前出口瓶颈与实测速度、同模型备用出口切换、本方案其他账号分组" />
  </picture>
  <br><sub>悬浮驾驶舱 · 展开态（浏览器 Mock 预览示例数据）：Agent 聚焦、瓶颈出口与实测速度、同模型备用切号与其他账号分组</sub>
</p>

### Agent 接入与还原

- **模型方案**：按工具勾选模型、设默认与主备顺序，一套方案可跨订阅复制 / 同步。
- **真实模型目录**：自动探测上游模型（实时与本地缓存），标注来源，可按「已勾选 / 免费低倍率 / 主力旗舰」筛选；多档位上下文窗口会区分展示并写入配置。
- **安全写入**：改前显示差异、加密备份；支持漂移检测、一键修复、解绑还原与强制清除。还原会清理 Claude 非法 `deploymentMode`、DSH 悬空默认模型，按版本写 OpenCode 的 `provider` / `providers`，并保留 Claude Code / MiniMax Code 原有权限与 YAML 锚点；Hermes Agent 采用外科式还原，只删 `providers.qwitch` 并保留其它 provider、注释与用户后续编辑。
- **生效跟踪**：记录写入时的运行进程，客户端重启后「待重启生效」自动转为已生效。
- **兼容徽章**：每个工具显示兼容 / 降级可用 / 不兼容，跨协议降级一目了然。
- 修改网关端口后可一键重启正在运行的客户端；未安装的客户端不显示重启按钮。

<p align="center">
  <img src="docs/assets/screenshots/agents-dark.png?v=3" alt="Agent 接入与调度：左侧 Agent 列表，右侧绑定调度方案、模型勾选与配置漂移修复" />
  <br><sub>Agent 接入与调度 · 左侧 Agent 列表，右侧方案工作区（一份方案可被多个 Agent 共用），含模型勾选与配置漂移修复</sub>
</p>

### 插件扩展（V2 架构）

本地插件中心（「设置与环境 → 插件中心」）统一管理内置与外部插件，支持**入口插件**（把更多客户端接入网关）和**出口插件**（把订阅或 API Key 变成号池出口），均有声明式与脚本两种形态：

- **多种安装形态**：支持从本地目录、`.zip` 压缩包或单个声明式 `.json` 文件安装（`schemaVersion` 以代码常量 `plugins::MANIFEST_SCHEMA_VERSION` 为准，自动校验 `minQwitchVersion` 与 ZIP 路径穿越/软链/体积/深度限制）。
- **内置可裁剪**：内置订阅工具与内置 Agent 均可在插件中心按需启用、停用、移除与排序；移除时可选择是否清理残留数据。
- **双执行模式**：出口脚本插件支持**短生命周期子进程（subprocess）**与**常驻守护进程（daemon）**两种模式，后者具备进程池复用、多路复用、空闲回收以及禁用/卸载/退出时的清理机制。
- **安全边界**：外部插件默认不加载，安装需系统原生对话框确认；插件目录按内容 SHA-256 钉扎并在启动与调用前校验，篡改即拒绝；写权限（冷切号 / 每日签到）默认拒绝并带滑动窗口限流与审计日志；拦截与内置 Agent 冲突的外部入口 slug；跨号池严格隔离（未挂载的外部入口返回 403）；声明式配置路径仅限 `.json` / `.jsonc`。

官方插件目录见 [`qwitch-plugins/`](qwitch-plugins/)（含 `ingress/zed`、`ingress/qoder`、`egress/codex-sub`），完整设计见 [`docs/PLUGIN_ARCHITECTURE_DESIGN.md`](docs/PLUGIN_ARCHITECTURE_DESIGN.md)。

### 路由观测与用量看板

每次经过网关的请求（含 503 无可用账号）都会记录来源 Agent、订阅工具、模型、最终账号、协议转换、每一跳结果、耗时与 token 用量。支持按 Agent / 工具 / 关键词 / 只看失败 / 只看 Failover 筛选，点开可看完整链路。

路由观测页内置**网关用量与性能看板**：

- **时间与维度筛选**：支持今日 / 近 7 天 / 近 30 天，按 Agent / 号池 / 工具筛选。
- **四组核心 KPI**：总 Token（拆解输入 / 缓存命中 / 输出 / 思考 / 估算，支持可选 API 参考费用估算）、Prompt Cache 命中率（标注已采样覆盖率）、平均 / P95 首字延迟（TTFT）与平均输出吞吐（`tok/s`）、请求稳定性（直连 / 故障转移 / 失败占比）；无实测样本时显示 `—` 而非伪造 `0` 或 `100%`。
- **趋势与拆解**：堆叠趋势图 + 按账号 / 号池 / Agent / 模型四维汇总表；支持自定义 API 模型参考单价（USD / CNY 每百万 token）与一键导出 CSV。

内置连通性测试：正常直连、注入 429、注入 401 刷新、同会话连续发包，用来确认冷却跳过与缓存亲和。排障可设 `QWITCH_TRACE_TRAE_RAW` 落上游原始事件流（含完整对话，仅本地临时开启）。

<p align="center">
  <img src="docs/assets/screenshots/routing-dark.png?v=3" alt="路由观测：成功率与 Failover 概览、请求流水列表与单条请求的逐跳决策链路" />
  <br><sub>路由观测 · 成功率 / Failover 概览、请求流水与每一跳决策链路（含 429 冷却切换）；用量与性能看板在「用量与性能」页签</sub>
</p>

### 加密备份与跨机迁移

在「设置与环境 → 常规与外观」（或首次引导第一步 / 空工作区入口）支持一键导出与导入 `.qwitch-backup` 全资产加密备份：

- **强加密格式**：`.qwitch-backup` v1 采用 **PBKDF2-HMAC-SHA256（600,000 次迭代）+ AES-256-GCM（Header JSON 作为 AAD）+ Deflate 压缩**，防篡改且内置解压体积上限保护（常规 64 MiB / 大快照 1 GiB）。
- **全量资产覆盖（以 `BackupPayload` 为准）**：订阅账号、API 资产、号池与成员、模型方案、已发现模型目录、Agent 绑定、脱敏设置、内置插件状态与排序、最新额度快照、外部插件提示、近 90 天每日用量统计与 API 模型参考单价。
- **两种模式**：
  - **换机迁移模式**：自动剥离绑定本机硬件/OS 的会话快照，保留可跨机复用的令牌，并对需重新登录或重绑的账号标注 `needs_reauth` / `cold_switch_needs_rebind`。
  - **本机灾备模式**：完整保留本机数据（可选包含大体积桌面快照），用于同机恢复。
- **防互踢与安全导入**：导出后自动进入「迁移冻结模式」（暂停后台刷新与自动签到，直到手动恢复，避免旧机继续刷新顶掉新机登录态）；导入采用两阶段只读差异预览 + 冲突策略（跳过 / 覆盖）、自动校验网关端口占用、合并空专属号池，并在写入前自动生成 `qwitch.db.pre-import.bak` 热回滚副本。

### 托盘

关闭主窗口后默认收进托盘。左键打开弹层，右键打开原生菜单。弹层分「账号与签到」和「Agent 接入」两个页签：前者查额、领取、切号；后者查看网关与接入状态，启停网关、热切模型、修复漂移、启动 / 重启客户端或解绑。右键菜单可打开主面板、Agent 接入、启停网关或退出；启用悬浮驾驶舱后还会出现「显示 / 隐藏悬浮胶囊」入口（会议隐藏后也由此恢复）。

| 账号与签到（浅色） | 账号与签到（深色） | Agent 接入（深色） |
| :---: | :---: | :---: |
| <img src="docs/assets/screenshots/tray-light.png?v=3" width="240" alt="托盘账号与签到 浅色" /> | <img src="docs/assets/screenshots/tray-dark.png?v=3" width="240" alt="托盘账号与签到 深色" /> | <img src="docs/assets/screenshots/tray-agents-dark.png?v=3" width="240" alt="托盘 Agent 接入 深色" /> |

### 设置与环境

设置页按 5 个分区组织（常规与外观 / 自动化与日志 / 客户端环境 / 插件中心 / 关于与更新），清晰区分「即时生效」与「需保存生效」项：语言（简中 / 繁中 / English / 跟随系统，全链路覆盖界面、后端错误码（见 `docs/ERROR_CODES.md`）、审计日志、托盘与系统弹窗）、主题、关闭窗口行为、悬浮驾驶舱（启用与防截屏/录屏保护）、开机自启、加密备份与迁移、网关端口、自动刷新、低额度预警与驾驶舱通知（开关与 5%–50% 阈值）、自动签到（独立危险操作区二次确认）、日志保留、客户端路径、插件中心与版本更新。改端口会先检测占用，成功后同步所有已挂载 Agent。

<p align="center">
  <img src="docs/assets/screenshots/settings-dark.png?v=3" alt="设置与环境：常规与外观分区，主题、外观、语言与关闭窗口行为" />
  <br><sub>设置与环境 · 五个分区（常规与外观、自动化与日志、客户端环境、插件中心、关于与更新），图示为「常规与外观」</sub>
</p>

<details>
<summary>常用设置与默认值</summary>

| 设置 | 默认值 | 说明 |
| --- | --- | --- |
| 界面语言 | 跟随系统 | 简体中文 / 繁體中文 / English / 跟随系统（含原生托盘菜单、系统弹窗与后端错误码） |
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
| 悬浮驾驶舱 | 关 | 边缘贴边把手 + 抽屉式驾驶舱；位置、置顶与启用状态不随加密备份迁移 |
| 防截屏 / 录屏保护 | 关 | 开启后对屏幕共享/录屏隐藏悬浮胶囊（需先启用悬浮驾驶舱） |
| 低额度预警与驾驶舱通知 | 关 | 开启后可设阈值（默认 20%，范围 5%–50%），并联动恢复回切提醒；默认不开启后台轮询 |

</details>

### 自动化与边界

账号动作默认全手动：查询、领取、切号、启动网关都由你触发。启动刷新、定时刷新、自动签到默认关闭，自动签到开启前会二次确认。

悬浮驾驶舱常驻表面只读取已有额度缓存并标注数据时间，**默认不开启后台轮询**；启用悬浮驾驶舱或低额度预警后，网关成功服务流量时仅对刚使用到的单个账号做 10 分钟节流的被动查额，并受迁移冻结、备份读写锁与并发门禁约束。

另一个常驻自动行为是**凭据保活**（无界面开关）：启动 45 秒后开始，每 20 分钟巡检可用账号，优先从本机客户端回吸最新凭据，其余走 OAuth 续期 / Cookie 保活；失效退避 6 小时、瞬时错误 10 分钟。它只维护登录态，不查额度、不签到、不切号（导出迁移备份进入冻结模式时会暂停）。

批量操作严格串行并带随机抖动；401 标记过期，403 / 429 暂停并熔断对应工具，连续 3 次 5xx 也熔断。

## 支持的账号与 Agent

### 订阅账号与 API 资产

上游资产分两类：**内置订阅工具**（含国际版与国内版），以及独立管理的**API 资产**——**多厂商预设**（国际官方 / 聚合中转 / 本地自定义 / Coding Plan / 国内官方，清单以 `src/types/apiProvider.ts` 的 `API_PROVIDER_PRESETS` 为准），支持任意 OpenAI / Anthropic / Responses 兼容中转与同厂商多 Key 号池。API 资产页按「厂商目录 + 详情」布局，支持搜索、分类与多 Key 批量录入、逐把测通。

| 工具 | 额度与签到 | 导入方式 | 切换桌面 / CLI 登录 | 加入号池 |
| --- | --- | --- | --- | --- |
| **Codex 订阅（ChatGPT Plus/Pro）** | 5h / 7d 滑动窗口额度 | 内置 OAuth（PKCE） / 本机 `~/.codex/auth.json` / Token 或 JSON | 支持（`~/.codex/auth.json`，切前磁盘回吸防互踢） | 支持（原生 Responses 流式 / 视觉 / 加密推理） |
| **GitHub Copilot** | 月度 Premium Requests 额度 | 内置设备码 OAuth / 本机 `apps.json`、`hosts.json` 或 `gh` CLI / Token | — | 支持（自动兑换短效 Copilot Token / 视觉） |
| **Claude Pro / Max（合规模式）** | 5h / 7d 滑动窗口额度 | 隔离临时目录 `claude auth login` / 本机凭据或 macOS Keychain / Token | 支持（本地 Claude Code 凭据，切前只读回吸） | 限制（合规模式：默认不入池代理） |
| **Trae CN** | 额度与套餐；每日签到 Credits | 内置网页登录 / 本机读取 / Token | 支持 | 支持 |
| **WorkBuddy** | 签到状态；每日签到与积分领取 | 内置登录 / 本机凭据 / Token | 支持 | 支持 |
| **WorkBuddy AI（国际版）** | 签到状态；每日签到与积分领取 | 内置登录 / 本机凭据 / Token | 支持 | 支持 |
| **Qoder CN** | 活动 Credits；一键领取 | 本机读取 / 内置 OAuth（PKCE）授权 / PAT | 支持 | 支持 |
| **MiniMax Code CN** | 积分水位；每日签到 | 本机读取 / 内置设备码授权 / Token | 支持 | 支持 |
| **LobsterAI（有道龙虾）** | 积分水位；每日签到 | 内置 OAuth 授权 / 本机读取 / Token | 支持 | 支持 |
| **豆包工作** | 多类额度与额度包；每日签到（卡片内手动引导客户端签到） | 内置网页登录（Cookie） / 本机读取 / Cookie 或 cURL | 支持（需本机登录快照） | 支持 |
| **码道 CodeArts** | 积分水位；每日签到一键领取 | 本机读取 / 独立 OAuth / Token | 支持（仅 macOS，需本机会话快照） | 支持（本机只读 / 独立 OAuth） |
| **API 资产（多厂商）** | 连通性与延迟探测（不模拟进度条） | 内置多厂商预设（含 OpenAI、Anthropic、Gemini、Z.ai、MiniMax Global、Moonshot Global、DeepInfra、SambaNova、Hugging Face、OpenRouter、Ollama 及国内官方/编程套餐，完整清单见 `API_PROVIDER_PRESETS`）+ 多 Key 批量导入 | — | 支持（T1 平权，多 Key 主备/轮询） |

说明：

- 内置订阅工具（清单以 `src-tauri/src/providers/mod.rs` 的 `ALL` 为准）均以 **Rust 原生协议**实现，并在插件中心与 Agent 接入统一走插件清单，可按需启停或裁剪。
- **Claude Pro / Max（合规模式）**：为尊重 Anthropic 消费级服务条款并降低封号风险，`claude_sub` 刻意限制为 5h/7d 额度监控与本地 Claude Code 凭据切换，不开放跨工具 OAuth 网关代理。
- **豆包工作**：原生 HTTP/SSE 上游，支持流式 / 非流式与临时会话清理；切号需先「关联本机」（保存整份 profile 快照），只写 Cookie 不足以进入登录态。
- **码道 CodeArts**：华为云签名上游，支持 `USER_LOGIN` 每日签到；本机只读凭据可直接参与调度且不消耗一次性 `refreshToken`；macOS 支持双向切号并自动回吸轮换令牌。
- **API 资产测通**：除模型目录外会发一次极小补全，避免「Key 无余额 / 无权限」假阳性；只有上游明确拒绝（401/402/403）才降级账号状态。

<details>
<summary>API 资产页：厂商目录 + 详情（深色）</summary>

<img src="docs/assets/screenshots/api-assets-dark.png?v=3" alt="API 资产页：左侧厂商目录，右侧当前厂商的 Key、模型与端点配置" />

</details>

### 接入的 Agent

Qwitch 为内置桌面 / CLI 客户端直接写入配置，同时在 [`qwitch-plugins/`](qwitch-plugins/) 提供声明式入口插件（如 Zed、Qoder），并提供主流 IDE / 终端的通用端点一键复制模板。

| Agent | 接口 | Qwitch 会做什么 |
| --- | --- | --- |
| **Claude Code CLI** | Anthropic Messages | 写入 `~/.claude/settings.json`（或 `$CLAUDE_CONFIG_DIR/settings.json`）的 `env`（不含 `/v1` 的 `ANTHROPIC_BASE_URL`、`ANTHROPIC_AUTH_TOKEN`、`ANTHROPIC_MODEL`），保留原有权限与环境变量，新开 CLI 即生效。 |
| **Codex（CLI & 桌面版）** | OpenAI Responses | 写入 `~/.codex/config.toml` 的独立 `qwitch` provider 与 `~/.codex/qwitch_models.json`（含 `stream_idle_timeout_ms = 600000`）；没有匹配模型时仍走 Codex 自己的登录。 |
| **OpenCode** | OpenAI Chat | 写入 `opencode.jsonc` / `opencode.json` 的 provider，兼容 v1（`provider`）和 v2（`providers`）两种结构。 |
| **Claude 桌面版** | Anthropic Messages | 写入网关配置；非 Anthropic 模型会换成 `mythos-qwitch-*` 名称通过白名单；macOS 使用独立副本（`Claude-3p/`），不影响原客户端。 |
| **DeepSeek Harness (DSH)** | OpenAI Chat | 修改 profile 里的 `llm-pi-ai` 段和凭据文件，只动 Qwitch 自己写入的部分。 |
| **MiMo Code** | OpenAI Chat | 写入 `~/.config/mimocode/mimocode.jsonc`，重启后生效。 |
| **MiniMax Code（mcode CLI）** | OpenAI Chat | 写入 `~/.minimax/config.yaml`（或 `$MINIMAX_HOME/config.yaml`）中受管的 `custom_provider.qwitch` 段与 `defaultModel`，保留原有 provider 与 YAML 锚点，重启后生效。 |
| **ZCode** | Anthropic Messages | 写入 `~/.zcode/v2/config.json` 与 `provider_config.json`，重启后生效。 |
| **Hermes Agent** | OpenAI Chat | 写入 `~/.hermes/config.yaml`（或 `$HERMES_HOME/config.yaml`）的 `providers.qwitch` 与主 `model` 路由，并同步已存在的命名 profile 配置；保留注释、其它 provider 与 `_config_version`，重启后生效。 |
| **Zed / Qoder（声明式插件）** | OpenAI Chat | 在 [`qwitch-plugins/ingress/`](qwitch-plugins/ingress/) 提供声明式入口插件，安装后可直接接入 Zed / Qoder。 |
| **通用端点** | OpenAI / Anthropic | 提供 **Shell Env**、**Cline / Roo / Kilo**、**Cursor / Windsurf** 一键复制模板，供任意兼容客户端使用。 |

所有写入都会先加密备份并显示配置差异；原文件解析失败即中止，不会用空配置覆盖。写入后会按目标客户端的真实约束做落盘自检（枚举取值、关键字段、provider 段代际），不通过就回滚并报出具体字段，避免静默写坏配置。

需要接入其它 OpenAI / Anthropic 兼容客户端（如 IDE、CLI 工具）时，可以编写声明式「入口插件」扩展，不用改 Qwitch 本体，见[插件扩展](#插件扩展v2-架构)。

<details>
<summary>各 Agent 的配置文件位置</summary>

| Agent | 文件 |
| --- | --- |
| Claude Code CLI | `~/.claude/settings.json`（或 `$CLAUDE_CONFIG_DIR/settings.json`） |
| Codex（CLI & 桌面版） | `~/.codex/config.toml` + `~/.codex/qwitch_models.json` |
| OpenCode | `opencode.jsonc` / `opencode.json` |
| Claude 桌面版 | `~/Library/Application Support/Claude/claude_desktop_config.json` + `~/Library/Application Support/Claude-3p/` |
| DeepSeek Harness | `~/.dsh/profiles/*/cordis.patch.yml` + `.env` + `.credentials.yaml` |
| MiMo Code | `~/.config/mimocode/mimocode.jsonc` |
| MiniMax Code | `~/.minimax/config.yaml`（或 `$MINIMAX_HOME/config.yaml`） |
| ZCode | `~/.zcode/v2/config.json` + `~/.zcode/v2/provider_config.json` |
| Hermes Agent | `~/.hermes/config.yaml`（或 `$HERMES_HOME/config.yaml`）+ `profiles/*/config.yaml` |

</details>

## 安全与隐私

Qwitch 没有云端账号，也不收集使用统计。账号、凭据、会话快照、号池配置、用量统计和操作日志都保存在本机。

**离开本机的内容**

- 查额度、签到、切号或经网关请求模型时，会访问对应工具的服务器，使用该账号的登录凭据；后台凭据保活也会定期访问鉴权 / 续期端点（启动 45 秒后开始，每 20 分钟一次，无界面开关；迁移冻结模式期间暂停）。
- Agent 的模型请求经本机网关转发上游；Qwitch 只记录模型、账号、耗时与 token 用量，不保存提示词或回复。
- 启动后主窗口与托盘各静默查询一次 GitHub Releases，不包含账号或使用数据。

**保存在本机的内容**

- 凭据与 Agent 原文件备份使用 AES-256-GCM 加密，密文绑定账号上下文（AAD），删除时数据库页同步清零。
- 导出的 `.qwitch-backup` 备份文件使用 PBKDF2-HMAC-SHA256（600,000 次迭代）+ AES-256-GCM 加密，跨机迁移模式默认剥离本机绑定会话块。
- 主密钥优先存系统钥匙串；Windows / Linux 钥匙串可用时不落明文，macOS 额外保留一份 `0600` 镜像用于恢复。找不到匹配主密钥时**拒绝启动**，不会生成新钥覆盖旧数据。
- 数据库与导出文件默认仅当前用户可读；日志与错误链默认脱敏邮箱、手机号、UID、Cookie 与 Token。
- 启动时若历史安全迁移未完成，会弹窗告知降级项，但不阻断启动。

**网关与配置保护**

- 只监听 `127.0.0.1`，默认关闭；每个 Agent 使用独立令牌（含按本机主密钥派生的安装后缀），缺失或错误返回 401；校验 `Host` 并拒绝跨站请求；跨号池严格隔离。
- 上游 `base_url` 走白名单，请求体 16 MB、非流式响应 64 MB；自定义厂商只跟随同主机重定向；企业内网支持 `SSL_CERT_FILE` / `CURL_CA_BUNDLE` 自定义 CA。
- 改 Agent 配置前加密备份，解析失败即中止，多文件失败按备份回滚；临时凭据文件会在下次挂载前清理。
- 外部插件默认不加载，信任需系统原生对话框确认；插件目录按内容哈希钉扎，篡改即拒绝；写权限默认拒绝并带限流与审计。

**数据目录**

| 平台 | 路径 |
| --- | --- |
| macOS | `~/Library/Application Support/qwitch` |
| Windows | `%APPDATA%\qwitch` |

从旧版 Quiver 升级时，数据目录和钥匙串密钥会自动迁移。

数据库带 schema 版本号（`PRAGMA user_version`）。升级到新 schema 前会自动在同目录生成一份 `qwitch.db.bak-v<旧版本>-<时间戳>.db` 快照，只保留最近几份；迁移出问题时可用它回退。若数据库由**更高版本**的 Qwitch 创建，旧版本会拒绝启动并保留全部文件，升级应用即可。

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

补充：macOS 上是否落 `master.key` 镜像取决于构建是否已签名。未签名构建（当前默认）会保留这份 0600 兜底镜像，因为覆盖升级会让钥匙串 ACL 失效；已签名构建的钥匙串 ACL 绑定签名身份、升级不再失效，**新装不再生成镜像**，此时请务必先导出一份加密备份，并按上面的方式恢复钥匙串条目。

</details>

<details>
<summary><b>启动时提示「安全升级未完全生效」</b></summary>

说明历史数据迁移没走完：凭据指纹加盐、密文 AAD 绑定或历史 PII 脱敏中至少有一项失败，或仍有账号停留在无 AAD 的旧密文格式。应用仍可正常使用，但对应防护处于降级状态。提示里会列出具体项；若是旧密文格式，按提示重新导入这些账号即可补齐。不要删除数据库或密钥文件。

</details>

<details>
<summary><b>修改网关端口后，已经打开的 Agent 怎么生效</b></summary>

修改端口时，Qwitch 会检测端口占用、重启网关，并重新写入所有已挂载 Agent 的配置。Claude、Codex、MiMo Code、ZCode、Hermes Agent 这类启动时读取配置的客户端，可以在「设置与环境 → 客户端环境」里确认一键批量重启，也可以回到「Agent 接入与调度」单独重启某个客户端；Claude Code CLI 在下次启动命令时自动生效。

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
npm run audit:i18n   # 三语词典与错误码一致性审计
npm run audit:ui     # UI 规范与设计 Token 审计
npm run verify       # 一键跑完 lint + audit:i18n + audit:ui + audit:docs + docs:i18n:check + test + build
cd src-tauri && cargo test   # 后端单测与 ACL 集成测试
cargo fmt --check && cargo clippy --all-targets -- -D warnings
```

CI 分三个 job：Linux 上跑前端门禁（`npm audit`、ESLint、`audit:i18n` / `audit:ui`、`audit:docs`、`docs:i18n:check`、前端测试与构建）；macOS 与 Windows 上跑 `bash -n`、Rust fmt / clippy / 全量测试与 Tauri `--no-bundle` 构建冒烟；Linux 上另有 `audit` job 跑 shellcheck 与 `cargo audit`。

发布由 `v*` 标签触发：先校验四处版本号（`package.json` / `tauri.conf.json` / `Cargo.toml` / `Cargo.lock`）与 CHANGELOG 段落，再生成 macOS（Apple Silicon / Intel）与 Windows x64 安装包，附 SHA256SUMS。

<details>
<summary>技术栈与项目结构</summary>

| 层 | 技术 |
| --- | --- |
| 桌面框架 | Tauri v2（tray-icon、macOS private API、single-instance） |
| 前端 | React 18、TypeScript strict、Tailwind CSS 4、Vite 6、Vitest |
| 后端 | Rust 1.88+、tokio、rusqlite、reqwest（rustls）、keyring、aes-gcm、ring、flate2 |
| 工程质量 | cargo fmt / clippy `-D warnings` / test、cargo audit、tsc、ESLint、Vitest、wiremock、npm audit、`audit:i18n` / `audit:ui` / `audit:docs`、`docs:i18n:check` |

```
Qwitch/
├─ src/                      # 前端
│  ├─ pages/                 # Dashboard 主窗口 / TrayPopover 托盘
│  │  └─ dashboard/          # ApiAssetsView / AgentBindingsView / RoutingTraceView / LogsView / SettingsView
│  ├─ components/            # 账号台账与抽屉、onboarding/ 首次引导、usage/ 用量看板、backup/ 备份迁移、插件中心、ui/
│  ├─ context/               # 账号 / API 资产 / 日志 / 设置 / 反馈 / 号池网关工作区
│  ├─ domain/                # 统计口径与工具注册表
│  ├─ i18n/                  # 三语本地化引擎与词典（zh-CN / zh-TW / en，含后端错误码映射）
│  └─ data/                  # 开发态浏览器 Mock
├─ src-tauri/                # Rust 后端
│  └─ src/
│     ├─ commands/           # Tauri IPC 命令（accounts / api_providers / plugins / pools / backup / usage / oauth / settings / cockpit / logs / profile / switch ...）
│     ├─ providers/          # 内置订阅工具统一封装（清单以 providers/mod.rs 的 ALL 为准；manifest / adapter / egress / discoverer / paths）
│     ├─ gateway/            # 本地多协议网关（ir.rs 三协议 IR / scheduler.rs / textcalls.rs / 长流保活）
│     ├─ plugins/            # 插件架构 V2：清单 / 注册表 / 兼容引擎 / 安装器 / subprocess & daemon 宿主
│     ├─ agent_wiring/       # 内置 Agent 挂载门面（实现位于 plugins/ingress，按需探测、事务写入、备份还原与漂移检测）
│     ├─ adapter/            # 适配器公共抽象 + 外部 JSON-RPC 协议
│     ├─ scheduler/          # 防风控串行调度器（AntiRiskScheduler）
│     ├─ platform/           # 钥匙串 / 进程 / 路径 / 自启 / 自定义 CA
│     ├─ storage/            # SQLite / 加密 / 号池 / 模型发现 / 备份迁移 / 用量统计 / 插件状态 / 迁移
│     ├─ domain/             # 领域模型与设置（API 厂商预设见前端 src/types/apiProvider.ts）
│     ├─ update.rs           # GitHub Releases 更新检查与校验
│     └─ i18n.rs             # 原生托盘菜单、系统对话框与结构化错误码三语本地化
├─ qwitch-plugins/           # 官方声明式 / 外部插件仓库（ingress/zed、ingress/qoder、egress/codex-sub）
├─ scripts/                  # 排障、迁移、i18n/UI 审计与文档生成脚本
├─ docs/                     # 设计文档、ERROR_CODES.md、I18N_GUIDE.md、UI_SYSTEM.md、assets/ 及 archive/
└─ .github/workflows/        # CI 三 job 门禁（Linux 前端 / macOS+Windows Rust 与构建 / Linux 审计）+ Release 流水线
```

后端注册的 IPC 命令全部在 `lib.rs` 的 `generate_handler!` 中声明，并在 `build.rs` 与 `capabilities/*.json` 中显式白名单授权；`main` 与 `tray` 权限 1:1 对齐，另有最小权限 `capsule.json`（仅胶囊窗口所需命令，且不含高危命令），由 `tests/command_acl.rs` 守护，避免运行时被 ACL 拒绝。

</details>

## 文档

| 文档 | 内容 |
| --- | --- |
| [文档索引](docs/INDEX.md) | 每份文档的状态（现行 / 参考 / 设计 / 生成物 / 已归档）与已知待同步点 |
| [变更记录](CHANGELOG.md) | 每个版本的 新增 / 修复 / 破坏性变更 / 升级注意（发布说明据此自动生成） |
| [错误码手册](docs/ERROR_CODES.md) | 全部后端结构化 `ERR_*` 错误码的三语说明（由 `npm run docs:i18n` 自动生成） |
| [国际化规范](docs/I18N_GUIDE.md) | 三语词典组织、复数/插值约定与 CI 门禁说明 |
| [UI 设计系统](docs/UI_SYSTEM.md) | 色彩 Token、排版、间距与组件规范 |
| [品牌定位与命名规范](docs/BRAND_IDENTITY.md) | 品牌色、图标形态与导出规范 |
| [插件架构设计](docs/PLUGIN_ARCHITECTURE_DESIGN.md) | 双端插件模型、manifest 契约、信任与安装流程、兼容引擎 |
| [API 资产设计](docs/API_ASSETS_DESIGN.md) | 多厂商 API 资产、预设清单与同厂商多 Key 号池设计 |
| [架构与基线设计](docs/ARCHITECTURE.md) | 项目定位、模块划分、防风控规范、非目标与演进 |
| [核心契约与数据模型](docs/CORE_DESIGN.md) | 领域状态机、防风控流转与代码真相源索引 |
| [内置适配器规范](docs/ADAPTER_SPEC.md) | 各工具的本机路径、加密格式、服务端接口与幂等约定 |
| [号池网关架构](docs/POOL_GATEWAY_DESIGN.md) | 号池、协议转换、上游凭据接入与 Agent 挂载 |
| [额度常驻感知与驾驶舱](docs/QUOTA_COCKPIT_DESIGN.md) | 低额度/恢复回切通知共享底座、运行期快捷切换与暂停熔断、跨平台悬浮胶囊窗口工程 |
| [历史归档](docs/archive/) | 阶段性发版审查、排障诊断、优化路线图与 UI 评审记录 |

更多设计记录见 [`docs/`](docs/)。

## 当前限制

- 文中界面截图取自当前版本的浏览器 Mock 预览，账号、额度与路由数据均为示例数据；悬浮驾驶舱截图为展开态示例数据，首次引导、备份迁移等交互流程未单独截图。
- 悬浮驾驶舱默认关闭，需在「设置 → 常规与外观 → 桌面常驻与启动」主动开启；低额度与恢复回切通知默认关闭，需在「设置 → 自动化与日志」开启；常驻表面只展示已有额度缓存并标注数据时间，不进行默认后台轮询。
- macOS / Windows 安装包均未签名，首次打开需手动放行。
- OpenAI Responses 的跨协议增量流式**默认开启**（Codex 桌面版因此能逐块收到正文，而不是等整轮生成完再一次性下发）；需要临时退回整段缓冲时设置 `QWITCH_GATEWAY_RESPONSES_STREAMING=0`。
- Trae CN / Qoder CN 的私有 SSE 上游同样**默认逐帧转换**：网关边收上游事件边转成标准 chunk，正文按增量下发。上游协议变动时可设 `QWITCH_GATEWAY_PRIV_STREAMING=0` 临时退回整段缓冲。
- 插件 V2 中，声明式配置写入目前仅支持 JSON / JSONC，脚本插件仅限出口方向。
- 后台凭据保活没有界面开关（仅在迁移冻结模式期间暂停）；自定义 API 厂商只跟随同主机重定向。
- 不支持云端同步、团队共享、远程访问网关或无人值守批量注册。

<details>
<summary>工具特定限制</summary>

- **Claude Pro / Max（合规模式）**：默认不开放跨工具 OAuth 网关代理，仅支持 5h/7d 额度查询与本地 Claude Code 凭据切换。
- **码道 CodeArts 切号**依赖本机会话快照：账号登录过客户端并做过一次「本机导入」后才出现切号按钮；用 safeStorage 重加密写回（仅 macOS，Windows 受 DPAPI 限制），切走前会回吸原账号最新 `refreshToken`。独立 OAuth 账号无快照、不能切号，但可参与调度。
- **豆包工作签到**仅支持在卡片或详情抽屉点击签到，按引导打开桌面端（必要时切过去）手动完成签到并自动轮询回刷状态，不再走后台纯 HTTP 或批量/自动领取。活动规则是「每日签到每天可领取 1 次、次日刷新」（按账号），不存在设备级配额拦截。
- **豆包客户端多账号**以 `Local State.profile.last_used` 判断当前账号，关联本机会跟随客户端里切到的账号，切号写回时一并更新当前 profile。

</details>

## 贡献

欢迎 Issue 和 PR。提交前请确保 `npm run verify:all`（含前端门禁与 Rust fmt / clippy / test）通过，并先阅读：

- [贡献指南（CONTRIBUTING.md）](CONTRIBUTING.md) — 开发环境、工程红线、提交与 PR 规范
- [安全策略（SECURITY.md）](SECURITY.md) — 私密漏洞报告渠道与本地信任边界（请勿在公开 Issue 披露漏洞或贴真实凭据）
- [行为准则（CODE_OF_CONDUCT.md）](CODE_OF_CONDUCT.md) — 社区交流准则与合规红线

遇到问题、发现某个工具或 Agent 不工作，或者想讨论新功能，请到 [Issues](https://github.com/LuckyOneTwoThree/Qwitch/issues) 反馈。

## 致谢

感谢 [LINUX DO](https://linux.do/) 社区对本项目的开源推广支持与交流反馈。

## 许可证与免责声明

[MIT](LICENSE) © Qwitch Contributors

Qwitch 只用于管理你本人合法持有的账号。不要用它批量注册、倒卖账号、绕过计费或规避平台限制。使用本工具产生的账号异常或合规风险由你自行承担。

Qwitch 与 Trae、WorkBuddy、Qoder、MiniMax、LobsterAI、豆包、华为云、GitHub、OpenAI、Anthropic、Codex、Claude 等产品的所属公司没有关联。
