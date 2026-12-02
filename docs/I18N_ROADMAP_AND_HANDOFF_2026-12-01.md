# Qwitch 三语本地化（zh-CN / zh-TW / en）方案与交接罗盘

> **生成时间**：2026-12-01（同日二次复核更新）  
> **当前分支**：`main`（已推送到 `origin/main`，以 `git log` 为准）  
> **当前状态**：Phase 5 已全部落地并通过全栈验证。第 6 节列出的 P0/P1/P2 缺口均已清零，保留项仅限功能性解析串、审计日志正文与生成脚本内部文案（见第 7 节）。

---

## 1. 任务目标与核心架构决策

### 1.1 目标
为 Qwitch（Tauri v2 + React 18 + Rust）落地 **简体中文（`zh-CN`）**、**繁体中文（`zh-TW`）**、**英文（`en`）** 全栈三语适配，且**首次启动默认语言偏好为 `"system"`（跟随系统）**。

### 1.2 语言解析规则与测试回退策略
- **配置值**：`LocalePreference = "system" | "zh-CN" | "zh-TW" | "en"`，默认 `"system"`。
- **系统语言解析（`resolveLocale`）**：
  - `zh-TW`、`zh-HK`、`zh-MO`、`zh-Hant*` -> `"zh-TW"`
  - 其他 `zh*` -> `"zh-CN"`
  - 其他语言 -> `"en"`
- **Vitest 测试环境回退**：在 `import.meta.env.MODE === "test"` 下，若未显式设置 `localStorage("qwitch.locale")`，`"system"` 默认回退为 `"zh-CN"`，以保持既有中文断言测试稳定。

### 1.3 核心前端 i18n 模块
- `src/i18n/index.ts`：导出 `t(key, vars?, localeOverride?)`、`useI18n()`、`setGlobalLocale()`、`resolveLocale()`、`normalizeLocalePreference()`、`LOCALE_STORAGE_KEY`、`formatNumber()`、`formatTime()`、`formatDateTime()`。
- `src/i18n/locales/{zh-CN,zh-TW,en}.ts`：三语词典文件，所有 UI 文案与占位符集中维护。
- `src/i18n/i18n.test.ts`：强校验三份词典的 Key 集合 100% 对齐、非空校验以及 `{var}` 占位符集合一致。
- **繁中字体栈**：`html:lang(zh-TW)` 启用繁中优先字体栈（PingFang TC / Microsoft JhengHei / Noto Sans TC）。

---

## 2. 总进度总览（4 阶段）

| 阶段 | 范围与主要内容 | 状态 | Git Commit | 验收情况 |
| :--- | :--- | :--- | :--- | :--- |
| **Phase 1** | 核心 i18n 引擎、`AppSettings.locale = "system"`、繁中字体栈、设置页语言切换器、Rust `AppSettingsDto.locale` 持久化 | ✅ 已完成并推送 | `9da5b91` | `npm test` (36 files / 232 tests)、`npm run lint`、`npm run build`、`cargo check` 通过 |
| **Phase 2** | 主框架与核心页面：`App.tsx`、`Dashboard.tsx`、`TrayPopover.tsx`、`AccountCard.tsx`、`AccountLedger.tsx`、`AccountDrawer.tsx`、`CommandPalette.tsx`、`BatchClaimBanner.tsx`、`ColdSwitchModal.tsx`、`StatusBadge.tsx`、`UpdateBanner.tsx`、`UpdateCard.tsx`、`src/domain/time.ts`、`ledgerModel.ts` | ✅ 已完成并推送 | `75895fe` | `npm test` (36 files / 232 tests)、`npm run lint` (0 warnings)、`npm run build` 通过 |
| **Phase 3** | 全量二级视图与弹窗：`ConfirmDialog.tsx`、`ErrorBoundary.tsx`、`WindowsWindowControls.tsx`、`CompatibilityBadge.tsx`、`PluginCenterCard.tsx`、`GatewayPortModal.tsx`、`ConfigDiffModal.tsx`、`PoolSimulationModal.tsx`、`ImportAccountModal.tsx`、`src/pages/dashboard/types.ts`、`LogsView.tsx`、`RoutingTraceView.tsx`、`ApiAssetsView.tsx`、`ApiProviderModal.tsx`、`SettingsView.tsx`、`AgentBindingsView.tsx`、`Dashboard.tsx` 中 `autoStartDescription` | ✅ 已完成并推送 | `599a5f8` | `npm test` (36 files / 232 tests)、`npm run lint` (0 warnings)、`npm run build` 通过 |
| **Phase 4** | Store Toast 接入、Rust 原生托盘菜单与信任弹窗三语化、多语言组件渲染与格式化单测、全栈验收 | ✅ 已完成（未提交） | 待提交 | `npm test` 37 files / 238 tests、`npm run lint` 0 warning、`npm run build`、`cargo test --lib` 405 passed、`cargo clippy -D warnings` 通过 |

