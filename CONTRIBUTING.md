# 贡献指南

感谢你关注并愿意参与 **Qwitch** 的开源协作！

> **English summary**: Contributions (issues, plugins, translations, docs, and PRs) are welcome.
> Please keep changes aligned with Qwitch's local-first scope (no cloud sync, team sharing, remote public gateway, bulk registration, or bypassing provider billing/limits).
> Read [AGENTS.md](AGENTS.md) for engineering guardrails, run `npm run verify:all` before opening a PR, use Conventional Commits (`feat:`, `fix:`, `docs:`, etc.), and never attach real tokens, cookies, API keys, or `qwitch.db` files.
> For security vulnerabilities, see [SECURITY.md](SECURITY.md) instead of opening a public issue.

## 1. 参与方式

无论你是否写 Rust / React，都可以用以下方式帮助项目变得更好：

- **反馈问题与建议**：通过 GitHub Issues 提交 Bug 报告、功能建议或新工具适配申请（提交前请先脱敏敏感信息，并查阅 [错误码手册](docs/ERROR_CODES.md)）。
- **适配新订阅工具 / Agent 插件**：
  - 内置厂商路径、加密与协议约定见 [内置适配器规范](docs/ADAPTER_SPEC.md)
  - 外部声明式与脚本插件协议见 [插件架构设计](docs/PLUGIN_ARCHITECTURE_DESIGN.md)（唯一权威源）及 [`qwitch-plugins/README.md`](qwitch-plugins/README.md)
- **三语本地化（`zh-CN` / `zh-TW` / `en`）**：新增或润色文案请遵循 [国际化规范](docs/I18N_GUIDE.md)。
- **界面与文档改进**：视觉与动效请遵守 [UI 设计系统](docs/UI_SYSTEM.md) 中的 WebView2 性能红线；文档状态与维护规则见 [文档索引](docs/INDEX.md)。

## 2. 项目边界（非目标）

在投入较大代码改动前，请先确认需求符合 Qwitch 的核心定位，建议先开 Issue 讨论：

- **本地优先**：数据、凭据与网关均运行于本机回环地址，不做云端同步、账号托管、团队共享或公网远程网关。
- **合规使用**：仅用于管理本人合法持有的账号；不接受批量注册、倒卖、绕过计费或规避平台风控相关的功能。
- **不破坏现有契约**：不擅自偷换模型、不跨工具静默顶替凭据、不默认开启后台高频轮询。

## 3. 本地开发环境

### 前置依赖

- **Node.js** 22+（与 CI 一致）
- **Rust** 1.88+（含 `rustfmt` 与 `clippy`）
- **Tauri v2** 系统构建依赖（macOS 需 Xcode Command Line Tools；Windows 需 MSVC Build Tools 与 WebView2）

### 常用启动命令

```bash
# 安装前端依赖
npm ci

# 仅前端浏览器 Mock 预览（无需编译 Rust，适合调试 UI、文案与布局）
npm run dev

# 完整桌面端调试（前后端联动）
npm run tauri dev
```

更多工程结构与唯一真相源说明，请直接阅读 [AGENTS.md](AGENTS.md)——那是面向人类与 AI 贡献者的开工手册。

## 4. 工程红线

提交代码前请务必留意以下三条约束（CI 会强制拦截违规改动）：

1. **增删 Tauri Command 需同步三处**：`src-tauri/src/lib.rs` 注册、`src-tauri/build.rs` 白名单、`src-tauri/capabilities/default.json` 授权（同时覆盖 `main` 与 `tray` 窗口）；供胶囊窗口使用的命令再同步最小权限 `src-tauri/capabilities/capsule.json`；`src-tauri/capabilities/tray.json` 只保留托盘额外窗口权限（由 `src-tauri/tests/command_acl.rs` 校验；不要手改构建生成的权限目录）。
2. **改动插件、SSE 转换或 Agent 挂载后需跑 Golden 回归**：执行 `cd src-tauri && cargo test`。如属有意变更，请按 `AGENTS.md` 说明更新基线并人工核对 diff。
3. **文案、视觉与文档规范**：
   - 可见文案必须走 `t()` 并同步补齐 `zh-CN`、`zh-TW`、`en` 三语词典（不要在 TSX 或 `*_META` 中硬编码中文）。
   - 修改词典后必须运行 `npm run docs:i18n` 重新生成 [docs/ERROR_CODES.md](docs/ERROR_CODES.md) 并一并提交，**禁止手改**该生成物。
   - 样式与动效需满足 `npm run audit:ui` 的性能检查。
   - 新增或迁移 Markdown 文档时，请在 [docs/INDEX.md](docs/INDEX.md) 登记；正文不要手抄易变数字（如命令数、厂商数、Agent 数、错误码条数、schema 版本号），一律指向代码真相源。

## 5. 提交前门禁

在发起 PR 前，请在本地跑通与 CI 对齐的验证命令：

```bash
# 一次跑完全部前端与 Rust 检查
npm run verify:all
```

也可以分开执行：

```bash
# 前端：lint + i18n/UI/文档/协议样本审计 + 错误码文档校验 + Vitest + 构建
npm run verify

# Rust：cargo fmt --check + clippy -D warnings + cargo test
npm run verify:rust

# 依赖安全审计（需本机已安装 cargo-audit）
npm run verify:audit
```

> CI 会在 Linux 上执行前端门禁与 `audit` job（shellcheck + cargo audit），并在 macOS 与 Windows 上执行 Rust 门禁与 Tauri 无打包构建冒烟。

## 6. 分支、提交与 PR 规范

- 从最新的 `main` 拉取功能或修复分支（例如 `feat/adapter-xxx`、`fix/gateway-timeout`、`chore/update-docs`）。
- 提交信息使用 Conventional Commits 前缀：`feat:`、`fix:`、`docs:`、`refactor:`、`test:`、`chore:`、`polish:`。
- 保持 PR 聚焦单一主题；在 PR 描述中按模板填写变更摘要、关联 Issue、验证方式及截图（如有 UI 变动）。
- **严禁提交**真实 Token、Cookie、API Key、`qwitch.db`、导出备份或包含个人隐私的抓包文件。

## 7. 行为准则与安全报告

- 参与社区交流请遵守 [行为准则](CODE_OF_CONDUCT.md)。
- 若发现安全漏洞或凭据泄露风险，请勿公开提交 Issue，请参阅 [安全策略](SECURITY.md) 通过私密通道报告。
