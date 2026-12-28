# Qwitch 内置适配器存储路径与接口参考规范

> 本文档覆盖内置适配器（**Trae / Trae CN**、**WorkBuddy / WorkBuddy AI**、**Qoder / Qoder CN** 等，完整清单以 `providers/mod.rs::ALL` 为准）在 macOS 与 Windows 上的本地会话存储路径、凭据加密格式、服务端接口及冷切换要点。
>
> **实现状态（2026-12-24 对齐 `providers/mod.rs`）**：内置厂商清单与顺序一律以 `src-tauri/src/providers/mod.rs` 的 `ALL` 为准（含 `trae_cn`、`workbuddy`、`qoder_cn`、`minimax_code_cn`、`lobsterai`、`doubaowork`、`codearts` 等国内出口，以及 `codex_sub`、`github_copilot`、`claude_sub` 等海外订阅出口）。每个厂商对应一个目录 `src-tauri/src/providers/<tool_id>/`，按需包含 `adapter.rs`（采集与切号）、`discoverer.rs`（模型发现）、`egress.rs`（出口能力）、`manifest.rs`（插件清单）、`paths.rs`（本机路径）；`workbuddy_ai` 复用 `providers/workbuddy/` 的 adapter/egress/paths（由 `WorkBuddyEdition::AI` 参数化），`doubaowork` 另有 `protocol.rs`。`providers/mod.rs::ALL` 是注册顺序的唯一真相，同时决定展示顺序与插件 manifest 汇总顺序。Trae/Qoder 国际版条目为格式参考归档，尚未注册实现；`trae` / `qoder` 等历史 ID 被保留为别名，禁止外部插件冒名。

---

## 1. 本地会话存储路径与加密格式