---

## 3. 当前 Git 工作区状态

- **分支**：`main`，`HEAD = 599a5f8`
- **工作区未提交改动（Phase 4 + 复核补齐）**：
  - 三语词典：`src/i18n/locales/{zh-CN,zh-TW,en}.ts`
  - Store/Hook：`useSettingsStore.ts`、`useUpdateActions.ts`、`useLogStore.ts`、`useApiProviderStore.ts`、`useAccountStore.ts`
  - 页面/组件：`ApiAssetsView.tsx`、`ApiProviderModal.tsx`、`ImportAccountModal.tsx`、`ToastViewport.tsx`、`BatchClaimBanner.tsx`、`PluginCenterCard.tsx`
  - Rust：新增 `src-tauri/src/i18n.rs`；修改 `lib.rs`、`commands/settings.rs`、`domain/pools.rs`（仅类型别名，消除 clippy 复杂度告警）
  - 测试：新增 `src/i18n/components.test.tsx`，扩展 `src/i18n/i18n.test.ts`

### 已就绪的 `toast.*` 词典键清单（共 42 个，已在三语词典中对齐）

- **Settings (`useSettingsStore.ts`)**：
  - `toast.pluginTrustDenied` (`{id}`, `{err}`)
  - `toast.settingsSaved`
  - `toast.settingsSaveFailed` (`{err}`)
- **Update (`useUpdateActions.ts`)**：
  - `toast.updateOpenUrlFailed` (`{err}`)
  - `toast.updateIncompleteInfo`
  - `toast.updateFailed` (`{err}`)
  - `toast.updateInstallLabel` (`{version}`)
  - `toast.updateDownloadLabel` (`{version}`)
- **Logs (`useLogStore.ts`)**：
  - `toast.logsRefreshFailed` (`{err}`)
  - `toast.logsLoadMoreFailed` (`{err}`)
  - `toast.logsArchiveNone`
  - `toast.logsArchiveDone` (`{count}`)
  - `toast.logsArchiveFailed` (`{err}`)
  - `toast.logsRestoreNone`
  - `toast.logsRestoreDone` (`{count}`)
  - `toast.logsRestoreFailed` (`{err}`)
  - `toast.logsDeleteNone`
  - `toast.logsDeleteDone` (`{count}`)
  - `toast.logsDeleteFailed` (`{err}`)
  - `toast.logsExportDoneArchived` (`{count}`, `{file}`)
  - `toast.logsExportDoneFile` (`{count}`, `{file}`)
  - `toast.logsExportFailed` (`{err}`)
  - `toast.logsExportEmpty`
  - `toast.logsExportDoneAndArchived` (`{count}`)
  - `toast.logsExportDoneCount` (`{count}`)
- **API Providers (`useApiProviderStore.ts`)**：
  - `toast.apiProviderSaved` (`{name}`)
  - `toast.apiProviderSaveFailed` (`{err}`)
  - `toast.apiProviderDeleted`
  - `toast.apiProviderDeletedWithKeys`
  - `toast.apiDeleteFailed` (`{err}`)
  - `toast.apiToggleFailed` (`{err}`)
  - `toast.apiKeyAddedPreview` (`{preview}`)
  - `toast.apiKeyAddedLabel` (`{label}`)
  - `toast.apiKeyAddFailed` (`{err}`)
  - `toast.apiKeyUpdated`
  - `toast.apiKeyUpdatedLabel` (`{label}`)
  - `toast.apiKeyUpdateFailed` (`{err}`)
  - `toast.apiModelsSaved` (`{count}`)
  - `toast.apiCustomModelsSaved` (`{count}`)
  - `toast.apiModelsSaveFailed` (`{err}`)

---

