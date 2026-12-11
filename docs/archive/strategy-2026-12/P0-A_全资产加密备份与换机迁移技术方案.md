# P0-A：全资产加密备份与换机迁移技术方案（定稿）

- **文档状态**：已完成代码级对抗审查并定稿（可直接进入开发）
- **目标版本**：Qwitch v0.11.0（当前基线 v0.10.3）
- **最后更新**：2026-12-09
- **关联规划**：`docs/strategy/v0.11+功能迭代规划与深度审查.md`

---

## 1. 目标与核心原则

为用户提供「一键导出单个加密文件 → 新机一键导入即用」的完整资产备份与跨机迁移能力，覆盖 Qwitch 管理的全部订阅账号、自定义 API 供应商、账号池、模型路由策略、插件状态与核心配置，同时严格守住四条工程红线：

1. **零明文落盘与强加密**：任何凭据在备份文件中必须经过口令派生密钥（PBKDF2-HMAC-SHA256，600,000 轮）与认证加密（AES-256-GCM）保护，导出口令与明文缓冲在内存中用完即清零（`zeroize`），绝不写入日志。
2. **异机安全降级，绝不搬运死数据**：本机 OS 加密快照（如 Electron `safeStorage`、macOS Keychain、Windows DPAPI）在异机上无法解密，导出/导入阶段必须按适配器协议做精确清洗与降级，保留可跨机复用的 Token / Cookie / 关键元数据，对不可跨机复用的重客户端快照诚实标注需重新登录。
3. **防双机互踢（轮换 Refresh Token 保护）**：对 6 个存在轮换 Refresh Token 机制的适配器，换机导出成功后默认在旧机停用网关并挂起一切自动续期与静默回吸，从根源阻断旧机刷新令牌把新机踢下线。
4. **原子导入与可回退**：导入过程全程受并发锁保护，在修改非空目标库前自动生成本机热备回滚文件，并在单个 SQLite 事务内使用专用裸 SQL 写入（绕开自动入池副作用），提交后立即完成运行时内存水合。

---

## 2. 两种备份模式与体积边界

用户在导出弹窗中明确选择备份用途，后端据此决定数据清洗策略、体积上限与旧机防互踢动作：

| 维度 | 换机迁移模式（`migration`，默认推荐） | 同机灾备模式（`disaster_recovery`） |
| --- | --- | --- |
| 适用场景 | 更换新电脑、多设备单向交接 | 重装系统前备份、本机防误删快照 |
| 凭据处理 | 导出前即执行「异机安全清洗」，剥离 OS 绑定密文并提取跨机可用凭据 | 原样保留 `LocalSnapshot`（含本地浏览器/客户端快照） |
| 大体积本地快照 | 自动剥离（如豆包 `doubaowork_profile.zip`） | 提供可选开关「包含大体积客户端快照（默认关闭）」，勾选时提示体积可能超过百兆 |
| 体积硬上限 | 加密文件 `<= 32 MiB`；流式解压后 `<= 64 MiB` | 未勾选大快照同左；勾选大快照时加密文件 `<= 512 MiB`、解压后 `<= 1 GiB` |
| 旧机防互踢动作 | 文件 `fsync` 成功后默认勾选：停止本地 Gateway + 置位 `migration.keepalive_paused = true` | 不改变旧机运行状态 |

> **同机判定说明（Fail-safe 语义）**：包头记录 `source_machine_hash = SHA-256("qwitch-backup-machine:" || crypto::key_fingerprint(&master_key))`。严格来说它判定的是「是否为同一个 Qwitch 主密钥实例」。如果用户在同一台机器上清空了 Qwitch 数据目录后重装并导入灾备包，新生成的 `master_key` 指纹会与备份不一致，系统会**安全降级为异机清洗模式**（不会尝试用新密钥去解旧机器快照）。该行为必须在预览界面明确提示，避免用户误解。

---

## 3. 加密容器格式规范（`.qwitch-backup` v1）

### 3.1 二进制布局

