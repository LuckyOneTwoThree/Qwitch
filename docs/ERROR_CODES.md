# Qwitch 错误码

> 由 `npm run docs:i18n` 从三语词典自动生成，请勿手工编辑。

共 1322 个错误码。

## account

| Key | zh-CN | en |
|---|---|---|
| `account_alias_restored` | 已恢复账号 {detail} | Restored account {detail} |
| `account_alias_set` | 已将账号 {detail} 别名设置 | Alias set for account {detail} |
| `account_batch_aborted` | 批量任务异常终止，已中断 | Batch task terminated unexpectedly; aborted |
| `account_capture_failed` | 采集账号失败：{detail} | Failed to capture the account: {detail} |
| `account_chain_claim_stage` | 纯网络账号领取完成，正在进入桌面冷切领取… | Network-only claims complete; entering desktop cold-switch claims… |
| `account_delete_failed` | 删除账号失败：{detail} | Failed to delete the account: {detail} |
| `account_deleted` | 已删除账号 {detail} | Deleted account {detail} |
| `account_import_credential_updated` | 补充/更新凭据 {detail} | Credentials updated: {detail} |
| `account_import_external_profile` | 从外部设备 profile 导入 {detail} | Imported from external device profile: {detail} |
| `account_import_local` | 从本机导入 {detail} | Imported from local client: {detail} |
| `account_import_manual_credential` | 通过手动凭据添加 {detail} | Added via manual credentials: {detail} |
| `account_import_snapshot_updated` | 补充/更新账号快照 {detail} | Account snapshot updated: {detail} |
| `account_query_failed` | {detail} 查询失败 | {detail}: query failed |
| `account_quota_persist_failed` | 额度已查询但落盘失败：{detail} | Quota was fetched but could not be persisted: {detail} |
| `account_quota_refreshed` | 已刷新 {detail} 的最新额度 | Refreshed the latest quota for {detail} |
| `account_refresh_failed` | {detail} 刷新凭据失败 | {detail}: failed to refresh credentials |
| `account_refresh_persist_failed` | {detail} 刷新后的凭据落盘失败 | {detail}: failed to persist refreshed credentials |
| `account_rename_failed` | 重命名账号失败：{detail} | Failed to rename the account: {detail} |
| `account_snapshot_captured` | 已采集 {detail} 的本机会话快照 | Captured local session snapshot for {detail} |
| `account_status_changed` | 已将账号 {detail} 状态切换 | Account status changed: {detail} |
| `account_status_update_failed` | 更新账号状态失败：{detail} | Failed to update the account status: {detail} |

## accounts

| Key | zh-CN | en |
|---|---|---|
| `accounts_list_failed` | 读取账号列表失败：{detail} | Failed to read the account list: {detail} |
| `accounts_summary_failed` | 读取账号摘要失败：{detail} | Failed to read account summaries: {detail} |

## active

| Key | zh-CN | en |
|---|---|---|
| `active_account_probe_failed` | 探测本机活跃账号失败：{detail} | Failed to probe the local active account: {detail} |

## adapter

| Key | zh-CN | en |
|---|---|---|
| `adapter_auth_expired_401` | {detail}：登录态已过期（HTTP 401） | {detail}: the sign-in state expired (HTTP 401). |
| `adapter_auth_expired_hint` | 登录态已过期 | Login session expired |
| `adapter_business_code` | 业务码错误：{detail} | Business error code: {detail} |
| `adapter_forbidden_403` | {detail}：服务端拒绝访问（HTTP 403） | {detail}: the server denied access (HTTP 403). |
| `adapter_json_invalid` | JSON 格式无效: {detail} | Invalid JSON: {detail} |
| `adapter_list_read_failed` | 读取适配器列表失败：{detail} | Failed to read the adapter list: {detail} |
| `adapter_not_registered` | 适配器 {detail} 尚未注册 | Adapter {detail} is not registered |
| `adapter_rate_limited_429` | {detail}：请求过于频繁（HTTP 429） | {detail}: too many requests (HTTP 429). |
| `adapter_rate_limited_hint` | 请求过于频繁被限流 | Too many requests; rate limited |
| `adapter_redirect_limit` | 上游重定向次数过多，已中止 | Too many upstream redirects; aborted |
| `adapter_redirect_missing_previous` | 重定向缺少来源 URL | Redirect is missing the previous URL |
| `adapter_risk_triggered_hint` | 触发平台风控或无权限 | Platform risk control triggered or permission denied |
| `adapter_unknown_business_error` | 未知业务错误 | Unknown business error |
| `adapter_unknown_error` | 未知错误 | Unknown error |
| `adapter_unsafe_redirect` | 上游返回不安全或跨主机重定向（{detail}），为避免认证头泄露已拒绝跟随 | Upstream returned an unsafe or cross-host redirect ({detail}); refused to follow it to avoid leaking auth headers |

## agent

| Key | zh-CN | en |
|---|---|---|
| `agent_no_pool_mounted` | Agent 尚未挂载任何号池 | This agent has no pool mounted. |

## api

| Key | zh-CN | en |
|---|---|---|
| `api_asset_missing_base_url` | API 资产缺少 Base URL | The API asset is missing its Base URL. |
| `api_asset_missing_key` | API 资产缺少有效密钥 | The API asset has no usable key. |
| `api_key_add_failed` | 添加 API Key 失败：{detail} | Failed to add the API key: {detail} |
| `api_key_duplicate` | 该厂商下已存在相同的 API Key，请勿重复添加 | This vendor already has an identical API key |
| `api_key_empty` | API Key 不能为空 | API Key cannot be empty. |
| `api_key_update_failed` | 更新 API Key 失败：{detail} | Failed to update the API key: {detail} |
| `api_key_update_unsupported` | 仅 API 资产 Key 支持此更新接口 | Only API-asset keys support this update endpoint |
| `api_member_tier_locked` | 按量计费 API Key 已强制锁定在 T3 兜底档，防止误抢免费订阅流量 | Pay-as-you-go API keys are locked to the T3 fallback tier so they cannot consume free subscription quota |
| `api_model_catalog_save_failed` | 保存 API 模型目录失败：{detail} | Failed to save the API model catalog: {detail} |
| `api_model_list_serialize_failed` | 序列化模型列表失败：{detail} | Failed to serialize the model list: {detail} |
| `api_provider_base_url_empty` | Base URL 不能为空 | Base URL cannot be empty. |
| `api_provider_delete_failed` | 删除 API 厂商失败：{detail} | Failed to delete the API provider: {detail} |
| `api_provider_key_required_for_new_url` | 已修改 Base URL 且未填写 Key：为避免把已有 Key 发往新地址，请先填入该地址使用的 Key 再测试 | The Base URL was changed and no Key was entered: to avoid sending the existing Key to a new address, enter the Key for that address before testing |
| `api_provider_list_failed` | 读取 API 厂商失败：{detail} | Failed to read API providers: {detail} |
| `api_provider_name_empty` | 厂商名称不能为空 | The provider name cannot be empty. |
| `api_provider_save_failed` | 保存 API 厂商失败：{detail} | Failed to save the API provider: {detail} |
| `api_provider_toggle_failed` | 切换 API 厂商失败：{detail} | Failed to toggle the API provider: {detail} |

## app

| Key | zh-CN | en |
|---|---|---|
| `app_state_not_ready` | 应用状态尚未就绪，请稍后重试 | App state is not ready, please try again shortly |

## archive

| Key | zh-CN | en |
|---|---|---|
| `archive_empty_entry` | 空路径条目 | The archive contains an empty path entry |
| `archive_path_control_chars` | 压缩包路径包含控制字符 | The archive path contains control characters |
| `archive_path_traversal` | 检测到非法路径穿越：{detail} | Illegal path traversal detected: {detail} |

## authpatch

| Key | zh-CN | en |
|---|---|---|
| `authpatch_token_only` | authPatch 仅支持 Token 凭据 | authPatch only accepts token credentials |
| `authpatch_tool_mismatch` | authPatch 账号工具不匹配（{detail}） | authPatch account tool mismatch ({detail}) |

## background

| Key | zh-CN | en |
|---|---|---|
| `background_keepalive_credential_expired` | {detail} 后台保活检测到凭据已失效 | {detail} background keepalive detected expired credentials |
| `background_keepalive_renew_failed` | {detail} 后台保活续期失败，已安排稍后重试 | {detail} background keepalive renewal failed; retry scheduled |
| `background_renew_persist_failed` | {detail} 后台续期后的凭据落库失败（重启后会回退旧令牌） | {detail} failed to persist credentials after background renewal (the old token will be restored after restart) |
| `background_renewed` | 后台已自动续期 {detail} 的登录态 | Background task automatically renewed the login session for {detail} |
| `background_task_failed` | 后台任务执行失败：{detail} | Background task failed: {detail} |

## backup

| Key | zh-CN | en |
|---|---|---|
| `backup_auth_failed` | 口令错误或备份文件已损坏 | Incorrect passphrase or corrupted backup file |
| `backup_header_too_large` | 备份文件头损坏或超出大小限制 | Backup header is corrupted or exceeds size limit |
| `backup_import_rollback_available` | 数据库已回滚到导入前状态；完整快照保存在 {detail}，如界面数据异常可手动恢复该文件 | The database was rolled back to its pre-import state; a full snapshot is saved at {detail} — restore it manually if the UI shows inconsistent data |
| `backup_import_rollback_create_failed` | 创建导入回滚点失败：{detail} | Failed to create the import rollback point: {detail} |
| `backup_invalid_header` | 备份文件头无效：{detail} | Invalid backup header: {detail} |
| `backup_invalid_magic` | 无效的备份文件格式（不是 .qwitch-backup 文件） | Invalid backup file format (not a .qwitch-backup file) |
| `backup_io` | 备份文件读写失败：{detail} | Backup file I/O error: {detail} |
| `backup_lock_timeout` | 备份操作等待其他任务（凭据刷新等）超时，请稍后重试 | The backup operation timed out waiting for other tasks (credential refresh, etc.); please retry shortly |
| `backup_passphrase_too_short` | 备份口令长度不能少于 8 个字符 | Backup passphrase must be at least 8 characters |
| `backup_payload_too_large` | 备份文件解压后超出安全大小限制 | Decompressed backup payload exceeds safety size limit |
| `backup_schema_too_new` | 该备份由更高版本的 Qwitch 生成，请先升级当前应用 | This backup was created by a newer version of Qwitch. Please upgrade first. |
| `backup_serde` | 备份数据解析失败：{detail} | Backup serialization error: {detail} |
| `backup_storage` | 备份数据库操作失败：{detail} | Backup database error: {detail} |
| `backup_switching_in_progress` | 正在切换桌面端账号，请稍后再执行备份或恢复 | Account switch is in progress; please retry backup or restore shortly |
| `backup_task_failed` | 备份任务执行失败：{detail} | Backup task failed: {detail} |
| `backup_unsupported_version` | 不支持的备份文件版本 | Unsupported backup file version |

## batch

| Key | zh-CN | en |
|---|---|---|
| `batch_in_progress` | 已有批量任务正在进行，请等待完成后再试 | A batch task is already running; wait for it to finish and retry |
| `batch_interrupted` | 批量任务异常中断：{detail} | Batch task was interrupted: {detail} |
| `batch_terminated` | 批量任务异常终止，已中断 | Batch task terminated unexpectedly and was interrupted |
| `batch_too_many_accounts` | 单次批量最多 {detail} 个账号 | At most {detail} accounts per batch |

## capsule

| Key | zh-CN | en |
|---|---|---|
| `capsule_create_failed` | 创建悬浮胶囊窗口失败：{detail} | Failed to create floating capsule window: {detail} |
| `capsule_invalid_mode` | 不支持的悬浮胶囊形态：{detail} | Unsupported floating capsule mode: {detail} |

## claim

| Key | zh-CN | en |
|---|---|---|
| `claim_already_claimed` | 今日已签过 | Already checked in today |
| `claim_completed` | 每日签到已完成 | Daily check-in completed |
| `claim_not_supported` | 当前账号暂不支持每日签到 | This account does not support daily check-in |

## claude

| Key | zh-CN | en |
|---|---|---|
| `claude_3p_drift` | 检测到 Claude Desktop 3p 网关配置被修改、缺少 Claude-3p 镜像或端口未同步 | Claude Desktop 3p gateway config changed, the Claude-3p mirror is missing, or the port is out of sync |
| `claude_auth_scheme_invalid` | inferenceGatewayAuthScheme 只能是 bearer / x-api-key，实际 \"{detail}\" | inferenceGatewayAuthScheme must be bearer or x-api-key, got \"{detail}\" |
| `claude_cli_required_for_oauth` | Claude 订阅授权登录需通过本机 Claude Code CLI（claude auth login）完成，请先安装 Claude Code 后重试，或使用手动粘贴凭据 | Claude subscription sign-in delegates to the local Claude Code CLI (claude auth login). Install Claude Code first and retry, or paste credentials manually. |
| `claude_code_config_drift` | 检测到 Claude Code 配置被修改或缺少 Qwitch 网关注入，请重新同步接入设置 | Claude Code config changed or is missing the Qwitch gateway injection. Re-sync the agent wiring. |
| `claude_code_env_not_object` | Claude Code 配置中的 env 不是对象，无法安全写入 Qwitch 环境变量 | env in the Claude Code config is not an object; Qwitch cannot write environment variables safely. |
| `claude_code_json_not_object` | Claude Code 配置文件根节点不是对象，无法解析 | The Claude Code config root is not an object and cannot be parsed. |
| `claude_code_json_unparseable` | 拒绝覆盖无法解析的 Claude Code 配置：{detail}。请先修复该文件语法 | Refused to overwrite an unparseable Claude Code config: {detail}. Fix the file syntax first. |
| `claude_code_non_utf8` | Claude Code 配置文件不是有效的 UTF-8 文本，无法安全写入 | The Claude Code config is not valid UTF-8 text and cannot be written safely. |
| `claude_code_selfcheck_base_url` | Claude Code 写入自检失败：网关 Base URL 无效，请检查本地网关地址 | Claude Code write self-check failed: the gateway base URL is invalid. Check the local gateway address. |
| `claude_code_selfcheck_missing_env` | Claude Code 写入自检失败：缺少必需的环境变量，请重新同步接入设置 | Claude Code write self-check failed: a required environment variable is missing. Re-sync the agent wiring. |
| `claude_code_selfcheck_parse` | Claude Code 写入自检解析失败：{detail} | Claude Code write self-check parse failed: {detail} |
| `claude_code_selfcheck_token` | Claude Code 写入自检失败：Token 缺失或格式错误，请重新同步接入设置 | Claude Code write self-check failed: the token is missing or malformed. Re-sync the agent wiring. |
| `claude_deployment_mode_invalid` | deploymentMode 只能是 \"1p\" / \"3p\"，实际写入 \"{detail}\"；Claude 会拒载整份 claude_desktop_config.json | deploymentMode must be \"1p\" or \"3p\", got \"{detail}\"; Claude will refuse to load claude_desktop_config.json |
| `claude_gateway_base_url_missing` | configLibrary.inferenceGatewayBaseUrl 缺失 | configLibrary.inferenceGatewayBaseUrl is missing |
| `claude_inference_provider_invalid` | configLibrary.inferenceProvider 必须为 \"gateway\" | configLibrary.inferenceProvider must be \"gateway\" |
| `claude_json_unparseable` | 拒绝覆盖无法解析的 JSON 配置：{detail}。Qwitch 不会清空你的原有配置，请先修复该文件语法 | Refused to overwrite an unparseable JSON config: {detail}. Qwitch will not clear your existing config — fix the file syntax first |
| `claude_main_config_missing` | Claude Desktop 主配置路径缺失 | Claude Desktop main config path is missing |
| `claude_restart_required` | Claude 桌面版仅在启动时读取 3p 配置，请重启以拉取最新多号池 /v1/models | Claude Desktop reads 3p config only at launch; restart it to pick up the latest pools at /v1/models |
| `claude_sub_compliance_only` | Claude Pro/Max 订阅仅支持额度查看与本机 Claude Code 账号切换，不支持作为 API 上游调用 | Claude Pro/Max subscriptions only support quota tracking and local Claude Code account switching; they cannot be used as an upstream API. |
| `claude_sub_credentials_not_found` | 未在本机找到 Claude Code 凭据（{detail}），请先登录或粘贴凭据 | Claude Code credentials were not found at {detail}. Sign in first or paste credentials. |
| `claude_sub_ctx_quota` | Claude 额度查询 | Claude quota lookup |
| `claude_sub_empty_input` | Claude 订阅凭据为空，请重新导入或粘贴 Token | Claude subscription credentials are empty. Re-import them or paste a token. |
| `claude_sub_invalid_credential` | Claude 订阅凭据格式无效，请重新导入或粘贴 Token | Claude subscription credentials are malformed. Re-import them or paste a token. |
| `claude_sub_invalid_json` | Claude 订阅凭据文件不是有效的 JSON，请重新导入 | The Claude subscription credential file is not valid JSON. Re-import it. |
| `claude_sub_missing_access_token` | Claude 订阅凭据缺少 access_token，请重新登录或粘贴 Token | Claude subscription credentials are missing access_token. Sign in again or paste a token. |
| `claude_sub_not_signed_in` | 检测到 Claude Code，但本机尚未找到 OAuth 登录凭据，请先执行 `claude` 完成登录或粘贴 Token | Claude Code is installed, but no OAuth credentials were found locally. Run `claude` to sign in or paste credentials. |

## client

| Key | zh-CN | en |
|---|---|---|
| `client_bundle_missing_exe` | 客户端 bundle 内缺少可执行文件：{detail} | The client bundle is missing its executable: {detail} |
| `client_filename_unsupported` | 客户端可执行文件名不受支持：{detail} | Unsupported client executable name: {detail} |
| `client_path_hash_failed` | 无法读取客户端可执行文件进行校验：{detail} | Could not read the client executable for verification: {detail} |
| `client_path_illegal` | 客户端路径非法：{detail} | Illegal client path: {detail} |
| `client_path_invalid` | 工具 {detail} 的自定义客户端路径不存在或不是绝对路径 | The custom client path for {detail} does not exist or is not absolute |
| `client_path_must_be_app` | 客户端路径必须是 .app bundle：{detail} | The client path must be a .app bundle: {detail} |
| `client_path_must_be_exe` | 客户端路径必须是 .exe：{detail} | The client path must be an .exe: {detail} |
| `client_path_outside_trusted` | 客户端路径不在受信任的安装目录内：{detail}。请将客户端安装在用户主目录、%LOCALAPPDATA%\\\\Programs，或任一固定磁盘的 Program Files / Program Files (x86) 目录下后重试 | The client path is outside the trusted install directories: {detail}. Install the client under your user home directory, %LOCALAPPDATA%\\\\Programs, or a Program Files / Program Files (x86) directory on any fixed drive, then try again |
| `client_path_override_unsupported` | 当前操作系统暂不支持客户端路径覆盖 | Overriding the client path is not supported on this OS yet |
| `client_path_trust_changed` | 自定义客户端路径 {detail} 在确认后发生变化，请重新确认 | Custom client path {detail} changed after confirmation; please confirm again |
| `client_path_trust_required` | 自定义客户端路径 {detail} 不在默认安装位置内，需要先在系统弹窗中确认信任 | Custom client path {detail} is outside the default install locations; confirm trust in the system dialog first |
| `client_path_trust_store_unavailable` | 无法校验自定义客户端路径的信任确认，请重启后重试 | Could not verify trust confirmation for the custom client path; restart and try again |
| `client_path_trust_ticket_invalid` | 自定义客户端路径 {detail} 的信任确认票据无效，请重新确认 | The trust ticket for custom client path {detail} is invalid; please confirm again |
| `client_path_trust_ticket_missing` | 自定义客户端路径 {detail} 缺少信任确认记录，请重新保存并在系统弹窗中确认 | Custom client path {detail} has no trust confirmation on record; save again and confirm in the system dialog |
| `client_path_trust_timeout` | 自定义客户端路径 {detail} 的信任确认已超时，请重新确认 | Trust confirmation for custom client path {detail} timed out; please confirm again |
| `client_path_unavailable` | 自定义客户端路径不可用：{detail} | The custom client path is unavailable: {detail} |
| `client_path_unsupported_tool` | 工具 {detail} 不支持配置自定义客户端路径 | Tool {detail} does not support a custom client path |
| `client_restart_task_interrupted` | 重启客户端任务异常中断：{detail} | Client restart task was interrupted: {detail} |
| `client_status_probe_failed` | 探测客户端状态失败：{detail} | Failed to probe the client status: {detail} |

## cockpit

| Key | zh-CN | en |
|---|---|---|
| `cockpit_override_invalid_candidate` | 目标账号不是该模型的可用同模型出口，无法切换 | The target account is not an eligible exit for the same model. |

## codearts

