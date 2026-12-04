# Trae 切号 / 隔离设备 profile 深度审查与修复计划

## Context

用户反馈 Trae CN 的「切号」与「本机导入隔离设备 profile」两个功能仍然有问题。归档审计
（`docs/archive/PROJECT_AUDIT_REPORT.md` P0-4 / P2-5 / P2-7）记录过的旧缺陷大部分已修，
但本次通读当前代码后，仍能确认两条**会导致线上现象**的串联缺陷，以及若干中等缺陷：

- 切号把「已过期的旧快照 token」写回客户端，而真正刷新得到的新 token 只存在
  `decrypted_token.txt` 里，从未进入客户端 → 切号后跳登录页。
- 隔离设备导入的 `trae_device.json` 会被「本机保活同步」用本机设备身份整包覆盖 →
  多设备隔离在下一轮 reconcile 后静默失效。

目标：先修这两条主链路，再修中等问题（外部 profile 机型污染、已有账号无法补绑设备
profile、同设备误导入不拦截）。

---

## 审查结论（按严重度）

### P0-A 切号写入过期 token，刷新后的新 token 未落客户端
- 位置：`src-tauri/src/adapter/trae.rs`
  - `apply_session` 的 `LocalSnapshot` 分支只读 `SNAPSHOT_AUTH_KEY`（`icube_auth_entries.json`），
    见 L2307–2336、L2414–2420。
  - `refresh_credential_inner` 刷新成功后只更新 `decrypted_token.txt` /
    `decrypted_refresh_token.txt`，见 L1388–1397，**不更新** `icube_auth_entries.json`。
  - `extract_token_from_cred` 查额/签到时优先用 `decrypted_token.txt`，见 L790–800。
- 现象：账号刷新过（refreshToken 轮换后旧 refreshToken 已失效）时，查额/签到用的是新
  token，但切号写回客户端的仍是旧快照；客户端启动后用旧 refreshToken 续期失败 →
  直接跳「重新登录」；或短时可用、随后被踢。
- 根因：`apply_session` 与 `extract_token_from_cred` 对「权威 token」的取用口径不一致。
- 修复：`LocalSnapshot` 分支若存在 `DECRYPTED_TOKEN_FILE`，用
  `build_token_auth_entry(cred, fresh_token, fresh_refresh, exp)` 重建主认证条目（CN 走
  `encrypt_tc_string`），覆盖快照里的 `PRIMARY_AUTH_KEY`；构造失败或无 exp 时回退旧快照，
  不阻断切号。

### P0-B 隔离设备身份被「本机保活同步」覆盖
- 位置：
  - `src-tauri/src/commands/settings.rs` `sync_active_local_credential_if_fresher` L641–724：
    对 `codearts` 有隔离账号豁免（L654–669），对 Trae **没有**；随后
    `bind_account_credential(..., &incoming)` L709–711 整包绑定本机快照。
  - `src-tauri/src/domain/mod.rs` `merge_from` 的 LocalSnapshot+LocalSnapshot 分支
    L576–595：入参 `files` 覆盖旧 `files`，`trae_device.json` 被本机设备身份顶掉。
- 现象：隔离 profile 导入的账号，一旦本机客户端正登录同一 UID 且凭据临近/已过期，
  reconcile 保活同步会把账号的设备身份换成本机 → 后续签到 header 变回本机设备，
  多设备签到失效。
- 修复：在 `settings.rs` 绑定前，若存储凭据带 `trae_device.json` 且其 `device_id`
  与本机当前设备 ID 不同，则把存储里的 `trae_device.json` 回填到 `incoming` 再绑定
  （token 仍用本机最新）。只对 `trae`/`trae_cn` 生效，保持 codearts 现有逻辑不动。

### P1-C 外部 profile 导入混入本机机型/系统版本
- 位置：`src-tauri/src/adapter/trae.rs` `import_from_local` L1854–1863 用
  `detect_device_brand()` / `detect_os_version()`（本机值）；`commands/accounts.rs`
  L88–105 仅跨 OS 时 `drop_host_metadata=true`。
- 现象：同 OS 外部 profile 得到「外部 device_id + 本机品牌/OS 版本」的混合指纹，
  跨设备签到可能被风控判为同设备或指纹矛盾。