固定采用大端序（Big-Endian）二进制头部 + Deflate 压缩 JSON 载荷 + AES-256-GCM 密文与认证标签：

```text
+-------------------------------------------------------------------+
| Magic Bytes (8 B)      : b"QWBKP\x00\x01\x00"                     |
| Format Version (2 B)   : u16 = 1                                  |
| Header Length (4 B)    : u32 = N (JSON 明文头长度，上限 64 KiB)    |
| Header JSON (N B)      : 未加密元数据，完整作为 AES-GCM 的 AAD     |
| Ciphertext + Tag (M B) : AES-256-GCM(Deflate(Payload JSON))       |
+-------------------------------------------------------------------+
```

### 3.2 明文头部结构（同时作为 AES-GCM AAD，防篡改）

```json
{
  "format_version": 1,
  "app_version": "0.11.0",
  "schema_version": 1,
  "backup_mode": "migration",
  "created_at": "2026-12-09T12:00:00Z",
  "source_os": "macos",
  "source_machine_hash": "<64-char hex sha256 of qwitch-backup-machine:<key_fingerprint>>",
  "kdf": {
    "algorithm": "pbkdf2-hmac-sha256",
    "iterations": 600000,
    "salt_b64": "<16 bytes random salt>"
  },
  "cipher": {
    "algorithm": "aes-256-gcm",
    "nonce_b64": "<12 bytes random nonce>"
  },
  "compression": "deflate",
  "counts": {
    "accounts": 12,
    "api_providers": 3,
    "account_pools": 5
  }
}
```

### 3.3 密码学与安全实现约束

1. **新增 Crate 依赖（`src-tauri/Cargo.toml`）**：
   - `flate2 = "1"`（Deflate 压缩/解压流，与现有 `zip` 共享底层）
   - `zeroize = { version = "1", features = ["derive"] }`（口令、派生密钥、明文缓冲清零）
   - 其余密码学原语直接复用现有 `ring = "0.17"`（PBKDF2-HMAC-SHA256，600,000 轮，校验迭代次数区间 `100_000..=5_000_000`）、`aes-gcm = "0.10"`、`rand = "0.8"`、`sha2 = "0.10"`。
2. **异步线程防阻塞**：PBKDF2-HMAC-SHA256（600,000 轮）单次派生耗时约 150–400ms，必须在 `tokio::task::spawn_blocking` 中执行，严禁阻塞 Tokio 工作线程。
3. **防 Deflate 压缩炸弹**：解密后执行流式解压时，必须使用 `flate2::read::DeflateDecoder::new(cursor).take(max_decompressed_bytes + 1)`。只要读出字节数超过上限，立即中止并返回 `BackupError::PayloadTooLarge`，杜绝 OOM。
4. **口令与文件权限**：
   - 导出端强制要求口令长度 `>= 8`（前端提供强度指示，允许用户生成推荐高强度口令）。
   - 口令字节、派生出的 32 字节 AES Key 及明文 JSON 缓冲在作用域结束前显式 `zeroize()`；所有错误消息和 `action_logs` 严禁包含口令或凭据原文。
   - Unix（macOS）写出 `.qwitch-backup` 文件时显式设置权限为 `0600`，先写临时文件并 `sync_all()`，再原子重命名覆盖目标路径。

---

## 4. 数据库表纳入与排除范围（15 张表全量核对）

基于 `src-tauri/src/storage/mod.rs` 当前全部 15 张表逐一划分：

### 4.1 纳入备份（11 张表）