## 4. Phase 4 执行记录（已完成，保留作交接参考）

> 下列 Step 4.1–4.6 已于 2026-12-01 全部执行完毕。实际实现与最初的差异：
> - Rust 未引入 `sys-locale` 依赖：`system` 优先读平台区域设置（macOS `defaults read -g AppleLocale`、Windows 注册表 `Control Panel\International`），再回退 `LC_ALL` / `LC_MESSAGES` / `LANG`。
> - 插件取消判断改为多语言兼容（`PluginCenterCard` 不再只认中文「已取消」）。
> - 额外补齐了账号域 Toast、API 资产页、导入弹窗、Toast 关闭按钮、批量进度 aria 等审计缺口。

### Step 4.1：前端 Store / Hook 接入 `toast.*` 文案

1. **`src/context/useSettingsStore.ts`**
   - 从 `../i18n` 引入 `t`。
   - 替换以下位置：
     - L191-194：`toast.pluginTrustDenied` (`{ id, err: String(err) }`)
     - L223 & L255：`toast.settingsSaved`
     - L233：`toast.settingsSaveFailed` (`{ err: String(err) }`)

2. **`src/context/useUpdateActions.ts`**
   - 从 `../i18n` 引入 `useI18n`（推荐用 `const { t } = useI18n();`，使 `primaryLabel` 在语言切换时即时响应）。
   - 替换以下位置：
     - L30：`toast.updateOpenUrlFailed` (`{ err: String(err) }`)
     - L55：`toast.updateIncompleteInfo`
     - L69：`toast.updateFailed` (`{ err: String(err) }`)
     - L74-76：`toast.updateInstallLabel` / `toast.updateDownloadLabel` (`{ version: updateInfo?.latestVersion ?? "" }`)

3. **`src/context/useLogStore.ts`**
   - 从 `../i18n` 引入 `t`。
   - 替换全部 19 处提示文案：
     - L69：`toast.logsRefreshFailed` (`{ err: String(err) }`)
     - L99：`toast.logsLoadMoreFailed` (`{ err: String(err) }`)
     - L142：`toast.logsArchiveDone` (`{ count }`)
     - L148 & L170：`toast.logsArchiveNone`
     - L154：`toast.logsArchiveFailed` (`{ err: String(err) }`)
     - L186：`toast.logsRestoreDone` (`{ count }`)
     - L192 & L211：`toast.logsRestoreNone`
     - L197：`toast.logsRestoreFailed` (`{ err: String(err) }`)
     - L227：`toast.logsDeleteDone` (`{ count }`)
     - L233 & L248：`toast.logsDeleteNone`
     - L238：`toast.logsDeleteFailed` (`{ err: String(err) }`)
     - L267-269：`toast.logsExportDoneArchived` / `toast.logsExportDoneFile` (`{ count: res.count, file: fileName }`)
     - L273：`toast.logsExportFailed` (`{ err: String(err) }`)
     - L284：`toast.logsExportEmpty`
     - L310：`toast.logsExportDoneAndArchived` (`{ count: targetItems.length }`)
     - L312：`toast.logsExportDoneCount` (`{ count: targetItems.length }`)

4. **`src/context/useApiProviderStore.ts`**
   - 从 `../i18n` 引入 `t`。
   - 替换全部 16 处提示文案：
     - L118 & L124：`toast.apiProviderSaved` (`{ name: ... }`)
     - L127：`toast.apiProviderSaveFailed` (`{ err: String(err) }`)
     - L138：`toast.apiProviderDeleted`
     - L144：`toast.apiProviderDeletedWithKeys`
     - L147：`toast.apiDeleteFailed` (`{ err: String(err) }`)
     - L169：`toast.apiToggleFailed` (`{ err: String(err) }`)
     - L210：`toast.apiKeyAddedPreview` (`{ preview: maskApiKeyPreview(input.apiKey) }`)
     - L216：`toast.apiKeyAddedLabel` (`{ label: acc.label }`)
     - L219：`toast.apiKeyAddFailed` (`{ err: String(err) }`)
     - L229：`toast.apiKeyUpdated`
     - L235：`toast.apiKeyUpdatedLabel` (`{ label: acc.label }`)
     - L238：`toast.apiKeyUpdateFailed` (`{ err: String(err) }`)
     - L251：`toast.apiModelsSaved` (`{ count: models.length }`)
     - L260：`toast.apiCustomModelsSaved` (`{ count: models.length }`)
     - L263：`toast.apiModelsSaveFailed` (`{ err: String(err) }`)