| Key | zh-CN | en |
|---|---|---|
| `codearts_auth_signature_expired` | CodeArts 鉴权或签名失效（HTTP {detail}），凭据可能已过期 | CodeArts authentication or signature failed (HTTP {detail}); the credential may have expired. |
| `codearts_auth_url_build_failed` | 构造 CodeArts 授权地址失败: {detail} | Failed to build CodeArts authorization URL: {detail} |
| `codearts_bucket_basic_credits` | 基础套餐积分 | Basic plan credits |
| `codearts_bucket_bonus_credits` | 赠送积分 | Bonus credits |
| `codearts_bucket_ondemand_credits` | 按需积分 | On-demand credits |
| `codearts_bucket_total_credits` | 总积分 | Total credits |
| `codearts_business_failed` | CodeArts 接口返回业务错误：{detail} | CodeArts returned a business error: {detail} |
| `codearts_callback_port_failed` | 生成 CodeArts 回调端口失败 | Failed to generate CodeArts callback port |
| `codearts_catalog_missing` | 码道客户端日志中未找到模型清单（请打开一次客户端后再刷新） | No model list in the CodeArts client log; open the client once, then refresh |
| `codearts_claim_already_claimed` | 码道每日签到：今日已领取 | CodeArts daily check-in: already claimed today |
| `codearts_claim_confirm_auth_expired` | 码道每日签到领取成功但确认时凭据过期，请稍后重试 | CodeArts daily check-in was claimed, but credentials expired during confirmation; try again later |
| `codearts_claim_confirm_note` | （确认阶段异常，可稍后重试：{detail}） |  (confirmation step failed; try again later: {detail}) |
| `codearts_claim_missing_campaign_id` | 码道每日签到活动缺少 campaignId，已跳过 | CodeArts daily check-in campaign is missing campaignId; skipped |
| `codearts_claim_no_campaign` | 码道当前无可领取的每日签到活动 | No claimable CodeArts daily check-in campaign is currently available |
| `codearts_claim_success` | 码道每日签到成功，领取 {detail} | CodeArts daily check-in succeeded; claimed {detail} |
| `codearts_claim_success_no_reward` | 码道每日签到成功{detail} | CodeArts daily check-in succeeded{detail} |
| `codearts_config_dir_not_found` | 未找到 CodeArts 配置目录：{detail} | Could not find the CodeArts config directory: {detail} |
| `codearts_context_failed` | CodeArts 请求失败：{detail} | CodeArts request failed: {detail} |
| `codearts_credential_dir_not_found` | 未找到 CodeArts 凭据目录，请先安装并登录客户端 | Could not find the CodeArts credential directory. Install and sign in to the client first. |
| `codearts_credential_expired` | CodeArts 凭据已过期。请打开「码道 CodeArts」客户端，它会自动刷新登录态；刷新完成后回到 Qwitch 重新导入该账号即可（本地记录有效期 {detail}） | CodeArts credentials have expired. Open the CodeArts client so it can refresh the sign-in state, then return to Qwitch and re-import this account (local expiry record: {detail}) |
| `codearts_credential_format_invalid` | CodeArts 凭据格式应为 AK:SK:STS 或 JSON | CodeArts credentials must be in AK:SK:STS or JSON format |
| `codearts_credential_json_parse_failed` | CodeArts 凭据 JSON 解析失败: {detail} | Failed to parse CodeArts credential JSON: {detail} |
| `codearts_credential_read_failed` | 读取 CodeArts 凭据文件失败：{detail} | Failed to read the CodeArts credential file: {detail} |
| `codearts_ctx_claim` | 领取码道每日签到 | Claim CodeArts daily check-in |
| `codearts_ctx_confirm` | 确认码道每日签到 | Confirm CodeArts daily check-in |
| `codearts_ctx_query_benefits` | 查询码道活动福利 | Query CodeArts campaign benefits |
| `codearts_ctx_query_quota` | 查询 CodeArts 额度 | Query CodeArts quota |
| `codearts_ctx_verify_credential` | 校验 CodeArts 凭据 | Verify CodeArts credentials |
| `codearts_dpop_jti_failed` | 生成 DPoP jti 失败 | Failed to generate DPoP jti |
| `codearts_dpop_keygen_failed` | 生成 CodeArts DPoP 密钥对失败 | Failed to generate CodeArts DPoP key pair |
| `codearts_dpop_private_key_invalid` | CodeArts DPoP 私钥格式无效 | Invalid CodeArts DPoP private key format |
| `codearts_dpop_public_key_invalid` | CodeArts DPoP 公钥格式异常 | Unexpected CodeArts DPoP public key format |
| `codearts_dpop_sign_failed` | CodeArts DPoP 签名失败 | CodeArts DPoP signing failed |
| `codearts_invalid_base64` | CodeArts 凭据文件不是合法 base64：{detail} | The CodeArts credential file is not valid base64: {detail} |
| `codearts_local_switch_unsupported` | 码道 CodeArts 暂不支持该凭据形态的本地切号 | CodeArts does not support local account switching for this credential type |
| `codearts_log_missing` | 未找到码道客户端日志：请先启动一次 CodeArts 客户端 | No CodeArts client log found; launch the CodeArts client once first |
| `codearts_missing_access_key` | CodeArts 凭据缺少 access_key | CodeArts credentials are missing access_key. |
| `codearts_missing_ak_sk` | CodeArts 凭据缺少 AK/SK，请重新导入 | CodeArts credentials are missing AK/SK. Re-import them. |
| `codearts_missing_secret_key` | CodeArts 凭据缺少 secret_key | CodeArts credentials are missing secret_key. |
| `codearts_missing_security_token` | CodeArts 凭据缺少 security_token | CodeArts credentials are missing security_token. |
| `codearts_missing_session_field` | CodeArts 凭据缺少 session 字段 | CodeArts credentials are missing the session field. |
| `codearts_no_local_snapshot` | 该账号没有本机会话快照（独立 OAuth 授权导入），无法写回客户端。请先在码道客户端登录该账号，再用「本机导入」补一次快照 | This account has no local session snapshot (imported via standalone OAuth), so it cannot be written back to the client. Sign in to this account in the CodeArts client, then use \"Local import\" to capture a snapshot. |
| `codearts_oauth_isolation_required` | 仅「码道 CodeArts」账号需要签发独立 OAuth 隔离授权 | Only CodeArts accounts require an isolated OAuth authorization |
| `codearts_oauth_refresh_token_expired` | CodeArts 独立 OAuth 刷新令牌已失效，请重新授权 | CodeArts standalone OAuth refresh token has expired; authorize again |
| `codearts_parse_context_failed` | 解析 CodeArts 响应失败：{detail} | Failed to parse the CodeArts response: {detail} |
| `codearts_parse_failed` | CodeArts 凭据结构解析失败：{detail} | Failed to parse the CodeArts credential structure: {detail} |
| `codearts_pkce_random_failed` | 生成 CodeArts PKCE 随机串失败 | Failed to generate CodeArts PKCE random string |
| `codearts_quota_query_failed` | 查询 CodeArts 额度: error_code={detail} | Query CodeArts quota failed: error_code={detail} |
| `codearts_request_serialize_failed` | 序列化请求体失败：{detail} | Failed to serialize request body: {detail} |
| `codearts_session_missing_access_key` | CodeArts 会话缺少 accessKey | The CodeArts session is missing accessKey. |
| `codearts_session_missing_secret_key` | CodeArts 会话缺少 secretKey | The CodeArts session is missing secretKey. |
| `codearts_session_missing_security_token` | CodeArts 会话缺少 securityToken | The CodeArts session is missing securityToken. |
| `codearts_snapshot_base64_invalid` | 码道会话快照不是合法 base64: {detail} | CodeArts session snapshot is not valid base64: {detail} |
| `codearts_snapshot_parse_failed` | 码道会话快照结构解析失败: {detail} | Failed to parse CodeArts session snapshot structure: {detail} |
| `codearts_snapshot_serialize_failed` | 码道会话快照序列化失败: {detail} | Failed to serialize CodeArts session snapshot: {detail} |
| `codearts_sts_exchange_failed` | CodeArts STS 令牌交换失败 (HTTP {detail}) | CodeArts STS token exchange failed (HTTP {detail}) |
| `codearts_sts_expired_no_refresh_token` | 该码道账号的本地 STS 凭据已过期且缺少 refreshToken，写回后客户端仍会要求重新登录；请在客户端登录后重新导入 | This CodeArts account's local STS credentials have expired and lack a refreshToken; the client will still require a fresh sign-in after write-back. Sign in to the client and re-import. |
| `codearts_sts_missing_access_key_id` | CodeArts STS 响应缺少 access_key_id | CodeArts STS response is missing access_key_id |
| `codearts_sts_missing_credentials` | CodeArts STS 响应缺少 credentials | CodeArts STS response is missing credentials |
| `codearts_sts_missing_secret_access_key` | CodeArts STS 响应缺少 secret_access_key | CodeArts STS response is missing secret_access_key |
| `codearts_sts_missing_security_token` | CodeArts STS 响应缺少 security_token | CodeArts STS response is missing security_token |
| `codearts_sts_request_failed` | 请求 CodeArts STS 令牌接口失败: {detail} | Failed to request CodeArts STS token endpoint: {detail} |
| `codearts_url_invalid` | CodeArts 请求地址无效：{detail} | Invalid CodeArts request URL: {detail} |

## codex

| Key | zh-CN | en |
|---|---|---|
| `codex_auth_not_found` | 未找到 ~/.codex/auth.json，请先在 Codex 登录或粘贴 Token | Could not find ~/.codex/auth.json. Sign in to Codex first or paste a token. |
| `codex_config_drift` | 检测到 ~/.codex/config.toml 或 qwitch_models.json 目录配置已漂移 | Detected drift in ~/.codex/config.toml or the qwitch_models.json catalog |
| `codex_config_path_missing` | Codex 配置路径缺失 | Codex config path is missing |
| `codex_empty_input` | Codex 订阅凭据为空，请重新导入或粘贴 Token | Codex subscription credentials are empty. Re-import them or paste a token. |
| `codex_invalid_auth_json` | Codex auth.json 不是有效的 JSON，请重新导入本机登录态 | Codex auth.json is not valid JSON. Re-import the local sign-in state. |
| `codex_invalid_credential_payload` | Codex 凭据内容无效，请重新导入或粘贴 Token | Codex credential payload is invalid. Re-import it or paste a token. |
| `codex_missing_access_token` | Codex 凭据缺少 access_token，请重新登录或粘贴 Token | Codex credentials are missing access_token. Sign in again or paste a token. |
| `codex_model_provider_not_qwitch` | Codex 顶层 model_provider 未指向 qwitch | Codex top-level model_provider does not point to qwitch |
| `codex_models_empty` | Codex 模型清单 qwitch_models.json 的 models 为空 | models is empty in the Codex model catalog qwitch_models.json |
| `codex_provider_block_missing` | Codex config.toml 缺少 [model_providers.qwitch] | Codex config.toml is missing [model_providers.qwitch] |
| `codex_proxy_hint` | 检测到系统开启 HTTP 全局代理，Codex 内置 reqwest 默认不读系统忽略列表，直连 127.0.0.1 可能返回 502（建议设置 NO_PROXY=127.0.0.1,localhost） | A system-wide HTTP proxy is enabled and Codex's bundled reqwest ignores the system bypass list by default, so direct calls to 127.0.0.1 may return 502 (set NO_PROXY=127.0.0.1,localhost) |
| `codex_refresh_no_access_token` | Codex 刷新响应缺少 access_token，请重新导入本机登录态 | The Codex refresh response is missing access_token. Re-import the local sign-in state. |
| `codex_restart_required` | 已写入 ~/.codex/config.toml，请重启 app-server（无需关闭桌面窗口） | Wrote ~/.codex/config.toml — restart app-server to apply (no need to close the desktop window) |
| `codex_sub_ctx_oauth_exchange` | Codex OAuth 换取令牌 | Codex OAuth token exchange |
| `codex_sub_ctx_quota` | Codex 额度查询 | Codex quota lookup |
| `codex_sub_ctx_refresh` | Codex 令牌刷新 | Codex token refresh |
| `codex_wire_api_invalid` | Codex model_providers.qwitch.wire_api 只能为 \"responses\" 或 \"chat\" | Codex model_providers.qwitch.wire_api must be \"responses\" or \"chat\" |

## config

| Key | zh-CN | en |
|---|---|---|
| `config_path_symlink` | 配置路径包含符号链接：{detail} | The config path contains a symbolic link: {detail} |

## cookie

| Key | zh-CN | en |
|---|---|---|
| `cookie_credential_no_oauth_isolation` | Cookie 凭据不支持切换为独立 OAuth 隔离 | Cookie credentials cannot be switched to isolated OAuth |

## copilot

| Key | zh-CN | en |
|---|---|---|
| `copilot_client_switch_unsupported` | GitHub Copilot 不支持本机桌面端账号切换 | GitHub Copilot does not support local desktop account switching. |
| `copilot_ctx_device_code` | GitHub 设备授权码请求 | GitHub device code request |
| `copilot_ctx_device_poll` | GitHub 设备授权轮询 | GitHub device authorization poll |
| `copilot_ctx_quota` | GitHub Copilot 额度查询 | GitHub Copilot quota lookup |
| `copilot_ctx_token_exchange` | GitHub Copilot 令牌交换：{detail} | GitHub Copilot token exchange: {detail} |
| `copilot_empty_input` | GitHub Copilot 凭据为空，请先登录 gh / VS Code Copilot 或粘贴 Token | GitHub Copilot credentials are empty. Sign in via gh / VS Code Copilot or paste a token. |
| `copilot_hosts_not_object` | GitHub Copilot hosts.json 根节点不是对象，无法解析 | The GitHub Copilot hosts.json root is not an object and cannot be parsed. |
| `copilot_invalid_credential` | GitHub Copilot 凭据格式无效，请重新登录或粘贴 Token | GitHub Copilot credentials are malformed. Sign in again or paste a token. |
| `copilot_invalid_hosts_json` | GitHub Copilot hosts.json 不是有效的 JSON，请重新导入 | GitHub Copilot hosts.json is not valid JSON. Re-import it. |
| `copilot_local_credentials_not_found` | 未在本机找到 GitHub Copilot / gh CLI 登录凭据，请先登录 gh / VS Code Copilot 或粘贴 Token | No local GitHub Copilot or gh CLI credentials found. Sign in via `gh auth login` / VS Code Copilot or paste a token. |
| `copilot_missing_oauth_token` | GitHub Copilot 凭据缺少 OAuth Token，请重新登录或粘贴 Token | GitHub Copilot credentials are missing an OAuth token. Sign in again or paste a token. |

## custom

| Key | zh-CN | en |
|---|---|---|
| `custom_api_key_missing` | 自定义 API Key 缺少密钥 | The custom API key is missing. |
| `custom_gateway_empty` | 自定义网关模型目录解析结果为空 | The custom gateway model catalog came back empty |
| `custom_gateway_fetch_failed` | 请求自定义网关模型目录失败：{detail} | Failed to request the custom gateway model catalog: {detail} |
| `custom_gateway_http` | 自定义网关模型目录返回 HTTP {detail} | The custom gateway model catalog returned HTTP {detail} |
| `custom_gateway_parse_failed` | 解析自定义网关模型目录失败：{detail} | Failed to parse the custom gateway model catalog: {detail} |

## declarative

| Key | zh-CN | en |
|---|---|---|
| `declarative_config_parse_failed` | 解析 JSON/JSONC 配置失败：{detail} | Failed to parse the JSON/JSONC config: {detail} |
| `declarative_config_path_empty` | 声明式入口配置路径不能为空 | The declarative ingress config path must not be empty |
| `declarative_config_read_failed` | 读取配置失败：{detail} | Failed to read the config: {detail} |
| `declarative_config_root_canonicalize_failed` | 规范化配置根目录失败：{detail} | Failed to canonicalize the config root: {detail} |
| `declarative_config_serialize_failed` | 序列化配置失败：{detail} | Failed to serialize the config: {detail} |
| `declarative_egress_missing_http` | 声明式出口插件 {detail} 缺少 declarativeHttp | Declarative egress plugin {detail} is missing declarativeHttp. |
| `declarative_egress_missing_profile` | 声明式出口插件 {detail} 缺少 egressProfile | Declarative egress plugin {detail} is missing egressProfile. |
| `declarative_format_unsupported` | 声明式入口 {detail} 的格式暂不支持（目前支持 json / jsonc） | Declarative ingress {detail} uses an unsupported format (json / jsonc are supported) |
| `declarative_home_unresolved` | 无法解析用户主目录（HOME/USERPROFILE 未设置） | Could not resolve the user home directory (HOME/USERPROFILE is not set). |
| `declarative_ingress_missing_profile` | 声明式入口插件 {detail} 缺少 ingressProfile | Declarative ingress plugin {detail} is missing ingressProfile. |
| `declarative_ingress_missing_wiring` | 声明式入口插件 {detail} 缺少 declarativeWiring | Declarative ingress plugin {detail} is missing declarativeWiring. |
| `declarative_jsonc_key_invalid` | JSONC 键不合法：{detail} | Invalid JSONC key: {detail} |
| `declarative_jsonc_key_not_utf8` | JSONC 键不是合法 UTF-8 | The JSONC key is not valid UTF-8. |
| `declarative_jsonc_value_invalid` | JSONC 值不合法：{detail} | Invalid JSONC value: {detail} |
| `declarative_jsonc_value_not_utf8` | JSONC 值不是合法 UTF-8 | The JSONC value is not valid UTF-8. |
| `declarative_no_auto_restart` | 声明式入口 {detail} 不支持自动重启客户端，请手动重启后生效 | Declarative ingress {detail} cannot restart the client automatically; restart it manually to apply |
| `declarative_patch_value_missing` | 缺少键 {detail} 的补丁值 | Missing patch value for key {detail}. |
| `declarative_path_control_chars` | 声明式入口配置路径包含控制字符：{detail} | The declarative ingress config path contains control characters: {detail} |
| `declarative_path_extension` | 声明式入口配置路径仅允许 .json 或 .jsonc 文件：{detail} | The declarative ingress config path must be a .json or .jsonc file: {detail} |
| `declarative_path_in_app_data` | 声明式入口配置路径禁止指向 Qwitch 自身数据目录：{detail} | The declarative ingress config path must not point into Qwitch's own data directory: {detail} |
| `declarative_path_no_filename` | 声明式入口配置路径缺少有效文件名：{detail} | The declarative ingress config path has no valid file name: {detail} |
| `declarative_path_prefix_required` | 声明式入口配置路径必须以 ~/、%USERPROFILE%/、%APPDATA%/ 或 %LOCALAPPDATA%/ 开头：{detail} | The declarative ingress config path must start with ~/, %USERPROFILE%/, %APPDATA%/ or %LOCALAPPDATA%/: {detail} |
| `declarative_path_traversal` | 声明式入口配置路径包含非法遍历或绝对段：{detail} | The declarative ingress config path contains an illegal traversal or absolute segment: {detail} |
| `declarative_path_uncontrolled` | 声明式入口配置路径缺少受控前缀：{detail} | The declarative ingress config path is missing a controlled prefix: {detail} |
| `declarative_symlink_forbidden` | 拒绝操作符号链接配置路径：{detail} | Refusing to modify a symlinked config path: {detail} |
| `declarative_target_index_missing` | 声明式入口 {detail} 缺少目标配置文件索引 | Declarative ingress {detail} is missing the target config file index. |
| `declarative_target_path_canonicalize_failed` | 规范化目标路径失败：{detail} | Failed to canonicalize the target path: {detail} |
| `declarative_transport_required` | 插件 {detail} 的 transport 不是 declarative | Plugin {detail} does not use the declarative transport |

## doubaowork