| 表名 | 备份策略与说明 |
| --- | --- |
| `accounts` | **核心**：解密当前机器的 `encrypted_credential`（`QWA1` + `AAD = "{tool_id}:{account_id}"`），按第 5 节规则清洗后写入 Payload；导入时基于明文 `CredentialEnvelope.uid` 用目标机 `master_key` 重算 `uid_hash`（`crypto::compute_uid_hash_hmac`），重新加密并调用 `envelope.account_capabilities()` 重算 `has_local_snapshot`、`has_api_token`。异机导入强制将 `is_active_on_client` 置为 `0`；保留 `status`（`active` / `expired` / `disabled` / `risk_paused`），**不把风控暂停或禁用账号强行重置为 `active`**。 |
| `api_providers` | **核心**：`api_providers` 表本身仅存厂商元数据（`base_url`、`wire_protocol` 等），真正的 API Key 存在 `accounts` 表（`tool_id = "api_<slug>"`）。导入时必须先写 `api_providers` 再写 `accounts`，保持 `api_providers.id` 与 `accounts.tool_id` 一致性。 |
| `account_pools` | 完整迁移池定义与路由策略（同步检查空壳专属池合并规则）。 |
| `pool_members` | 完整迁移池与账号的成员映射与权重/顺序（使用逻辑引用重建，避免孤儿记录）。 |
| `pool_model_policies` | 完整迁移模型级调度与过滤策略。 |
| `account_discovered_models` | 完整迁移已发现模型列表（如 Trae `@max` 上下文窗口、上游模型映射），导入后立即触发内存水合。 |
| `agent_bindings` | 迁移 Agent 与账号池的逻辑绑定关系（含 `mounted_pool_ids_json`、`default_model_key`、`options_json`）；导入发生 `old_pool_id -> new_pool_id` 映射时同步重写 `mounted_pool_ids_json`；异机导入清空 `binding_token_hash` 并将 `status` 设为 `unbound`，**不盲目改写新机可能尚未安装的客户端磁盘文件**。 |
| `app_settings` | 仅迁移 `key = "app.settings"` 这一行 `AppSettingsDto` JSON，并做字段级裁剪：剔除 `custom_client_paths`（旧机绝对路径）、`trusted_adapters` / `trusted_adapter_hashes`（防绕过新机插件信任确认）、`launch_at_login`（默认不跨机继承）；**绝不导出** `storage.*` 内部安全迁移标记行与 `migration.keepalive_paused`；`gateway_port` 需在导入时做端口占用探测。 |
| `plugin_states` | 仅迁移 `source = "builtin"` 的启用/禁用状态；`source = "external"` 仅记录插件 ID 清单供导入预览提示用户在新机手动重装，不跨机导入幽灵记录与高危 `permissions`。 |
| `plugin_orders` | 完整迁移内置插件排序偏好。 |
| `quota_snapshots` | 仅纳入每个账号最新一条配额快照（避免导入后主界面全部显示空白，待首次同步后自动刷新）。 |

### 4.2 明确排除（4 张表）

| 表名 | 排除原因 |
| --- | --- |
| `agent_config_stashes` | 存的是改写本机客户端配置文件前的原始磁盘备份，强绑定旧机路径与环境，跨机毫无意义且危险。 |
| `action_logs` | 本地操作审计日志，仅对本机排障有意义，无迁移价值。 |
| `gateway_request_logs` | 本地网关请求流水，体积大且属于单机运行观测数据。 |
| `plugin_capability_probes` | 运行时探测缓存，新机启动后自动按本机环境重新探测生成。 |

---

## 5. 全适配器凭据清洗与降级矩阵

系统在「换机迁移模式」导出时，或在「同机灾备模式」异机导入时，对 `accounts` 表中的加密凭据执行统一清洗引擎（`sanitize_credential_for_cross_machine`）：

