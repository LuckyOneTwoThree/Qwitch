## 变更概述 / Summary

<!-- 请简明说明本次 PR 解决什么问题、做了哪些改动 -->

## 关联 Issue / Related Issue

<!-- 例如 Fixes #123，如无关联可留空 -->

## 变更类型 / Type of Change

- [ ] `feat`: 新功能
- [ ] `fix`: Bug 修复
- [ ] `polish`: 交互 / 视觉 / 体验打磨
- [ ] `refactor`: 重构（无行为变更）
- [ ] `docs`: 文档更新
- [ ] `test`: 测试补充
- [ ] `chore`: 工程 / 依赖 / CI 维护

## 验证方式 / Verification

<!-- 请列出你在本地运行并通过的命令，以及手测场景 -->

- [ ] `npm run verify`（前端 lint / i18n / UI / 文档审计 / 错误码文档校验 / 单测 / 构建）
- [ ] `npm run verify:rust`（`cargo fmt --check` / `clippy -D warnings` / `cargo test`）
- [ ] 手动验证（请简述操作系统与操作步骤）：

## 提交前自查 / Checklist

- [ ] 保持 PR 聚焦单一主题，未夹带无关改动
- [ ] 若改动可见文案或错误码：已同步补齐 `zh-CN` / `zh-TW` / `en` 三语词典，并运行 `npm run docs:i18n` 提交重新生成的 `docs/ERROR_CODES.md`
- [ ] 若增删 Tauri Command：已同步 `src-tauri/src/lib.rs`、`src-tauri/build.rs`、`src-tauri/capabilities/default.json`、`src-tauri/capabilities/tray.json`（以及最小权限 `src-tauri/capabilities/capsule.json`）
- [ ] 若改动插件、SSE 转换或 Agent 挂载：已确认 Golden 回归测试通过（如刻意变更已人工核对 diff）
- [ ] 若改动架构、厂商、插件协议或新增文档：已同步相关文档与 `docs/INDEX.md`，且未在文档正文写入易变数字
- [ ] 确认未提交任何真实 Token、Cookie、API Key、`qwitch.db`、导出备份或未脱敏数据