| Key | zh-CN | en |
|---|---|---|
| `doubaowork_account_missing_user_id` | 豆包工作账号响应缺少 user_id，尚未完成登录 | Doubao Work account response is missing user_id; sign-in is not complete |
| `doubaowork_auth_expired_code` | 登录态已失效（业务码 {detail}） | Sign-in state expired (business code {detail}) |
| `doubaowork_bucket_current_window` | 当前时段额度 | Current window quota |
| `doubaowork_bucket_incentive` | 活动奖励额度 | Campaign reward quota |
| `doubaowork_bucket_last_7_days` | 近 7 天额度 | Last 7 days quota |
| `doubaowork_bucket_monthly` | 每月额度 | Monthly quota |
| `doubaowork_bucket_package` | 额度包 | Quota package |
| `doubaowork_bucket_subscription_total` | 订阅总额度 | Total subscription quota |
| `doubaowork_bucket_with_group` | {detail} | {detail} |
| `doubaowork_build_error_response` | 构造豆包工作错误响应失败: {detail} | Failed to build Doubao Work error response: {detail} |
| `doubaowork_build_sse_response` | 构造豆包工作 SSE 响应失败: {detail} | Failed to build Doubao Work SSE response: {detail} |
| `doubaowork_business_code` | 业务码 {detail} | Business code {detail} |
| `doubaowork_cache_invalid` | 豆包工作的模型缓存为空或格式已变 | The Doubao Work model cache is empty or its format changed |
| `doubaowork_cache_missing` | 未找到豆包工作的模型缓存（需先用 magpie 的 doubao-work 插件登录一次） | No Doubao Work model cache found; sign in once through magpie's doubao-work plugin first |
| `doubaowork_challenge_cooldown` | 豆包工作风控冷却中（约 {detail} 分钟后恢复）：请先在浏览器打开 https://www.doubao.com/chat/ 完成一次人机验证 | Doubao Work is in risk-control cooldown (recovers in about {detail} minutes): open https://www.doubao.com/chat/ in a browser and complete a human verification first |
| `doubaowork_claim_hint` | {detail}；若持续失败，可在豆包客户端内确认今日是否已签到，或该账号暂未获得活动资格 | {detail}; if it keeps failing, confirm today's check-in status in the Doubao client, or the account may not be eligible for this campaign |
| `doubaowork_claim_needs_client` | 服务端未接受本次签到（{detail}）。可能是今天已经签过、该账号暂未获得活动资格，或需要在客户端内完成签到；可稍后重试，或在豆包客户端里确认今日状态 | The server did not accept this check-in ({detail}). It may already be checked in today, the account may not be eligible, or the check-in must be completed in the client; try again later or confirm today's status in the Doubao client. |
| `doubaowork_claim_not_completed` | 豆包工作每日签到未完成 | Doubao Work daily check-in was not completed |
| `doubaowork_claim_not_completed_msg` | 豆包工作每日签到未完成：{detail} | Doubao Work daily check-in was not completed: {detail} |
| `doubaowork_claim_not_completed_streak` | 豆包工作每日签到未完成（已连续 {detail} 天） | Doubao Work daily check-in was not completed ({detail}-day streak) |
| `doubaowork_claim_success_streak` | 每日签到成功（已连续签到 {detail} 天） | Daily check-in succeeded ({detail}-day streak) |
| `doubaowork_cleanup_old_cache_failed` | 清理旧会话缓存文件失败: {detail} | Failed to clean old session cache files: {detail} |
| `doubaowork_cleanup_old_sidecar_failed` | 清理旧会话附属文件失败: {detail} | Failed to clean old session sidecar files: {detail} |
| `doubaowork_cleanup_sdk_wal_failed` | 清理 sdk_storage WAL 失败: {detail} | Failed to clean sdk_storage WAL: {detail} |
| `doubaowork_client_login_data_not_found` | 未检测到豆包工作客户端登录数据（profile「{detail}」下没有 Preferences），请先启动并登录客户端 | Doubao Work client login data not found (no Preferences under profile \"{detail}\"). Start and sign in to the client first. |
| `doubaowork_client_no_valid_login` | 豆包工作客户端当前没有有效登录态（Preferences 无登录记录，Cookie 校验也失败）：{detail} | Doubao Work client has no valid sign-in state (no login record in Preferences and cookie verification failed): {detail} |
| `doubaowork_concurrency_gate_failed` | 豆包工作并发闸门异常: {detail} | Doubao Work concurrency gate failed: {detail} |
| `doubaowork_concurrency_queue_timeout` | 豆包工作账号并发排队超时，请稍后重试或切换账号 | Doubao Work account concurrency queue timed out; try again later or switch accounts |
| `doubaowork_context_failed` | 豆包工作操作失败：{detail} | Doubao Work operation failed: {detail} |
| `doubaowork_cookie_db_not_found` | 未找到豆包工作客户端的 Cookies 库 | Doubao Work client cookie database not found |
| `doubaowork_cookie_db_read_failed` | 读取豆包工作 Cookies 库失败: {detail} | Failed to read Doubao Work cookie database: {detail} |
| `doubaowork_cookie_decrypt_unsupported` | 当前平台无法解密客户端 Cookie（Windows 走 DPAPI），请在客户端登录后重试 | This platform cannot decrypt client cookies (Windows uses DPAPI); sign in to the client and try again |
| `doubaowork_cookie_empty` | 豆包工作 Cookie 不能为空 | Doubao Work cookie cannot be empty |
| `doubaowork_cookie_expired` | 豆包工作 Cookie 已失效，请重新登录或粘贴最新 Cookie | Doubao Work cookie has expired; sign in again or paste a fresh cookie |
| `doubaowork_cookie_invalid_chars` | Cookie 包含非法换行或控制字符 | Cookie contains invalid newlines or control characters |
| `doubaowork_cookie_invalid_header` | 豆包工作 Cookie 请求头格式非法 | Doubao Work cookie header format is invalid |
| `doubaowork_cookie_invalid_session_chars` | 豆包工作关键会话 Cookie 含非法或非 ASCII 字符 | Doubao Work session cookie contains invalid or non-ASCII characters |
| `doubaowork_cookie_missing_session` | 豆包工作 Cookie 缺少有效的 sessionid / sid_tt 会话字段 | Doubao Work cookie is missing a valid sessionid / sid_tt session field |
| `doubaowork_cookie_no_session` | 客户端 Cookie 中没有可用的登录会话（缺 sessionid / sid_tt） | Client cookies contain no usable sign-in session (missing sessionid / sid_tt) |
| `doubaowork_cookie_not_logged_in` | 豆包工作 Cookie 未登录或已失效，请重新登录或粘贴最新 Cookie | Doubao Work cookie is not signed in or has expired; sign in again or paste a fresh cookie |
| `doubaowork_cookie_query_failed` | 查询豆包工作 Cookies 失败: {detail} | Failed to query Doubao Work cookies: {detail} |
| `doubaowork_cookie_row_read_failed` | 读取豆包工作 Cookies 行失败: {detail} | Failed to read Doubao Work cookie row: {detail} |
| `doubaowork_cookie_set_empty` | 豆包工作 Cookie 集合为空 | Doubao Work cookie set is empty |
| `doubaowork_cookie_verify_offline` | 已读到客户端 Cookie，但校验身份需要联网；当前网络不可用或接口超时，请稍后重试 | Client cookies were read, but verifying identity requires network access; the network is unavailable or the API timed out. Try again later. |
| `doubaowork_ctx_account_profile` | 查询豆包工作账号资料 | Query Doubao Work account profile |
| `doubaowork_ctx_checkin_status` | 查询豆包工作签到状态 | Query Doubao Work check-in status |
| `doubaowork_ctx_claim_checkin` | 领取豆包工作每日签到额度 | Claim Doubao Work daily check-in quota |
| `doubaowork_ctx_keepalive` | 保活豆包工作登录态 | Keep Doubao Work sign-in alive |
| `doubaowork_ctx_quota_query` | 查询豆包工作额度 | Query Doubao Work quota |
| `doubaowork_ctx_verify_login` | 校验豆包工作登录态 | Verify Doubao Work sign-in state |
| `doubaowork_desktop_not_logged_in` | 豆包工作桌面端尚未登录：客户端 Preferences 没有登录记录，Cookies 库里也没有可用会话；请先在客户端登录一次再关联本机 | Doubao Work desktop is not signed in: Preferences has no login record and the cookie database has no usable session. Sign in to the client once before linking this machine. |
| `doubaowork_empty_response` | 豆包工作未返回任何内容（收到事件：{detail}）：可能触发了风控校验、账号额度不足或会话已失效 | Doubao Work returned no content (events received: {detail}): risk-control verification may have been triggered, the account quota may be insufficient, or the session may have expired |
| `doubaowork_empty_response_manual_check` | 豆包工作未返回任何内容：可能触发了风控校验、账号额度不足或会话已失效，请先在客户端里手动发一条消息确认可用 | Doubao Work returned no content: risk-control verification may have been triggered, the account quota may be insufficient, or the session may have expired. Send a message manually in the client first to confirm it works. |
| `doubaowork_entry_unavailable_code` | 该入口当前不可用（业务码 {detail}） | This endpoint is currently unavailable (business code {detail}) |
| `doubaowork_first_event_timeout` | 豆包工作等待首字响应超时（{detail}） | Doubao Work timed out waiting for the first event ({detail}) |
| `doubaowork_json_missing_cookie` | JSON 中未找到 cookie 字段或键值映射 | No cookie field or key-value map found in JSON |
| `doubaowork_local_state_corrupted` | Local State 结构损坏（{detail}），为免覆盖设备标识已中止切号；请在客户端启动一次后重试 | Local State is corrupted ({detail}); account switch aborted to avoid overwriting the device ID. Start the client once and try again. |
| `doubaowork_local_state_not_object` | Local State 不是 JSON 对象，已中止切号以免覆盖设备标识 | Local State is not a JSON object; account switch aborted to avoid overwriting the device ID |
| `doubaowork_local_state_read_failed` | 读取 Local State 失败: {detail} | Failed to read Local State: {detail} |
| `doubaowork_local_state_serialize_failed` | 序列化 Local State 失败: {detail} | Failed to serialize Local State: {detail} |
| `doubaowork_missing_business_code` | 响应缺少业务状态码 code：{detail} | Response is missing business status code: {detail} |
| `doubaowork_missing_desktop_snapshot` | 该账号仅包含在线 Cookie 凭据，缺少桌面端切换快照；请先在豆包工作桌面端登录该账号并点「本机导入」补全快照 | This account only has online cookie credentials and lacks a desktop switch snapshot. Sign in to this account in the Doubao Work desktop client and use \"Local import\" to capture a snapshot. |
| `doubaowork_moderation_blocked` | 该内容涉嫌违反豆包使用规范：豆包内容安全审核拦截了本次请求（已自动重试仍未通过）。这不是账号或网关故障，请精简或改写提示词后重试，或更换模型。 | This content appears to violate Doubao's usage policy: Doubao's content safety review blocked this request (automatic retries did not pass). This is not an account or gateway failure; shorten or rewrite your prompt and try again, or switch models. |
| `doubaowork_no_events` | 无 | None |
| `doubaowork_not_authorized_online` | 该豆包工作账号尚未完成在线授权（仅含本地切号快照），请点击「在线授权」补充 Cookie 后查询额度与签到 | This Doubao Work account has not completed online authorization (only a local switch snapshot exists). Click \"Online authorization\" to add a cookie before querying quota and check-in. |
| `doubaowork_parse_context_failed` | 解析响应失败：{detail} | Failed to parse response: {detail} |
| `doubaowork_rate_limited_code` | 请求受限，请稍后再试（业务码 {detail}） | Request limited; try again later (business code {detail}) |
| `doubaowork_risk_triggered_code` | 触发安全风控（业务码 {detail}） | Risk control triggered (business code {detail}) |
| `doubaowork_session_file_read_failed` | 读取豆包工作会话文件失败: {detail} | Failed to read Doubao Work session file: {detail} |
| `doubaowork_snapshot_compress_failed` | 压缩会话快照失败: {detail} | Failed to compress session snapshot: {detail} |
| `doubaowork_snapshot_decode_failed` | 豆包工作会话快照解码失败: {detail} | Failed to decode Doubao Work session snapshot: {detail} |
| `doubaowork_snapshot_entry_read_failed` | 读取会话快照条目失败: {detail} | Failed to read session snapshot entry: {detail} |
| `doubaowork_snapshot_entry_write_failed` | 写入会话快照条目失败: {detail} | Failed to write session snapshot entry: {detail} |
| `doubaowork_snapshot_format_invalid` | 豆包工作会话快照格式无效: {detail} | Invalid Doubao Work session snapshot format: {detail} |
| `doubaowork_snapshot_invalid_path` | 豆包工作会话快照包含非法路径，已拒绝写入 | Doubao Work session snapshot contains an invalid path; write refused |
| `doubaowork_snapshot_missing_preferences` | 豆包工作会话快照缺少核心 Preferences 文件（{detail}），已取消写入 | Doubao Work session snapshot is missing the core Preferences file ({detail}); write cancelled |
| `doubaowork_snapshot_package_failed` | 封包豆包工作会话快照失败: {detail} | Failed to package Doubao Work session snapshot: {detail} |
| `doubaowork_snapshot_restricted_path` | 豆包工作会话快照包含受限外部路径: {detail} | Doubao Work session snapshot contains a restricted external path: {detail} |
| `doubaowork_snapshot_size_limit` | 豆包工作会话快照体积超出限制，已拒绝写入 | Doubao Work session snapshot exceeds the size limit; write refused |
| `doubaowork_snapshot_too_large` | 豆包工作会话快照 {detail} MiB 超出 80 MiB 上限（多账号会包含 sdk_storage 缓存）。请清理客户端缓存后重试 | Doubao Work session snapshot is {detail} MiB, exceeding the 80 MiB limit (multiple accounts include the sdk_storage cache). Clear the client cache and try again. |
| `doubaowork_snapshot_too_many_entries` | 豆包工作会话快照文件数（{detail}）超出上限 | Doubao Work session snapshot has too many files ({detail}) |
| `doubaowork_snapshot_too_many_entries_write` | 豆包工作会话快照条目数量过多，已拒绝写入 | Doubao Work session snapshot has too many entries; write refused |
| `doubaowork_snapshot_uncompressed_limit` | 豆包工作会话快照解压总大小超出限制，已拒绝写入 | Doubao Work session snapshot exceeds the uncompressed size limit; write refused |
| `doubaowork_snapshot_uncompressed_too_large` | 豆包工作会话快照未压缩体积超出 64 MiB 上限 | Doubao Work session snapshot exceeds the 64 MiB uncompressed limit |
| `doubaowork_stream_error` | 豆包工作流式错误 | Doubao Work stream error |
| `doubaowork_stream_idle_timeout` | 豆包工作上游超过 {detail} 秒没有返回数据，已中断本次生成 | Doubao Work upstream returned no data for over {detail} seconds; generation was interrupted |
| `doubaowork_stream_interrupted` | 豆包工作流式传输中断：{detail} | Doubao Work stream interrupted: {detail} |
| `doubaowork_stream_read_failed` | 豆包工作流式读取失败：{detail} | Doubao Work stream read failed: {detail} |
| `doubaowork_upstream_error` | 豆包工作上游错误 | Doubao Work upstream error |
| `doubaowork_upstream_error_read_timeout` | 豆包工作上游错误响应读取超时（30 秒） | Timed out reading the Doubao Work upstream error response (30s) |
| `doubaowork_upstream_headers_timeout` | 豆包工作上游响应头超时（120s） | Doubao Work upstream response headers timed out (120s) |
| `doubaowork_upstream_request_failed` | 豆包工作上游请求失败: {detail} | Doubao Work upstream request failed: {detail} |

## dsh

| Key | zh-CN | en |
|---|---|---|
| `dsh_credentials_drift` | 检测到 ~/.dsh/.credentials.yaml 缺失 QWITCH_GATEWAY_KEY 或 YAML 缩进异常（将导致 dsh 桌面端启动失败） | ~/.dsh/.credentials.yaml is missing QWITCH_GATEWAY_KEY or has invalid YAML indentation (dsh desktop will fail to start) |
| `dsh_credentials_key_missing` | DSH .credentials.yaml 缺少 QWITCH_GATEWAY_KEY | DSH .credentials.yaml is missing QWITCH_GATEWAY_KEY |
| `dsh_env_key_missing` | DSH .env 缺少 QWITCH_GATEWAY_KEY | DSH .env is missing QWITCH_GATEWAY_KEY |
| `dsh_patch_not_synced` | 检测到 ~/.dsh/profiles/desktop/cordis.patch.yml 未同步最新 Qwitch 网关地址或 Schema | ~/.dsh/profiles/desktop/cordis.patch.yml is not synced with the latest Qwitch gateway address or schema |
| `dsh_patch_path_missing` | DSH patch 路径缺失 | DSH patch path is missing |
| `dsh_patch_provider_missing` | DSH cordis.patch.yml 缺少 qwitch provider 或 apiKeyEnv | DSH cordis.patch.yml is missing the qwitch provider or apiKeyEnv |

## external

| Key | zh-CN | en |
|---|---|---|
| `external_adapter_entry_check_failed` | 外部适配器 {detail} 入口校验失败，已拒绝执行 | External adapter {detail} failed the entry-point check and was not executed. |
| `external_adapter_exec_failed` | 外部适配器执行异常：{detail} | External adapter execution failed: {detail} |
| `external_adapter_exited` | 外部适配器 {detail} 异常退出 | External adapter {detail} exited abnormally |
| `external_adapter_hash_changed` | 外部适配器 {detail} 内容在启动后发生变更（哈希不一致），已拒绝执行 | External adapter {detail} content changed after startup (hash mismatch); execution refused |
| `external_adapter_id_mismatch` | 外部适配器 {detail} 返回的 JSON-RPC id 缺失或不匹配 | External adapter {detail} returned a missing or mismatched JSON-RPC id |
| `external_adapter_integrity_failed` | 外部适配器完整性校验失败：{detail} | External adapter integrity check failed: {detail} |
| `external_adapter_no_response` | 外部适配器 {detail} 未返回 JSON-RPC 响应 | External adapter {detail} returned no JSON-RPC response |
| `external_adapter_output_limit` | 外部适配器 {detail} 输出超过 1MB 上限，已中止 | External adapter {detail} exceeded the 1 MB output limit and was stopped. |
| `external_adapter_response_parse_failed` | 解析外部适配器响应失败：{detail} | Failed to parse the external adapter response: {detail} |
| `external_adapter_returned_error` | 外部适配器返回错误 | The external adapter returned an error. |
| `external_adapter_start_failed` | 启动外部适配器失败：{detail} | Failed to start the external adapter: {detail} |
| `external_adapter_timeout` | 外部适配器 {detail} 执行超时 | External adapter {detail} execution timed out |
| `external_adapter_tool_id_mismatch` | 外部适配器 {detail} 返回的 tool_id 与插件 ID 不匹配，已拒绝导入 | External adapter {detail} returned a tool_id that does not match the plugin ID; import refused |
| `external_claim_result_invalid` | 外部适配器返回领取结果格式无效：{detail} | The external adapter returned a malformed claim result: {detail} |
| `external_credential_invalid` | 外部适配器返回凭据格式无效：{detail} | The external adapter returned malformed credentials: {detail} |
| `external_dir_too_many_files` | 外部插件文件数量超过上限（{detail} 个） | The external plugin has too many files (limit: {detail}) |
| `external_file_escapes_root` | 外部插件文件逃逸根目录：{detail} | An external plugin file escapes the root directory: {detail} |
| `external_jsonrpc_serialize_failed` | 序列化 JSON-RPC 请求失败：{detail} | Failed to serialize the JSON-RPC request: {detail} |
| `external_plugin_dir_resolve_failed` | 无法解析外部插件目录：{detail} | Could not resolve the external plugin directory: {detail} |
| `external_plugin_not_found` | 未找到外部插件：{detail} | External plugin not found: {detail} |
| `external_plugin_path_parse_failed` | 解析插件文件路径失败：{detail} | Failed to parse the plugin file path: {detail} |
| `external_plugin_relative_path_failed` | 计算插件相对路径失败 | Failed to compute the plugin relative path. |
| `external_plugin_size_overflow` | 外部插件总大小溢出 | The external plugin total size overflowed. |
| `external_plugin_trust_hash_missing` | 未找到外部插件 {detail}，无法固定信任哈希 | External plugin {detail} was not found, so its trust hash cannot be pinned. |
| `external_quota_invalid` | 外部适配器返回额度格式无效：{detail} | The external adapter returned malformed quota data: {detail} |
| `external_token_parse_failed` | 外部适配器解析 Token 失败：{detail} | Failed to parse the token returned by the external adapter: {detail} |
| `external_unusual_file` | 外部插件目录包含非常规文件：{detail} | The external plugin folder contains an unusual file: {detail} |

## gateway

| Key | zh-CN | en |
|---|---|---|
| `gateway_account_cooldown` | 上游报告该账号暂时无法使用相关服务，已置入冷却（{detail}） | Upstream reported that this account cannot use the service temporarily; placed in cooldown ({detail}) |
| `gateway_account_missing_token` | 账号 {detail} 缺少有效 API Token | Account {detail} has no valid API token. |
| `gateway_account_unusable` | 上游报告账号暂时不可用（HTTP {detail}），已置入冷却并切换下一账号 | Upstream reports the account is temporarily unusable (HTTP {detail}); cooling down and switching to the next account |
| `gateway_agent_paused` | 该 Agent 已被手动暂停（重启应用后自动恢复） | This agent was paused manually (automatically resumed on app restart). |
| `gateway_all_candidates_failed` | 全部候选均失败 | All candidates failed |
| `gateway_all_candidates_failed_summary` | 全部候选账号均失败：{detail} | All candidate accounts failed: {detail} |
| `gateway_all_failed_hint` | 常见原因：上游账号限流/并发会话数已满、凭据过期，或模型映射不匹配。 | Common causes: upstream account rate limiting or full concurrent sessions, expired credentials, or a model mapping mismatch. |
| `gateway_auth_expired_hint` | 请在对应客户端重新登录以刷新临时凭据，再回 Qwitch 重新导入该账号 | Sign in again in the corresponding client to refresh temporary credentials, then re-import the account in Qwitch |
| `gateway_auth_expired_summary` | 凭据失效（{detail}），请重新登录或导入该账号 | Credentials expired ({detail}); sign in again or re-import the account |
| `gateway_auth_reuse` | 401 复用并发单飞已刷新的最新凭据重试 | Retried with the latest credential already refreshed by the concurrent single-flight on 401 |
| `gateway_both_no_account` | 主模型与显式降级模型均无可用账号：{detail} | Neither the primary model nor the explicit fallback has an available account: {detail} |
| `gateway_cache_affinity` | 同会话亲和命中 Prompt Cache（自动跳过已冷却号并粘住 {detail}） | Session affinity hit Prompt Cache (skipped cooled accounts and stuck to {detail}) |
| `gateway_codearts_credential_expired` | {detail}：AK/SK 临时凭据已失效或不存在，请在码道客户端重新登录后重新导入 | {detail}: the AK/SK temporary credential is missing or expired. Sign in again in the CodeArts client and re-import |
| `gateway_codearts_header_timeout_180` | 码道上游响应头超时（180s） | CodeArts upstream response headers timed out (180s). |
| `gateway_codearts_request_failed` | 码道上游请求失败：{detail} | CodeArts upstream request failed: {detail} |
| `gateway_codearts_serialize_failed` | 序列化码道请求体失败：{detail} | Failed to serialize the CodeArts request body: {detail} |
| `gateway_codex_native_account` | Codex 自有登录态 | Codex native session |
| `gateway_codex_native_pool` | Codex 自有账号直通 | Codex native account passthrough |
| `gateway_codex_timeout_120` | Codex 自有账号直通上游响应头超时（120s） | Codex direct upstream response headers timed out (120s). |
| `gateway_codex_upstream_failed` | Codex 自有账号直通上游失败：{detail} | Codex direct upstream request failed: {detail} |
| `gateway_codex_writeback_failed` | 回写 Codex 客户端响应失败：{detail} | Failed to write the response back to the Codex client: {detail} |
| `gateway_cooldown_retry` | 号池 {detail} 的账号暂时都在冷却中，请稍候重试；若持续出现请检查号池额度与限流 | All accounts in pool {detail} are cooling down; retry shortly. If this persists, check pool quota and rate limits |
| `gateway_credential_expired` | 凭据失效：HTTP {detail} | Credential expired: HTTP {detail} |
| `gateway_credential_read_failed` | 读取账号凭据失败：{detail} | Failed to read account credential: {detail} |
| `gateway_db_task_failed` | 存储层任务异常退出: {detail} | Storage task exited abnormally: {detail} |
| `gateway_desktop_active_skip` | 桌面端正在运行且开启了「跳过桌面端活跃账号」护栏，已自动避让以免与官方客户端互踢 | The desktop client is running with the 'skip active desktop account' guard on; Qwitch stepped aside to avoid kicking it out |
| `gateway_dispatch_account` | 号池调度 | Pool scheduler |
| `gateway_downstream_disconnected` | 下游连接中断：{detail} | Downstream connection interrupted: {detail} |
| `gateway_empty_turn_follow_up` | 空回合自动追问一次（{detail}） | Empty turn; automatically followed up once ({detail}) |
| `gateway_explicit_fallback_429` | 显式降级 {detail}：旧模型最后可用账号触发 429 | Explicit fallback {detail}: the last available account for the original model hit 429 |
| `gateway_explicit_fallback_ok` | 显式降级模型「{detail}」返回成功 | Explicit fallback model {detail} succeeded |
| `gateway_failover_429` | 首选号并发限流 HTTP 429，已置入冷却（{detail}）并触发首字节前 Failover | Primary account hit HTTP 429; cooling it down ({detail}) and failing over before first byte |
| `gateway_fallback_disabled` | 显式降级链路 {detail}：主模型无可用账号，降级模型已被用户在模型策略中禁用 | Explicit fallback chain {detail}: the primary model has no available account and the fallback was disabled in model policy |
| `gateway_force_refresh_writeback_failed` | 401 单飞强制刷新凭据成功，但回写加密库失败（已留痕） | 401: forced single-flight credential refresh succeeded, but writing back to the encrypted store failed (logged) |
| `gateway_force_refresh_writeback_ok` | 401 单飞强制刷新凭据并回写加密库 | 401: forced single-flight credential refresh completed and written back to the encrypted store |
| `gateway_http_error` | 上游 HTTP 错误：{detail} | Upstream HTTP error: {detail} |
| `gateway_missing_model_field` | 缺少 model 字段 | The model field is missing. |
| `gateway_model_disabled` | 模型「{detail}」已在号池中被禁用 | Model {detail} is disabled in this pool |
| `gateway_model_not_available` | 号池里没有可用的模型：{detail}；请在「Agent 绑定」里为对应工具勾选并开放该模型 | No available model in the pool: {detail}. Select and expose it under Agent Bindings. |
| `gateway_model_not_enabled` | 账号已在号池里但尚未开放任何模型：{detail}；请在「Agent 绑定」中勾选模型后再请求 | The account is in the pool but exposes no models: {detail}. Enable a model under Agent Bindings and retry. |
| `gateway_model_not_open` | 账号没有开放该模型：{detail}；请在「Agent 绑定」中勾选模型 | The account does not expose this model: {detail}. Enable it under Agent Bindings. |
| `gateway_moderation_hint` | 所有候选账号都被豆包内容安全审核拦截（已逐个重试）。请精简或改写提示词后重试，或更换模型。 | All candidate accounts were blocked by Doubao content moderation (each was retried). Shorten or rewrite the prompt and retry, or switch models. |
| `gateway_no_account_hint` | 请在号池里确认该模型仍有可用账号（未禁用/未过期），或稍后再试 | Confirm the pool still has an available account for this model (not disabled or expired), or try again later |
| `gateway_no_candidate_account` | 无可用候选账号 | No candidate account available |
| `gateway_no_member` | 无可用成员 | No available member |
| `gateway_policy_hit` | 按梯队与策略命中 {detail} | Matched {detail} by tier and policy |
| `gateway_pool_tool_no_account` | 号池里没有可用账号：{detail} | No available account in the pool: {detail} |
| `gateway_port_available` | 端口可用 | Port is available. |
| `gateway_port_bind_failed` | 无法绑定网关端口 {detail} | Failed to bind the gateway port {detail} |
| `gateway_port_in_use_self` | 当前网关正在使用该端口 | The gateway is already using this port. |
| `gateway_port_start_failed_rollback_failed` | 端口 {detail} 启动失败，回滚失败，网关当前处于停止状态，请手动重新启用 | Failed to start on port {detail}; rollback failed and the gateway is stopped. Re-enable it manually. |
| `gateway_port_start_failed_rollback_still_down` | 端口 {detail} 启动失败，回滚后仍无法启动，网关当前处于停止状态，请手动重新启用 | Failed to start on port {detail}; it still cannot start after rollback and the gateway is stopped. Re-enable it manually. |
| `gateway_port_start_failed_rolled_back` | 端口 {detail} 启动失败，已回滚并恢复服务 | Failed to start on port {detail}; rolled back and restored the service. |
| `gateway_port_sync_partial` | 网关端口已切换为 {detail}，但部分 Agent 配置同步失败，请前往「Agent 接入与调度」修复 | The gateway port was switched to {detail}, but some Agent configs failed to sync; repair them in Agent Access & Scheduling |
| `gateway_port_taken_rollback_failed` | 端口 {detail} 已被其它进程占用（切换过程中被抢占），回滚失败，网关当前处于停止状态，请手动重新启用 | Port {detail} was taken by another process during the switch; rollback failed and the gateway is stopped. Re-enable it manually. |
| `gateway_port_taken_rollback_still_down` | 端口 {detail} 已被其它进程占用（切换过程中被抢占），回滚后仍无法启动，网关当前处于停止状态，请手动重新启用 | Port {detail} was taken by another process during the switch; it still cannot start after rollback and the gateway is stopped. Re-enable it manually. |
| `gateway_port_taken_rolled_back` | 端口 {detail} 已被其它进程占用（切换过程中被抢占），已回滚并恢复服务 | Port {detail} was taken by another process during the switch; rolled back and restored the service. |
| `gateway_primary_fallback` | 主模型不可用，按显式降级配置由「{detail}」接管 | Primary model unavailable; explicit fallback {detail} took over |
| `gateway_rate_limited_429` | HTTP 429 限流，置入 {detail} 冷却并切换下一账号 | HTTP 429 rate limited; cooling down for {detail} and switching to the next account |
| `gateway_refresh_401` | 上游返回 401，RefreshSingleFlight 已按 account_id 单飞刷新并加密写回 qwitch.db | Upstream returned 401; RefreshSingleFlight refreshed by account_id and encrypted the write-back to qwitch.db |
| `gateway_refresh_persist_failed` | {detail} 刷新后的凭据落库失败（本次请求已用新令牌，重启后会回退旧令牌） | {detail}: failed to persist refreshed credentials (this request uses the new token; the old token returns after restart) |
| `gateway_refresh_reuse_retry` | HTTP {detail} 复用并发单飞已刷新的最新凭据重试 | HTTP {detail}: retrying with the latest credentials refreshed by the concurrent single-flight |
| `gateway_refresh_writeback_failed` | HTTP {detail} 凭据过期单飞刷新成功，但回写加密库失败（已留痕） | HTTP {detail}: expired-credential single-flight refresh succeeded, but writing back to the encrypted store failed (logged) |
| `gateway_refresh_writeback_ok` | HTTP {detail} 凭据过期单飞刷新并回写加密库 | HTTP {detail}: expired-credential single-flight refresh completed and written back to the encrypted store |
| `gateway_retry_new_token` | 使用新 Token 原地重试「{detail}」成功 | Retried {detail} in place with the new token and succeeded |
| `gateway_route_ok` | 真实网关路由成功返回（HTTP {detail}） | Real gateway route succeeded with HTTP {detail} |
| `gateway_session_cap` | 并发会话数已达上限，请关闭码道桌面端或其它并发会话后重试（冷却 {detail}） | Concurrent session limit reached; close CodeArts desktop or other sessions and retry (cooldown {detail}) |
| `gateway_sse_frame_limit` | 上游 SSE 单帧超过大小上限，已中断 | A single upstream SSE frame exceeded the size limit and was interrupted |
| `gateway_stopped_during_start` | 网关在启动过程中被停止 | The gateway was stopped while starting |
| `gateway_stream_interrupted` | 流中断：{detail} | Stream interrupted: {detail} |
| `gateway_stream_size_limit` | 上游流式响应超过大小上限，已中断 | Upstream stream exceeded the size limit and was interrupted |
| `gateway_stream_truncated` | 上游流式传输中断：{detail} | Upstream stream transport was interrupted: {detail} |
| `gateway_strict_active_skip` | 严格锁模「{detail}」：可用账号均被「跳过桌面端活跃账号」护栏避让（请在 Agent 调度页关闭该开关或导入第二个账号） | Strict model lock on {detail}: every available account was skipped by the 'skip active desktop account' guard (turn it off in Agent scheduling or import a second account) |
| `gateway_strict_capability` | 严格锁模「{detail}」：所有候选账号均不支持本次请求所需的能力（如 tools），已被兼容性护栏跳过 | Strict model lock on {detail}: every candidate lacks a capability required by this request (e.g. tools) and was skipped by the compatibility guard |
| `gateway_strict_model_429` | 「{detail}」最后一个可用账号触发 429，且未配置显式降级模型，严格锁模拒绝换模型 | The last available account for {detail} hit 429; strict model lock refuses to switch without an explicit fallback |
| `gateway_strict_no_candidate` | 严格锁模「{detail}」：所属账号当前均处于冷却、禁用或未启用 API Key 兜底（网关已拒绝私自换模型） | Strict model lock on {detail}: all accounts are cooling down, disabled, or lack an API Key fallback (the gateway refused to switch models on its own) |
| `gateway_takeover_ok` | 已由 {detail} 接管，并严格锁定模型 | Taken over by {detail} with the model locked |
| `gateway_tool_args_invalid` | 工具参数不是合法 JSON，已按空对象下发：{detail} | Tool arguments were not valid JSON; sent as an empty object: {detail} |
| `gateway_tools_unsupported` | 当前请求包含 tools 工具调用，出口插件「{detail}」声明不支持 tools，已自动跳过 | This request contains tool calls but egress plugin {detail} declares no tools support; skipped it |
| `gateway_trace_anthropic_to_openai` | 跨协议增量流式（Anthropic 上游 → OpenAI 客户端） | Cross-protocol incremental streaming (Anthropic upstream → OpenAI client) |
| `gateway_trace_openai_to_anthropic` | 跨协议增量流式（OpenAI 上游 → Anthropic 客户端） | Cross-protocol incremental streaming (OpenAI upstream → Anthropic client) |
| `gateway_trace_passthrough` | 网关实时流式透传成功（首字节后锁定上游） | Gateway real-time streaming passthrough succeeded (upstream locked after first byte) |
| `gateway_trace_priv_buffered` | 网关缓冲转换后转发（上游私有 SSE → OpenAI chunk，非逐帧透传） | Gateway buffered conversion (private upstream SSE → OpenAI chunk; not frame-by-frame passthrough) |
| `gateway_trace_priv_streaming` | 私有上游逐帧转换后转发（Trae/Qoder 原生 SSE → OpenAI chunk，正文增量下发） | Private upstream frame-by-frame conversion (Trae/Qoder native SSE → OpenAI chunk; incremental body) |
| `gateway_trace_responses_from_anthropic` | 跨协议增量流式（Anthropic 上游 → Responses 客户端） | Cross-protocol incremental streaming (Anthropic upstream → Responses client) |
| `gateway_trace_responses_from_openai` | 跨协议增量流式（OpenAI 上游 → Responses 客户端） | Cross-protocol incremental streaming (OpenAI upstream → Responses client) |
| `gateway_trace_responses_priv_buffered` | 跨协议增量流式（OpenAI 上游 → Responses 客户端）｜上游为读全量再转换，正文成块到达 | Cross-protocol incremental streaming (OpenAI upstream → Responses client) \| upstream is read in full before conversion; body arrives in blocks |
| `gateway_trace_responses_priv_streaming` | 跨协议增量流式（OpenAI 上游 → Responses 客户端）｜私有上游已逐帧转换，正文增量到达 | Cross-protocol incremental streaming (OpenAI upstream → Responses client) \| private upstream converted frame by frame; body arrives incrementally |
| `gateway_upstream_error_frame` | 上游返回错误帧 | Upstream returned an error frame |
| `gateway_upstream_frame_too_large` | 上游 SSE 单帧超过大小上限，已中断 | Upstream SSE frame exceeded the size limit; aborted |
| `gateway_upstream_header_timeout_180` | 上游响应头超时（180s） | Upstream response headers timed out (180s). |
| `gateway_upstream_request_failed` | 上游请求失败：{detail} | Upstream request failed: {detail} |
| `gateway_upstream_risk_challenge` | 上游风控/人机验证（HTTP {detail}），置入冷却并切换下一账号 | Upstream risk control / captcha challenge (HTTP {detail}); cooling down and switching to the next account |
| `gateway_upstream_stream_error` | 上游流式错误 | Upstream streaming error |
| `gateway_upstream_stream_interrupted` | 上游流式传输中断：{detail} | Upstream stream interrupted: {detail} |
| `gateway_upstream_stream_too_large` | 上游流式响应超过大小上限，已中断 | Upstream streaming response exceeded the size limit; aborted |
| `gateway_upstream_unreachable` | 上游请求未到达或传输失败：{detail} | Upstream request never arrived or transport failed: {detail} |
| `gateway_vision_unsupported` | 当前请求包含图片输入，出口插件「{detail}」不支持视觉模态，已自动跳过 | This request contains image inputs but egress plugin {detail} does not support vision; skipped it |

## hermes

| Key | zh-CN | en |
|---|---|---|
| `hermes_api_mode_invalid` | Hermes providers.qwitch.api_mode 必须为 chat_completions | Hermes providers.qwitch.api_mode must be chat_completions. |
| `hermes_base_url_invalid` | Hermes providers.qwitch.base_url 无效或缺少 /v1 后缀 | Hermes providers.qwitch.base_url is invalid or missing the /v1 suffix. |
| `hermes_config_backend_unsupported` | 检测到 HERMES_CONFIG_BACKEND 指定了非 file 配置后端，Qwitch 不会改写远程托管配置 | HERMES_CONFIG_BACKEND selects a non-file config backend; Qwitch will not rewrite remotely managed config. |
| `hermes_config_drift` | 检测到 Hermes Agent 配置未同步 Qwitch provider（端口/令牌/模型路由不一致），请重新同步接入设置 | Hermes Agent config is not in sync with the Qwitch provider (port, token, or model route mismatch). Re-sync the agent wiring. |
| `hermes_config_path_missing` | Hermes Agent 主配置路径缺失 | The Hermes Agent primary config path is missing. |
| `hermes_io` | 读写 Hermes 配置失败：{detail} | Failed to read or write the Hermes config: {detail} |
| `hermes_managed` | 检测到 Hermes 处于包管理器托管模式（HERMES_MANAGED 或 .managed），无法写入配置 | Hermes is managed by a package manager (HERMES_MANAGED or .managed); config cannot be written. |
| `hermes_managed_config` | 检测到托管配置已接管 model/providers，Qwitch 不会覆盖管理员策略 | A managed config already controls model/providers; Qwitch will not override administrator policy. |
| `hermes_manual_restart` | 当前平台不支持自动重启 Hermes Agent，请手动重启客户端 | This platform does not support restarting Hermes Agent automatically. Restart the client manually. |
| `hermes_model_default_missing` | Hermes model.default 缺失 | Hermes model.default is missing. |
| `hermes_model_provider_not_qwitch` | Hermes model.provider 未指向 qwitch | Hermes model.provider does not point to qwitch. |
| `hermes_non_utf8` | Hermes 配置文件不是有效的 UTF-8 文本，无法安全写入 | The Hermes config is not valid UTF-8 text and cannot be written safely. |
| `hermes_provider_block_missing` | Hermes config.yaml 缺少 providers.qwitch | Hermes config.yaml is missing providers.qwitch. |
| `hermes_restart_required` | Hermes Agent 仅在启动时读取 config.yaml，请重启 Hermes Agent 后生效 | Hermes Agent reads config.yaml only at startup; restart Hermes Agent to apply the change. |
| `hermes_token_missing` | Hermes providers.qwitch.api_key 缺失 | Hermes providers.qwitch.api_key is missing. |
| `hermes_yaml_unsafe` | Hermes 配置包含锚点/别名或非映射结构，无法安全写入；请先手动整理 config.yaml | Hermes config contains anchors, aliases, or a non-mapping structure and cannot be edited safely. Fix config.yaml manually first. |

## import

| Key | zh-CN | en |
|---|---|---|
| `import_dir_parse_failed` | 解析导入目录失败：{detail} | Failed to parse the import directory: {detail} |
| `import_quota_query_failed` | {detail} 导入后查额失败 | {detail} failed to query quota after import |
| `import_refresh_before_quota_failed` | {detail} 导入后查额前刷新凭据失败 | {detail} failed to refresh credentials before querying quota after import |
| `import_refresh_persist_failed` | {detail} 导入后刷新凭据落库失败（本次内存态已用新令牌，重启后会回退旧令牌） | {detail} failed to persist refreshed credentials after import (the new token is used in memory; the old token will be restored after restart) |

## inference

| Key | zh-CN | en |
|---|---|---|
| `inference_probe_failed` | 推理通路校验失败（HTTP {detail}） | Inference probe failed (HTTP {detail}). |
| `inference_probe_request_failed` | 推理通路请求失败：{detail} | Inference probe request failed: {detail} |

## ingress

| Key | zh-CN | en |
|---|---|---|
| `ingress_config_empty_models` | {detail} 配置的 models 为空 | {detail} config has empty models |
| `ingress_config_invalid_json` | 配置不是合法 JSON：{detail} | Config is not valid JSON: {detail} |
| `ingress_config_invalid_jsonc` | 配置不是合法 JSONC：{detail} | Config is not valid JSONC: {detail} |
| `ingress_config_missing_base_url` | {detail} 配置缺少 baseURL | {detail} config is missing baseURL |
| `ingress_config_missing_qwitch` | {detail} 配置缺少 qwitch provider 段（provider 段代际选错会被静默忽略） | {detail} config is missing the qwitch provider section (a wrong provider-section generation is silently ignored) |
| `ingress_config_model_not_qwitch` | {detail} 顶层 model 未指向本应用写入的 provider | {detail} top-level model does not point to the provider written by Qwitch |
| `ingress_config_read_failed` | 读取配置失败：{detail} | Failed to read config: {detail} |
| `ingress_declarative_drift` | 检测到配置缺少必需内容，建议重新同步写入: {detail} | Detected missing required content in the config; re-sync to write it again: {detail} |
| `ingress_declarative_restart_hint` | 配置已更新，重启目标客户端后生效 | Configuration updated; restart the target client to apply |
| `ingress_jsonc_parse_failed` | 无法解析 JSONC：{detail}（请先修复该文件语法，Qwitch 不会清空你的原有配置） | Failed to parse JSONC: {detail} (fix the file syntax first; Qwitch will not clear your existing config) |
| `ingress_original_config_read_failed` | 读取原始配置失败: {detail} | Failed to read the original config: {detail} |
| `ingress_plugin_not_found` | 未找到已启用的入口插件：{detail} | No enabled ingress plugin found: {detail} |
| `ingress_restart_exe_not_found` | 未能定位 {detail} 的可执行文件路径，已取消重启，请手动重启客户端 | Could not locate the executable path for {detail}; restart cancelled, please restart the client manually |
| `ingress_restart_failed` | 重新启动客户端失败: {detail} | Failed to restart client: {detail} |
| `ingress_restart_hint` | 配置已更新，重启后生效 | Configuration updated; restart to apply |
| `ingress_runtime_missing` | 未检测到 Bun/Node | Bun/Node not detected |
| `ingress_runtime_node_fallback` | Node {detail} (回退) | Node {detail} (fallback) |
| `ingress_write_config_rolled_back` | 写入 Agent 配置失败，已回滚原有配置：{detail} | Failed to write agent config; the original config was rolled back: {detail} |

## invalid

| Key | zh-CN | en |
|---|---|---|
| `invalid_agent_id` | 无效的 Agent ID：{detail} | Invalid Agent ID: {detail} |

## jsonc

| Key | zh-CN | en |
|---|---|---|
| `jsonc_array_missing_separator` | JSONC 数组缺少逗号或 ] | JSONC: array is missing a comma or ] |
| `jsonc_comment_unclosed` | JSONC 块注释未闭合 | JSONC: unterminated block comment |
| `jsonc_duplicate_key` | JSONC 存在重复键 {detail}，无法安全补丁 | JSONC: duplicate key {detail}; cannot patch safely |
| `jsonc_empty` | JSONC 配置为空 | JSONC: config is empty |
| `jsonc_escape_incomplete` | JSONC 字符串转义不完整 | JSONC: incomplete string escape |
| `jsonc_expected_string` | JSONC 期望字符串 | JSONC: expected a string |
| `jsonc_key_not_string` | JSONC 对象成员必须以字符串键开始 | JSONC: object members must start with a string key |
| `jsonc_missing_colon` | JSONC 键 {detail} 后缺少冒号 | JSONC: key {detail} is missing a colon |
| `jsonc_missing_comma` | JSONC 对象成员之间缺少逗号 | JSONC: missing comma between object members |
| `jsonc_object_unclosed` | JSONC 对象未闭合 | JSONC: unterminated object |
| `jsonc_parent_not_object` | JSONC 路径 {detail} 的父节点不是对象 | JSONC: the parent of path {detail} is not an object |
| `jsonc_path_across_non_object` | JSONC 路径 {detail} 穿过非对象节点 | JSONC: path {detail} crosses a non-object node |
| `jsonc_path_not_object` | JSONC 路径穿过非对象节点，无法新增键 | JSONC: the path crosses a non-object node, so the key cannot be added |
| `jsonc_string_unclosed` | JSONC 字符串未闭合 | JSONC: unterminated string |
| `jsonc_trailing_content` | JSONC 根值之后存在多余内容 | JSONC: trailing content after the root value |
| `jsonc_unexpected_eof` | JSONC 意外结束 | JSONC: unexpected end of input |
| `jsonc_value_invalid` | JSONC 值不合法 | JSONC: invalid value |