| 工具 / 资产类型 | 轮换 RT | 凭据原形态 | 异机清洗与降级规则 | 换机后可用性 |
| --- | --- | --- | --- | --- |
| **自定义 API Provider** (`api_*`) | 否 | `accounts` (`Token`) + `api_providers` | 原样迁移，目标机主密钥重加密并重算 `uid_hash` | **100% 即用** |
| **Trae CN** (`trae_cn`) | **是** | `Token` / `LocalSnapshot` | 保留精简 `LocalSnapshot`（仅保留 `decrypted_token.txt`、`decrypted_refresh_token.txt`、`trae_device.json`），剥离其他本机密文/状态文件；避免转 `Token` 丢失设备隔离身份 | **直接可用**（需旧机停网关+停保活） |
| **Qoder CN** (`qoder_cn`) | **是** | `Token` / `LocalSnapshot` | `LocalSnapshot → Token` 时**必须提取并保留 `decrypted_token.txt`、`decrypted_refresh_token.txt`、`decrypted_expires_at.txt`（映射到 `expires_at`）以及 `auth.machine-id`（写入 `extra["machine_id"]`）**，剥离其他本机密文文件 | **直接可用**（需旧机停网关+停保活） |
| **MiniMax Code CN** (`minimax_code_cn`) | **是** | `Token` / `LocalSnapshot` | 提取 `access_token` / `refresh_token` / `expires_at` 与必要上下文，剥离本机绑定态 | **直接可用**（需旧机停网关+停保活） |
| **LobsterAI** (`lobsterai`) | **是** | `Token` | 完整保留 `access_token`、`refresh_token`、`expires_at` 与 `extra` | **直接可用**（需旧机停网关+停保活） |
| **WorkBuddy** (`workbuddy`) | **是** | `Token` / `LocalSnapshot` | 优先保留独立 `Token` 形态；`LocalSnapshot` 降级提取可跨机令牌字段并剥离本机 Electron 密文 | **直接可用**（需旧机停网关+停保活） |
| **CodeArts** (`codearts`) | **是**（`isolated_oauth`） | `isolated_oauth` / Electron `safeStorage` 快照 | `isolated_oauth` 完整保留跨机 Token；Electron `safeStorage` 形态剥离加密密文并标记为 `needs_reauth` | 独立 OAuth **直接可用**；本地密文态提示重新登录 |
| **豆包工作** (`doubaowork`) | 否 | `LocalSnapshot`（含最高 80 MiB `doubaowork_profile.zip`） | 剥离 `doubaowork_profile.zip` 与 `profile_dir.txt`；若存在 `decrypted_token.txt` 则降级为 `CredentialPayload::Token`（网关/查额/签到**立即可用**，仅桌面冷切需重绑）；无明文 Cookie 时置 `expired` + `needs_reauth` | 有 Cookie 时**网关即用**，冷切需重绑；无 Cookie 时需重登 |

> **6 个轮换 Refresh Token 工具清单（代码常量集中维护）**：
> `ROTATING_RT_TOOLS = ["trae_cn", "qoder_cn", "minimax_code_cn", "lobsterai", "workbuddy", "codearts"]`
> 后续新增适配器时，必须在 `ToolAdapter` trait 上显式声明 `has_rotating_refresh_token(&self) -> bool` 与 `sanitize_for_migration(&self, cred: &Credential) -> SanitizedCredential`，避免在备份模块里散落硬编码。

---

## 6. 旧机防双机互踢与并发控制机制

### 6.1 `migration.keepalive_paused` 全局守卫

在 `app_settings` 中持久化布尔开关 `migration.keepalive_paused`（默认 `false`，且**不随备份导出**）。当它为 `true` 时，后端必须统一拦截以下 **5 条后台与自动写令牌路径**：

1. `TokenKeepaliveWorker` 定时轮询保活（`src-tauri/src/lib.rs`）
2. Gateway 请求遇到 401 时的 `auto_refresh_on_401` 自动续期（`src-tauri/src/gateway/mod.rs`）
3. 后台自动签到 / 自动领取任务（`AntiRiskScheduler` 相关自动动作）
4. `commands/settings.rs` 中 `reconcile_active_accounts` 触发的 `sync_active_local_credential_if_fresher` 静默回吸
5. 前端定时器（`autoRefreshOnStartup`、`autoRefreshIntervalMinutes`、`autoClaimDaily`）触发的 `refresh_quota_batch` / `claim_daily_batch`（前端冻结态暂停定时器 + 后端返回 `ERR_MIGRATION_FROZEN`）

前端在顶部显示醒目的橙色横幅：「已进入换机交接冻结态：后台续期与网关已暂停，避免踢下新设备」并提供「恢复本机运行」按钮（二次确认后将开关置回 `false`）。

### 6.2 导出与导入并发锁协议