---

### Step 4.2：新增 Rust 轻量本地化模块 `src-tauri/src/i18n.rs`

1. 定义 `ResolvedLocale` 枚举：`ZhCn`、`ZhTw`、`En`。
2. 实现 `resolve_locale(pref: &str) -> ResolvedLocale`：
   - 显式值 `"zh-CN"` / `"zh-TW"` / `"en"` 直接映射。
   - `"system"` 或未知值读取系统环境变量（如 `LC_ALL` / `LC_MESSAGES` / `LANG`，及平台 OS locale 回退），按 `zh-TW`/`zh-HK`/`zh-MO`/`zh-Hant` -> `ZhTw`、其余 `zh` -> `ZhCn`、其他 -> `En` 解析。
3. 定义并实现：
   - `pub struct TrayStrings { pub show_main: &'static str, pub open_agents: &'static str, pub toggle_gateway: &'static str, pub quit: &'static str, pub tooltip: &'static str }`
   - `pub fn tray_strings(locale: ResolvedLocale) -> TrayStrings`
   - `pub fn plugin_trust_dialog(locale: ResolvedLocale, adapter_id: &str, ...) -> (String, String)`（标题与正文，对应 `request_plugin_trust` 弹窗）
   - `pub fn plugin_trust_cancelled(locale: ResolvedLocale) -> &'static str`
4. 编写 `#[cfg(test)] mod tests` 单元测试：覆盖 `resolve_locale` 各分支以及三语 `tray_strings` / `plugin_trust_dialog` / `plugin_trust_cancelled` 非空校验。

---

### Step 4.3：Rust 托盘初始化与动态切换（`src-tauri/src/lib.rs`）

1. 在文件顶部注册 `pub mod i18n;`。
2. 抽取辅助函数：
   - `build_tray_menu(app: &tauri::AppHandle, locale_pref: &str) -> tauri::Result<(Menu<tauri::Wry>, &'static str)>`（返回菜单与 tooltip 文案）。
   - `pub fn refresh_tray_locale(app: &tauri::AppHandle, locale_pref: &str)`：通过 `app.tray_by_id("qwitch-tray")` 重建菜单并调用 `set_menu` 与 `set_tooltip`。
3. 修改 `setup` 中 L491-520 托盘初始化：读取数据库已保存的 `AppSettingsDto.locale`（默认 `"system"`），改用 `build_tray_menu` 与动态 tooltip。

---

### Step 4.4：Rust 插件信任弹窗与设置保存联动（`src-tauri/src/commands/settings.rs`）

1. **`request_plugin_trust`（L85-131）**：
   - 读取 `load_app_settings(&state.db)` 的 `locale`。
   - 使用 `crate::i18n::plugin_trust_dialog` 填充 `rfd::MessageDialog` 的标题与正文，取消时返回 `crate::i18n::plugin_trust_cancelled(locale)`。
2. **`save_app_settings`（L390-392）**：
   - 当 `settings.locale != previous.locale` 时，在主线程调度调用 `crate::refresh_tray_locale(&app, &settings.locale)`，确保托盘菜单和 tooltip 在切换语言后即时更新。

---

### Step 4.5：扩展多语言自动化测试（`src/i18n/i18n.test.ts`）

在保留现有词典键对齐和 `resolveLocale` / `setGlobalLocale` 测试的基础上，新增：
1. React 组件在 `"en"` 与 `"zh-TW"` 下的渲染与切换断言（例如 `AccountStatusBadge` / `ClaimStatusBadge` / `UpdateBanner`）。
2. `formatNumber` 与 `formatTime` 在三语下的格式化断言。

---

### Step 4.6：全栈验收与 Git 提交推送

依次执行以下命令并确认全部通过：
1. `npm test`
2. `npm run lint`（`eslint src --max-warnings=0`）
3. `npm run build`（`tsc && vite build`）
4. `cargo test --manifest-path src-tauri/Cargo.toml`

全部通过后提交并推送到 GitHub：
```bash
git add -A
git commit -m "feat(i18n): 完成 Store 提示、Rust 原生托盘/弹窗三语适配与多语言测试"
git push origin main
```

---