## lobsterai

| Key | zh-CN | en |
|---|---|---|
| `lobsterai_access_token_empty` | LobsterAI accessToken 不能为空 | LobsterAI accessToken cannot be empty |
| `lobsterai_activity_slot_query_build_failed` | 构造活动槽位查询参数失败: {detail} | Failed to build activity slot query parameters: {detail} |
| `lobsterai_auth_expired_code` | 登录态已过期（业务码 {detail}） | Sign-in state expired (business code {detail}) |
| `lobsterai_auth_url_build_failed` | 构造 LobsterAI 授权链接失败: {detail} | Failed to build LobsterAI authorization URL: {detail} |
| `lobsterai_auth_url_params_build_failed` | 构造 LobsterAI 授权链接参数失败: {detail} | Failed to build LobsterAI authorization URL parameters: {detail} |
| `lobsterai_business_code` | 业务码 {detail} | Business code {detail} |
| `lobsterai_claim_completed_with_day` | 每日签到已完成（第 {detail} 天） | Daily check-in completed (day {detail}) |
| `lobsterai_claim_completed_with_streak` | 每日签到已完成（已连续 {detail} 天） | Daily check-in completed (streak: {detail} days) |
| `lobsterai_claim_day` | （第 {detail} 天） |  (day {detail}) |
| `lobsterai_claim_missing_business_code` | 领取 LobsterAI 每日签到响应缺少业务状态码 | LobsterAI daily check-in claim response is missing business status code |
| `lobsterai_claim_no_campaign` | 当前账号暂无可用的每日签到活动 | No daily check-in campaign is currently available for this account |
| `lobsterai_claim_period_done` | 本期签到天数已全部领完或活动未开启 | All check-in days for this period have been claimed, or the campaign is not active |
| `lobsterai_claim_streak` | （已连续 {detail} 天） |  (streak: {detail} days) |
| `lobsterai_claim_success` | 每日签到成功 +{detail} 积分 | Daily check-in succeeded: +{detail} credits |
| `lobsterai_claim_with_day` | {detail} | {detail} |
| `lobsterai_claim_with_streak` | {detail} | {detail} |
| `lobsterai_client_not_logged_in` | LobsterAI 客户端尚未登录，请先在客户端登录后再导入 | The LobsterAI client is not signed in; sign in to the client before importing |
| `lobsterai_context_failed` | LobsterAI 操作失败：{detail} | LobsterAI operation failed: {detail} |
| `lobsterai_cookie_unsupported` | LobsterAI 不使用 Cookie 凭据，请通过本机导入、内置授权或粘贴 Token 添加 | LobsterAI does not use cookie credentials; add it via local import, built-in authorization, or token paste |
| `lobsterai_ctx_checkin_activity` | 查询 LobsterAI 签到活动 | Query LobsterAI check-in activity |
| `lobsterai_ctx_checkin_context` | 查询 LobsterAI 签到上下文 | Query LobsterAI check-in context |
| `lobsterai_ctx_claim_checkin` | 领取 LobsterAI 每日签到积分 | Claim LobsterAI daily check-in credits |
| `lobsterai_ctx_credit_details` | 查询 LobsterAI 积分明细 | Query LobsterAI credit details |
| `lobsterai_ctx_exchange_token` | 交换 LobsterAI 登录令牌 | Exchange LobsterAI sign-in token |
| `lobsterai_ctx_quota` | 查询 LobsterAI 额度 | Query LobsterAI quota |
| `lobsterai_ctx_refresh_token` | 刷新 LobsterAI 令牌 | Refresh LobsterAI token |
| `lobsterai_ctx_user_profile` | 查询 LobsterAI 用户信息 | Query LobsterAI user profile |
| `lobsterai_db_not_found_install` | 未检测到 LobsterAI 本地数据库，请先安装并登录一次客户端 | LobsterAI local database not found; install the client and sign in once first |
| `lobsterai_db_not_found_start` | 未检测到 LobsterAI 本地数据库，请先启动一次客户端 | LobsterAI local database not found; start the client once first |
| `lobsterai_db_open_failed` | 打开 LobsterAI 数据库失败: {detail} | Failed to open LobsterAI database: {detail} |
| `lobsterai_db_tx_begin_failed` | 开启 LobsterAI 数据库事务失败: {detail} | Failed to begin LobsterAI database transaction: {detail} |
| `lobsterai_enterprise_context_clear_failed` | 清理 LobsterAI 企业上下文失败: {detail} | Failed to clear LobsterAI enterprise context: {detail} |
| `lobsterai_invalid_activity_code` | LobsterAI 返回了非法的活动标识，已中止请求 | LobsterAI returned an invalid activity identifier; request aborted |
| `lobsterai_json_missing_tokens` | JSON 中缺少 accessToken 或 refreshToken 字段 | JSON is missing the accessToken or refreshToken field |
| `lobsterai_kv_read_failed` | 读取 LobsterAI 配置项失败: {detail} | Failed to read LobsterAI config entry: {detail} |
| `lobsterai_local_credential_invalid` | LobsterAI 本机凭据格式无效: {detail} | Invalid LobsterAI local credential format: {detail} |
| `lobsterai_local_credential_missing_access_token` | LobsterAI 本机凭据缺少 accessToken，请先在客户端重新登录 | LobsterAI local credential is missing accessToken; sign in to the client again first |
| `lobsterai_missing_access_token` | 该账号缺少有效的 LobsterAI accessToken，请重新登录或导入 | This account is missing a valid LobsterAI accessToken; sign in again or re-import |
| `lobsterai_missing_business_code` | 响应缺少业务状态码 code：{detail} | Response is missing business status code: {detail} |
| `lobsterai_missing_data` | 响应缺少 data 字段：{detail} | Response is missing the data field: {detail} |
| `lobsterai_oauth_missing_access_token` | LobsterAI 授权响应缺少 accessToken | LobsterAI authorization response is missing accessToken |
| `lobsterai_parse_context_failed` | 解析响应失败：{detail} | Failed to parse response: {detail} |
| `lobsterai_refresh_missing_access_token` | 刷新 LobsterAI 令牌响应缺少 accessToken | LobsterAI token refresh response is missing accessToken |
| `lobsterai_session_commit_failed` | 提交 LobsterAI 会话事务失败: {detail} | Failed to commit LobsterAI session transaction: {detail} |
| `lobsterai_session_write_failed` | 写入 LobsterAI 会话项失败: {detail} | Failed to write LobsterAI session entry: {detail} |
| `lobsterai_snapshot_missing_token` | 该账号快照缺少 LobsterAI 访问令牌，请重新登录或导入 | This account snapshot is missing the LobsterAI access token; sign in again or re-import |
| `lobsterai_token_empty` | LobsterAI Token 不能为空 | LobsterAI token cannot be empty |
| `lobsterai_token_invalid_or_expired` | LobsterAI Token 无效或已过期，请检查后重试 | LobsterAI token is invalid or expired; check it and try again |
| `lobsterai_token_or_json_empty` | LobsterAI Token 或 JSON 不能为空 | LobsterAI token or JSON cannot be empty |

## logs

| Key | zh-CN | en |
|---|---|---|
| `logs_archive_cancel_failed` | 取消归档日志任务失败 | Failed to cancel the archive task |
| `logs_archive_task_failed` | 归档日志任务失败 | Failed to archive logs |
| `logs_delete_task_failed` | 删除日志任务失败 | Failed to delete logs |
| `logs_export_empty` | 当前视图没有可导出的操作日志 | Nothing to export in the current view |
| `logs_export_task_failed` | 导出日志任务失败 | Failed to export logs |
| `logs_read_task_failed` | 读取日志任务失败：{detail} | Failed to read logs: {detail} |
| `logs_stats_task_failed` | 日志统计任务失败 | Failed to compute log stats |

## manifest

| Key | zh-CN | en |
|---|---|---|
| `manifest_invalid` | manifest.json 无效、为符号链接或体积超过 256KB | manifest.json is invalid, is a symbolic link, or exceeds 256 KB |

## member

| Key | zh-CN | en |
|---|---|---|
| `member_needs_model` | 每个账号成员至少需保留 1 个服务模型；若不再需要请移出该账号 | Each account member needs at least one service model; remove the member if it is no longer needed |

## migration

| Key | zh-CN | en |
|---|---|---|
| `migration_frozen` | 当前处于换机交接冻结态，已拦截后台刷新与自动签到，请先恢复本机运行 | This machine is in migration freeze mode; background refresh and auto-claim are paused. |

## mimo

| Key | zh-CN | en |
|---|---|---|
| `mimo_config_drift` | 检测到 MiMo Code 配置未同步 Qwitch provider 或端口 | Detected MiMo Code config that is not synced with the Qwitch provider or port |
| `mimo_config_path_missing` | MiMo 配置路径缺失 | MiMo config path is missing |

## minimax

| Key | zh-CN | en |
|---|---|---|
| `minimax_auth_file_invalid` | MiniMax auth.json 格式无效：{detail} | MiniMax auth.json is malformed: {detail} |
| `minimax_auth_file_not_found` | 未找到 MiniMax Code CN 本机登录态：{detail} | Could not find the local MiniMax Code CN sign-in state: {detail} |
| `minimax_auth_file_read_failed` | 读取 MiniMax auth.json 失败：{detail} | Failed to read MiniMax auth.json: {detail} |
| `minimax_auth_missing_access_token` | MiniMax 授权响应缺少 access_token | The MiniMax authorization response is missing access_token. |
| `minimax_auth_missing_access_token_field` | MiniMax auth.json 登录记录缺少 accessToken，请重新登录 | The MiniMax auth.json sign-in record is missing accessToken. Sign in again. |
| `minimax_auth_missing_refresh_token` | MiniMax 授权响应缺少 refresh_token | The MiniMax authorization response is missing refresh_token. |
| `minimax_auth_no_record` | MiniMax auth.json 中没有有效的登录记录，请先在客户端完成登录 | No valid sign-in record was found in MiniMax auth.json. Sign in with the client first. |
| `minimax_auth_state_cleanup_failed` | 清理旧 MiniMax auth-state.json 失败：{detail} | Failed to clean up the old MiniMax auth-state.json: {detail} |
| `minimax_business_code` | MiniMax 业务错误：{detail} | MiniMax business error: {detail} |
| `minimax_claim_already_claimed` | 今日已领取签到积分 | Check-in credits already claimed today |
| `minimax_claim_failed` | 领取 MiniMax 签到积分失败：{detail} | Failed to claim MiniMax check-in credits: {detail} |
| `minimax_claim_missing_confirmation` | MiniMax 领取响应缺少确认状态，请刷新核实 | The MiniMax claim response is missing a confirmation status. Refresh to verify. |
| `minimax_claim_parse_failed` | 解析 MiniMax 领取响应失败：{detail} | Failed to parse the MiniMax claim response: {detail} |
| `minimax_claim_status_unknown` | MiniMax 签到状态未知，为避免重复请求已中止领取 | The MiniMax check-in status is unknown; the claim was aborted to avoid duplicate requests. |
| `minimax_claim_success` | 成功领取 {detail} 积分 | Claimed {detail} credits. |
| `minimax_code_config_drift` | 检测到 MiniMax Code 配置被修改或缺少 Qwitch 自定义 provider，请重新同步接入设置 | MiniMax Code config changed or is missing the Qwitch custom provider. Re-sync the agent wiring. |
| `minimax_code_non_utf8` | MiniMax Code 配置文件不是有效的 UTF-8 文本，无法安全写入 | The MiniMax Code config is not valid UTF-8 text and cannot be written safely. |
| `minimax_code_restart_required` | 配置已更新，重启 MiniMax Code 后生效 | Config updated — restart MiniMax Code to apply |
| `minimax_code_selfcheck_failed` | MiniMax Code 写入自检失败，请检查配置后重新同步接入设置 | MiniMax Code write self-check failed. Check the config and re-sync the agent wiring. |
| `minimax_code_yaml_unsafe` | MiniMax Code 配置中的 custom_provider 结构无法安全合并：{detail}；请先手动整理 config.yaml | The custom_provider structure in the MiniMax Code config cannot be merged safely: {detail}. Fix config.yaml manually first. |
| `minimax_config_decode_failed` | MiniMax 配置解码失败：{detail} | Failed to decode the MiniMax config: {detail} |
| `minimax_context_failed` | MiniMax 操作失败：{detail} | MiniMax operation failed: {detail} |
| `minimax_ctx_account_info` | 获取 MiniMax 账号信息 | Fetch MiniMax account info |
| `minimax_ctx_claim_signin` | 领取 MiniMax 签到积分 | Claim MiniMax check-in credits |
| `minimax_ctx_device_auth` | MiniMax 设备授权 | MiniMax device authorization |
| `minimax_ctx_quota_query` | 查询 MiniMax 积分 | Query MiniMax credits |
| `minimax_ctx_signin_refresh` | 刷新 MiniMax 签到状态 | Refresh MiniMax check-in status |
| `minimax_ctx_signin_status` | 查询 MiniMax 签到状态 | Query MiniMax check-in status |
| `minimax_device_auth_denied` | 用户在 MiniMax 授权页拒绝了本次登录 | The user denied this sign-in on the MiniMax authorization page. |
| `minimax_device_auth_expired` | MiniMax 设备授权已过期，请重新发起登录 | The MiniMax device authorization expired. Start sign-in again. |
| `minimax_device_auth_missing_code` | MiniMax 设备授权响应缺少 device_code/user_code | The MiniMax device authorization response is missing device_code/user_code. |
| `minimax_device_auth_missing_poll` | MiniMax 设备授权缺少轮询凭据 | The MiniMax device authorization response is missing polling credentials. |
| `minimax_device_auth_missing_uri` | MiniMax 设备授权响应缺少 verification_uri | The MiniMax device authorization response is missing verification_uri. |
| `minimax_device_auth_poll_failed` | 轮询 MiniMax 设备授权失败：{detail} | Failed to poll MiniMax device authorization: {detail} |
| `minimax_device_auth_rejected` | MiniMax 设备授权被拒绝：{detail} | MiniMax device authorization was rejected: {detail} |
| `minimax_device_auth_start_failed` | 发起 MiniMax 设备授权失败：{detail} | Failed to start MiniMax device authorization: {detail} |
| `minimax_home_unresolved` | 无法解析 HOME 目录，请检查系统环境变量 | Could not resolve the HOME directory; check the system environment. |
| `minimax_json_invalid` | JSON 格式无效：{detail} | Invalid JSON: {detail} |
| `minimax_json_missing_access_token` | JSON 中缺少 accessToken 字段 | The JSON is missing the accessToken field. |
| `minimax_login_expired` | MiniMax 登录态已过期且缺少刷新令牌，请重新导入本机登录态 | The MiniMax sign-in state expired and no refresh token is available. Re-import the local sign-in state. |
| `minimax_missing_access_token` | 该账号缺少可用的 MiniMax Code CN 访问令牌，请重新导入本机登录态 | This account has no usable MiniMax Code CN access token. Re-import the local sign-in state. |
| `minimax_parse_context_failed` | 解析 MiniMax 响应失败：{detail} | Failed to parse the MiniMax response: {detail} |
| `minimax_profile_fetch_failed` | 获取 MiniMax 账号信息失败：{detail} | Failed to fetch MiniMax account info: {detail} |
| `minimax_profile_missing_user_id` | MiniMax 账号信息缺少 user_id，无法建立账号 | MiniMax account info is missing user_id; the account cannot be created. |
| `minimax_profile_parse_failed` | 解析 MiniMax 账号信息失败：{detail} | Failed to parse MiniMax account info: {detail} |
| `minimax_refresh_failed` | 刷新 MiniMax 登录态失败：{detail} | Failed to refresh the MiniMax sign-in state: {detail} |
| `minimax_refresh_missing_access_token` | MiniMax 刷新响应缺少 access_token | The MiniMax refresh response is missing access_token. |
| `minimax_refresh_parse_failed` | 解析 MiniMax 刷新响应失败：{detail} | Failed to parse the MiniMax refresh response: {detail} |
| `minimax_refresh_token_invalid` | MiniMax 刷新令牌已失效，请重新导入本机登录态 | The MiniMax refresh token is no longer valid. Re-import the local sign-in state. |
| `minimax_serialize_failed` | 序列化 MiniMax 配置失败：{detail} | Failed to serialize the MiniMax config: {detail} |
| `minimax_snapshot_corrupted` | 本地 auth.json 快照已损坏，无法写入刷新后的令牌 | The local auth.json snapshot is corrupted and cannot store the refreshed token. |
| `minimax_snapshot_decode_failed` | 快照字段解码失败：{detail} | Failed to decode the snapshot field: {detail} |
| `minimax_snapshot_missing` | 该账号缺少 MiniMax 本机登录快照，无法写入客户端会话 | This account has no local MiniMax sign-in snapshot, so the client session cannot be written. |
| `minimax_snapshot_missing_field` | 账号快照缺少 {detail}，无法写入客户端会话 | The account snapshot is missing {detail}, so the client session cannot be written. |
| `minimax_token_empty` | MiniMax Token 不能为空 | MiniMax token cannot be empty. |