在 `AppState` 新增全局读写闸门 `backup_rwlock: Arc<tokio::sync::RwLock<()>>`（所有凭据刷新路径持读锁，导出/导入持写锁），与 `scheduler.queue_lock()` 协同防竞态：

- **导出前检查与加锁**：
  1. 检查 `switching_in_progress == false`，若正在切号则直接拒绝导出并提示稍后重试。
  2. 获取 `state.backup_rwlock.write().await` 与 `scheduler.queue_lock().lock_owned().await`，在锁内完成数据库快照读取，确保不会读到正在被 `TokenKeepaliveWorker`、401 续期或批量任务刷新覆盖的半新半旧 `refresh_token`。
  3. 释放并发锁后，在 `spawn_blocking` 中执行压缩、PBKDF2-HMAC-SHA256 派生、AES-256-GCM 加密与 `fsync` 落盘。
  4. 仅当导出文件成功 `fsync` 并原子重命名后，若用户勾选了「导出后冻结旧机防互踢（换机模式默认勾选）」，再执行：停止本地 Gateway 服务 + 写入 `migration.keepalive_paused = true`。

- **导入前检查与加锁**：
  1. 检查 `switching_in_progress == false`，若正在切号则拒绝导入。
  2. 若目标机 Gateway 正在运行，先自动平滑停止 Gateway。
  3. 获取 `state.backup_rwlock.write().await` 与 `scheduler.queue_lock().lock_owned().await`，防止保活与切号在导入期间介入。

---

## 7. 两阶段导入流程（Preview → Apply）与冲突处理

### 7.1 阶段一：`preview_encrypted_backup(file_path, passphrase)`（只读）

1. 校验文件 Magic Bytes、版本号、Header 长度（`<= 64 KiB`）及文件总大小上限。
2. 读取明文 Header，校验 `schema_version` 兼容性（支持旧版本向上迁移；若备份的 `schema_version` 高于当前 App 版本，直接拒绝并提示升级 Qwitch）。
3. 在 `spawn_blocking` 中运行 PBKDF2-HMAC-SHA256 派生密钥并验证 AES-256-GCM Tag（AAD = 原始 Header JSON 字节）；口令错误立即返回友好提示，不暴露内部细节。
4. 带体积上限流式解压 Payload JSON，比对 `source_machine_hash` 判定本次为「同机恢复」还是「异机迁移」。
5. 与目标机当前数据库做只读 Diff，返回结构化预览报告：
   - 新增账号数、冲突账号数、需重新登录的账号列表（如豆包、Electron 密文态 CodeArts）
   - 新增/冲突的 API Provider、账号池（标出将被合并的空壳专属池）、模型策略与插件状态
   - `gateway_port` 端口占用预检结果

### 7.2 阶段二：`apply_encrypted_backup(file_path, passphrase, options)`（原子写入）

用户确认预览报告并选择冲突策略（`skip` 默认跳过冲突 / `overwrite` 覆盖冲突项）后执行：