## 5. 已知坑点与编码约束（Pitfalls）

1. **React Compiler ESLint 规则（`eslint-plugin-react-hooks` v7）**：禁止将 `useI18n()` 返回的 `t` 放入 `useMemo(..., [t])` 依赖数组中；依赖 `t(...)` 的派生文本请直接用普通表达式计算。
2. **零警告 Lint 门禁**：`npm run lint` 开启了 `--max-warnings=0`，必须及时清理所有未使用的 import 或变量。
3. **词典严格对齐校验**：`src/i18n/i18n.test.ts` 会校验 `zh-CN.ts`、`zh-TW.ts`、`en.ts` 的 Key 与 `{placeholder}` 完全一致，新增或改动任何 Key 都必须三语同步。
4. **macOS 托盘主线程约束**：在 Tauri/macOS 上更新原生菜单与 tooltip 必须通过 `app.run_on_main_thread(...)` 在主线程执行，避免后台异步线程直接操作 AppKit UI 导致崩溃。

---

## 6. 真实进度复核：Phase 5 缺口清单（2026-12-01）

Phase 1–4 的**基础设施与已列范围**已完成，但用 TypeScript AST 对 `src/**/*.{ts,tsx}`（排除词典、测试、mock）做中文字符串扫描后，确认原 Phase 2/3 的「全量完成」结论不成立。以下为**用户可见但尚未国际化**的残留，按优先级分组，供下一轮接力直接开工。

### P0：主账号视图（建议优先）

| 文件 | 残留数（约） | 典型内容 |
| :--- | ---: | :--- |
| `src/components/AccountCard.tsx` | 5 | 读取本机会话失败、账号不匹配提示、设备身份/套餐 tooltip |
| `src/components/ledger/AccountDrawer.tsx` | 26 | 续期方式标签、能力标签、水位提示、重命名整组 aria/placeholder/title |
| `src/components/ledger/AccountLedger.tsx` | 13 | 客户端运行中、水位/查额/领取/切号 tooltip 与 aria |
| `src/components/ledger/ledgerModel.ts` | 11 | 水位等级（阻断/危急/偏低/健康）、排序选项 |
| `src/pages/Dashboard.tsx` | 18 | 搜索关键词表、客户端运行中、加密库说明、模块 aria |
| `src/pages/TrayPopover.tsx` | 2 | 网关监听地址 tooltip、本机挂载账号 aria |
| `src/pages/dashboard/SettingsView.tsx` | 4 | 端口校验与更新提示 |
| `src/pages/dashboard/LogsView.tsx` | 2 | 选择/取消选择日志 aria |
| `src/pages/dashboard/types.ts` | 5 | 操作类型标签（每日签到/额度查询/桌面切号…） |

### P1：号池与 Agent 深度页面（工作量大，需单独排期）

| 文件 | 残留数（约） | 说明 |
| :--- | ---: | :--- |
| `src/pages/dashboard/AgentBindingsView.tsx` | 96 | 调度策略、模型来源、诊断、清除配置、批量同步等 |
| `src/context/usePoolPrototypeStore.tsx` | 151 | 号池 CRUD、网关启停、模型探测、路由演练、Agent 挂载/重启等 Toast 与日志 |

> 这两处不仅是文案，部分字符串参与状态判断或展示结构化摘要（如批量结果解析）。改造时优先把「用户可见 toast / aria / 按钮」抽出，`messageSanitized` 审计日志可继续保持中文，避免破坏日志检索。

### P2：领域元数据与厂商预设

| 文件 | 残留数（约） | 说明 |
| :--- | ---: | :--- |
| `src/types/apiProvider.ts` | 39 | 厂商名称、分类名、tagline（API 资产页与新建弹窗会直接展示） |
| `src/domain/toolRegistry.ts` | 24 | 内置工具名称 / 描述 |
| `src/domain/modelMeta.ts` | 10 | 上下文窗口来源说明 |
| `src/domain/selectors.ts` | 7 | 签到徽标摘要（`1 待补快照` 等，测试有中文断言） |

建议为这些「数据型文案」增加 `nameKey` / `taglineKey` 或 `api.preset.<id>.*` 词典键，而不是在组件里做 id 分支；`selectors` 的摘要若国际化，需同步调整测试与 `BatchClaimBanner` 的解析逻辑。