## model

| Key | zh-CN | en |
|---|---|---|
| `model_catalog_empty` | 返回了空模型列表：{detail} | The provider returned an empty model list: {detail} |
| `model_catalog_empty_doubaowork` | 豆包工作模型目录解析结果为空 | The Doubao Work model catalog came back empty |
| `model_catalog_empty_lobsterai` | 有道龙虾模型目录解析结果为空 | The Youdao LobsterAI model catalog came back empty |
| `model_catalog_empty_minimax` | MiniMax 模型目录解析结果为空 | The MiniMax model catalog came back empty |
| `model_catalog_empty_qoder` | Qoder 模型目录解析结果为空 | The Qoder model catalog came back empty |
| `model_catalog_empty_result` | 模型目录解析结果为空 | The parsed model catalog is empty. |
| `model_catalog_empty_trae_cn` | Trae CN 模型目录解析结果为空 | The Trae CN model catalog came back empty |
| `model_catalog_empty_workbuddy` | WorkBuddy 模型目录解析结果为空 | The WorkBuddy model catalog came back empty |
| `model_catalog_http_doubaowork` | 豆包工作模型目录返回 HTTP {detail} | The Doubao Work model catalog returned HTTP {detail} |
| `model_catalog_http_error` | 模型目录返回 HTTP {detail} | The model catalog returned HTTP {detail}. |
| `model_catalog_http_lobsterai` | 有道龙虾模型目录返回 HTTP {detail} | The Youdao LobsterAI model catalog returned HTTP {detail} |
| `model_catalog_http_minimax` | MiniMax 模型目录返回 HTTP {detail} | The MiniMax model catalog returned HTTP {detail} |
| `model_catalog_http_qoder` | Qoder 模型目录返回 HTTP {detail} | The Qoder model catalog returned HTTP {detail} |
| `model_catalog_http_trae_cn` | Trae CN 模型目录返回 HTTP {detail} | The Trae CN model catalog returned HTTP {detail} |
| `model_catalog_http_unsupported` | 模型目录接口返回 HTTP {detail}（部分厂商或中转不开放 /models 列表，可手动添加模型 ID） | The model catalog endpoint returned HTTP {detail}. Some providers or relays do not expose /models; add model IDs manually. |
| `model_catalog_http_workbuddy` | WorkBuddy 模型目录返回 HTTP {detail} | The WorkBuddy model catalog returned HTTP {detail} |
| `model_catalog_missing_token` | 凭据缺少可用的访问令牌：{detail} | The credential has no usable access token: {detail} |
| `model_catalog_parse_failed` | 解析模型目录失败：{detail} | Failed to parse the model catalog: {detail} |
| `model_catalog_request_failed` | 请求模型目录失败：{detail} | Failed to request the model catalog: {detail} |
| `model_catalog_source_rejected` | 拒绝写入非权威来源的模型目录（source 必须为 live / client） | Refused to store a model catalog from a non-authoritative source (source must be live or client) |
| `model_catalog_unsupported` | 工具 {detail} 暂不支持实时模型目录探测 | Tool {detail} does not support live model catalog discovery yet |
| `model_discovery_api_key_required` | 请先输入或添加一把 API Key 再测试连接 | Enter or add an API Key before testing the connection |
| `model_discovery_base_url_invalid` | Base URL 仅支持 https:// 或本机 http://（局域网地址需开启「允许局域网 HTTP」） | Base URL only supports https:// or local http:// (enable \"Allow LAN HTTP\" for LAN addresses) |
| `model_infer_http_client_failed` | 构造推理探测 HTTP 客户端失败：{detail} | Failed to build the inference probe HTTP client: {detail} |
| `model_probe_http_client_failed` | 构造模型探测 HTTP 客户端失败：{detail} | Failed to build the model probe HTTP client: {detail} |

## oauth

| Key | zh-CN | en |
|---|---|---|
| `oauth_authcode_missing` | LobsterAI 授权回调缺少 authCode，请重试 | The LobsterAI auth callback is missing authCode; try again |
| `oauth_blank_auth_url_failed` | 构造空白授权初始地址失败：{detail} | Failed to build the blank authorization start URL: {detail} |
| `oauth_callback_replayed` | 该授权回调已被使用过，已拒绝重复提交 | This authorization callback was already used; duplicate submission rejected |
| `oauth_callback_state_unavailable` | 内置授权回调校验失败（内部状态不可用），已拒绝该请求 | Built-in authorization callback validation failed (internal state unavailable); request rejected |
| `oauth_claude_login_incomplete` | claude auth login 未完成（状态：{detail}） | claude auth login did not complete (status: {detail}). |
| `oauth_claude_login_wait_failed` | 等待 claude auth login 失败：{detail} | Failed while waiting for claude auth login: {detail} |
| `oauth_claude_timeout` | Claude 授权登录超时（5 分钟未完成），请重试 | Claude authorization timed out (not completed within 5 minutes); try again |
| `oauth_codearts_missing_code` | CodeArts 授权回调缺少 code 参数，请重试 | The CodeArts authorization callback is missing the code parameter; try again |
| `oauth_codearts_token_exchange_failed` | 交换 CodeArts 授权令牌失败: {detail} | Failed to exchange the CodeArts authorization token: {detail} |
| `oauth_doubao_work_timeout` | 豆包工作内置授权登录超时（4.5 分钟未完成），请重试 | Doubao Work built-in authorization timed out (not completed within 4.5 minutes); try again |
| `oauth_github_copilot_timeout` | GitHub Copilot 设备码授权已超时，请重新发起授权 | GitHub Copilot device-code authorization timed out; start authorization again |
| `oauth_import_credential_updated` | 通过内置授权补充/更新 {detail} | Updated via built-in authorization: {detail} |
| `oauth_import_done` | 通过内置授权导入 {detail} | Imported via built-in authorization: {detail} |
| `oauth_invalid_uid` | 授权返回的账号 UID 无效（疑似非字符串身份字段），已拒绝导入 | Authorization returned an invalid account UID (the identity field may not be a string); import rejected |
| `oauth_lobsterai_token_exchange_failed` | 交换 LobsterAI 授权令牌失败: {detail} | Failed to exchange the LobsterAI authorization token: {detail} |
| `oauth_minimax_timeout` | MiniMax 内置授权登录已超时，请重新发起授权 | MiniMax built-in authorization timed out; start authorization again |
| `oauth_navigation_failed` | 导航至授权页失败：{detail} | Failed to navigate to the authorization page: {detail} |
| `oauth_qoder_cn_timeout` | Qoder CN 内置授权登录超时（4.5 分钟未完成），请重试 | Qoder CN built-in authorization timed out (not completed within 4.5 minutes); try again |
| `oauth_save_failed` | 保存账号失败：{detail} | Failed to save the account: {detail} |
| `oauth_state_mismatch` | LobsterAI 内置授权回调校验失败（状态参数不匹配），已拒绝该请求 | LobsterAI built-in auth callback validation failed (state mismatch); request rejected |
| `oauth_tool_mismatch` | 授权返回的工具类型不匹配：{detail} | Authorization returned a mismatched tool type: {detail} |
| `oauth_trae_callback_listen_failed` | 启动 Trae 本地回调监听失败：{detail} | Failed to start the local Trae callback listener: {detail} |
| `oauth_trae_callback_port_failed` | 获取 Trae 回调端口失败：{detail} | Failed to get the Trae callback port: {detail} |
| `oauth_trae_cn_timeout` | Trae CN 内置授权登录超时（5 分钟未完成），请重试 | Trae CN built-in authorization timed out (not completed within 5 minutes); try again |
| `oauth_url_not_allowed` | 授权入口地址不在官方 HTTPS 白名单内：{detail} | The auth entry URL is not on the official HTTPS allowlist: {detail} |
| `oauth_url_parse_failed` | URL 解析失败：{detail} | Failed to parse the URL: {detail} |
| `oauth_webview_unsupported` | 工具 {detail} 暂不支持内置 WebView 授权 | Tool {detail} does not support built-in WebView authorization yet |
| `oauth_window_open_failed` | 打开内置授权窗口失败：{detail} | Failed to open the built-in authorization window: {detail} |
| `oauth_workbuddy_timeout` | WorkBuddy 内置授权登录超时（4.5 分钟未完成），请重试 | WorkBuddy built-in authorization timed out (not completed within 4.5 minutes); try again |

## opencode

| Key | zh-CN | en |
|---|---|---|
| `opencode_config_drift` | 检测到 opencode 配置与当前 Schema / 端口不一致，建议重新同步写入 | Detected opencode config out of sync with the current schema/port; re-run the sync |
| `opencode_config_path_missing` | OpenCode 配置路径缺失 | OpenCode config path is missing |

## path

| Key | zh-CN | en |
|---|---|---|
| `path_not_found_detail` | 路径不存在：{detail} | Path does not exist: {detail} |

## plan

| Key | zh-CN | en |
|---|---|---|
| `plan_basic` | 基础套餐 | Basic plan |
| `plan_default_undeletable` | 默认方案不可删除 | The default plan cannot be deleted |
| `plan_empty_no_models` | 当前方案没有任何已启用的模型，无需修复漂移；请先在方案里启用模型 | This plan has no enabled models; nothing to repair. Enable models in the plan first. |
| `plan_enterprise` | 企业版 | Enterprise plan |
| `plan_free` | 免费版 | Free plan |
| `plan_free_short` | 免费 | Free |
| `plan_last_remaining` | 至少需保留 1 个方案 | At least one plan must remain |
| `plan_name_required` | 方案名称不能为空 | Plan name is required |
| `plan_pro` | 专业版 | Pro plan |
| `plan_subscription` | 订阅版 | Subscription plan |
| `plan_team` | 团队版 | Team plan |

## platform

| Key | zh-CN | en |
|---|---|---|
| `platform_autostart_dev_mode_blocked` | 当前为开发模式（非 .app 包），不支持开机自启；请用打包后的 Qwitch.app 开启 | Running in development mode (not an .app bundle); startup at login is unavailable. Use the packaged Qwitch.app instead. |
| `platform_autostart_dev_mode_hint` | 当前为开发模式运行，开机自启仅对打包后的 Qwitch.app 生效。 | Running in development mode; startup at login only applies to the packaged Qwitch.app. |
| `platform_autostart_dir_create_failed` | 创建 autostart 目录失败: {detail} | Failed to create the autostart directory: {detail} |
| `platform_autostart_dir_not_found` | 无法定位 autostart 目录 | Could not locate the autostart directory |
| `platform_autostart_path_mismatch` | 系统开机自启配置与当前应用路径不一致，建议关闭后重新开启此开关以更新。 | The system startup configuration does not match the current application path; turn this switch off and on again to update it. |
| `platform_autostart_register_failed` | 注册开机自启失败（{detail}）。请到「系统设置 → 通用 → 登录项与扩展」检查 Qwitch 是否被禁用，或在弹出的系统确认里选择允许 | Failed to register startup at login ({detail}). Open System Settings → General → Login Items & Extensions to check whether Qwitch is disabled, or choose Allow in the system prompt. |
| `platform_autostart_remove_failed` | 移除开机自启配置失败: {detail} | Failed to remove the startup configuration: {detail} |
| `platform_autostart_write_failed` | 写入开机自启配置失败: {detail} | Failed to write the startup configuration: {detail} |
| `platform_client_launch_failed` | 启动客户端失败 (open exit {detail}) | Failed to launch client (open exit {detail}) |
| `platform_client_path_resolve_failed` | 客户端路径无法解析：{detail} | Could not resolve the client path: {detail} |
| `platform_client_stop_failed` | 无法关闭正在运行的 {detail} 客户端，请手动退出后重试 | Could not close the running {detail} client; quit it manually and try again |
| `platform_current_exe_failed` | 无法获取当前程序路径: {detail} | Could not get the current executable path: {detail} |
| `platform_data_dir_resolve_failed` | 无法解析数据目录，不能托管主密钥: {detail} | Could not resolve the data directory; cannot manage the master key: {detail} |
| `platform_home_dir_not_found` | 无法读取 HOME 目录，不能配置 macOS 开机自启 | Could not read the HOME directory; cannot configure macOS startup at login |
| `platform_launch_agents_dir_create_failed` | 创建 LaunchAgents 目录失败: {detail} | Failed to create the LaunchAgents directory: {detail} |
| `platform_launch_agents_dir_not_found` | 无法定位 LaunchAgents 目录 | Could not locate the LaunchAgents directory |
| `platform_launchctl_bootstrap_failed` | 执行 launchctl bootstrap 失败: {detail} | Failed to run launchctl bootstrap: {detail} |
| `platform_launchctl_exit_code` | launchctl 退出码 {detail} | launchctl exit code {detail} |
| `platform_legacy_key_migration_write_failed` | 历史钥匙串密钥迁移落盘失败，为避免重启后密钥不可用已中止启动 | Failed to persist the migrated legacy keychain key; startup was aborted to avoid an unusable key after restart |
| `platform_linux_autostart_missing` | 未找到 Linux 开机自启配置（autostart），建议关闭后重新开启此开关。 | Linux startup configuration (autostart) was not found; turn this switch off and on again. |
| `platform_linux_config_dir_not_found` | 无法定位用户配置目录，不能配置 Linux 开机自启 | Could not locate the user config directory; cannot configure Linux startup at login |
| `platform_macos_autostart_missing` | 未找到 macOS 开机自启配置（LaunchAgents），建议关闭后重新开启此开关。 | macOS startup configuration (LaunchAgents) was not found; turn this switch off and on again. |
| `platform_macos_login_item_disabled` | macOS 系统已禁用 Qwitch 登录项，请前往「系统设置 → 通用 → 登录项与扩展」启用 Qwitch 后再重试 | macOS has disabled the Qwitch login item. Open System Settings → General → Login Items & Extensions, enable Qwitch, and try again. |
| `platform_macos_login_item_disabled_hint` | macOS 系统设置已禁用 Qwitch 的登录项，请前往「系统设置 → 通用 → 登录项与扩展」重新允许，或关闭后再开启此开关。 | macOS System Settings has disabled the Qwitch login item. Open System Settings → General → Login Items & Extensions to allow it again, or turn this switch off and on. |
| `platform_master_key_fingerprint_conflict` | 检测到主密钥可以解密数据库凭据，但与本地 key_id 指纹文件冲突（可能是部分备份恢复遗留了旧 key_id）。已保留全部密钥与数据文件并拒绝启动，请核对后清理错误的 key_id 或恢复一致的备份。 | The master key can decrypt database credentials but conflicts with the local key_id fingerprint file (a partial backup restore may have left an old key_id). All keys and data files were preserved and startup was refused; verify and remove the wrong key_id or restore a consistent backup. |
| `platform_master_key_missing` | 检测到已有 Qwitch 加密数据，但没有可验证匹配的主密钥（系统钥匙串、历史钥匙串及 master.key 均缺失或与数据库不匹配）。已保留全部现有密钥文件并拒绝启动，请恢复正确的钥匙串条目或 master.key 备份后重试。 | Existing encrypted Qwitch data was found, but no verifiable matching master key is available (the system keychain, legacy keychain, and master.key are all missing or do not match the database). All existing key files were preserved and startup was refused; restore the correct keychain entry or master.key backup and try again. |
| `platform_master_key_persist_failed` | 无法持久化主密钥到钥匙串或数据目录 | Could not persist the master key to the keychain or data directory |
| `platform_master_key_sample_decrypt_failed` | 检测到 key_id 指纹与候选主密钥匹配，但无法解密数据库中的抽样凭据（数据库可能与密钥备份来自不同时期或凭据已损坏）。已保留全部文件并拒绝启动，请恢复对应时期的钥匙串条目或 master.key 备份。 | The key_id fingerprint matches a candidate master key, but the sampled database credentials cannot be decrypted (the database and key backup may be from different periods, or the credentials are corrupted). All files were preserved and startup was refused; restore the keychain entry or master.key backup from the matching period. |
| `platform_process_check_failed` | 检测进程失败：{detail} | Failed to check the process: {detail} |
| `platform_reg_add_failed` | 执行 reg add 失败: {detail} | Failed to run reg add: {detail} |
| `platform_unknown_tool` | 未知或不支持的工具：{detail} | Unknown or unsupported tool: {detail} |
| `platform_windows_autostart_reg_failed` | 写入 Windows 开机自启注册表失败: {detail} | Failed to write the Windows startup registry entry: {detail} |

## plugin