- 修复：外部 profile 导入一律不继承本机 brand/os（同 OS 也置空，或从 profile 的
  `aha/TinyStorage` 解析后填入）；`override_device_platform` 的 `drop_host_metadata`
  对 `is_external_profile` 恒为 true。

### P1-D 已有账号无法补绑/更新隔离设备 profile
- 位置：`src/components/ImportAccountModal.tsx` L464 条件 `!targetAccount`，导致从
  `AccountCard` 的「补充快照/关联本机」入口（`importAccount(... targetAccount.id)`）
  完全看不到设备 profile 选择块。
- 修复：去掉 `!targetAccount` 限制（提交逻辑已支持同时传 `targetAccountId` 与
  `profileDir`），或在账号卡片增加显式「补绑设备 profile」动作。

### P2-E 同设备误导入只警告不拦截
- 位置：`src/components/ImportAccountModal.tsx` L569–573 仅展示 `sameAsLocal` 警示；
  `handleSubmit` L248–264 未校验。
- 修复：`sameAsLocal === true` 时提交前二次确认或直接拦截（提示这是本机 profile，
  无法用于多设备签到）。

### P3-F（待真机验证）切号拉起未强制新实例
- 位置：`src-tauri/src/platform/mod.rs` L1861–1867，仅 `args` 非空才加 `open -n`；
  切号调用 `launch_client(&exe, &[])` 走 `open -a`。
- 风险：极端情况下清理不彻底时 `open -a` 只激活旧实例，存活探测误判成功。建议切号
  路径显式使用新实例启动；需在 macOS 真机确认后再改。

---

## 修复方案（建议实施顺序）

1. **P0-A**：改 `trae.rs::apply_session`
   - 在 `LocalSnapshot` 分支解析 `DECRYPTED_TOKEN_FILE` / `DECRYPTED_REFRESH_TOKEN_FILE`。
   - 有 fresh token 时用 `build_token_auth_entry` 生成主条目；CN 用 `encrypt_tc_string`
     加密，非 CN 用明文 JSON；失败回退快照主条目。
   - 复用现有 `extract_jwt_claims` 取 exp，避免新增依赖。
2. **P0-B**：改 `settings.rs::sync_active_local_credential_if_fresher`
   - 新增小工具：取 `stored_cred` 与 `incoming` 的 `trae_device.json` 中的 device_id；
     二者都存在且不等时，把 stored 的设备文件写回 `incoming`（仅 trae/trae_cn）。
   - 放在 `bind_account_credential` 之前执行，token 仍取本机最新。
3. **P1-C**：改 `import_from_local` / `accounts.rs`
   - 外部 profile 导入不再使用本机 `detect_device_brand/os_version`；如 aha 中可解析
     则用 profile 值，否则置空。
   - `override_device_platform` 对 `is_external_profile` 恒传 `drop_host_metadata=true`。
4. **P1-D / P2-E**：改 `ImportAccountModal.tsx`
   - 移除 `!targetAccount` 限制；`sameAsLocal` 时提交拦截并给出明确文案。
   - 同步检查 `handleSubmit` 对 targetAccount 也传 `profileDir`。

## 验证

- Rust：`cargo test --manifest-path src-tauri/Cargo.toml`，并新增单测：
  - `apply_session`：快照主 token 为旧值 + `decrypted_token.txt` 为新值时，写入后的
    `storage.json` 主认证条目应含新 token（CN 需解密后断言）。
  - 设备身份保留：构造 stored/incoming 两份 `trae_device.json`，断言绑定后账号级
    device_id 仍为隔离值。
- 前端：`npm test`（覆盖 `ImportAccountModal` 的 sameAsLocal 拦截与 targetAccount 场景）。
- 手动：
  1. 用外部设备 profile 导入账号 → 确认卡片设备 ID 为外部 ID。
  2. 切号 → 客户端登录态正常、无需重新登录。
  3. 触发本机保活（客户端登录同账号并等 token 临近过期）→ 账号设备 ID 仍为外部 ID。
  4. 同一份本机 profile 导入 → 被拦截并提示。
