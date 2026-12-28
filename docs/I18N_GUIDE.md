# Qwitch i18n 贡献指南

Qwitch 支持 `zh-CN`、`zh-TW`、`en` 三种语言。所有用户可见文案必须走词典或错误码协议，禁止在后端/前端直接拼接中文成品串。

## 1. 文件与命令

| 用途 | 路径 |
|---|---|
| 简体中文词典（基准） | `src/i18n/locales/zh-CN.ts`（汇总入口）+ `src/i18n/locales/zh-CN/*.ts`（按域拆分） |
| 繁体中文词典 | `src/i18n/locales/zh-TW.ts` + `src/i18n/locales/zh-TW/*.ts` |
| 英文词典 | `src/i18n/locales/en.ts` + `src/i18n/locales/en/*.ts` |
| 错误码渲染 | `src/i18n/backendErrors.ts` |
| 统一错误码 | `src/i18n/unifiedErrors.ts` |

词典按语种加载：`zh-CN` 既是基准词典又是缺键回落源，随首屏加载；`zh-TW` / `en`
走 `import()` 按需拉取（`src/i18n/index.ts` 的 `ensureLocaleLoaded`），首屏因此不必
解析三份词典。`t()` 保持同步签名——语种未就位时回落简中，语言包到位后版本号变化
会让 `useI18n` 的订阅者重渲。单测由 `src/i18n/testSetup.ts` 预加载三份词典。

词典按 `key` 的一级前缀拆成域文件（`err` / `agents` / `pool` / `dashboard` / `settings` …），
键少的域并入同名语种的 `misc.ts`。新增文案时改对应的域文件即可，**汇总入口**
（`zh-CN.ts` 等）必须登记该域文件，否则文案不生效——`npm run audit:i18n` 会检查这一点。

```bash
npm run audit:i18n   # Rust ERR_* 覆盖 + 三语词典质量 + t()/translate()/tn() 占位符审计 + TS/TSX 硬编码中文 + `*_META` 表内嵌中文 + Rust 硬编码中文
npm run docs:i18n    # 生成 docs/ERROR_CODES.md
npm run verify       # lint + audit:i18n + audit:ui + audit:docs + audit:fixtures + docs:i18n:check + 单测 + 构建
```

## 2. 新增文案

1. 先加 `zh-CN` 键，再补 `zh-TW`、`en`，三语键必须完全一致。
2. 占位符只使用 `{name}` 形式，三语占位符集合必须一致。
3. 英文禁止残留中文；语言名称及短标签（`简体中文` / `繁體中文` / `简` / `繁`，对应 `onboarding.langZhCNShort` / `onboarding.langZhTWShort`）是唯一例外。
4. 动态 key（如 `settings.tab.${id}`）必须加守卫测试，列出所有合法 ID。
5. 元数据表（`*_META`）只放样式与词典键，可见文案一律走 `t()`——表内内嵌中文会被 `npm run audit:i18n` 拦下。
6. `.ts` / `.tsx` 产品代码里的字符串/模板字面量同样会被规则 1 扫描（TSX 跳过 JSX 属性避免与规则 1 重复；`context/`、`domain/` 等）；确属解析关键字、内部日志或预览夹具的例外，在 `scripts/i18n-hardcoded-audit.mjs` 的 `ALLOW` 表登记并写明理由，过期登记会失败。
7. Rust 侧同样受 `npm run audit:i18n` 约束：见 §3 的「Rust 侧硬编码中文」。

## 3. 后端错误码协议

后端返回字符串，前端统一渲染：

```text
ERR_<CODE>              // 无附加上下文
ERR_<CODE>|<detail>     // | 后是技术细节
```

- Rust 侧新增 `ERR_*` 后，必须在三语词典补 `err.<code>`。
- 模板需要技术细节时写 `{detail}`；没有占位符时前端会把 detail 附在末尾。
- 组合消息可以嵌套 `ERR_*`，`localizeBackendError` 会递归渲染到第 3 层。
- 统一错误码 `ERR_UNIFIED_*` 走 `unifiedErrors.ts`，不要重复加词典键。
- 内部日志、解析关键字、测试夹具、持久化标签（如自动账号名）不纳入 UI 文案迁移。
- detail 里不要拼中文成品串：需要展示的枚举值给语言无关 slug（如 `t1_primary`），由前端查词典渲染。
- 存储层错误在 `Display` 里就带码（SQLite / 加解密 / 反序列化 / 记录不存在四种），因为命令层统一 `map_err(|e| e.to_string())` —— 改这一处即可覆盖几十个命令。
- `StorageError::Validation` 承载的是**用户可见的校验结论**，所以它的内容必须是业务码（如 `ERR_PLAN_NAME_REQUIRED`），原始中文提示一律迁到三语词典的 `err.<code>`；`Validation` 自身不加 `ERR_STORAGE_*` 前缀，否则码里套码。判定标准很简单：这句话如果会出现在界面上，它就是文案而不是日志。

### Rust 侧硬编码中文

`scripts/rust-i18n-audit.mjs` 扫描 `src-tauri/src` 的中文字面量，允许类别只有四类：

1. 测试代码（`#[cfg(test)]` 项、`*_tests.rs` / `tests.rs`、`tests/` 目录下的主题文件、`probe_support.rs`）；
2. 日志宏实参（`eprintln!` / `println!` / `log::` / `tracing!` 等）；
3. 原生层词典 `src-tauri/src/i18n.rs`（托盘菜单 / 信任对话框）；
4. 与上游原文做比较或替换的解析关键字（`.contains(` / `.starts_with(` / `==` 等）。

其余字面量必须登记在基线里。基线是棘轮：存量登记在册，新增即失败；迁移掉一条后运行
`node scripts/rust-i18n-audit.mjs --update` 收紧。当前存量已清零，因此不再保留空的基线文件；
若未来确需登记存量，`--update` 会重新生成。

## 4. 术语表

| zh-CN | zh-TW | en |
|---|---|---|
| 账号 | 帳號 | account |
| 插件 | 外掛 | plugin |
| 网关 | 網關 | gateway |
| 设置 | 設定 | settings |
| 默认 | 預設 | default |
| 网络 | 網路 | network |
| 保存 | 儲存 | save |
| 加载 | 載入 | load |
| 删除 | 刪除 | delete |
| 创建 | 建立 | create |
| 错误 | 錯誤 | error |
| 日志 | 日誌 | log |
| 客户端 | 用戶端 | client |
| 路径 | 路徑 | path |
| 配置 | 設定 | config |
| 显式 | 明確 | explicit |

`npm run audit:i18n` 会拦截上表中的简体词误入 `zh-TW`。

## 5. 常见坑

- `t()` 对未登记键会回显键名；不要用裸字符串冒充 key。
- 不要在 Rust 里拼接中文句子再返回前端；返回 `ERR_*` 码。
- 不要把 `ERR_*` 码直接展示给用户；统一走 `localizeBackendError`。
- 新增语言时，先补全三语对齐测试与术语表，再接入设置页语言选择。