| Key | zh-CN | en |
|---|---|---|
| `plugin_add_failed` | 添加插件失败：{detail} | Failed to add the plugin: {detail} |
| `plugin_api_provider_managed_elsewhere` | API 供应商由账号配置管理，不能在插件中心启停 | API providers are managed by account settings and cannot be toggled in the plugin center |
| `plugin_api_provider_page` | API 厂商插件请在「API 厂商」页面管理 | API provider plugins are managed on the API Providers page |
| `plugin_audit_log_failed` | 外部插件审计日志写入失败：{detail} | Failed to write external plugin audit log: {detail} |
| `plugin_auth_method_unsupported` | 插件 {detail} 声明了外部插件不支持的登录方式：webview_oauth 仅内置厂商可用，请改用 local_import 或 token_paste | Plugin {detail} declares an auth method unsupported for external plugins: webview_oauth is available to built-in providers only; use local_import or token_paste |
| `plugin_background_task_failed` | 后台任务执行失败：{detail} | Background task failed: {detail} |
| `plugin_backup_old_dir_failed` | 备份旧版插件目录失败：{detail} | Failed to back up the old plugin directory: {detail} |
| `plugin_build_daemon_stream_response_failed` | 构造插件 daemon 流式响应失败: {detail} | Failed to build plugin daemon streaming response: {detail} |
| `plugin_build_stream_response_failed` | 构造插件流式响应失败: {detail} | Failed to build plugin streaming response: {detail} |
| `plugin_builtin_cannot_delete` | 默认内置插件不可物理删除，请改用「停用」开关 | Default built-in plugins cannot be deleted; use the disable switch instead |
| `plugin_builtin_no_trust` | 内置插件无需授权 | Built-in plugins do not require trust confirmation |
| `plugin_builtin_transport_forbidden` | 插件 {detail} 不得声明 transport=builtin：内置传输只能由 Qwitch 自身提供 | Plugin {detail} must not declare transport=builtin; built-in transports are provided by Qwitch only |
| `plugin_capability_client_switch` | 桌面端冷切 | Desktop client switch |
| `plugin_capability_daily_claim` | 每日签到 | Daily check-in |
| `plugin_chunk_decode_failed` | 解码插件 chunk 失败: {detail} | Failed to decode plugin chunk: {detail} |
| `plugin_claim_parse_failed` | 解析插件返回的签到结果失败: {detail} | Failed to parse the check-in result returned by the plugin: {detail} |
| `plugin_cleanup_failed` | 清理插件数据失败：{detail} | Failed to clean up plugin data: {detail} |
| `plugin_credential_parse_failed` | 解析插件返回的凭据失败：{detail} | Failed to parse the credentials returned by the plugin: {detail} |
| `plugin_credential_tool_id_mismatch` | 插件返回的凭据 tool_id（{detail}）与当前插件不匹配 | Credential tool_id returned by the plugin ({detail}) does not match the current plugin |
| `plugin_current_version_read_failed` | 读取当前 Qwitch 版本失败：{detail} | Failed to read the current Qwitch version: {detail} |
| `plugin_daemon_acquire_timeout` | 等待插件 daemon 并发槽位超时 | Timed out waiting for a plugin daemon concurrency slot. |
| `plugin_daemon_backpressure` | 插件 daemon 响应背压超限，已中止请求 | Plugin daemon response exceeded backpressure limits and was aborted. |
| `plugin_daemon_ended_before_head` | 插件 daemon 在返回 head 前结束 | Plugin daemon ended before returning head |
| `plugin_daemon_exited` | 插件 daemon 已退出 | Plugin daemon has exited |
| `plugin_daemon_lock_poisoned` | 插件 daemon 锁异常 | Plugin daemon lock is poisoned |
| `plugin_daemon_missing_stdin` | 插件 {detail} daemon 缺少 stdin | Plugin {detail} daemon is missing stdin |
| `plugin_daemon_missing_stdout` | 插件 {detail} daemon 缺少 stdout | Plugin {detail} daemon is missing stdout |
| `plugin_daemon_no_response` | 插件 daemon 未返回响应 | Plugin daemon returned no response |
| `plugin_daemon_process_exited` | 插件 daemon 进程已退出 | Plugin daemon process exited |
| `plugin_daemon_request_missing_id` | daemon 请求缺少 id | Daemon request is missing an id |
| `plugin_daemon_response_timeout` | 插件 daemon 响应超时 | Plugin daemon response timed out |
| `plugin_daemon_returned_error` | 插件 daemon 返回错误 | Plugin daemon returned an error |
| `plugin_daemon_semaphore_closed` | daemon 并发信号量已关闭 | Daemon concurrency semaphore is closed |
| `plugin_daemon_shutdown` | 插件 daemon 已被关闭 | Plugin daemon has been shut down. |
| `plugin_daemon_start_failed` | 启动插件 daemon 失败: {detail} | Failed to start plugin daemon: {detail} |
| `plugin_daemon_write_failed` | 插件 daemon 写入失败或已关闭 | Plugin daemon write failed or the daemon is closed |
| `plugin_daemon_write_request_failed` | 插件 daemon 写入请求失败 | Failed to write the request to the plugin daemon |
| `plugin_dir_create_failed` | 创建插件目录失败：{detail} | Failed to create the plugin directory: {detail} |
| `plugin_dir_delete_failed` | 删除插件目录失败：{detail} | Failed to delete the plugin directory: {detail} |
| `plugin_dir_iter_failed` | 遍历插件目录失败：{detail} | Failed to iterate the plugin directory: {detail} |
| `plugin_dir_read_failed` | 读取插件目录失败：{detail} | Failed to read the plugin directory: {detail} |
| `plugin_dir_submit_failed` | 提交插件目录失败：{detail} | Failed to submit the plugin directory: {detail} |
| `plugin_dir_symlink` | 外部插件目录不允许包含符号链接：{detail} | The external plugin folder must not contain symbolic links: {detail} |
| `plugin_dir_too_deep` | 插件目录层级过深（超过 4 层） | The plugin directory is nested too deeply (over 4 levels) |
| `plugin_dir_too_large` | 插件目录总大小超过 32MB 上限 | The plugin folder exceeds the 32 MB limit |
| `plugin_direction_unknown` | 未知插件方向：{detail} | Unknown plugin direction: {detail} |
| `plugin_disabled` | 插件已停用，无法执行该操作：{detail} | Plugin is disabled and cannot perform this action: {detail} |
| `plugin_discover_models_no_response` | 插件 {detail} 未返回 discover_models 响应 | Plugin {detail} returned no discover_models response |
| `plugin_discover_models_timeout` | 插件 {detail} discover_models 超时 | Plugin {detail} discover_models timed out |
| `plugin_egress_transport_unbuildable` | 插件 {detail} 声明为出口插件，但无法构建出口 transport（请检查 egressProfile / declarativeHttp 或 entry） | Plugin {detail} is declared as an egress plugin but its egress transport cannot be built (check egressProfile / declarativeHttp or entry) |
| `plugin_entry_unsafe` | 插件 {detail} 的入口命令或参数未通过安全校验 | The entry command or arguments of plugin {detail} failed the safety check |
| `plugin_execution_timeout` | 外部插件 {detail} 执行超时 | External plugin {detail} execution timed out |
| `plugin_exited_before_head` | 外部插件 {detail} 未发送 head 即退出 | External plugin {detail} exited before sending head |
| `plugin_external_uninstall_directly` | 外部插件请直接卸载 | Uninstall the external plugin directly |
| `plugin_external_use_import` | 外部插件请通过导入添加 | Add external plugins through import instead |
| `plugin_external_use_uninstall` | 外部插件请使用卸载 | Uninstall external plugins instead |
| `plugin_extract_content_failed` | 解压文件内容失败：{detail} | Failed to extract the file content: {detail} |
| `plugin_extract_write_failed` | 写入解压文件失败：{detail} | Failed to write the extracted file: {detail} |
| `plugin_file_copy_failed` | 复制插件文件失败：{detail} | Failed to copy the plugin file: {detail} |
| `plugin_file_read_failed` | 读取插件文件失败：{detail} | Failed to read the plugin file: {detail} |
| `plugin_file_too_large` | 单文件超过 16MB 上限：{detail} | A file exceeds the 16 MB limit: {detail} |
| `plugin_hash_changed` | 暂存插件内容哈希在确认期间发生变更，已中止安装 | The staged plugin's content hash changed during confirmation; installation aborted |
| `plugin_hash_mismatch` | 外部插件 {detail} 的内容校验哈希与磁盘不一致，可能已被修改，请刷新后重试 | The content hash of external plugin {detail} no longer matches what is on disk; it may have been modified — refresh and try again |
| `plugin_id_alias_conflict` | 插件 ID {detail} 是内置厂商的历史别名，请更换 ID | Plugin ID {detail} is a legacy alias of a built-in provider; choose another ID |
| `plugin_id_illegal` | 非法插件 ID：{detail} | Illegal plugin ID: {detail} |
| `plugin_id_invalid` | 非法或保留的外部插件 ID：{detail} | Invalid or reserved external plugin ID: {detail} |
| `plugin_id_invalid_for_trust` | 非法或保留的外部插件 ID，无法加入信任列表：{detail} | Invalid or reserved external plugin ID; it cannot be added to the trust list: {detail} |
| `plugin_id_invalid_registry` | 无效插件 ID：{detail} | Invalid plugin ID: {detail} |
| `plugin_id_reserved` | 插件 ID {detail} 保留给 API 供应商，不能作为外部插件安装 | Plugin ID {detail} is reserved for API providers and cannot be installed as an external plugin |
| `plugin_id_token_conflict` | 插件 ID {detail} 与内置 Agent 的网关绑定令牌冲突，请更换 ID | Plugin ID {detail} collides with a built-in Agent's gateway bind token; choose another ID |
| `plugin_import_type_unsupported` | 仅支持导入插件目录、.zip 压缩包或声明式 .json 文件 | Only a plugin folder, a .zip archive, or a declarative .json file can be imported |
| `plugin_inference_failed` | 外部插件推理失败 | External plugin inference failed |
| `plugin_inner_dir_iter_failed` | 遍历内层目录失败：{detail} | Failed to iterate the inner directory: {detail} |
| `plugin_inner_dir_read_failed` | 读取内层目录失败：{detail} | Failed to read the inner directory: {detail} |
| `plugin_inner_file_promote_failed` | 提升内层文件失败：{detail} | Failed to promote the inner file: {detail} |
| `plugin_install_confirm_failed` | 安装确认框执行失败：{detail} | The install confirmation dialog failed: {detail} |
| `plugin_install_dialog_failed` | 调度安装确认框失败：{detail} | Failed to open the install confirmation dialog: {detail} |
| `plugin_integrity_check_failed` | 外部插件完整性校验失败: {detail} | External plugin integrity check failed: {detail} |
| `plugin_integrity_task_failed` | 插件完整性校验任务失败: {detail} | Plugin integrity check task failed: {detail} |
| `plugin_json_parse_failed` | 解析插件 JSON 失败：{detail} | Failed to parse the plugin JSON: {detail} |
| `plugin_line_too_long` | 插件单行输出超过 {detail} 字节上限 | A single line of plugin output exceeds {detail} bytes |
| `plugin_list_failed` | 读取插件列表失败：{detail} | Failed to read the plugin list: {detail} |
| `plugin_manifest_invalid` | 插件清单校验失败：{detail} | Plugin manifest validation failed: {detail} |
| `plugin_manifest_missing` | 插件目录缺少 manifest.json | The plugin directory is missing manifest.json. |
| `plugin_metadata_read_failed` | 读取文件元数据失败：{detail} | Failed to read file metadata: {detail} |
| `plugin_method_failed` | 插件 {detail} 返回失败 | Plugin {detail} returned a failure. |
| `plugin_min_version` | 插件 {detail} 要求更高版本的 Qwitch（当前版本不满足），请先升级再安装 | Plugin {detail} requires a newer Qwitch version; upgrade before installing |
| `plugin_min_version_invalid` | 插件 minQwitchVersion 非法: {detail} | Plugin minQwitchVersion is invalid: {detail} |
| `plugin_missing_done_frame` | 外部插件 {detail} 未发送 done 结束帧 | External plugin {detail} did not send a done frame |
| `plugin_model_list_parse_failed` | 解析模型列表失败: {detail} | Failed to parse model list: {detail} |
| `plugin_no_error_message` | 未提供错误信息 | No error message provided |
| `plugin_no_response_for_method` | 插件未返回响应: {detail} | Plugin returned no response: {detail} |
| `plugin_no_stdout` | 插件无标准输出 | Plugin has no standard output |
| `plugin_not_added` | 插件尚未添加，请先添加 | The plugin has not been added yet; add it first |
| `plugin_not_added_id` | 插件未添加：{detail} | Plugin not added: {detail} |
| `plugin_not_found` | 找不到插件：{detail} | Plugin not found: {detail} |
| `plugin_order_duplicate` | 排序列表包含重复插件 | The ordering list contains duplicate plugins |
| `plugin_order_reset_failed` | 重置插件顺序失败：{detail} | Failed to reset the plugin order: {detail} |
| `plugin_order_stale` | 排序列表与当前插件集合不一致，请刷新后重试 | The ordering list no longer matches the current plugin set; refresh and try again |
| `plugin_order_write_failed` | 写入插件顺序失败：{detail} | Failed to save the plugin order: {detail} |
| `plugin_output_read_failed` | 读取插件输出失败：{detail} | Failed to read plugin output: {detail} |
| `plugin_output_too_large` | 外部插件输出超过 64MB 上限 | External plugin output exceeded the 64MB limit |
| `plugin_path_missing` | 插件路径不存在：{detail} | Plugin path does not exist: {detail} |
| `plugin_permission_allowed` | 外部插件 {detail} 获准执行该操作 | External plugin {detail} was allowed to perform this operation |
| `plugin_permission_denied` | 外部插件 {detail} 未获授权执行该操作，请在插件中心授权后重试 | External plugin {detail} is not authorized to perform this operation; grant permission in the Plugin Center and try again |
| `plugin_purge_only_removed` | 只能清理已移除插件的残留数据 | Only residual data of removed plugins can be purged |
| `plugin_quota_parse_failed` | 解析插件返回的额度失败: {detail} | Failed to parse the quota returned by the plugin: {detail} |
| `plugin_rate_limited` | 外部插件 {detail} 的写操作过于频繁，请稍后重试 | External plugin {detail} is performing writes too frequently; try again later |
| `plugin_register_read_failed` | 注册插件后读取失败 | Failed to read the plugin after registration. |
| `plugin_registry_lock` | 插件注册表锁异常 | The plugin registry lock is unavailable. |
| `plugin_remove_failed` | 移除插件失败：{detail} | Failed to remove the plugin: {detail} |
| `plugin_response_parse_failed` | 解析插件响应失败: {detail} | Failed to parse plugin response: {detail} |
| `plugin_returned_error` | 插件返回错误 | Plugin returned an error |
| `plugin_rpc_timeout` | 插件调用超时: {detail} | Plugin call timed out: {detail} |
| `plugin_schema_unsupported` | 插件 {detail} 的 schemaVersion 不受支持 | Plugin {detail} uses an unsupported schemaVersion |
| `plugin_stage_failed` | 暂存插件失败：{detail} | Failed to stage the plugin: {detail} |
| `plugin_staging_manifest_write_failed` | 写入暂存 manifest.json 失败：{detail} | Failed to write the staging manifest.json: {detail} |
| `plugin_staging_read_failed` | 读取暂存目录失败：{detail} | Failed to read the staging directory: {detail} |
| `plugin_start_failed` | 启动插件失败: {detail} | Failed to start plugin: {detail} |
| `plugin_stream_idle_timeout` | 外部插件流式输出空闲超时 | External plugin stream output idle timeout |
| `plugin_stream_output_too_large` | 外部插件流式输出超过 64MB 上限 | External plugin stream output exceeded the 64MB limit |
| `plugin_stream_response_too_large` | 插件流式响应超过大小上限 | Plugin streaming response exceeded the size limit |
| `plugin_strip_wrapper_failed` | 剥离外层目录失败：{detail} | Failed to strip the wrapper directory: {detail} |
| `plugin_subprocess_entry_missing` | subprocess 插件 {detail} 缺少 entry | Subprocess plugin {detail} is missing entry. |
| `plugin_toggle_failed` | 切换插件状态失败：{detail} | Failed to toggle the plugin: {detail} |
| `plugin_too_many_files` | 插件文件数量超过上限（{detail}） | The plugin has more files than allowed ({detail}) |
| `plugin_total_size_overflow` | 插件总大小溢出 | The plugin total size overflowed. |
| `plugin_transport_unsupported` | 暂不支持入口插件 {detail} 的该 transport（仅支持 declarative） | Ingress plugin {detail} uses an unsupported transport (only declarative is supported) |
| `plugin_trust_content_changed` | 插件 {detail} 内容在确认后发生变化，请重新确认信任 | Plugin {detail} changed after confirmation; please confirm trust again |
| `plugin_trust_required` | 插件 {detail} 缺少原生信任确认：请在设置页重新点击启用并在系统弹窗中确认 | Plugin {detail} has no native trust confirmation: re-enable it on the settings page and confirm in the system dialog |
| `plugin_trust_store_unavailable` | 信任票据存储不可用，请重试 | The trust ticket store is unavailable, please retry |
| `plugin_trust_ticket_invalid` | 插件 {detail} 的信任确认票据无效，请重新确认 | The trust ticket for plugin {detail} is invalid; please confirm again |
| `plugin_trust_ticket_missing` | 插件 {detail} 缺少信任确认记录，请重新点击启用并在系统弹窗中确认 | Plugin {detail} has no trust confirmation on record; re-enable it and confirm in the system dialog |
| `plugin_trust_timeout` | 插件 {detail} 的信任确认已超时，请重新点击启用并在系统弹窗中确认 | Trust confirmation for plugin {detail} timed out; re-enable it and confirm in the system dialog |
| `plugin_trust_write_failed` | 写入插件授权失败：{detail} | Failed to save plugin trust: {detail} |
| `plugin_unexpected_event` | 插件返回了非账号响应事件: {detail} | Plugin returned a non-account response event: {detail} |
| `plugin_unknown_field` | 插件 {detail} 含未识别字段（已按未知字段忽略，可能是拼写错误） | Plugin {detail} contains unrecognized fields (ignored as unknown fields; possibly typos) |
| `plugin_zip_entry_read_failed` | 读取 ZIP 条目失败：{detail} | Failed to read the ZIP entry: {detail} |
| `plugin_zip_expand_too_large` | ZIP 解压体积溢出 | The ZIP expands beyond the size limit. |
| `plugin_zip_invalid` | 无效的 ZIP 压缩包：{detail} | Invalid ZIP archive: {detail} |
| `plugin_zip_open_failed` | 打开 ZIP 文件失败：{detail} | Failed to open the ZIP file: {detail} |

## pool

| Key | zh-CN | en |
|---|---|---|
| `pool_agent_claude_desktop` | Claude 桌面版 | Claude Desktop |
| `pool_agent_codex_desktop` | Codex 桌面版 | Codex Desktop |
| `pool_agent_dedicated_desc` | 直接为 {detail} 配置订阅工具、开放模型与同工具主备调度 | Configure subscription tools, exposed models, and primary/backup scheduling for {detail} directly |
| `pool_agent_dedicated_name` | {detail} 专属路由 | {detail} dedicated routing |
| `pool_agent_dedicated_scene` | Agent 专属 | Agent Dedicated |
| `pool_agent_plan_name` | {detail} 方案 | {detail} Plan |
| `pool_agent_plan_name_multi` | {detail} 等方案 | {detail} and others Plan |
| `pool_custom_plan_scene` | 自定义方案 | Custom Plan |
| `pool_default_plan_desc` | 适用于多数 Agent 的通用账号与模型策略方案 | General account and model policy plan for most Agents |
| `pool_default_plan_name` | 默认方案 | Default Plan |
| `pool_model_cache_write_failed` | 写入模型缓存失败：{detail} | Failed to write the model cache: {detail} |
| `pool_needs_active_member` | 号池至少需要 1 个有效可用账号成员 | A pool needs at least one usable account member |
| `pool_no_preset_catalog` | 工具 {detail} 暂无内置推荐目录 | Tool {detail} has no built-in recommended catalog |
| `pool_not_found` | 找不到号池 {detail} | Pool not found: {detail} |
| `pool_probe_cache_task_failed` | 写入探测缓存任务失败：{detail} | Failed to write the probe cache task: {detail} |
| `pool_quota_api_key` | API 密钥 | API Key |
| `pool_quota_not_refreshed` | 尚未刷新额度 | Quota not refreshed yet |
| `pool_quota_remaining` | 剩余 {detail} | Remaining {detail} |

## port

| Key | zh-CN | en |
|---|---|---|
| `port_check_failed` | 端口探测失败：{detail} | Port check failed: {detail} |
| `port_in_use` | 端口 {detail} 已被其它进程占用，请更换后再试 | Port {detail} is already in use by another process; pick a different one |
| `port_too_low` | 端口必须 >= 1024 | The port must be >= 1024 |
| `port_unavailable` | 端口 {detail} 不可用 | Port {detail} is unavailable |

## privstream

| Key | zh-CN | en |
|---|---|---|
| `privstream_sse_construct_failed` | 构造私有协议 SSE 响应失败：{detail} | Failed to build the private-protocol SSE response: {detail} |

## profile

| Key | zh-CN | en |
|---|---|---|
| `profile_archive_entry_name_failed` | 读取导出包条目名称失败：{detail} | Failed to read the export archive entry name: {detail} |
| `profile_archive_entry_read_failed` | 读取导出包条目失败：{detail} | Failed to read the export archive entry: {detail} |
| `profile_archive_invalid` | 无效的 ZIP 导出包：{detail} | Invalid ZIP export archive: {detail} |
| `profile_archive_metadata_failed` | 读取压缩包信息失败：{detail} | Failed to read archive metadata: {detail} |
| `profile_archive_open_failed` | 打开导出包失败：{detail} | Failed to open the export archive: {detail} |
| `profile_client_path_missing` | 未检测到 {detail} 客户端安装路径，请先在设置中配置客户端路径 | Could not detect the {detail} client installation path; configure the client path in Settings first |
| `profile_client_path_not_found` | 未检测到 {detail} 客户端安装路径，请先在设置中配置 | Could not detect the {detail} client installation path; configure it in Settings first. |
| `profile_client_start_failed` | 启动客户端失败: {detail} | Failed to start client: {detail} |
| `profile_dir_create_failed` | 创建 profile 目录失败：{detail} | Failed to create the profile directory: {detail} |
| `profile_dir_empty` | profile_dir 不能为空 | profile_dir must not be empty |
| `profile_empty` | 设备导出包或目录为空 | The device export archive or folder is empty |
| `profile_entry_extract_failed` | 解压条目内容失败：{detail} | Failed to extract the entry content: {detail} |
| `profile_extract_dir_create_failed` | 创建解压目录失败：{detail} | Failed to create the extraction directory: {detail} |
| `profile_extract_write_failed` | 写入解压文件失败：{detail} | Failed to write the extracted file: {detail} |
| `profile_pick_zip_or_folder` | 请选择 .zip 导出包，或包含 Trae CN 数据的文件夹 | Pick a .zip export archive, or a folder containing Trae CN data |
| `profile_precheck_failed` | 预检任务异常中断：{detail} | Precheck task was interrupted: {detail} |
| `profile_storage_json_missing` | 导出包内未找到 Trae CN 的 User/globalStorage/storage.json | User/globalStorage/storage.json for Trae CN was not found in the export archive |
| `profile_target_dir_create_failed` | 创建目标子目录失败：{detail} | Failed to create the target subdirectory: {detail} |
| `profile_trae_storage_not_found` | 未在该文件夹（及其子目录）中找到 Trae CN 的 User/globalStorage/storage.json | Could not find Trae CN's User/globalStorage/storage.json in that folder or its subdirectories. |
| `profile_zip_bomb` | 导出包内文件 {detail} 实际解压体积超限（疑似 zip 炸弹） | File {detail} in the export archive expands beyond the limit (possible zip bomb) |
| `profile_zip_entry_too_large` | 导出包内文件 {detail} 超过大小限制 | File {detail} in the export archive exceeds the size limit |
| `profile_zip_too_large` | 导出包体积超过 200 MiB 上限，已拒绝解压 | The export archive exceeds the 200 MiB limit; extraction refused |
| `profile_zip_too_many_entries` | 导出包内条目数超过 4096 上限，已拒绝解压 | The export archive has more than 4096 entries; extraction refused |
| `profile_zip_total_too_large` | 导出包总解压体积超过 160 MiB 上限，已拒绝解压 | The export archive expands beyond 160 MiB in total; extraction refused |
| `profile_zip_unsafe_path` | 导出包包含非法路径（疑含路径穿越） | The export archive contains an unsafe path (possible path traversal) |

## qoder

| Key | zh-CN | en |
|---|---|---|
| `qoder_auth_dat_decode_failed` | auth.v1.dat 解码失败: {detail} | Failed to decode auth.v1.dat: {detail} |
| `qoder_auth_file_not_found` | 未找到 Qoder CN 登录态文件: {detail} | Qoder CN sign-in state file not found: {detail} |
| `qoder_auth_read_failed` | 读取 Qoder CN auth.v1.dat 失败: {detail} | Failed to read Qoder CN auth.v1.dat: {detail} |
| `qoder_auth_response_parse_failed` | 解析 Qoder 授权响应失败: {detail} | Failed to parse Qoder authorization response: {detail} |
| `qoder_bucket_claimable` | 本周期可领福利 | Claimable this cycle |
| `qoder_bucket_claimed` | 本周期已领福利 | Claimed this cycle |
| `qoder_campaign_business_code` | Qoder CN 活动接口返回异常业务码 {detail} | Qoder CN campaign API returned unexpected business code {detail} |
| `qoder_campaign_fetch_failed` | 查询 Qoder CN 活动失败: {detail} | Failed to query Qoder CN campaigns: {detail} |
| `qoder_campaign_invalid_id` | Qoder CN 活动 ID 包含非法字符，无法完成领取 | Qoder CN campaign ID contains invalid characters; claim cannot complete |
| `qoder_campaign_list_invalid` | Qoder CN 活动列表格式异常，已中止领取 | Qoder CN campaign list has an unexpected format; claim aborted |
| `qoder_campaign_missing_id` | Qoder CN 活动缺少有效 campaignId，无法完成领取 | Qoder CN campaign is missing a valid campaignId; claim cannot complete |
| `qoder_campaign_parse_failed` | 解析 Qoder CN 活动响应失败: {detail} | Failed to parse Qoder CN campaign response: {detail} |
| `qoder_claim_already_claimed` | 本周期已领取 Credits | Credits already claimed this cycle |
| `qoder_claim_already_claimed_short` | 本周期已领取 | Already claimed this cycle |
| `qoder_claim_completed` | 每日 Credits 领取已完成 | Daily Credits claim completed |
| `qoder_claim_failed` | 领取 Qoder CN Credits 失败: {detail} | Failed to claim Qoder CN Credits: {detail} |
| `qoder_claim_missing_confirmation` | Qoder CN 领取响应缺少确认状态，请刷新核实 | Qoder CN claim response is missing confirmation status; refresh to verify |
| `qoder_claim_no_campaign` | 当前暂无可领取的 Credits 活动 | No claimable Credits campaign is currently available |
| `qoder_claim_parse_failed` | 解析 Qoder CN 领取响应失败: {detail} | Failed to parse Qoder CN claim response: {detail} |
| `qoder_claim_partial_business_code` | 后续活动返回业务码 {detail}，已保留已领取进度 | A later campaign returned business code {detail}; progress from earlier claims was kept |
| `qoder_claim_partial_http` | 后续活动返回异常（HTTP {detail}），已保留已领取进度 | A later campaign returned an error (HTTP {detail}); progress from earlier claims was kept |
| `qoder_claim_partial_missing_confirmation` | 后续活动缺少确认状态，已保留已领取进度 | A later campaign is missing confirmation status; progress from earlier claims was kept |
| `qoder_claim_partial_parse_failed` | 后续活动响应解析失败，已保留已领取进度 | Failed to parse a later campaign response; progress from earlier claims was kept |
| `qoder_claim_partial_request_failed` | 后续活动请求失败，已保留已领取进度 | A later campaign request failed; progress from earlier claims was kept |
| `qoder_claim_success` | 成功领取 {detail} Credits | Claimed {detail} Credits |
| `qoder_config_dir_create_failed` | 创建 Qoder CN 配置目录失败: {detail} | Failed to create Qoder CN config directory: {detail} |
| `qoder_cookie_unsupported` | Qoder CN 不支持 Cookie 凭据模式 | Qoder CN does not support cookie credentials |
| `qoder_ctx_claim_credits` | 领取 Qoder CN Credits | Claim Qoder CN Credits |
| `qoder_ctx_query_campaigns` | 查询 Qoder CN 活动 | Query Qoder CN campaigns |
| `qoder_ctx_refresh` | 刷新 Qoder 登录态 | Refresh Qoder sign-in state |
| `qoder_json_missing_token` | JSON 中缺少 token 字段 | JSON is missing the token field |
| `qoder_local_account_mismatch` | 本机当前登录的不是目标账号（本机 {detail}）。请先在 Qoder 客户端中切换到该账号，再执行采集。 | The account signed in on this machine is not the target account (local {detail}). Switch to that account in the Qoder client before capturing. |
| `qoder_local_account_unknown` | 无法识别本机 Qoder 当前登录账号，请确认客户端已登录后再试 | Cannot identify the currently signed-in Qoder account on this machine; make sure the client is signed in and try again |
| `qoder_local_auth_not_found` | 未找到 Qoder CN 本机登录态: {detail} | Qoder CN local sign-in state not found: {detail} |
| `qoder_missing_target_uid` | 缺少目标账号 UID，无法校验本机登录态 | Missing target account UID; cannot verify local sign-in state |
| `qoder_not_authorized_online` | 该账号尚未完成在线授权，请点击卡片上的「在线授权」完成一次登录以启用查额与签到 | This account has not completed online authorization. Click \"Online authorization\" on the card to sign in once and enable quota queries and check-in. |
| `qoder_poll_failed` | 轮询 Qoder 登录态失败: {detail} | Failed to poll Qoder sign-in state: {detail} |
| `qoder_poll_http` | Qoder 授权轮询返回 HTTP {detail} | Qoder authorization polling returned HTTP {detail} |
| `qoder_poll_url_build_failed` | 构造 Qoder 轮询 URL 失败: {detail} | Failed to build Qoder polling URL: {detail} |
| `qoder_refresh_business_error` | Qoder 刷新响应返回异常业务码：{detail} | Qoder refresh returned an unexpected business code: {detail} |
| `qoder_refresh_failed` | 刷新 Qoder 登录态失败: {detail} | Failed to refresh Qoder sign-in state: {detail} |
| `qoder_refresh_missing_token` | Qoder 刷新响应缺少 token | Qoder refresh response is missing token |
| `qoder_refresh_parse_failed` | 解析 Qoder 刷新响应失败: {detail} | Failed to parse Qoder refresh response: {detail} |
| `qoder_refresh_token_expired` | Qoder 刷新令牌已失效，请重新扫码/授权登录 | Qoder refresh token has expired; scan the QR code or authorize again |
| `qoder_returned_error` | Qoder 返回错误 | Qoder returned an error |
| `qoder_rsa_public_key_parse_failed` | 解析 Qoder RSA 公钥失败：{detail} | Failed to parse the Qoder RSA public key: {detail} |
| `qoder_rsa_wrap_failed` | RSA 包裹 AES 密钥失败：{detail} | Failed to wrap the AES key with RSA: {detail} |
| `qoder_snapshot_missing` | 该账号缺少本机 auth.v1.dat 快照，无法写入客户端会话 | This account is missing the local auth.v1.dat snapshot; cannot write the client session |
| `qoder_snapshot_missing_auth_dat` | 快照中缺少 auth.v1.dat | Snapshot is missing auth.v1.dat |
| `qoder_token_empty` | Qoder Token 不能为空 | Qoder token cannot be empty |
| `qoder_token_invalid_header` | Qoder Token 包含非法请求头字符 | Qoder token contains invalid header characters |