### 明确保留原文、不建议本轮改动的部分

1. **操作审计日志正文**（`messageSanitized` 与 Rust 端 `append_action_log`）：属于审计数据，不是 UI chrome；保持中文便于跨语言检索与后端日志对齐。
2. **后端命令错误串**（如 `非法或保留的外部插件 ID`）：目前直接透传到 Toast；若要三语化，应在 Rust 侧统一错误码，而不是逐条翻译字符串。
3. **导入弹窗生成的 shell 片段**中的 `echo` / `Write-Error` 文案：属于跨设备执行的技术脚本，改动会影响粘贴即用性。
4. **`ApiProviderModal` 中未被渲染的 `desc` 字段**：当前 UI 只展示 `label`，属于死数据；可在下次清理时直接删除，不必翻译。

### 验收基线（本轮）

- `npm test`：37 files / 238 tests passed
- `npm run lint`：0 warning
- `npm run build`：通过
- `cargo test --lib`：405 passed
- `cargo clippy --all-targets -- -D warnings`：通过

---

## 7. Phase 5 完成记录（2026-12-02）

第 6 节列出的全部缺口已按 P0 → P1 → P2 顺序清零，三语词典新增约 300 个键，`zh-CN` / `zh-TW` / `en` 的 Key 与 `{placeholder}` 严格对齐。

### 7.1 已完成范围

| 分组 | 落地内容 |
| :--- | :--- |
| P0 主账号视图 | `AccountCard` / `AccountDrawer` / `AccountLedger` / `ledgerModel` / `Dashboard` / `TrayPopover` / `SettingsView` / `LogsView` / `dashboard/types` 的用户可见文案、tooltip、aria 与日期/数字格式化全部接入三语；删除两个不再使用的硬编码标签常量。 |
| P1 Agent 与号池 | `AgentBindingsView` 的调度策略、模型来源、诊断、批量同步、清除配置等全部接入；`usePoolPrototypeStore` 的 Toast、探测摘要、网关/号池/Agent 操作提示与路由演练叙事全部接入。`messageSanitized` 审计日志按既定策略保持中文。 |
| P2 数据元信息 | `apiProvider` 厂商名称/分类/tagline、`toolRegistry` 内置工具名称与描述、`modelMeta` 上下文来源说明、`selectors` 签到徽标摘要全部改为词典 getter / `t()`，保持既有中文断言不变。 |
| 收尾 | 插件取消文案、演练示例提示、API 弹窗未使用描述字段、模拟账号额度桶名称与开发日志前缀一并处理。 |

### 7.2 技术约定

- **数据型文案用 getter**：`TOOL_BRAND_META` 与 `API_PROVIDER_PRESETS` 的本地化字段使用对象 getter 调用 `t()`，避免在模块加载时锁定语言；调用方仍读取 `meta.name` / `preset.tagline`，无需改动消费代码。
- **日志与 UI 分离**：`usePoolPrototypeStore` 中区分了用户提示（`notify` / `describeProbeResult`）与 `messageSanitized` 审计正文，后者不翻译，避免破坏日志检索。
- **保留原文清单**：`BatchClaimBanner` / `useFeedbackStore` 的结果解析词、`Dashboard` 的双语搜索同义词、`AccountDrawer` 的 `[aria-label="命令面板"]` 选择器、导入弹窗生成的 shell 片段内部提示均保持原样；这些不是 UI 文案或参与逻辑判断。

### 7.3 验收基线

- `npx tsc --noEmit`：通过
- `npm run lint`（`--max-warnings=0`）：通过
- `npm test -- --run`：37 files / 238 tests passed
- `npm run build`：通过（仅保留既有 chunk > 500 kB 提示）
- `npm audit --omit=dev`：0 vulnerabilities
- `npm run tauri build -- --no-bundle`：通过
- `cargo fmt --check`：通过（修复了自 `9d29ef2` 起遗留的 rustfmt 漂移，这是此前 8 次 CI 失败的直接原因）
- `cargo test --locked --all-targets`：405 + 3 tests passed
- `cargo clippy --locked --all-targets -- -D warnings`：通过（macOS 与 Windows 双平台均通过；Windows 分支的 `i18n.rs` 未使用 import / `needless_return` 已一并修复）
- TypeScript AST 中文扫描：剩余 26 处均为上述保留项，无用户可见硬编码。