| 工具 | Windows 凭据路径 | macOS 凭据路径 | 凭据格式与加密机制 |
| --- | --- | --- | --- |
| **Trae** | `%APPDATA%\Trae\User\globalStorage\storage.json` | `~/Library/Application Support/Trae/User/globalStorage/storage.json` | Key 为 `iCubeAuthInfo://icube.cloudide`（[trae-local-api](https://github.com/ZedeX/trae-local-api/blob/main/CRACK_TUTORIAL.md)）。SG 国际版为明文 JSON（含 `token`、`refreshToken`、`expiredAt`、`userId`） |
| **Trae CN** | `%APPDATA%\Trae CN\User\globalStorage\storage.json` | `~/Library/Application Support/Trae CN/User/globalStorage/storage.json` | 同 Key `iCubeAuthInfo://icube.cloudide`，CN 版为 Base64 编码的 `"tc"` 自定义加密串（[trae-local-api](https://github.com/ZedeX/trae-local-api/blob/main/CRACK_TUTORIAL.md)） |
| **WorkBuddy** | `%USERPROFILE%\.workbuddy\auth\workbuddy-desktop.info`（5.13.1+；旧版 `%LOCALAPPDATA%\CodeBuddyExtension\Data\Public\auth\workbuddy-desktop.info`；支持 `WORKBUDDY_CONFIG_DIR`） | `~/.workbuddy/auth/workbuddy-desktop.info`（5.13.1+；旧版 `~/Library/Application Support/CodeBuddyExtension/Data/Public/auth/workbuddy-desktop.info`；支持 `WORKBUDDY_CONFIG_DIR`） | JSON 含 `account.uid` 与 `auth.accessToken`（[workbuddy-auto-signin](https://github.com/88lin/workbuddy-auto-signin/blob/main/signin.py)）。新版 `accessToken` 为 `$wbEncrypted: 1`（`sym-v1` AES-256-GCM 信封） |
| **WorkBuddy AI（国际版）** | `%USERPROFILE%\.workbuddy-ai\auth\workbuddy-desktop-ai.info`（旧版 `%LOCALAPPDATA%\CodeBuddyExtension\Data\Public\auth\workbuddy-desktop-ai.info`；支持 `WORKBUDDY_AI_CONFIG_DIR`） | `~/.workbuddy-ai/auth/workbuddy-desktop-ai.info`（旧版 `~/Library/Application Support/CodeBuddyExtension/Data/Public/auth/workbuddy-desktop-ai.info`；支持 `WORKBUDDY_AI_CONFIG_DIR`） | 与国行同构 JSON（`account.uid` + `auth.accessToken` 的 `$wbEncrypted: 1` `sym-v1` 信封）；登出/迁移标记为同名 `.logged-out` / `.migrated` |
| **Qoder CN** | `%APPDATA%\com.qodercn.app*\auth.v1.dat`（含同目录 `Local State`、`auth.machine-id`） | `~/Library/Application Support/com.qodercn.app*` | `auth.v1.dat` 为 Chromium `v10` + AES-256-GCM 密文；Windows 端使用 `Local State` 中的 DPAPI `os_crypt.encrypted_key` 解密（[qoder_signin.py](https://github.com/88lin/workbuddy-auto-signin/blob/main/qoder_signin.py)） |

---

## 2. 各工具接口与切换策略

### 2.1 Trae / Trae CN
* **实现模块**：`src-tauri/src/providers/trae_cn/{adapter,discoverer}.rs` + `src-tauri/src/gateway/trae.rs`。
* **认证请求头**：携带 `Authorization: Cloud-IDE-JWT <token>` 以及 `x-device-*` / `x-app-*`（[magpie #2907](https://github.com/yetone/magpie/issues/2907)）。Token 有效期约 14 天，支持 `ExchangeToken` 刷新（[trae-local-api](https://github.com/ZedeX/trae-local-api/blob/main/CRACK_TUTORIAL.md)）。
* **冷切换策略**：关闭客户端后，将目标账号对应的 `storage.json`（及 `state.vscdb` 认证键）快照写入本地配置目录并重启客户端。
* **后续多开预留**：VS Code 架构支持通过 `--user-data-dir` 配合 `--extensions-dir` 实现多实例并行（[Trae-Work-CN-Account-Manager](https://github.com/xhrxgr/Trae-Work-CN-Account-Manager)）。

### 2.2 WorkBuddy
* **实现模块**：`src-tauri/src/providers/workbuddy/{adapter,discoverer,edition,egress,manifest,paths}.rs`。
* **默认服务端点**：`https://copilot.tencent.com`（[signin.py](https://github.com/88lin/workbuddy-auto-signin/blob/main/signin.py)）。
* **必带请求头**：`Authorization: Bearer <accessToken>`、`X-User-Id: <uid>`、`User-Agent: WorkBuddy`（企业版附带 `X-Enterprise-Id`、`X-Tenant-Id`）。
* **核心接口**：
  * 查询签到状态：`POST /v2/billing/meter/checkin-activity-status`（检查 `today_checked_in`、`streak_days`、`total_credits`）。
  * 手动每日签到：`POST /v2/billing/meter/daily-checkin`（成功返回 `{"credit": 100}`；已签幂等返回 `null` 或 `HTTP 400 + code 10001`）。
* **工程注意事项**：
  * WorkBuddy 客户端刷新 Token 时可能短暂独占 `workbuddy-desktop.info`，读取需做短暂重试（如 3 次）。
  * `sym-v1` 加密信封绑定客户端原生模块 `electron_browser_workbuddy_storage`，冷切换直接原样备份/写回 `workbuddy-desktop.info` 字节即可；如需调用签到接口解密 `sym-v1`，可通过 `ELECTRON_RUN_AS_NODE=1` 调用本机客户端运行时解密。
  * WorkBuddy 5.13.1+ 将认证目录从 `CodeBuddyExtension/Data/Public/auth/` 迁移至 `~/.workbuddy/auth/`（可由 `WORKBUDDY_CONFIG_DIR` 覆盖）并留下 `workbuddy-desktop.info.migrated`；若用户曾主动登出则会存在同目录的 `workbuddy-desktop.info.logged-out`，冷切换写盘时需一并清理该标记（并在回滚时恢复）。

#### WorkBuddy AI（国际版，`workbuddy_ai`）
* **版本差异收口**：与国行共用 `providers/workbuddy/adapter.rs` 的解密、查额、签到、刷新、切号实现，全部版本差异集中在 `providers/workbuddy/edition.rs` 的 `WorkBuddyEdition`（`CN` / `AI`）；国际版目录 `providers/workbuddy_ai/` 只放 `manifest.rs`、`discoverer.rs` 与 `adapter.rs` 重导出，adapter/egress/paths 复用 `providers/workbuddy/` 并由 `WorkBuddyEdition::AI` 参数化。
* **默认服务端点**：`https://www.workbuddy.ai`（端点白名单仅允许 `www.workbuddy.ai` / `workbuddy.ai` / `*.workbuddy.ai`）。
* **必带请求头**：`Authorization: Bearer <accessToken>`、`X-User-Id: <uid>`、`X-Domain: www.workbuddy.ai`、`User-Agent: WorkBuddy`（企业版附带 `X-Enterprise-Id`、`X-Tenant-Id`）。
* **核心接口**：与国行同路径（签到状态 `POST /v2/billing/meter/checkin-activity-status`、每日签到 `POST /v2/billing/meter/daily-checkin`、额度汇总 `/billing/meter/get-user-resource-summary`、模型目录 `GET /v3/config`、对话 `POST /v2/chat/completions`、刷新 `/v2/plugin/auth/token/refresh`）；仅 OAuth 平台参数（`platform=workbuddy-ai`）与账号兜底接口（`/v2/plugin/accounts`，国行为 `/console/accounts`）不同。
* **模型目录与 wire ID**：`/v3/config` 的 `credits` 为字符串倍率（如 `x0.15` / `x1.33 credits`），解析口径见 `providers/workbuddy/discoverer.rs` 的 `parse_workbuddy_v3_config_for`；模型 wire ID 与目录 ID 恒等，**不得**沿用国行的 `kimi-k3 -> kimi-k3-1` 重写；非对话模型按 `type` 字段过滤。
* **客户端与路径**：macOS 应用名为 `WorkBuddy AI.app`（主可执行文件同样包含 `Electron`）；认证目录优先 `~/.workbuddy-ai/auth`（支持 `WORKBUDDY_AI_CONFIG_DIR`），无状态时回退旧 `CodeBuddyExtension/Data/Public/auth`，认证文件名固定为 `workbuddy-desktop-ai.info`。
* **解密**：与国行相同，`sym-v1` 信封通过 `ELECTRON_RUN_AS_NODE=1` 调用本机 `WorkBuddy AI.app` 运行时（`electron_browser_workbuddy_storage.loggerGet()`）解密。
* **内置网页授权**：登录页内嵌 Keycloak iframe，点击 GitHub / Google / Apple / X 等社交登录入口会整页跳转到对应第三方 IdP；内置授权窗口的导航白名单必须放行这些 IdP 域名（以 `commands/oauth.rs` 的 `allowed_oauth_hosts` 为准），否则跳转被拦截后再次点击会落到 Keycloak 的「页面已过期」错误页。

### 2.3 Qoder / Qoder CN
* **实现模块**：`src-tauri/src/providers/qoder_cn/{adapter,discoverer}.rs` + `src-tauri/src/adapter/qoder_cosy.rs` + `src-tauri/src/gateway/qoder.rs`。
* **默认服务端点**：`https://openapi.qoder.com.cn`，活动按 UTC+8 每天 10:00 刷新（[qoder_signin.py](https://github.com/88lin/workbuddy-auto-signin/blob/main/qoder_signin.py)）。
* **必带请求头**：`Authorization: Bearer <token>`、`Accept: application/json`、`User-Agent: Qoder/claim`、`Cosy-ClientType: 10`。
* **防风控设备头（可选增强）**：`Cosy-MachineId`（来自 `auth.machine-id`）、`Cosy-MachineOS`、`Cosy-MachineHostname`、`Cosy-Version`，以及 Windows 客户端自带 `resources/umid/runtime-info.exe --account-stdin` 输出的 `Cosy-MachineToken` 等字段。
* **核心接口**：
  * 查询活动列表：`GET /sash/api/v1/me/campaigns`（筛选 `actionType == "CLAIM_BENEFIT"` 且处于有效窗口的 `CLAIMABLE` / `CLAIMED` 项）。
  * 手动领取 Credits：`POST /sash/api/v1/me/campaigns/{campaignId}/claim`（幂等，成功返回 `status == "CLAIMED"`）。
  * **请求数说明**：Qoder 领取主路径需重新拉取活动列表（前置快照不携带 `campaignId`，无法直接领取），领取成功后再查一次额度以刷新权威状态；这两次额外请求为已知接受的设计约束。领取成功但领后查额失败/返回 Unknown 时，合成 Claimed 快照避免 UI 残留可领按钮。

---

## 2.4 MiniMax Code CN（`minimax_code_cn`）

* **实现模块**：`src-tauri/src/providers/minimax_code_cn/{adapter,discoverer}.rs`。
* **服务端点**：`https://code.minimax.cn`（积分与签到云端接口）、`https://agent.minimax.cn`（通用业务接口）、`https://account.minimax.cn`（OAuth）。
* **凭据形态**：客户端 `auth.json` 中为**明文** `records[].accessToken`（无本地加密层，不需要外部运行时解密）。
* **凭据键派生**：`credential_record_key` 复刻客户端 FileStore 键
  `service\0base64url(sha256(<home>/.minimax/auth\0mcode-public))`。
* **授权方式**：自建 OAuth 2.0 **设备码（Device Code）+ PKCE** 流程，
  端点 `https://account.minimax.cn/oauth2/device/code` 与 `/oauth2/token`。
* **核心接口**（`code.minimax.cn` 携带桌面端指纹头、整秒 `unix_ms`、`x-timestamp`、`x-signature` 与 `yy` 签名参数，以及 `?timezone_offset=`）：
  * 查询积分：`/minimax-cloud/api/v1/credit/details`
  * 签到状态：`/minimax-cloud/api/v1/signin/status`
  * 每日签到：`/minimax-cloud/api/v1/signin/claim`（领后二次查态校验防假成功）
* **令牌刷新**：支持 `refresh_credential`（`accessToken` 有效期约 1 小时）。各内置适配器的刷新方式不统一（OAuth 刷新 / 只读回吸本机凭据），以 `providers/<id>/adapter.rs` 的 `refresh_credential` 实现为准。
* **已知约束**：
  * 设备码轮询的 `expires_in` 未设上限（仅 `interval` 做了 clamp），
    服务端若返回超长有效期会导致轮询长时间空转；
  * `auth-state.json` 在导入时可选、切号时必填，缺失会导致切号失败；
  * 不产出 `DeviceDailyLimitReached`，调度器的设备级短路对其不生效。

---

## 2.5 豆包工作（`doubaowork`）

* **实现模块**：`src-tauri/src/providers/doubaowork/{adapter,discoverer,egress,protocol}.rs`。
* **服务端点**：`https://www.doubao.com`（业务接口）、`https://accounts.doubao.com`（登录校验）。
* **授权方式**：内置 WebView 登录后轮询 Cookie（`sessionid` / `sessionid_ss` / `sid_tt` 任一存在即可），
  另支持本机快照导入（`doubaowork_profile.zip`）与 Cookie 粘贴。
* **客户端对齐基线**：`DoubaoWork.app` 2.37.19。公共查询串与客户端
  `apps/entry-main/main.js` 的 `UniParamsInit` 保持一致：
  `device_platform=desktop`、`doubao_device_platform=desktop`、`web_platform=desktop`、
  `runtime=web` + `runtime_version=3.46.7`，以及 `device_id` / `iid` / `web_id` / `tea_uuid` / `web_tab_id`。
* **核心接口**：
  * 额度汇总：`POST /alice/commerce/sale/subscription/quota/summary/`
  * 订阅列表（判定活动试用天数）：`POST /alice/commerce/sale/subscription/list/`
  * 签到状态（权威源）：`POST /alice/ug/campaign/v3/detail/`，
    读 `tasks[campaign_code=daily_signin].daily_checkin.checked_in_today`
  * 投放卡片（辅助判断可领）：`POST /alice/ug/campaign/landing/get`
  * 每日签到写接口：`POST /alice/ug/campaign/landing/checkin`
    （官方客户端侧边栏签到按钮 `s2-ug-sidebar-popup-host` 走的就是它，
    `interactionType = CheckIn`）

### `710010702` 的正确理解（2026-12-06 更正）

`710010702` 是 AGW 网关的**通用兜底码**，至少三种情形都会返回它：

* 该账号今天已经签过；
* 该账号未获得活动资格（活动为定向开放）或被风控限制；
* 写请求时机不对（例如客户端刚启动、活动数据尚未就绪）。

**此前两版归因均已被真机数据推翻**：

1. ~~「活动试用天数 > 20 天导致发放校验失败」~~：持有 30 天赠送套餐的账号
   （主-01）每天都能在客户端内正常签到；Qwitch 侧却因该判断连写接口都不发。
2. ~~「按设备每日一次」~~：官方活动规则原文只写「每日签到每天可领取 1 次、
   次日刷新」（按账号），没有设备配额；同机日志里也存在「副-02 已签 + 副-03
   六秒后签到成功」的同日记录。

现行处理：

* 不再按试用天数或设备标记做任何预判/阻断；
* `claim_daily` 命中 `710010702` 时只如实回报「服务端未接受本次签到」，
  不写当日拒绝标记，不把账号锁一整天；
* 前端一律手动引导打开客户端签到并轮询回刷；`claim_daily` 的纯 HTTP 实现保留，但当前 UI 不发起写请求。

### 错误码语义

| 业务码 | 归类 | 说明 |
|---|---|---|
| `710012001` / `710012006` / `710012020` | `AuthExpired` | 登录态失效 |
| `710022002` | `RiskTriggered` | 安全风控 |
| `710012007` | `RateLimited` | 限流 |
| `710010702` / `710010202` / `710010101` / `625002002` | `UnsupportedCapability` | AGW 兜底码，**不是**网络错误 |

`UnsupportedCapability` 不参与 `CONSECUTIVE_NETWORK_ERROR_BREAKER` 计数，
因此不会因为单个账号不可领而熔断整个 `doubaowork` 工具、连带打断额度查询。

### 已知约束

* `POST /alice/ug/campaign/item/reward/claim/`（客户端 `ClaimCampaignReward`）
  对当前账号返回恒定的 `biz_error.code = 3`（占位响应，连伪造 item/group 也一样），
  官方客户端并不调用它，故**不作为领取路径**。
* `POST /alice/ug/event/report` 会返回 `625002003 暂无活动资格`，可作为资格旁证。
* 活动为定向开放，账号未被投放签到任务时 `v3/detail` 无 `daily_signin` 任务，
  适配器据此返回 `Unsupported`，不发起写请求。

### 额度解析：绝对额度优先，百分比只作附注

`quota/summary` 的 `window_limit_section` 在套餐开通瞬间只回 `used_percent`（且常数 0），
此时 `total` 只能按 100 折算 —— 这正是历史上「豆包明明有额度却显示剩余 100%」的来源。
现行规则：

* 只有窗口段回百分比时，仍然用顶层 `quota_blance_usage` 的绝对额度补桶（旧实现只在
  「完全没有桶」时才补，于是活活把绝对额度挡掉）；
* 绝对值桶排在主读数位，百分比桶带 `hasTotal = false`，前端只展示百分比、不画进度条；
* 解析出「全是百分比」时，`inspect_quota` 会等 1.2s 重取一次（套餐数据异步下发，
  正常响应零额外开销）。

### 领取的会话要求

`landing/checkin` 对「网页登录导入的第二个账号」曾恒定返回 `710010702`
（同一 Cookie 在桌面端在登账号上则正常），说明写接口对会话来源敏感。
当前 UI 对豆包一律手动：卡片 / 详情抽屉点击签到后引导打开客户端（必要时切过去）
手动完成并轮询回刷，后台不发任何写请求；`claim_daily` 的纯 HTTP 实现仍保留在
适配器中，但当前 UI 不调用。

* 账号是本机桌面在登时，客户端 Cookies 库的实时会话仍用于查额等只读操作；
* 否则使用凭据快照里的 Cookie，绝不把桌面端别的账号的会话混用；
* 不再因为「非桌面在登」直接禁用领取按钮。

### 切号：只接受整份 profile 快照（不做 Cookie 直写）

曾经尝试「只把 passport Cookie 加密写进 `Default/Cookies`」来绕过「先在客户端登录一次」，
**结论是不成立**（2026-11-26 实测）：

* 写入本身是可复现的：Keychain `DoubaoWork Safe Storage` → PBKDF2 → AES-128-CBC，
  明文为 `SHA256(host_key)`(32B) + cookie 值，前缀 `v10`。写入后用 openssl 独立解密，
  与源值 SHA-256 完全一致；直接用这份 Cookie 调 `quota/summary` 也能成功。
* 但客户端**不会**因此进入登录态：拉起客户端后 `Preferences.saman.last_user` 始终为空，
  随后客户端把自己的登录态写成「已登出」（`user_id` / `sec_user_id` 空串、`credit=0`）。
  再次用这批 Cookie 打 passport 校验，返回 `AuthExpired`。
* 原因：我们用的是 `DELETE` + `INSERT`，把客户端原有的**分区 Cookie**（`top_frame_site_key`
  非空 / `has_cross_site_ancestor=1`，CHIPS）替换成了非分区副本；客户端按分区读取，
  自然读不到登录会话。Cookie 值对「直连 HTTP」有效，对「客户端自身」无效——这两件事
  此前被混为一谈，属于误判。

因此 `apply_session` 只接受 `LocalSnapshot`：切号 = 写回整份快照（含 Preferences、
Cookies、分区属性、sdk_storage）。要新增账号，必须在该账号的本机客户端登录过一次。

### 多账号：客户端内多账号 = 多 Chromium profile

豆包工作客户端**自带多账号**：每加一个账号就多一个 Chromium profile 目录
（`Default`、`Profile 2`、…），当前账号由 `Local State` 的
`profile.last_used` 指定。早期实现把路径写死成 `Default/...`，于是用户在客户端
切到第二个账号后，Qwitch 仍然读第一个账号的 `Preferences`，
「关联本机」就会报「本机当前登录的是另一个账号」——**这是 bug，不是用户操作错误**。

现在的规则：

* `active_profile_name(root)`：读 `Local State.profile.last_used`
  （再退 `last_active_profiles[0]`、再退 `Default`、最后退任意存在的 profile）；
  带 `Preferences` 校验，避免指到空目录。
* 所有路径统一以「profile 目录」为基准：`<profile>/Preferences`、
  `<profile>/Cookies`、`<profile>/Network/Cookies`、`<profile>/Local Storage/leveldb`、
  `<profile>/saman_shell_persistent_storage_v1`；`sdk_storage/**` 与 `aha/users/**`
  是设备级共享，仍在根目录。
* 导入时把 profile 名写进快照（`profile_dir.txt`）；切号写回后调
  `set_active_profile()` 把 `Local State.profile.last_used` 指向它——
  否则客户端重启后还是打开原来那个账号。
* `backup_session` 覆盖**所有** profile + `Local State`，回滚才能回到切号前的账号；
  老快照没有 `profile_dir.txt`，按 `Default` 处理（向后兼容）。

### 关联本机：身份来源与登出判定

`import_from_local` 的身份来源按优先级：

1. 当前 profile 的 `Preferences` 里 `saman.last_user`（客户端自报；`user_id` 为空串视为**没有**记录）；
2. 否则读客户端 Cookies 库（safeStorage 解密，自动剥 32B 域名哈希）拼成 Cookie 头，
   打一次 `passport/account/info/v2` 拿真实 uid；
3. 两者都拿不到 → 返回可执行提示「客户端 Preferences 没有登录记录，Cookies 库里也没有
   可用会话；请先在客户端登录一次再关联本机」。

成功时会把这份在线 Cookie 一并写进快照（`decrypted_token.txt`），关联完立刻能查额/签到。

另：客户端登出后 `last_user` 会被清空，而 `detect_local_active_uid` 返回 `None` 同时代表
「没登录」和「本机没数据」，导致「本机使用中」标记永远清不掉（卡片既没有「关联本机」
也没有「切至桌面端」）。新增 `ToolAdapter::detect_local_logged_out`（默认 `None`，
豆包实现为「Preferences 无 last_user 即明确登出」），校准任务据此清空该工具的在登标记。

### 本地网关推理通道

* 已通过 `src-tauri/src/providers/doubaowork/{adapter,discoverer,egress,protocol}.rs` 接入原生 HTTP/SSE 网关上游：自动完成会话初始化，支持流式 SSE 与非流式响应转换，并在响应结束后异步清理临时会话。
* 模型目录支持直接从本机插件/客户端缓存目录读取真实模型清单。

---

## 2.6 码道 CodeArts（`codearts`）

* **实现模块**：`src-tauri/src/providers/codearts/{adapter,discoverer}.rs` + `src-tauri/src/gateway/upstream_send.rs`。

> **每日签到机制**：CodeArts 通过活动交付与领取接口提供 `USER_LOGIN` 每日签到
> （`supports_daily_claim = true`，走 `/v1/ops/*` 纯服务端签名接口，无需冷切桌面端）。

* **客户端**：`com.codearts.work` v0.2.3（Electron）。
* **凭据位置**：`~/Library/Application Support/codearts/secretStorage/<sha256(key)>.enc`，
  key 为 `authSession:cn-north-4`。
* **凭据加密**：Electron `safeStorage`，macOS 上等价于 Chromium `v10` 信封：
  AES-128-CBC，密钥 = `PBKDF2-HMAC-SHA1(Keychain密码, "saltysalt", 1003, 16)`，
  IV 为 16 个空格。Keychain 条目为 `codearts Safe Storage` / 账号 `codearts`。
  适配器直接用 `security` 命令取密码后解密，**不依赖客户端运行时**。
* **凭据结构**：`{ session, loginContext }`，`session` 含华为云临时凭据
  `accessKey` / `secretKey` / `securityToken` / `refreshToken` / `expiresAt`；
  `loginContext` 含 `pkcePair` 与 `dpopKeyPair`（refresh 时需要）。
* **鉴权模式缓存**：凭据内容推导的 `client_readonly` / `isolated_oauth` 模式写入 `accounts.codearts_mode` 缓存列，启动期由 `backfill_codearts_modes` 回填历史账号，避免每次构建候选账号都解密凭据。
* **认证方式**：不是 Bearer Token，而是华为云 **SDK-HMAC-SHA256** 请求签名：

  ```text
  CanonicalRequest = METHOD\nCanonicalURI\nCanonicalQuery\nCanonicalHeaders\nSignedHeaders\nSHA256("")
  StringToSign     = "SDK-HMAC-SHA256"\nX-Sdk-Date\nSHA256(CanonicalRequest)
  Authorization    = SDK-HMAC-SHA256 Access=<ak>, SignedHeaders=<h>, Signature=<hmac>
  ```

  必带头：`X-Security-Token`、`X-Sdk-Date`、`host`。
  签名错误时服务端返回 `401 APIG.0301 verify ak sk signature fail`，
  适配器据此映射为 `AuthExpired`（而非网络错误）。

* **核心接口**：
  * 额度概览：`GET {snapEngineUrl}/snap-manager/v1/package/overview`
  * 身份校验：`GET {sts}/v5/caller-identity`
  * 积分用量：`GET {snapEngineUrl}/v1/ops/credit/usage?type=&id=`
  * 企业角色：`GET {snapEngineUrl}/snap-manager/v1/member/roles`
  * 每日签到/活动福利（`supports_daily_claim = true`）：
    `GET {policyCenterDomain}/v1/ops/delivery?channel=DESKTOP` 拉活动列表 →
    `POST {policyCenterDomain}/v1/ops/claim` 领取 →
    `POST {policyCenterDomain}/v1/ops/confirm` 确认（两步）；
    旧 `/api/v1/benefit/claim` 仅作历史参考，不再是主路径。
* **默认端点**：
  `snapEngineUrl = https://snap-access.cn-north-4.myhuaweicloud.com`，
  `iamSts = https://sts.cn-north-4.myhuaweicloud.com`；
  `policyCenterDomain` 与 `snapEngineUrl` 指向同一数据面，直接复用已配置的 `snap_engine`。

* **额度解析**：`package/overview` 拆成四个桶
  `all_credit_package`（总积分）/ `basic_package`（基础套餐）/ `bonus_credit_package`（赠送）/ `ondemand_credit_package`（按需），
  字段为 `package_credit_amount` / `package_credit_used` / `package_credit_remain`。

* **已知约束与本机切号**：
  * **本机登录态与登出检测**：实现 `detect_local_active_uid`（按 `.enc` 文件路径 + `mtime` + 大小缓存解密结果，避免高频调用 `security`）与 `detect_local_logged_out`（`.enc` 缺失即判定已登出）。
  * **本地切号（仅 macOS）**：`supports_client_switch = cfg!(target_os = "macos")`。
    `apply_session` 用同一套 safeStorage 参数**加密**把 `{session, loginContext}` 重新写回 `secretStorage/<sha256(key)>.enc`：
    * 切号覆盖前先无网络只读回吸即将被切走账号的最新本机快照（保存客户端轮换后的新 `refreshToken` 与 `expiresAt`）；
    * 写回时仅在库中凭据比快照更新时才覆写 `accessKey`/`secretKey`/`securityToken`/`expiresAt`（非 `isolated_oauth` 同步更新 `refreshToken`），并更新 `updatedAt`；若 `expiresAt` 已过期但快照携带 `refreshToken`，允许写回由码道启动自动续期；
    * 前提是「本机导入」时留下的完整会话快照（`extra.session_snapshot_b64`）；独立 OAuth 授权的账号没有 `loginContext`，`apply_session` 返回 `UnsupportedCapability`。Windows 因 DPAPI 限制暂不支持。
  * **凭据过期与软过期容错**：
    AK/SK 为华为云 STS 临时凭据（`refreshToken` 一次性轮换），客户端在临近过期时自行刷新。`ensure_not_expired` 仅在超过硬过期容差时拦截；`isolated_oauth` 账号支持网关内单飞 DPoP 刷新（且后台本机回吸 `sync_active_local_credential_if_fresher` 会跳过 `isolated_oauth` 账号，防止覆盖独立 OAuth 令牌）。
  * 旧 `benefit/claim` 接口的实测返回（`error_code=4000 invalid channel, group not found`）仅作历史记录，不影响当前 `/v1/ops/*` 签到链路。

### 本地网关推理通道

* 已通过华为云 `SDK-HMAC-SHA256` 签名上游接入 `/api/v2/chat/completions`（支持 `.myhuaweicloud.cn` 域名回退）。
* 遇到 `APIG.0602` 令牌过期时：`isolated_oauth` 账号走单飞 DPoP 刷新；`client_readonly` 账号绝不消耗客户端一次性 `refreshToken`，仅尝试从本机磁盘只读重同步最新 STS。
* 遇到 `TM.00001041` 并发限流时触发短冷却，交由号池自动切换候选账号。

---

## 2.7 LobsterAI / 有道龙虾（`lobsterai`）

* **实现模块**：`src-tauri/src/providers/lobsterai/{adapter,discoverer}.rs`。
* **本机存储与授权**：支持内置 WebView OAuth 授权、本机客户端会话导入以及手动 JWT/Token 导入；不依赖外部运行时解密。
* **额度与签到**：支持积分水位查询、每日签到领取（幂等处理「已签到」响应）与 `refresh_credential` 令牌临期轮换刷新（`40101` 映射为 `AuthExpired`）。
* **本地网关推理通道**：已接入网关 API 代理与流式转发，支持 `tool_calls` 透传与号池调度。

---

## 2.8 Codex 订阅（`codex_sub`）

* **实现模块**：`src-tauri/src/providers/codex_sub/{adapter,discoverer,egress,manifest,paths}.rs`。
* **本机凭据路径**：`<CODEX_HOME>/auth.json`；未设置 `CODEX_HOME` 时回退 `~/.codex/auth.json`（`src-tauri/src/providers/codex_sub/paths.rs` 的 `codex_home_dir` / `codex_auth_path`）。
* **凭据结构**：`tokens.access_token` / `tokens.refresh_token` / `tokens.id_token` / `tokens.account_id`；`access_token` 缺失时回退顶层 `OPENAI_API_KEY` / `openaiApiKey`。uid 依次取 `tokens.account_id`、id_token 或 access_token 里 `https://api.openai.com/auth` 的 `chatgpt_account_id`、JWT `sub`、`email`（见 `parse_codex_auth_json`）。
* **认证方式**：Bearer + `User-Agent: codex_cli_rs/*`，上游为 `https://chatgpt.com/backend-api/codex/responses`；若凭据里有 `chatgpt_account_id`，额外带 `ChatGPT-Account-Id` 头（`adapter.rs`、`egress.rs`）。
* **刷新机制**：access_token 的 JWT `exp` 距现在不足 5 分钟时，先用 `https://auth.openai.com/oauth/token` 的 `refresh_token` 授权换取新令牌；换之前会先只读回吸本机 `auth.json`（同 uid 且更新的令牌直接采用），换成功后仅在「本机在登账号就是这个账号」时把新令牌写回 `auth.json`（`force_refresh_credential` / `sync_refreshed_to_disk_if_active`）。无 `refresh_token` 的账号无法刷新。
* **额度语义**：`GET https://chatgpt.com/backend-api/wham/usage`，读 `rate_limit.primary_window` / `secondary_window` 的 `used_percent` 与 `reset_at`，分别展示为 5h / 7d 百分比窗口；`plan_type` 作套餐名（`parse_wham_usage`）。不支持每日签到。
* **模型目录**：优先 `https://chatgpt.com/backend-api/codex/models`（过滤 `visibility == "hide"` 与 `supported_in_api == false`），失败回退本机 `~/.codex/models_cache.json`（`discoverer.rs`）。
* **已知约束**（`manifest.rs`）：线协议只有 `openai_responses`，约束为强制流式、缺省补 `instructions`、强制 `store: false`、推理时剥离 `temperature`；`tokenSwitch = always`，`apply_session` 直接写回 `auth.json`（`backup_session` 备份同一文件）。

---

## 2.9 GitHub Copilot（`github_copilot`）

* **实现模块**：`src-tauri/src/providers/github_copilot/{adapter,discoverer,egress,manifest,paths}.rs`。
* **本机凭据路径**：`~/.config/github-copilot/apps.json` 或 `hosts.json`（macOS 另尝试 `~/Library/Application Support/github-copilot/`，Windows 为 `%LOCALAPPDATA%\github-copilot`）；若都没有，回退 `gh` CLI 的 `hosts.yml`（`~/.config/gh/hosts.yml`，Windows 为 `%APPDATA%\GitHub CLI\hosts.yml`），最后回退执行 `gh auth token --hostname github.com`（`paths.rs`、`adapter.rs::import_from_local`）。
* **凭据结构**：`apps.json` / `hosts.json` 任一 host 条目里的 `oauth_token`（明文 JSON，`user` 作展示名）；`hosts.yml` 取 `github.com:` 段的 `oauth_token` 与 `user`（`parse_copilot_hosts_json` / `parse_gh_hosts_yml`）。
* **认证与换票**：上游不用 `oauth_token` 直连，而是 `GET https://api.github.com/copilot_internal/v2/token`（`Authorization: token <oauth_token>`）换取短期 Copilot Token，并从响应的 `endpoints.api` 取 api base（缺省 `https://api.githubcopilot.com`），之后 Bearer 调用 `{api_base}/chat/completions`。短期令牌按账号缓存，剩余不足 60s 才重新换票；上游请求另带 `Copilot-Integration-Id` / `Editor-Version` / `Editor-Plugin-Version` / `Openai-Intent` 头（`adapter.rs::exchange_copilot_token`、`egress.rs`）。
* **额度语义**：`GET https://api.github.com/copilot_internal/user`，读 `quota_snapshots.premium_interactions` 的 `entitlement` / `remaining` / `unlimited`，展示为 Premium Requests 次数桶；`unlimited` 或 `entitlement` 缺失时只给百分比语义（`hasTotal = false`）。`copilot_plan` 作套餐名，`quota_reset_date` 作重置时间（`parse_copilot_user_quota`）。不支持每日签到。
* **模型目录**：换票后请求 `{api_base}/models`，过滤 `model_picker_enabled == false` 与非 `chat` 类型，按 `billing.multiplier` 标记免费模型（`discoverer.rs`）。
* **已知约束**（`manifest.rs`、`adapter.rs`）：线协议只有 `openai_chat`；`tokenSwitch = never` 且 `supportsClientSwitch = false`，`apply_session` 直接返回 `UnsupportedCapability`（`ERR_COPILOT_CLIENT_SWITCH_UNSUPPORTED`），即不支持本机客户端切号；凭据里没有 refresh token，令牌轮换只能靠重新换票。

---

## 2.10 Claude Pro / Max（`claude_sub`）

* **实现模块**：`src-tauri/src/providers/claude_sub/{adapter,discoverer,egress,manifest,paths}.rs`。
* **本机凭据路径**：`~/.claude/.credentials.json`（可用 `CLAUDE_CONFIG_DIR` 覆盖目录）；macOS 上优先读 Keychain 条目 `Claude Code-credentials`（新版可能带 config-dir 哈希后缀，见 `claude_dir_keychain_service`）。`apply_session` 同时把凭据写回文件与 Keychain（`paths.rs`、`adapter.rs`）。
* **凭据结构**：`claudeAiOauth.accessToken` / `refreshToken` / `expiresAt` / `subscriptionType` / `rateLimitTier`（同时兼容 snake_case 键）。uid 由 refreshToken（缺省用 accessToken）哈希派生，再用 `~/.claude.json` 的 `oauthAccount.accountUuid` / `emailAddress` 增强显示（`parse_claude_credentials_json`、`enrich_local_identity`）。
* **认证与额度**：Bearer + `anthropic-beta: oauth-2025-04-20` + `User-Agent: claude-code/*`，额度接口为 `GET https://api.anthropic.com/api/oauth/usage`，读 `five_hour` / `seven_day` 的 `utilization`（已用百分比）与 `resets_at`，套餐名取 `subscriptionType`（`parse_claude_oauth_usage`）。不支持每日签到。
* **刷新机制**：**不做网络刷新**，只做本机回吸。令牌临期（5 分钟内）或强制刷新时，重新读 Keychain / `.credentials.json`，仅当 uid（或邮箱）一致且磁盘令牌更新时才替换，并保留库内既有 uid 避免历史账号裂行（`refresh_credential_inner`）。`refreshToken` 的轮换由 Claude Code 自己完成，Qwitch 抢刷会让客户端登录态失效。
* **已知约束（合规边界）**：`manifest.rs` 将 `wireProtocols` 与 `provides` 显式留空，`egress.rs` 的 `send_stream` / `call_buffered` 恒返回 `ERR_CLAUDE_SUB_COMPLIANCE_ONLY`——即该出口**不参与号池的跨工具推理路由**，只提供本机账号管理与额度查看，以遵守 Anthropic 消费者条款。`discoverer.rs` 的 `probe_models` 恒返回空目录，`defaultModels` 为空。

---

## 3. 外部插件 RPC 协议

外部插件（子进程 NDJSON JSON-RPC）的协议细节、manifest 字段与兼容判定**不在本文重复**，唯一权威源是 [插件化与入口/出口自动适配架构设计](PLUGIN_ARCHITECTURE_DESIGN.md)。

- manifest 的 schema 版本以 `src-tauri/src/plugins/mod.rs` 的 `MANIFEST_SCHEMA_VERSION` 为准；
- v2 子进程插件的 RPC 方法集、帧格式与超时以 `src-tauri/src/plugins/subprocess.rs` 为准（账号域方法为 `account.*`）；旧 v1 外部适配器桥 `src-tauri/src/adapter/external.rs` 仅调用 `import_local` / `parse_manual_token` / `inspect_quota` / `claim_daily` / `apply_session`，未实现 `refresh_credential` / `backup_session` / `restore_session` / `detect_local_active_uid`（沿用 trait 默认实现）；v2 子进程插件的 `detect_local_active_uid` / `detect_local_logged_out` 目前也恒返回 `None`（同步上下文无法 RPC），外部插件账号不会显示「本机使用中」；
- 内置厂商的 `EgressProfile` 实例见 `src-tauri/src/providers/<tool_id>/manifest.rs`。