## quota

| Key | zh-CN | en |
|---|---|---|
| `quota_bucket_available` | 可用额度 | Available quota |
| `quota_bucket_available_credits` | 可用积分 | Available credits |
| `quota_bucket_quota` | 额度 | Quota |
| `quota_unit_credits` | 积分 | credits |

## safe

| Key | zh-CN | en |
|---|---|---|
| `safe_storage_credential_empty` | {detail} 凭据文件为空 | {detail} credential file is empty |
| `safe_storage_decrypt_failed` | {detail} 凭据解密失败（钥匙串密码不匹配） | {detail} credential decryption failed (keychain password mismatch) |
| `safe_storage_keychain_denied` | 未能从钥匙串读取「{detail}」，请在系统「钥匙串访问」中允许 Qwitch 访问该条目 | Could not read \"{detail}\" from the keychain. Allow Qwitch to access this item in Keychain Access. |
| `safe_storage_keychain_empty` | 钥匙串条目「{detail}」为空 | Keychain item \"{detail}\" is empty |
| `safe_storage_keychain_read_failed` | 调用 security 读取钥匙串失败: {detail} | Failed to read the keychain via security: {detail} |
| `safe_storage_keychain_timeout` | 读取钥匙串条目「{detail}」超时（系统授权弹窗未被确认），请在「钥匙串访问」中允许 Qwitch 访问该条目后重试 | Timed out reading keychain item \"{detail}\" (the system authorization prompt was not confirmed). Allow Qwitch to access this item in Keychain Access and try again. |
| `safe_storage_plaintext_empty` | {detail} 待加密内容为空 | {detail} content to encrypt is empty |
| `safe_storage_unsupported` | 当前平台不支持读取客户端 safeStorage 凭据（仅 macOS 可复现） | This platform does not support reading client safeStorage credentials (reproducible on macOS only). |

## scheduler

| Key | zh-CN | en |
|---|---|---|
| `scheduler_claim_done` | 串行领取完成：成功 / 跳过 / 异常 = {detail} | Serial claim complete: succeeded / skipped / failed = {detail} |
| `scheduler_cold_switch_claim_done` | 冷切领取完成：成功 / 跳过 / 异常 = {detail} | Cold-switch claim complete: succeeded / skipped / failed = {detail} |
| `scheduler_cold_switch_failed` | {detail} 冷切号失败，已跳过领取 | {detail}: cold switch failed; claim skipped |
| `scheduler_credential_read_failed` | 读取账号凭据失败: {detail} | Failed to read account credentials: {detail} |
| `scheduler_credential_read_failed_label` | {detail} 读取账号凭据失败 | {detail}: failed to read account credentials |
| `scheduler_initializing_queue` | 正在初始化批量队列… | Initializing batch queue… |
| `scheduler_note_breaker` | ，{detail} 个工具因风控熔断中止 | , {detail} tool(s) aborted by risk-control breaker |
| `scheduler_note_device_limit` | ，设备日额度限制跳过 {detail} 个账号 | , {detail} account(s) skipped due to device daily limit |
| `scheduler_note_switch_failed` | （{detail} 个账号冷切失败） | ({detail} account(s) failed cold switch) |
| `scheduler_operation_aborted` | {detail} 操作中止 | {detail} operation aborted |
| `scheduler_preparing_cold_switch` | 正在准备串行冷切领取… | Preparing serial cold-switch claims… |
| `scheduler_quota_refreshed` | 已刷新 {detail} 的最新额度 | Refreshed the latest quota for {detail} |
| `scheduler_refresh_done` | 额度刷新完成：成功 / 跳过 / 异常 = {detail} | Quota refresh complete: succeeded / skipped / failed = {detail} |
| `scheduler_refresh_persist_failed` | {detail} 刷新后的凭据落盘失败（后续操作仍将继续） | {detail}: failed to persist refreshed credentials (subsequent operations will continue) |
| `scheduler_restoring_desktop` | 正在切回原桌面端账号… | Switching the desktop client back to the original account… |
| `scheduler_skip_already_claimed` | {detail} 今日已领取，幂等校验自动跳过 | {detail} already claimed today; skipped by idempotency check |
| `scheduler_skip_device_limit` | {detail} 所属设备今天已完成签到（该活动按设备每日限领），已跳过 | {detail}: this device already checked in today (the campaign allows one claim per device per day); skipped |
| `scheduler_skip_inactive` | {detail} 状态非激活，已跳过签到 | {detail} is inactive; check-in skipped |
| `scheduler_skip_no_activity` | {detail} 当前无可用签到活动，已自动跳过 | {detail} has no available check-in campaign; skipped automatically |
| `scheduler_skip_no_adapter` | {detail} 适配器尚未注册 | {detail}: adapter is not registered |
| `scheduler_skip_no_snapshot` | {detail} 缺少本机快照，无法冷切领取，请先在账号卡片「补快照」或重新导入本机 | {detail} has no local snapshot, so cold-switch claim is unavailable; use \"Capture snapshot\" on the account card or re-import the local client first |
| `scheduler_skip_not_authorized` | {detail} 尚未完成在线授权，已自动跳过签到 | {detail} has not completed online authorization; check-in skipped automatically |
| `scheduler_skip_risk_breaker` | {detail} 所属工具已触发风控熔断，本批次自动跳过 | {detail}: this tool's risk-control breaker is open; skipped for this batch |
| `scheduler_skip_risk_breaker_cold_switch` | 同工具本批次已触发熔断，已自动跳过冷切领取 | This tool's breaker is open for this batch; cold-switch claim skipped automatically |
| `scheduler_skip_unknown_status` | {detail} 签到状态未知，为防重复请求已跳过 | {detail}: check-in status is unknown; skipped to avoid duplicate requests |
| `scheduler_switching_desktop` | 正在切换桌面端到 {detail}… | Switching the desktop client to {detail}… |
| `scheduler_switching_device_cooldown` | 切换设备身份，冷却中… | Switching device identity; cooling down… |

## settings

| Key | zh-CN | en |
|---|---|---|
| `settings_client_logged_out` | {detail} 客户端已登出，已清除本机使用中标记 | {detail} client logged out; cleared active-on-client markers |
| `settings_synced_from_client` | 已从本机活跃客户端同步 {detail} 的最新凭据 | Synced the latest credentials for {detail} from the active local client |

## single

| Key | zh-CN | en |
|---|---|---|
| `single_file_plugin_invalid` | 单文件插件无效、为符号链接或体积超过 256KB | The single-file plugin is invalid, is a symbolic link, or exceeds 256 KB |
| `single_json_declarative_only` | 单文件 JSON 仅支持 declarative 纯声明式插件；可执行插件请打包为 .zip 或目录导入 | A single JSON file only supports declarative plugins; package executable plugins as .zip or import a folder |

## storage

| Key | zh-CN | en |
|---|---|---|
| `storage_account_note_empty` | 账号备注不能为空 | The account note cannot be empty. |
| `storage_api_provider_id_prefix` | API 厂商 ID 必须以 api_ 开头: {detail} | API provider ID must start with api_: {detail} |
| `storage_credential_already_bound` | 该凭据对应的账号已绑定在列表中，请勿重复绑定 | The account for this credential is already bound in the list; do not bind it again |
| `storage_credential_decrypt_failed` | {detail} 凭据解密失败（主密钥不匹配或数据损坏），请检查密钥状态后重试 | {detail} credential decryption failed (master key mismatch or data corruption); check the key state and try again |
| `storage_credential_owner_mismatch` | 凭据归属不匹配：目标账号 {detail}。已拒绝绑定，请先在客户端切换到目标账号，或在对应账号卡片上操作。 | Credential owner mismatch: {detail}. Binding refused; switch the client to the target account first, or operate from the corresponding account card. |
| `storage_credential_tool_mismatch` | 凭据工具类型不匹配（期望 / 实际）：{detail} | Credential tool type mismatch (expected / actual): {detail} |
| `storage_crypto` | 凭据加解密失败：{detail} | Credential encryption failed: {detail} |
| `storage_key_fingerprint_conflict` | 当前主密钥可以解密既有凭据，但与本地指纹文件冲突：{detail}/key_id。已拒绝启动；若刚从备份重建数据库且确认主密钥正确，请清理该 key_id 文件后重试。 | The current master key can decrypt existing credentials but conflicts with the local fingerprint file: {detail}/key_id. Startup was refused; if the database was just rebuilt from a backup and the master key is confirmed correct, remove that key_id file and try again. |
| `storage_key_fingerprint_decrypt_mismatch` | key_id 指纹匹配但当前主密钥无法解密任何抽样账号凭据（指纹与数据不一致）。已拒绝启动，请检查 {detail}/key_id、{detail}/master.key 或系统钥匙串后恢复完整备份。 | The key_id fingerprint matches, but the current master key cannot decrypt any sampled account credentials (fingerprint and data disagree). Startup was refused; check {detail}/key_id, {detail}/master.key, or the system keychain and restore a complete backup. |
| `storage_key_fingerprint_replace_failed` | 替换密钥指纹文件失败：{detail} | Failed to replace the key fingerprint file: {detail} |
| `storage_key_fingerprint_write_failed` | 写入密钥指纹临时文件失败: {detail} | Failed to write the key fingerprint temp file: {detail} |
| `storage_master_key_mismatch` | 主密钥与本地密钥指纹 (key_id) 及数据库凭据均不匹配。已拒绝启动，请从系统钥匙串或 {detail}/master.key 备份恢复原密钥。 | The master key matches neither the local key fingerprint (key_id) nor the database credentials. Startup was refused; restore the original key from the system keychain or the {detail}/master.key backup. |
| `storage_master_key_no_fingerprint` | 主密钥无法解密既有账号凭据且缺少密钥指纹记录。已拒绝启动，请恢复原系统钥匙串条目或 {detail}/master.key 备份。 | The master key cannot decrypt existing account credentials and no key fingerprint record exists. Startup was refused; restore the original system keychain entry or the {detail}/master.key backup. |
| `storage_migration_backup_copy_failed` | 迁移前备份数据库失败：{detail} | Failed to back up the database before migration: {detail} |
| `storage_migration_backup_db_failed` | 创建迁移备份库失败：{detail} | Failed to create the migration backup database: {detail} |
| `storage_migration_backup_file_failed` | 创建迁移备份文件失败：{detail} | Failed to create the migration backup file: {detail} |
| `storage_migration_backup_init_failed` | 迁移前备份初始化失败：{detail} | Failed to initialize the pre-migration backup: {detail} |
| `storage_not_found` | 记录不存在：{detail} | Record not found: {detail} |
| `storage_schema_too_new` | 数据库由更高版本的 Qwitch 创建（schema v{detail}）。已保留全部数据文件且未做任何修改，请升级应用后再打开。 | Database was created by a newer Qwitch (schema v{detail}). All data files were preserved untouched; upgrade the app before opening it. |
| `storage_serde` | 数据格式解析失败：{detail} | Failed to parse stored data: {detail} |
| `storage_sqlite` | 数据库操作失败：{detail} | Database operation failed: {detail} |
| `storage_unknown_account` | 未知账号 | Unknown account |

## switch

| Key | zh-CN | en |
|---|---|---|
| `switch_active_flag_save_failed` | 切号已生效但本地活跃状态落盘失败：{detail} | The switch took effect but persisting the local active state failed: {detail} |
| `switch_active_state_persist_failed` | 切号已生效，但本地活跃状态记录失败：{detail}；不影响使用，可刷新界面重试 | The switch took effect, but the local active state could not be saved: {detail}. This does not affect usage; refresh the UI and retry. |
| `switch_alive_timeout` | 客户端启动后 12 秒内未确认存活：{detail}；若仍无法启动请手动检查或重启系统 | The client did not become alive within 12 seconds: {detail}. Check or restart it manually if it still fails. |
| `switch_backup_failed_restarted` | 备份客户端会话失败（已尝试重新拉起原客户端）: {detail} | Failed to back up the client session (attempted to relaunch the original client): {detail} |
| `switch_backup_failed_unchanged` | 备份客户端会话失败（客户端未做任何改动）: {detail} | Failed to back up the client session (the client was left unchanged): {detail} |
| `switch_batch_busy` | 已有批量查额或签到任务正在进行，请等待完成后再试 | A batch quota or check-in task is already running; wait for it to finish and retry. |
| `switch_client_not_found` | 未检测到 {detail} 客户端安装路径，请在设置中配置自定义路径后再切换 | Client installation path for {detail} was not found; configure a custom path in Settings before switching |
| `switch_codearts_reclaim_lookup_failed` | 码道切号回吸：查找被切走账号失败：{detail}；下次切回该账号可能需要重新登录 | CodeArts switch reclaim: failed to look up the outgoing account: {detail}; switching back to this account may require signing in again |
| `switch_codearts_reclaim_read_failed` | 码道切号回吸：读取被切走账号凭据失败：{detail}；下次切回该账号可能需要重新登录 | CodeArts switch reclaim: failed to read the outgoing account's credentials: {detail}; switching back to this account may require signing in again |
| `switch_codearts_reclaim_snapshot_failed` | 码道切号前回吸本机会话失败（快照读取）：{detail}；若该账号 refreshToken 已被客户端轮换，下次切回可能需要重新登录 | CodeArts pre-switch reclaim failed (snapshot read): {detail}; if the client already rotated this account's refreshToken, switching back may require signing in again |
| `switch_codearts_reclaim_writeback_failed` | 码道切号回吸：最新本机会话写回账号库失败：{detail}；下次切回该账号可能需要重新登录 | CodeArts switch reclaim: failed to write the latest local session back to the account store: {detail}; switching back to this account may require signing in again |
| `switch_done` | 已将本机客户端切换至 {detail} | Switched the local client to {detail} |
| `switch_failed` | {detail} 切号失败 | {detail}: account switch failed |
| `switch_in_progress` | 切号进行中，请等待当前切换完成后再试 | An account switch is already running; wait for it to finish and retry. |
| `switch_launch_failed` | 拉起客户端失败：{detail} | Failed to launch the client: {detail} |
| `switch_liveness_unconfirmed` | 已写入目标账号会话并拉起客户端，但未确认到客户端主进程存活；若客户端未正常打开请手动启动 | The target account session was written and the client was launched, but the client main process could not be confirmed alive; start it manually if it did not open |
| `switch_relaunch_failed` | 重新拉起客户端失败：{detail} | Failed to relaunch the client: {detail} |
| `switch_relaunch_ok` | 已尝试重新拉起客户端 | Tried to relaunch the client. |
| `switch_restore_failed` | 原会话恢复失败（{detail}），请手动重新登录客户端 | Failed to restore the original session ({detail}). Sign in to the client manually. |
| `switch_restore_ok` | 已恢复原会话 | The original session was restored. |
| `switch_rollback_rt_bind_failed` | 写盘失败已回滚磁盘会话，且预刷新得到的新 RT 落库失败（账号可能需要重新登录）：{detail} | Disk write failed and the disk session was rolled back, and saving the new RT from the pre-refresh also failed (the account may require signing in again): {detail} |
| `switch_rollback_rt_saved` | 写盘失败已回滚磁盘会话；预刷新得到的新 RT 已落库，避免账号因旧 RT 失效而永久不可用 | Disk write failed and the disk session was rolled back; the new RT from the pre-refresh was saved so the account does not become permanently unusable when the old RT expires |
| `switch_rt_persist_failed` | 预刷新 token 已写入磁盘但写回账号库失败：{detail}；库内凭据将滞后于磁盘，下次保活会重新回吸 | The pre-refreshed token was written to disk but failed to save back to the account store: {detail}; stored credentials will lag behind disk and the next keep-alive will reclaim them |
| `switch_session_aux_restore_failed` | 恢复附属日志失败：{detail} | Failed to restore the auxiliary log: {detail} |
| `switch_session_backup_failed` | 备份会话文件失败：{detail}，已中止切号 | Failed to back up the session file: {detail}. Account switch aborted. |
| `switch_session_cleanup_failed` | 清理新增会话文件失败：{detail} | Failed to clean up the newly created session file: {detail} |
| `switch_session_copy_failed` | 复制会话备份失败：{detail}，已中止切号 | Failed to copy the session backup: {detail}. Account switch aborted. |
| `switch_session_dir_failed` | 创建会话目录失败：{detail} | Failed to create the session directory: {detail} |
| `switch_session_open_failed` | 打开会话文件失败：{detail}，已中止切号 | Failed to open the session file: {detail}. Account switch aborted. |
| `switch_session_primary_restore_failed` | 主库恢复失败，已保留附属日志 {detail} 以防数据库损坏 | Failed to restore the primary database; kept the sidecar log {detail} to prevent database corruption |
| `switch_session_read_backup_failed` | 读取临时备份失败：{detail} | Failed to read the temporary backup: {detail} |
| `switch_session_replace_failed` | 替换会话文件失败: {detail}（若客户端仍在运行，请先完全退出后重试） | Failed to replace session file: {detail} (if the client is still running, quit it completely and try again) |
| `switch_session_restore_failed` | 恢复会话文件失败：{detail} | Failed to restore the session file: {detail} |
| `switch_session_temp_dir_failed` | 创建会话备份临时目录失败：{detail} | Failed to create the temporary session backup directory: {detail} |
| `switch_session_temp_file_failed` | 创建临时备份文件失败：{detail} | Failed to create the temporary backup file: {detail} |
| `switch_session_temp_session_file_failed` | 创建临时会话文件失败：{detail} | Failed to create the temporary session file: {detail} |
| `switch_session_write_failed` | 写入临时会话文件失败：{detail} | Failed to write the temporary session file: {detail} |
| `switch_trae_reclaim_lookup_failed` | Trae 切号回吸：查找在登账号失败：{detail}；下次切回该账号可能需要重新登录 | Trae switch reclaim: failed to look up the active account: {detail}; switching back to this account may require signing in again |
| `switch_trae_reclaim_read_failed` | Trae 切号回吸：读取在登账号凭据失败：{detail}；下次切回该账号可能需要重新登录 | Trae switch reclaim: failed to read the active account's credentials: {detail}; switching back to this account may require signing in again |
| `switch_trae_reclaim_snapshot_failed` | Trae 切号前回吸本机会话失败（快照读取）：{detail}；若该账号 refreshToken 已被客户端轮换，下次切回可能需要重新登录 | Trae pre-switch reclaim failed (snapshot read): {detail}; if the client already rotated this account's refreshToken, switching back may require signing in again |
| `switch_trae_reclaim_target_writeback_failed` | Trae 切号回吸：目标账号最新本机会话写回账号库失败：{detail}；库内凭据保持原值 | Trae switch reclaim: failed to write the target account's latest local session back to the account store: {detail}; stored credentials remain unchanged |
| `switch_trae_reclaim_writeback_failed` | Trae 切号回吸：最新本机会话写回账号库失败：{detail}；下次切回该账号可能需要重新登录 | Trae switch reclaim: failed to write the latest local session back to the account store: {detail}; switching back to this account may require signing in again |
| `switch_unsupported` | 适配器 {detail} 不支持桌面端切号 | Adapter {detail} does not support desktop account switching. |
| `switch_write_session_failed` | 写入新会话失败：{detail} | Failed to write the new session: {detail} |

## target

| Key | zh-CN | en |
|---|---|---|
| `target_path_escape` | 目标路径越界：{detail} | The target path escapes its allowed root: {detail} |

## tool

| Key | zh-CN | en |
|---|---|---|
| `tool_id_mismatch` | 适配器返回的工具标识不匹配（{detail}） | The adapter returned a mismatched tool id ({detail}) |
| `tool_isolated_launch_unsupported` | 工具 {detail} 不支持多开隔离启动 | Tool {detail} does not support isolated side-by-side launch |
| `tool_local_import_unsupported` | 适配器 {detail} 不支持本机导入 | Adapter {detail} does not support local import |
| `tool_quota_query_unsupported` | 适配器 {detail} 不支持额度查询 | Adapter {detail} does not support quota queries |
| `tool_session_snapshot_unsupported` | 工具 {detail} 暂不支持采集本机会话快照 | Tool {detail} does not support capturing a local session snapshot yet |
| `tool_token_import_unsupported` | 适配器 {detail} 不支持凭据粘贴导入 | Adapter {detail} does not support credential paste import |
| `tool_unknown` | 未知工具适配器：{detail} | Unknown tool adapter: {detail} |

## trae

