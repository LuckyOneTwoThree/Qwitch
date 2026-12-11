# Qwitch 内置适配器存储路径与接口参考规范

> 本文档归档首批接入工具（**Trae / Trae CN**、**WorkBuddy**、**Qoder / Qoder CN**）在 macOS 与 Windows 上的本地会话存储路径、凭据加密格式、服务端接口及冷切换要点。
>
> **实现状态（2026-12-12 对齐 `providers/mod.rs`）**：当前注册 **10 个**内置厂商：`trae_cn` / `workbuddy` / `qoder_cn` / `minimax_code_cn` / `lobsterai` / `doubaowork` / `codearts` / `codex_sub` / `github_copilot` / `claude_sub`。每个厂商对应一个自包含目录 `src-tauri/src/providers/<tool_id>/`（`adapter.rs` 采集与切号、`discoverer.rs` 模型发现、`egress.rs` 出口能力、`manifest.rs` 插件清单、`paths.rs` 本机路径）。`providers/mod.rs::ALL` 是注册顺序的唯一真相，同时决定展示顺序与插件 manifest 汇总顺序。Trae/Qoder 国际版条目为格式参考归档，尚未注册实现；`trae` / `qoder` 等历史 ID 被保留为别名，禁止外部插件冒名。

---

## 1. 本地会话存储路径与加密格式