1. **本机自动热备回滚点**：若目标数据库非空，复用 `storage/mod.rs` 现有的 `rusqlite::backup::Backup` 在线热备能力，将当前库备份到 `qwitch.db.pre-import.bak`（Unix 权限 `0600`，保留最近一份）。
2. **单事务专用裸 SQL 写入**：
   - 开启 SQLite `IMMEDIATE` 事务，全程使用 `storage/backup.rs` 专用裸 SQL `INSERT / UPDATE`，**严禁调用 `upsert_account()` 或 `add_api_provider_key()`**，彻底杜绝自动入池副作用污染 `pool_members`。
   - **账号冲突匹配键**：基于明文 `CredentialEnvelope.uid` 用目标机 `master_key` 重算 `uid_hash`（`crypto::compute_uid_hash_hmac`），以 `(tool_id, uid_hash)` 匹配；用目标机 `master_key` + `credential_aad(&tool_id, &target_account_id)` 重新加密凭据，并重算 `has_local_snapshot`、`has_api_token`；异机导入强制置 `is_active_on_client = 0`；保留 `disabled` / `risk_paused` 原状态，不强行改写为 `active`。
   - **写入顺序与依赖一致性**：先写 `api_providers` 再写 `accounts`，确保 `api_<slug>` 厂商与账号引用一致。
   - **空壳专属池合并规则（解决 `UNIQUE(slug)` 冲突陷阱）**：当目标机已存在同 `slug` 池（例如新机安装后用户点开 Agent 页面由 `ensure_agent_dedicated_pool` 自动创建的空专属池），且该目标池当前 `pool_members` 数量为 `0` 时，即便策略为 `skip`，也自动将备份池的 `pool_members`、`pool_model_policies` 和有效配置合并进该目标池（`old_pool_id -> existing_pool_id`）。
   - **外键与逻辑 ID 映射表**：事务内维护 `old_account_id -> new_account_id`、`old_pool_id -> new_pool_id` 映射表，确保 `pool_members`、`pool_model_policies`、`account_discovered_models`、`quota_snapshots` 以及 `agent_bindings.mounted_pool_ids_json` 全部精准指向新 ID；异机导入清空 `agent_bindings.binding_token_hash` 并将 `status` 设为 `unbound`。
   - **`gateway_port` 端口冲突保护**：写回 `app.settings` 前对备份中的 `gateway_port` 执行端口可用性探测；若目标机该端口已被占用，保留目标机现有端口（不覆写）并在返回结果中给出明确告警。
3. **提交后内存水合与前端同步**：
   - 事务 `COMMIT` 成功后，依次调用：
     1. `PluginRegistry` 重载（执行 `sync_api_providers` 与 `sync_global_registry_snapshot`）
     2. `db.hydrate_live_model_registries()`（将新导入的 `account_discovered_models` 注入进程级模型路由缓存，确保无需重启即生效）
     3. 同步运行时态：`gateway.set_port(effective_gateway_port)`、更新 `close_to_tray_cached`、`platform::sync_custom_client_paths`
   - 释放并发锁，向前端广播全量状态刷新事件，并返回详细导入报告（含回滚文件路径、需重登账号列表、外部插件重装提示、端口冲突告警）。

---

## 8. 代码模块拆分与 Tauri IPC 接口

### 8.1 后端文件规划

- `src-tauri/Cargo.toml`：新增 `flate2`、`zeroize`（复用现有 `ring` 提供 PBKDF2-HMAC-SHA256）。
- `src-tauri/src/storage/backup.rs`（新建）：
  - 容器编解码（Magic / Header / PBKDF2-HMAC-SHA256 / AES-256-GCM / 限流 Deflate / `zeroize`）
  - 11 表导出快照构建与 6 轮换 RT 适配器清洗引擎
  - 预览 Diff 引擎、热备回滚点创建、专用裸 SQL 单事务导入与空壳池合并逻辑
- `src-tauri/src/commands/backup.rs`（新建）：
  - `pick_backup_save_path() -> Option<String>`（macOS 主线程 `rfd` 选择保存路径，默认后缀 `.qwitch-backup`）
  - `export_encrypted_backup(file_path, mode, include_large_snapshots, passphrase, freeze_after_export) -> ExportBackupResult`
  - `preview_encrypted_backup(file_path, passphrase) -> BackupPreviewReport`
  - `apply_encrypted_backup(file_path, passphrase, conflict_strategy) -> ApplyBackupResult`
  - `get_migration_freeze_status() -> bool`
  - `resume_after_migration_freeze() -> ()`（解除 `migration.keepalive_paused`）
- `src-tauri/src/lib.rs` / `src-tauri/build.rs` / `src-tauri/capabilities/default.json`：
  - 注册上述 6 个命令至 `generate_handler!`、`APP_COMMANDS` 与 `allow-*` ACL（满足 `command_acl` 测试守护）。