| Key | zh-CN | en |
|---|---|---|
| `trae_auth_callback_missing_token` | Trae 授权回调缺少有效 Token，请重试 | The Trae authorization callback is missing a valid token; try again |
| `trae_auth_failed` | Trae 授权失败: {detail} | Trae authorization failed: {detail} |
| `trae_auth_url_build_failed` | 构造 Trae 授权地址失败: {detail} | Failed to build the Trae authorization URL: {detail} |
| `trae_checkin_status_query_failed` | 查询签到状态失败 | Failed to query check-in status |
| `trae_client_not_logged_in` | Trae 客户端当前未登录（未找到有效账号凭证，请先在客户端登录） | The Trae client is not signed in (no valid account credential found; sign in to the client first) |
| `trae_cn_auth_expired` | Trae CN 登录态已失效 ({detail}) | Trae CN sign-in state expired ({detail}) |
| `trae_cn_checkin_status_parse_failed` | 解析 Trae CN 签到状态失败: {detail} | Failed to parse Trae CN check-in status: {detail} |
| `trae_cn_checkin_status_request_failed` | 查询 Trae CN 签到状态失败: {detail} | Failed to query Trae CN check-in status: {detail} |
| `trae_cn_claim_error` | Trae CN 签到返回异常 ({detail}) | Trae CN check-in returned an error ({detail}) |
| `trae_cn_claim_failed` | 签到未成功 | Check-in did not succeed |
| `trae_cn_claim_missing_status_code` | Trae CN 签到响应缺少状态码，请刷新核实 | The Trae CN check-in response is missing a status code; refresh to verify |
| `trae_cn_claim_parse_failed` | 解析 Trae CN 签到响应失败: {detail} | Failed to parse the Trae CN check-in response: {detail} |
| `trae_cn_claim_request_failed` | Trae CN 每日签到失败: {detail} | Trae CN daily check-in failed: {detail} |
| `trae_cn_claim_status_unknown` | Trae CN 签到状态未知，为避免重复请求已中止领取 | Trae CN check-in status is unknown; the claim was aborted to avoid duplicate requests |
| `trae_cn_claim_success` | 成功领取 {detail} Credits | Claimed {detail} credits |
| `trae_cn_ctx_checkin_status` | 查询 Trae CN 签到状态 | Query Trae CN check-in status |
| `trae_cn_ctx_claim` | Trae CN 每日签到 | Trae CN daily check-in |
| `trae_cn_device_daily_limit` | 本机今日已使用 Trae CN 签到额度；当前账号未领取积分 | This machine has already used today's Trae CN check-in allowance; the current account did not receive credits |
| `trae_cn_device_id_missing` | 未检测到本机 Trae CN 设备标识，无法签到；请先在本机登录一次 Trae CN 客户端后重试 | No local Trae CN device ID was detected, so check-in is unavailable; sign in to the Trae CN client on this machine once and try again |
| `trae_config_dir_create_failed` | 创建 Trae 配置目录失败: {detail} | Failed to create the Trae config directory: {detail} |
| `trae_cookie_switch_unsupported` | Trae 不支持 Cookie 会话切换 | Trae does not support switching accounts with a cookie session |
| `trae_ctx_exchange_token` | 交换 Trae 授权令牌 | Exchange Trae authorization token |
| `trae_ctx_quota` | 查询 Trae 额度 | Query Trae quota |
| `trae_ctx_refresh` | 刷新 Trae 登录态 | Refresh Trae sign-in state |
| `trae_exchange_parse_failed` | 解析 Trae 授权响应失败: {detail} | Failed to parse the Trae authorization response: {detail} |
| `trae_exchange_token_error` | Trae 授权换取令牌失败: {detail} | Trae authorization token exchange failed: {detail} |
| `trae_exchange_token_failed` | 交换 Trae 授权令牌失败: {detail} | Failed to exchange the Trae authorization token: {detail} |
| `trae_exchange_token_rejected` | Trae 授权换取令牌失败 ({detail}) | Trae authorization token exchange failed ({detail}) |
| `trae_existing_storage_parse_failed` | 解析现有 Trae storage.json 失败，已中止切号以保护原配置: {detail} | Failed to parse the existing Trae storage.json; account switching was aborted to protect the original config: {detail} |
| `trae_existing_storage_read_failed` | 读取现有 Trae storage.json 失败，已中止切号以保护原配置: {detail} | Failed to read the existing Trae storage.json; account switching was aborted to protect the original config: {detail} |
| `trae_existing_storage_root_not_object` | 现有 Trae storage.json 根节点不是 JSON 对象，已中止切号 | The existing Trae storage.json root is not a JSON object; account switching was aborted |
| `trae_intl_claim_unsupported` | Trae 国际版不支持每日签到领取 | Trae International does not support daily check-in claims |
| `trae_json_invalid` | JSON 格式无效: {detail} | Invalid JSON: {detail} |
| `trae_json_missing_token` | JSON 中缺少 token 字段 | The JSON is missing the token field |
| `trae_local_session_no_online_token` | 本地加密会话未能提取在线 Token，请点击「在线授权」以开启查额与签到 | Could not extract an online token from the local encrypted session; click \"Online authorization\" to enable quota checks and check-in |
| `trae_missing_claim_token` | 缺少可用于签到的 Trae Token | No Trae token is available for check-in |
| `trae_missing_online_token` | 缺少可用于查额的在线 Token，请点击「在线授权」以开启查额与签到 | No online token is available for quota checks; click \"Online authorization\" to enable quota checks and check-in |
| `trae_quota_business_code` | Trae 额度接口返回异常业务码 {detail} | The Trae quota endpoint returned an unexpected business code {detail} |
| `trae_quota_no_usage_data` | Trae 额度响应中未包含有效用量数据 | The Trae quota response contains no valid usage data |
| `trae_quota_parse_failed` | 解析 Trae 额度响应失败: {detail} | Failed to parse the Trae quota response: {detail} |
| `trae_quota_request_failed` | 查询 Trae 额度失败: {detail} | Failed to query Trae quota: {detail} |
| `trae_refresh_failed` | 刷新 Trae 登录态失败: {detail} | Failed to refresh the Trae sign-in state: {detail} |
| `trae_refresh_http_failed` | 刷新 Trae 登录态失败 (HTTP {detail}) | Failed to refresh the Trae sign-in state (HTTP {detail}) |
| `trae_refresh_missing_token` | Trae 刷新响应缺少 Token | The Trae refresh response is missing the token |
| `trae_refresh_parse_failed` | 解析 Trae 刷新响应失败: {detail} | Failed to parse the Trae refresh response: {detail} |
| `trae_refresh_token_expired` | Trae 刷新令牌已失效，请重新登录 ({detail}) | The Trae refresh token is no longer valid; sign in again ({detail}) |
| `trae_refresh_token_invalid` | Trae 刷新令牌已失效: {detail} | The Trae refresh token is no longer valid: {detail} |
| `trae_returned_error` | Trae 返回错误 | Trae returned an error |
| `trae_session_file_not_found` | 未找到 Trae 会话文件: {detail} | Trae session file not found: {detail} |
| `trae_snapshot_decode_failed` | 快照解码失败: {detail} | Failed to decode the snapshot: {detail} |
| `trae_snapshot_deserialize_failed` | 快照反序列化失败: {detail} | Failed to deserialize the snapshot: {detail} |
| `trae_snapshot_missing_auth_entry` | 快照中缺少 Trae 认证条目 | The snapshot is missing the Trae auth entry |
| `trae_storage_parse_failed` | 解析 Trae storage.json 失败: {detail} | Failed to parse Trae storage.json: {detail} |
| `trae_storage_read_failed` | 读取 Trae storage.json 失败: {detail} | Failed to read Trae storage.json: {detail} |
| `trae_storage_root_not_object` | storage.json 根节点不是 JSON 对象 | The storage.json root is not a JSON object |
| `trae_token_empty` | 输入 Token 不能为空 | The token cannot be empty |
| `trae_token_expired` | Trae Token 已过期，请重新登录或导入 | The Trae token has expired; sign in again or import it again |
| `trae_token_invalid_chars` | Trae Token 包含非法字符 | The Trae token contains invalid characters |
| `trae_token_missing_exp` | Token 缺少有效期（exp），无法写入 Trae 登录态；请重新授权或粘贴完整 JWT | The token has no expiry (exp), so the Trae sign-in state cannot be written; authorize again or paste the full JWT |
| `trae_vscdb_clear_old_auth_failed` | 清理 Trae state.vscdb 旧登录态失败: {detail} | Failed to clear the old Trae state.vscdb sign-in state: {detail} |
| `trae_vscdb_open_failed` | 打开 Trae state.vscdb 失败: {detail} | Failed to open Trae state.vscdb: {detail} |
| `trae_vscdb_tx_begin_failed` | 开启 Trae state.vscdb 事务失败: {detail} | Failed to begin the Trae state.vscdb transaction: {detail} |
| `trae_vscdb_tx_commit_failed` | 提交 Trae state.vscdb 事务失败: {detail} | Failed to commit the Trae state.vscdb transaction: {detail} |
| `trae_vscdb_write_auth_failed` | 写入 Trae state.vscdb 登录态失败: {detail} | Failed to write the Trae state.vscdb sign-in state: {detail} |

## trust

| Key | zh-CN | en |
|---|---|---|
| `trust_dialog_failed` | 信任确认对话框执行失败：{detail} | The trust confirmation dialog failed: {detail} |
| `trust_dialog_schedule_failed` | 调度信任确认对话框失败：{detail} | Failed to schedule the trust confirmation dialog: {detail} |

## trusted

| Key | zh-CN | en |
|---|---|---|
| `trusted_install_dir_unknown` | 无法确定受信任的安装目录，已拒绝启动客户端 | Could not determine the trusted install directory; client launch refused |

## update

| Key | zh-CN | en |
|---|---|---|
| `update_already_downloading` | 更新包正在下载中，请勿重复点击 | An update download is already in progress |
| `update_asset_mismatch` | 已中止：目标安装包与最新版本资产不一致（{detail}） | Aborted: the target asset does not match the latest release asset ({detail}) |
| `update_asset_name_invalid` | 更新资产名称非法 | The update asset name is invalid |
| `update_asset_not_installer` | 更新资产不是 Windows 安装程序 | The update asset is not a Windows installer |
| `update_asset_url_mismatch` | 已中止：目标下载地址与最新版本资产地址不一致 | Aborted: the target download URL does not match the latest release asset |
| `update_asset_url_missing` | 最新版本缺少安装包下载地址 | The latest release has no installer download URL. |
| `update_auto_install_unsupported` | 当前平台不支持应用内自动安装，请改为手动下载安装包 | In-app automatic install is not supported on this platform; download the installer manually |
| `update_check_failed` | 检查更新失败：{detail} | Update check failed: {detail} |
| `update_check_http` | 检查更新失败：GitHub 返回 HTTP {detail} | Failed to check for updates: GitHub returned HTTP {detail} |
| `update_checksum_download_failed` | 下载校验文件失败：{detail} | Failed to download the checksum file: {detail} |
| `update_checksum_download_http` | 下载校验文件失败：HTTP {detail} | Failed to download the checksum file: HTTP {detail} |
| `update_checksum_missing` | 已中止：最新版本提供校验和文件，但本次请求未提供 | Aborted: the latest release provides a checksum file, but this request did not |
| `update_checksum_not_utf8` | 校验文件编码不是 UTF-8：{detail} | The checksum file is not valid UTF-8: {detail} |
| `update_checksum_read_failed` | 读取校验文件失败：{detail} | Failed to read the checksum file: {detail} |
| `update_checksum_record_missing` | 校验文件中缺少该安装包记录，已中止自动安装 | The checksum file has no record for this installer; auto-install was aborted. |
| `update_checksum_too_large` | 校验文件超过 256 KiB 上限，已中止自动安装 | The checksum file exceeds the 256 KiB limit; automatic install aborted |
| `update_checksum_unexpected` | 已中止：最新版本未提供校验和文件，但本次请求声明了该文件 | Aborted: the latest release has no checksum file, but this request declared one |
| `update_checksum_url_mismatch` | 已中止：校验和文件地址与最新版本不一致 | Aborted: the checksum file URL does not match the latest release |
| `update_downgrade_blocked` | 已中止：目标版本 {detail} 不高于当前版本（禁止降级或同版本重装） | Aborted: target version {detail} is not newer than the current version (downgrade or reinstall is blocked) |
| `update_download_http` | 下载安装包失败：HTTP {detail} | Failed to download the installer: HTTP {detail} |
| `update_download_page_unsupported` | 当前平台不支持打开下载页 | Opening the download page is not supported on this platform |
| `update_elevated_launch_failed` | 启动提权安装程序失败：{detail} | Failed to start the elevated installer: {detail} |
| `update_fallback_check_failed` | 备用检查失败：{detail} | Fallback update check failed: {detail} |
| `update_fallback_missing_location` | 备用检查失败：GitHub 返回 HTTP {detail} 且缺少跳转地址 | Fallback check failed: GitHub returned HTTP {detail} without a redirect location |
| `update_fallback_redirect_blocked` | 备用检查失败：版本跳转地址不在 GitHub Release 白名单内 | Fallback check failed: the version redirect URL is not on the GitHub Release allowlist |
| `update_fallback_tag_unparsed` | 备用检查失败：无法从跳转地址解析版本标签 | Fallback check failed: could not parse a version tag from the redirect URL |
| `update_hint_macos` | 当前 macOS 包未签名或未公证，无法安全自替换。请下载对应架构的 DMG，退出 Qwitch 后将应用拖入 /Applications 覆盖，并执行 xattr -cr /Applications/Qwitch.app。 | This macOS build is not signed or notarized for self-replacement. Download the DMG for your architecture, quit Qwitch, drag the app to /Applications, then run xattr -cr /Applications/Qwitch.app. |
| `update_hint_manual` | 请前往 Release 页面手动下载对应平台的安装包。 | Download the installer for your platform from the Release page. |
| `update_hint_windows` | 将下载官方安装包并启动安装程序，Qwitch 会退出以便覆盖安装。若出现 SmartScreen 提示，请选择「更多信息 → 仍要运行」。 | Downloads and launches the official installer, then quits Qwitch to overwrite. If SmartScreen appears, choose More info → Run anyway. |
| `update_http_client_init` | 初始化网络客户端失败：{detail} | Failed to initialize the HTTP client: {detail} |
| `update_installer_download_failed` | 下载安装包失败：{detail} | Failed to download the installer: {detail} |
| `update_installer_launch_failed` | 启动安装程序失败：{detail} | Failed to start the installer: {detail} |
| `update_installer_read_failed` | 读取安装包失败：{detail} | Failed to read the installer: {detail} |
| `update_latest_unconfirmed` | 无法确认最新版本，已中止自动安装：{detail} | Could not confirm the latest version; auto-install was aborted: {detail} |
| `update_no_asset_for_platform` | 最新版本 {detail} 没有适用于本平台的安装包 | The latest version {detail} has no installer for this platform |
| `update_open_download_page_failed` | 打开下载页失败：{detail} | Failed to open the download page: {detail} |
| `update_redirect_limit` | 更新下载重定向次数过多 | Too many redirects while downloading the update |
| `update_release_parse_failed` | 解析版本信息失败：{detail} | Failed to parse release metadata: {detail} |
| `update_repo_not_github` | 更新地址必须是官方 github.com 仓库地址 | The update URL must point to the official github.com repository |
| `update_repo_not_official` | 更新地址不属于官方 Qwitch 仓库 | The update URL is not the official Qwitch repository |
| `update_sha256_mismatch` | 安装包 SHA256 校验失败，已中止自动安装 | Installer SHA256 verification failed; automatic install aborted |
| `update_sha256sums_missing` | 发布资产缺少 SHA256SUMS.txt，已中止自动安装 | The release has no SHA256SUMS.txt; auto-install was aborted. |
| `update_size_abnormal` | 安装包体积异常，已中止下载 | Abnormal installer size; download aborted |
| `update_temp_write_failed` | 写入临时安装包失败：{detail} | Failed to write the temporary installer: {detail} |
| `update_url_invalid` | 更新地址无效：{detail} | Invalid update URL: {detail} |
| `update_url_missing_host` | 更新地址缺少主机名 | The update URL is missing a host name. |
| `update_url_not_allowed` | 更新地址不在 GitHub Release CDN 白名单内 | The update URL is not on the GitHub Release CDN allowlist |
| `update_url_not_https` | 更新地址必须使用 HTTPS | The update URL must use HTTPS |
| `update_version_current_invalid` | 当前版本号无效：{detail} | Invalid current version: {detail} |
| `update_version_latest_invalid` | 最新版本号无效：{detail} | Invalid latest version: {detail} |

## usage

| Key | zh-CN | en |
|---|---|---|
| `usage_pricing_model_empty` | 模型标识为空，无法删除参考单价 | Model id is empty; cannot delete reference pricing |
| `usage_purge_bad_range` | 清理时间范围无效：{detail} | Invalid purge date range: {detail} |
| `usage_task_failed` | 用量统计查询失败：{detail} | Usage query failed: {detail} |

## wiring

| Key | zh-CN | en |
|---|---|---|
| `wiring_pre_op_read_failed` | 读取操作前配置失败：{detail} | Failed to read existing config before wiring: {detail} |
| `wiring_symlink_forbidden` | 拒绝还原符号链接配置路径：{detail} | Refusing to restore a symlinked config path: {detail} |

## workbuddy

| Key | zh-CN | en |
|---|---|---|
| `workbuddy_access_denied` | WorkBuddy 拒绝访问 ({detail}) | WorkBuddy access denied ({detail}) |
| `workbuddy_account_query_url_build_failed` | 构造 WorkBuddy 账号查询 URL 失败: {detail} | Failed to build WorkBuddy account query URL: {detail} |
| `workbuddy_auth_expired` | WorkBuddy 客户端当前已退出登录，请先在客户端重新登录 | WorkBuddy client is signed out. Please sign in again in WorkBuddy |
| `workbuddy_auth_expired_code` | WorkBuddy 登录态已失效 ({detail}) | WorkBuddy sign-in state expired ({detail}) |
| `workbuddy_auth_expired_msg` | WorkBuddy 登录态已失效: {detail} | WorkBuddy sign-in state expired: {detail} |
| `workbuddy_auth_status_http` | WorkBuddy 授权状态接口返回 HTTP {detail} | WorkBuddy authorization status API returned HTTP {detail} |
| `workbuddy_auth_status_missing_state` | WorkBuddy 授权状态缺少 state | WorkBuddy authorization status is missing state |
| `workbuddy_auth_status_parse_failed` | 解析 WorkBuddy 授权状态失败: {detail} | Failed to parse WorkBuddy authorization status: {detail} |
| `workbuddy_auth_status_request_failed` | 请求 WorkBuddy 授权状态失败: {detail} | Failed to request WorkBuddy authorization status: {detail} |
| `workbuddy_bucket_checkin_streak` | 签到累计 (连签 {detail} 天) | Check-in total ({detail}-day streak) |
| `workbuddy_bucket_checkin_total` | 签到累计积分 | Total check-in credits |
| `workbuddy_checkin_blocked` | WorkBuddy 签到被安全风控拦截（{detail}），请稍后再试 | WorkBuddy check-in was blocked by security risk control ({detail}); try again later |
| `workbuddy_checkin_event_ended` | WorkBuddy 签到活动已结束（{detail}） | The WorkBuddy check-in campaign has ended ({detail}) |
| `workbuddy_checkin_not_eligible` | WorkBuddy 当前账号暂不符合签到资格（{detail}） | This WorkBuddy account is not eligible for check-in ({detail}) |
| `workbuddy_checkin_response_parse_failed` | 解析 WorkBuddy 签到响应失败: {detail} | Failed to parse WorkBuddy check-in response: {detail} |
| `workbuddy_checkin_status_error` | 查询 WorkBuddy 签到状态异常 ({detail}) | Unexpected WorkBuddy check-in status response ({detail}) |
| `workbuddy_checkin_status_query_failed` | 查询签到状态失败 | Failed to query check-in status |
| `workbuddy_checkin_status_request_failed` | 查询 WorkBuddy 签到状态失败: {detail} | Failed to query WorkBuddy check-in status: {detail} |
| `workbuddy_claim_error` | WorkBuddy 每日签到返回异常 ({detail}) | WorkBuddy daily check-in returned an error ({detail}) |
| `workbuddy_claim_failed` | 签到未成功 | Check-in did not succeed |
| `workbuddy_claim_missing_result` | WorkBuddy 每日签到响应缺少有效结果字段，请刷新核实状态 | WorkBuddy daily check-in response is missing a valid result field; refresh to verify |
| `workbuddy_claim_request_failed` | WorkBuddy 每日签到请求失败: {detail} | WorkBuddy daily check-in request failed: {detail} |
| `workbuddy_claim_response_read_failed` | 读取 WorkBuddy 签到响应失败: {detail} | Failed to read WorkBuddy check-in response: {detail} |
| `workbuddy_claim_status_unknown` | WorkBuddy 签到状态未知，为避免重复请求已中止领取 | WorkBuddy check-in status is unknown; claim aborted to avoid duplicate requests |
| `workbuddy_claim_success` | 成功领取 {detail} 积分 | Claimed {detail} credits |
| `workbuddy_client_not_found_for_decrypt` | 未找到本机 WorkBuddy 客户端，无法解密 sym-v1 凭据 | Local WorkBuddy client not found; cannot decrypt sym-v1 credentials |
| `workbuddy_config_dir_create_failed` | 创建 WorkBuddy 配置目录失败: {detail} | Failed to create WorkBuddy config directory: {detail} |
| `workbuddy_cookie_unsupported` | WorkBuddy 不支持 Cookie 凭据模式 | WorkBuddy does not support cookie credentials |
| `workbuddy_credential_format_unsupported` | 不支持的 WorkBuddy 凭据格式 | Unsupported WorkBuddy credential format |
| `workbuddy_credential_invalid_json` | WorkBuddy 凭据不是合法 JSON: {detail} | WorkBuddy credential is not valid JSON: {detail} |
| `workbuddy_credential_read_failed` | 读取 WorkBuddy 凭据文件失败: {detail} | Failed to read WorkBuddy credential file: {detail} |
| `workbuddy_ctx_daily_checkin` | WorkBuddy 每日签到 | WorkBuddy daily check-in |
| `workbuddy_ctx_query_status` | 查询 WorkBuddy 状态 | Query WorkBuddy status |
| `workbuddy_ctx_quota_summary` | 查询 WorkBuddy 额度汇总 | Query WorkBuddy quota summary |
| `workbuddy_ctx_refresh` | 刷新 WorkBuddy 登录态 | Refresh WorkBuddy sign-in state |
| `workbuddy_decrypt_failed` | WorkBuddy 加密凭据解密失败 ({detail}) | Failed to decrypt WorkBuddy encrypted credentials ({detail}) |
| `workbuddy_decrypt_helper_invalid_output` | WorkBuddy 解密助手返回无效输出 | WorkBuddy decrypt helper returned invalid output |
| `workbuddy_decrypt_helper_timeout` | WorkBuddy 解密助手执行超时 | WorkBuddy decrypt helper timed out |
| `workbuddy_decrypt_helper_wait_failed` | 等待 WorkBuddy 解密助手失败: {detail} | Failed while waiting for the WorkBuddy decrypt helper: {detail} |
| `workbuddy_encrypted_credential_needs_runtime` | 加密凭据需要本机 WorkBuddy 运行时解密 | Encrypted credentials require the local WorkBuddy runtime to decrypt |
| `workbuddy_endpoint_not_allowed` | WorkBuddy 端点不在受信任的官方 HTTPS 白名单内 | WorkBuddy endpoint is not in the trusted official HTTPS allowlist |
| `workbuddy_endpoint_not_standard_https` | WorkBuddy 端点必须为无路径与查询参数的标准 HTTPS 地址 | WorkBuddy endpoint must be a standard HTTPS address without path or query parameters |
| `workbuddy_endpoint_url_invalid` | WorkBuddy 端点 URL 格式无效 | Invalid WorkBuddy endpoint URL format |
| `workbuddy_input_empty` | 输入凭据不能为空 | Credential input cannot be empty |
| `workbuddy_json_invalid` | WorkBuddy JSON 格式无效: {detail} | Invalid WorkBuddy JSON: {detail} |
| `workbuddy_json_missing_token` | JSON 中缺少 token/accessToken 字段 | JSON is missing the token/accessToken field |
| `workbuddy_local_credential_not_found` | 未找到 WorkBuddy 本机登录凭据: {detail} | WorkBuddy local sign-in credential not found: {detail} |
| `workbuddy_oauth_account_ambiguous` | WorkBuddy 授权完成但无法唯一确认账号身份（接口未返回或存在多个账号），请重试或改用本机导入 | WorkBuddy authorization completed but the account identity could not be uniquely confirmed (the API returned nothing or multiple accounts); try again or use local import |
| `workbuddy_oauth_missing_uid` | WorkBuddy 授权成功但未获取到账号 UID | WorkBuddy authorization succeeded but no account UID was returned |
| `workbuddy_refresh_failed` | 刷新 WorkBuddy 登录态失败: {detail} | Failed to refresh WorkBuddy sign-in state: {detail} |
| `workbuddy_refresh_failed_msg` | 刷新 WorkBuddy 登录态失败: {detail} | Failed to refresh WorkBuddy sign-in state: {detail} |
| `workbuddy_refresh_missing_access_token` | WorkBuddy 刷新响应缺少 accessToken | WorkBuddy refresh response is missing accessToken |
| `workbuddy_refresh_parse_failed` | 解析 WorkBuddy 刷新响应失败: {detail} | Failed to parse WorkBuddy refresh response: {detail} |
| `workbuddy_refresh_rejected` | WorkBuddy 刷新被拒绝 | WorkBuddy refresh rejected |
| `workbuddy_refresh_token_expired` | WorkBuddy 刷新令牌已失效，请重新登录或导入本机登录态 | WorkBuddy refresh token has expired; sign in again or re-import the local sign-in state |
| `workbuddy_runtime_start_failed` | 无法启动 WorkBuddy 运行时解密凭据: {detail} | Failed to start the WorkBuddy runtime to decrypt credentials: {detail} |
| `workbuddy_session_missing_fields` | WorkBuddy 会话缺少 account.uid 或 auth.accessToken | WorkBuddy session is missing account.uid or auth.accessToken |
| `workbuddy_session_missing_uid` | WorkBuddy 会话缺少有效的 account.uid | WorkBuddy session is missing a valid account.uid |
| `workbuddy_session_serialize_failed` | 序列化 WorkBuddy 会话失败: {detail} | Failed to serialize WorkBuddy session: {detail} |
| `workbuddy_snapshot_base64_decode_failed` | 快照 Base64 解码失败: {detail} | Failed to decode snapshot Base64: {detail} |
| `workbuddy_snapshot_decode_failed` | 快照解码失败: {detail} | Failed to decode snapshot: {detail} |
| `workbuddy_snapshot_missing_file` | 快照中缺少 {detail} | Snapshot is missing {detail} |
| `workbuddy_status_parse_failed` | 解析 WorkBuddy 状态响应失败: {detail} | Failed to parse WorkBuddy status response: {detail} |
| `workbuddy_token_invalid_header` | Token 包含非法请求头字符 | Token contains invalid header characters |
| `workbuddy_token_poll_failed` | 轮询 WorkBuddy Token 失败: {detail} | Failed to poll WorkBuddy token: {detail} |
| `workbuddy_token_poll_http` | 轮询 WorkBuddy Token 异常：HTTP {detail} | WorkBuddy token polling error: HTTP {detail} |
| `workbuddy_token_poll_url_build_failed` | 构造 WorkBuddy Token 轮询 URL 失败: {detail} | Failed to build WorkBuddy token polling URL: {detail} |

## zcode

| Key | zh-CN | en |
|---|---|---|
| `zcode_config_drift` | 检测到 ZCode 配置未同步 Qwitch provider 或端口 | Detected ZCode config that is not synced with the Qwitch provider or port |
| `zcode_config_parse_failed` | ZCode config.json 解析失败：{detail} | Failed to parse ZCode config.json: {detail} |
| `zcode_config_path_missing` | ZCode 配置路径缺失 | ZCode config path is missing |
| `zcode_kind_invalid` | ZCode provider.qwitch.kind 只能是 anthropic / openai / openai-compatible，实际 {detail} | ZCode provider.qwitch.kind must be anthropic/openai/openai-compatible, got {detail} |
| `zcode_provider_missing` | ZCode config.json 缺少 provider.qwitch | ZCode config.json is missing provider.qwitch |
| `zcode_rules_parse_failed` | ZCode provider_config.json 解析失败：{detail} | Failed to parse ZCode provider_config.json: {detail} |
| `zcode_schema_version_invalid` | ZCode provider_config.json 的 schemaVersion 必须为 1 | ZCode provider_config.json schemaVersion must be 1 |

## zip

| Key | zh-CN | en |
|---|---|---|
| `zip_file_too_large` | 单文件体积超过 16MB 上限：{detail} | A file exceeds the 16 MB limit: {detail} |
| `zip_symlink` | ZIP 不允许包含符号链接：{detail} | The ZIP must not contain symbolic links: {detail} |
| `zip_too_many_dirs` | ZIP 目录数超过上限（{detail}） | The ZIP has more directories than allowed ({detail}) |
| `zip_too_many_entries` | ZIP 条目总数超过上限（{detail}） | The ZIP contains more entries than allowed ({detail}) |
| `zip_too_many_files` | ZIP 文件数超过上限（{detail}） | The ZIP has more files than allowed ({detail}) |
| `zip_total_too_large` | ZIP 解压总大小超过 32MB 上限 | The ZIP expands beyond the 32 MB limit |
| `zip_traversal` | ZIP 包含非法穿越路径：{detail} | The ZIP contains an illegal traversal path: {detail} |