| 工具 | Windows 凭据路径 | macOS 凭据路径 | 凭据格式与加密机制 |
| --- | --- | --- | --- |
| **Trae** | `%APPDATA%\Trae\User\globalStorage\storage.json` | `~/Library/Application Support/Trae/User/globalStorage/storage.json` | Key 为 `iCubeAuthInfo://icube.cloudide`（[trae-local-api](https://github.com/ZedeX/trae-local-api/blob/main/CRACK_TUTORIAL.md)）。SG 国际版为明文 JSON（含 `token`、`refreshToken`、`expiredAt`、`userId`） |
| **Trae CN** | `%APPDATA%\Trae CN\User\globalStorage\storage.json` | `~/Library/Application Support/Trae CN/User/globalStorage/storage.json` | 同 Key `iCubeAuthInfo://icube.cloudide`，CN 版为 Base64 编码的 `"tc"` 自定义加密串（[trae-local-api](https://github.com/ZedeX/trae-local-api/blob/main/CRACK_TUTORIAL.md)） |
| **WorkBuddy** | `%LOCALAPPDATA%\CodeBuddyExtension\Data\Public\auth\workbuddy-desktop.info` | `~/Library/Application Support/CodeBuddyExtension/Data/Public/auth/workbuddy-desktop.info` | JSON 含 `account.uid` 与 `auth.accessToken`（[workbuddy-auto-signin](https://github.com/88lin/workbuddy-auto-signin/blob/main/signin.py)）。新版 `accessToken` 为 `$wbEncrypted: 1`（`sym-v1` AES-256-GCM 信封） |
| **Qoder CN** | `%APPDATA%\com.qodercn.app*\auth.v1.dat`（含同目录 `Local State`、`auth.machine-id`） | `~/Library/Application Support/com.qodercn.app*` | `auth.v1.dat` 为 Chromium `v10` + AES-256-GCM 密文；Windows 端使用 `Local State` 中的 DPAPI `os_crypt.encrypted_key` 解密（[qoder_signin.py](https://github.com/88lin/workbuddy-auto-signin/blob/main/qoder_signin.py)） |

---

## 2. 各工具接口与切换策略

### 2.1 Trae / Trae CN
* **认证请求头**：携带 `Authorization: Cloud-IDE-JWT <token>` 以及 `x-device-*` / `x-app-*`（[magpie #2907](https://github.com/yetone/magpie/issues/2907)）。Token 有效期约 14 天，支持 `ExchangeToken` 刷新（[trae-local-api](https://github.com/ZedeX/trae-local-api/blob/main/CRACK_TUTORIAL.md)）。
* **冷切换策略**：关闭客户端后，将目标账号对应的 `storage.json`（及 `state.vscdb` 认证键）快照写入本地配置目录并重启客户端。
* **后续多开预留**：VS Code 架构支持通过 `--user-data-dir` 配合 `--extensions-dir` 实现多实例并行（[Trae-Work-CN-Account-Manager](https://github.com/xhrxgr/Trae-Work-CN-Account-Manager)）。

### 2.2 WorkBuddy
* **默认服务端点**：`https://copilot.tencent.com`（[signin.py](https://github.com/88lin/workbuddy-auto-signin/blob/main/signin.py)）。
* **必带请求头**：`Authorization: Bearer <accessToken>`、`X-User-Id: <uid>`、`User-Agent: WorkBuddy`（企业版附带 `X-Enterprise-Id`、`X-Tenant-Id`）。
* **核心接口**：
  * 查询签到状态：`POST /v2/billing/meter/checkin-activity-status`（检查 `today_checked_in`、`streak_days`、`total_credits`）。
  * 手动每日签到：`POST /v2/billing/meter/daily-checkin`（成功返回 `{"credit": 100}`；已签幂等返回 `null` 或 `HTTP 400 + code 10001`）。
* **工程注意事项**：
  * WorkBuddy 客户端刷新 Token 时可能短暂独占 `workbuddy-desktop.info`，读取需做短暂重试（如 3 次）。
  * `sym-v1` 加密信封绑定客户端原生模块 `electron_browser_workbuddy_storage`，冷切换直接原样备份/写回 `workbuddy-desktop.info` 字节即可；如需调用签到接口解密 `sym-v1`，可通过 `ELECTRON_RUN_AS_NODE=1` 调用本机客户端运行时解密。

### 2.3 Qoder / Qoder CN
* **默认服务端点**：`https://openapi.qoder.com.cn`，活动按 UTC+8 每天 10:00 刷新（[qoder_signin.py](https://github.com/88lin/workbuddy-auto-signin/blob/main/qoder_signin.py)）。
* **必带请求头**：`Authorization: Bearer <token>`、`Accept: application/json`、`User-Agent: Qoder/claim`、`Cosy-ClientType: 10`。
* **防风控设备头（可选增强）**：`Cosy-MachineId`（来自 `auth.machine-id`）、`Cosy-MachineOS`、`Cosy-MachineHostname`、`Cosy-Version`，以及 Windows 客户端自带 `resources/umid/runtime-info.exe --account-stdin` 输出的 `Cosy-MachineToken` 等字段。
* **核心接口**：
  * 查询活动列表：`GET /sash/api/v1/me/campaigns`（筛选 `actionType == "CLAIM_BENEFIT"` 且处于有效窗口的 `CLAIMABLE` / `CLAIMED` 项）。
  * 手动领取 Credits：`POST /sash/api/v1/me/campaigns/{campaignId}/claim`（幂等，成功返回 `status == "CLAIMED"`）。
  * **请求数说明**：Qoder 领取主路径需重新拉取活动列表（前置快照不携带 `campaignId`，无法直接领取），领取成功后再查一次额度以刷新权威状态；这两次额外请求为已知接受的设计约束。领取成功但领后查额失败/返回 Unknown 时，合成 Claimed 快照避免 UI 残留可领按钮。

---

## 2.4 MiniMax Code CN（`minimax_code_cn`）

* **服务端点**：`https://agent.minimax.cn`（业务接口）、`https://account.minimax.cn`（OAuth）。
* **凭据形态**：客户端 `auth.json` 中为**明文** `records[].accessToken`（无本地加密层，不需要外部运行时解密）。
* **凭据键派生**：`credential_record_key` 复刻客户端 FileStore 键
  `service\0base64url(sha256(<home>/.minimax/auth\0mcode-public))`。
* **授权方式**：自建 OAuth 2.0 **设备码（Device Code）+ PKCE** 流程，
  端点 `https://account.minimax.cn/oauth2/device/code` 与 `/oauth2/token`。
* **核心接口**（均带 `?timezone_offset=` 参数）：
  * 查询积分：`/minimax-cloud/api/v1/credit/details`
  * 签到状态：`/minimax-cloud/api/v1/signin/status`
  * 每日签到：`/minimax-cloud/api/v1/signin/claim`
* **令牌刷新**：支持 `refresh_credential`（`accessToken` 有效期约 1 小时；目前全部 7 个内置适配器均已实现 `refresh_credential`）。
* **已知约束**：
  * 设备码轮询的 `expires_in` 未设上限（仅 `interval` 做了 clamp），
    服务端若返回超长有效期会导致轮询长时间空转；
  * `auth-state.json` 在导入时可选、切号时必填，缺失会导致切号失败；
  * 不产出 `DeviceDailyLimitReached`，调度器的设备级短路对其不生效。

---

## 2.5 豆包工作（`doubaowork`）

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
* 前端提供「手动两级领取」：先纯 HTTP，失败再引导打开客户端签到。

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
但这不是「必须冷切」的证明：Qwitch 现在的做法是先用该账号自己的凭据快照
走纯 HTTP（`claim_daily` 在账号非桌面在登时使用快照 Cookie），服务端不接受
再由前端引导「打开客户端手动签到」。

* 账号是本机桌面在登时，优先用客户端 Cookies 库的实时会话；
* 否则用凭据快照里的 Cookie，绝不把桌面端别的账号的会话混用；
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

* 已通过 `src-tauri/src/providers/doubaowork/{adapter,egress}.rs` 接入原生 HTTP/SSE 网关上游：自动完成会话初始化，支持流式 SSE 与非流式响应转换，并在响应结束后异步清理临时会话。
* 模型目录支持直接从本机插件/客户端缓存目录读取真实模型清单。

---

## 2.6 码道 CodeArts（`codearts`）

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
  * 一次性权益（**不实现**）：`POST {benefitApiUrl}/api/v1/benefit/claim?channel=`
* **默认端点**：
  `snapEngineUrl = https://snap-access.cn-north-4.myhuaweicloud.com`，
  `iamSts = https://sts.cn-north-4.myhuaweicloud.com`，
  `benefitApiUrl = https://opengw.developer.huaweicloud.com`。

* **额度解析**：`package/overview` 拆成三个桶
  `all_credit_package`（总积分）/ `basic_package`（基础套餐）/ `bonus_credit_package`（赠送），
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
  * 实测账号在 `benefit/claim` 上返回
    `error_code=4000 invalid channel, group not found`（不在任何权益组），
    与额度查询无关，不影响本适配器。

### 本地网关推理通道

* 已通过华为云 `SDK-HMAC-SHA256` 签名上游接入 `/api/v2/chat/completions`（支持 `.myhuaweicloud.cn` 域名回退）。
* 遇到 `APIG.0602` 令牌过期时：`isolated_oauth` 账号走单飞 DPoP 刷新；`client_readonly` 账号绝不消耗客户端一次性 `refreshToken`，仅尝试从本机磁盘只读重同步最新 STS。
* 遇到 `TM.00001041` 并发限流时触发短冷却，交由号池自动切换候选账号。

---

## 2.7 LobsterAI / 有道龙虾（`lobsterai`）

* **本机存储与授权**：支持内置 WebView OAuth 授权、本机客户端会话导入以及手动 JWT/Token 导入；不依赖外部运行时解密。
* **额度与签到**：支持积分水位查询、每日签到领取（幂等处理「已签到」响应）与 `refresh_credential` 令牌临期轮换刷新（`40101` 映射为 `AuthExpired`）。
* **本地网关推理通道**：已接入网关 API 代理与流式转发，支持 `tool_calls` 透传与号池调度。

---

## 3. 外部插件 RPC 协议 v2（`schemaVersion: 3`）

> 状态：Phase 0 契约。实现从 Phase 3 开始；本节定义内核与外部子进程插件之间唯一允许的通信方式。

### 3.1 传输与限制

- stdio + NDJSON：一行一帧 UTF-8 JSON-RPC 2.0，一请求一响应；`Daemon` 模式按 `id` 多路复用。
- `Daemon` 模式进程按 `(plugin_id, pinned_hash)` 复用，宿主并发上限 4，空闲 60s 回收；宿主可发送 `{"jsonrpc":"2.0","method":"abort","params":{"id":"<请求 id>"}}` 通知插件取消单个请求。
- 单帧上限 1 MiB；单次调用超时取 manifest `entry.timeoutMs`（默认 30s）。
- 子进程必须 `env_clear()` 后仅注入白名单环境变量；stderr 只作脱敏日志，不得承载凭据。
- 插件不得自行持久化凭据；所有密文只存在于 `qwitch.db`。

### 3.2 方法表

| 域 | 方法 | 入参要点 | 返回要点 | 主要失败码 |
| --- | --- | --- | --- | --- |
| 元信息 | `meta.describe` | — | `protocolVersion`、`capabilities[]`、`brand` | 未知版本安装期拦截 |
| 元信息 | `ping` | — | `{ ok: true }` | `internal` |
| Egress | `egress.sendStream` | `member`、`credential`、`irRequest`、`upstreamModel` | 流式帧 + 终帧 | `auth_expired` / `rate_limited` / `upstream_error` |
| Egress | `egress.callBuffered` | 同上 | `{ status, body }` | 同上 |
| 账号 | `account.importLocal` | 只读 host 能力 | `credential` | `client_not_found` / `invalid_credential` |
| 账号 | `account.parseToken` | `rawInput` | `credential` | `invalid_input` |
| 账号 | `account.inspectQuota` | `credential` | `quota` | `auth_expired` / `unsupported_capability` |
| 账号 | `account.claimDaily` | `credential`、`precheck?`、`idempotencyKey` | `claimResult` | `device_daily_limit_reached` / `unsupported_capability` |
| 账号 | `account.refresh` | `credential`、`force: bool` | `credential?` | `auth_expired` |
| 账号 | `account.fetchProfile` | `credential` | `{ name?, email? }` | 可空 |
| 账号 | `account.detectLocalActiveUid` | — | `uid?` | 只读，不得联网 |
| 账号 | `account.detectLocalLoggedOut` | — | `bool?` | 只读 |
| 账号 | `account.dailyClaimDeviceKey` | `credential?` | `key?` | 只读 |
| 账号 | `account.applySession` / `account.backupSession` / `account.restoreSession` | `credential` / `host` | `{ ok }` / `backup` | `client_running` / `internal` |
| 模型 | `models.discover` | `credential` | `[{ id, wireId?, displayName, contextWindow?, maxOutputTokens? }]` | `auth_expired` / `unsupported_capability` |
| Ingress | `ingress.detect` / `buildSnippets` / `applyWiring` / `clearWiring` / `unbindRestore` / `processSnapshot` / `restartClient` | 与 `IngressPlugin` trait 对齐 | 与 trait 返回对齐 | `unsupported_capability` / `client_running` / `internal` |

### 3.3 凭据边界（红线）

1. 凭据只允许出现在单次调用的 `params.credential` 中；禁止通过 argv、环境变量或临时文件传递。
2. 账号域方法返回的新凭据与 Egress 流的 `auth_refreshed` 事件，必须由内核按账号单飞锁加密写回 `qwitch.db`；插件不得自行写回。
3. 错误体必须脱敏；内核检测到疑似 Token 时按 `redact_secrets` 处理后再落日志。
4. 外部插件执行 `account.applySession` / `account.claimDaily` 前，必须先获得用户对该能力的显式授权。

### 3.4 错误模型

插件返回的 `error.code` 统一映射到内核 `UnifiedErrorCode`：

| 插件错误码 | 内核语义 | 处理 |
| --- | --- | --- |
| `auth_expired` | `AuthExpired` | 触发单飞刷新；刷新失败则账号标过期 |
| `risk_triggered` | `RiskTriggered` | 冷却并记风控事件 |
| `rate_limited` | `RateLimited` | 429 冷却后故障转移 |
| `device_daily_limit_reached` | `DeviceDailyLimitReached` | 停止当日重复领取 |
| `client_running` | `ClientRunning` | 提示关闭客户端 |
| `client_not_found` | `ClientNotFound` | 提示未安装/未登录 |
| `unsupported_capability` | `UnsupportedCapability` | 不降级、不猜测 |
| `invalid_input` / `invalid_credential` | `InvalidCredential` | 返回可操作提示 |
| `upstream_error` / `network_error` / `internal` | 对应错误 | 按瞬时/终态策略处理 |

未知错误码一律降级为 `internal`，不得当作成功。

### 3.5 版本与能力协商

- `meta.describe.protocolVersion` 必须为 `3`；`capabilities` 显式列出已实现的方法域。
- 内核只调用插件已声明的方法；缺 `meta.describe` 视为 v2 Egress-only 插件。
- 插件声明了内核不认识的**必需**能力 → 安装阶段拦截；未知**可选**能力 → 忽略并提示。
- 新增方法属于次版本演进；删除/改签名必须提升 `schemaVersion`。

### 3.6 幂等与单飞

- `account.claimDaily` 必须携带 `idempotencyKey = account_id + date + device_key`；内核按账号单飞，插件侧仍需幂等。
- `account.refresh` / `account.forceRefresh` 与网关 401 刷新共用同一按账号单飞锁，防止轮换型 `refreshToken` 被并发双消费。