- `src-tauri/src/lib.rs` / `src-tauri/src/commands/settings.rs` / `src-tauri/src/commands/accounts.rs` / `src-tauri/src/gateway/mod.rs` / `src-tauri/src/scheduler/mod.rs`：
  - 接入 `migration.keepalive_paused` 守卫与 `backup_rwlock`（覆盖保活、401 续期、自动领取、`reconcile_active_accounts` 及批量刷新命令）。

### 8.2 前端交互规划

- 设置页新增「备份与换机迁移」独立卡片，提供两个主入口：**导出加密备份**、**导入备份恢复**。
- 导出弹窗：模式切换（换机迁移 / 同机灾备）、口令输入与确认（含强度条）、换机模式默认勾选「导出后冻结旧机防双机互踢」、灾备模式可选「包含大体积客户端快照」。
- 导入弹窗（两步向导）：
  - 第 1 步：选文件 + 输入口令 → 解密校验并展示资产 Diff 预览（明确标出即用账号数、需重登账号列表、空壳池合并项、端口冲突提示）。
  - 第 2 步：选择冲突策略（跳过 / 覆盖）→ 执行原子导入 → 展示完成摘要与「一键去重登」快捷入口（针对豆包等需重登项）。

---

## 9. 核心测试用例矩阵

| 类别 | 测试用例 | 预期结果 |
| --- | --- | --- |
| 密码学与安全 | 错误口令 / 篡改明文 Header 任意 1 字节 / 截断密文 | AES-GCM 认证失败，明确报错且不触发解压 |
| 防压缩炸弹 | 构造高压缩比恶意载荷（密文 `< 1 MiB`，解压 `> 64 MiB`） | 流式解压达到上限立即中止，返回 `PayloadTooLarge`，内存不飙升 |
| 跨机清洗 | `qoder_cn` `LocalSnapshot` 跨机清洗 | 正确转为 `Token` 且保留 `expires_at` 与 `extra["machine_id"]` |
| 跨机清洗 | `doubaowork` 换机模式导出 | 剥离 `doubaowork_profile.zip`，保留账号与池槽位，状态置 `expired` |
| 防互踢守卫 | 开启 `migration.keepalive_paused` 后触发保活周期 / 401 刷新 / `reconcile_active_accounts` | 4 条路径全部静默跳过，不发出远端刷新请求 |
| 并发互斥 | `switching_in_progress = true` 时发起导出或导入 | 直接拒绝并给出清晰提示 |
| 池隔离完整性 | 导入含多个 `trae_cn` 账号分属不同池的备份 | 绕开 `upsert_account` 自动入池，导入后 `pool_members` 与备份 100% 一致 |
| 空壳池合并 | 新机已存在成员数为 0 的 `codex-desktop` 专属池，以 `skip` 策略导入 | 备份池成员与 `pool_model_policies` 完整合并进该空壳池，不丢配置 |
| 内存水合 | 导入含 `account_discovered_models` 与新 `api_providers` 的备份 | 不重启 App，立即可在路由与模型列表中查到最新配置 |
| 回滚与端口保护 | 目标机非空且备份 `gateway_port` 已被占用时导入 | 生成 `qwitch.db.pre-import.bak`（`0600`），保留目标机原端口并输出告警 |

---

## 10. 审查修正追踪（已全部闭环）

- 已补齐 `qoder_cn` 轮换 RT 保护及 `decrypted_expires_at.txt`、`auth.machine-id` 跨机迁移映射。
- 已将旧机防互踢从单一保活暂停升级为「停本地 Gateway + 4 条自动刷新/回吸路径全拦截」。
- 已加入导出/导入前 `switching_in_progress` 校验与 `scheduler.queue_lock()` 互斥，导入前平滑停网关。
- 已强制导入使用独立裸 SQL 写入，彻底规避 `upsert_account` / `add_api_provider_key` 自动入池副作用。
- 已补齐提交后 `db.hydrate_live_model_registries()` 内存水合。
- 已明确空壳专属池 `slug` 合并规则、`Read::take` 防 Deflate 炸弹、灾备大快照开关与分档上限、导入前热备回滚点、`gateway_port` 探测、`spawn_blocking` + `zeroize` 与 `0600` 文件权限。
