# qwitch-plugins

Qwitch 的插件源目录。插件以 `manifest.json` 声明能力与品牌信息，打包成 `.zip` 后可直接在 Qwitch 插件中心导入，无需重新编译主程序。

> 当前作为 Qwitch 主仓下的自包含子目录维护，可整体拆分到独立仓库；目录内不引入主仓代码，也不嵌套 `.git`。

## 目录结构

```
qwitch-plugins/
├── registry.json          # 插件索引（id / kind / version / path）
├── ingress/<id>/          # Agent 接入类插件
│   └── manifest.json
├── egress/<id>/           # 上游订阅/API 类插件
│   ├── manifest.json
│   └── plugin.mjs         # subprocess 插件入口（如有）
├── wrappers/              # 包装脚本约定与预留目录
└── scripts/
    ├── validate-manifests.mjs
    └── package-plugins.mjs
```

## 命令

```bash
# 校验所有 manifest 与 registry 一致性
node scripts/validate-manifests.mjs

# 只校验（CI PR 使用）
node scripts/package-plugins.mjs --check

# 校验并打包到 dist/<id>-<version>.zip
node scripts/package-plugins.mjs
```

也可以使用：

```bash
npm run validate
npm run check
npm run pack
```

## 新增插件

1. 在 `ingress/<dir>/` 或 `egress/<dir>/` 下创建 `manifest.json`；
2. 在 `registry.json` 的 `plugins` 中登记 `id`、`kind`、`version`、`path`；
3. 运行 `npm run validate`；
4. 提交 PR，CI 会执行校验并尝试打包。

## manifest 硬约束

- `schemaVersion` 必须等于主仓 Rust 常量 `plugins::MANIFEST_SCHEMA_VERSION`（脚本直接从 Rust 源码读取；插件仓库脱离主仓单独分发时回退基线值并告警）；
- `id` 匹配 `^[a-z0-9][a-z0-9_-]{0,63}$`，全仓唯一；不得与内置入口 ID 归一化后冲突（`_` → `-`），不得等于内置厂商历史别名，不得使用 `api_*` 或 `custom_api_key` 保留前缀；精确覆盖内置规范 ID 仍受支持（安装时会二次确认）；
- `version` / `minQwitchVersion` 必须是合法 semver；
- external 插件 `transport` 只能是 `declarative` 或 `subprocess`；`egressProfile.authMethods` 不得声明 `webview_oauth`（仅内置厂商可用）；
- `subprocess` 的 `entry.command` 只允许受控解释器（`node` / `python3` 等）或插件目录内脚本；`entry.args` 不得含控制字符或 `..` 越界路径，引用的脚本必须存在于插件目录内；`qwitch-plugins` 校验脚本额外禁止内联执行参数（`-c` / `-e` / `--eval` / `-p` / `--print` / `--command`）；
- `egress` / `hybrid` 必须声明 `egressProfile.wireProtocols`；
- `ingress` / `hybrid` 必须声明 `ingressProfile.wireProtocols`；
- `brand.icon` 支持插件内相对路径、`data:image/...` 或 `https://`，不得超过 256KB，不得使用明文 `http://` 或主程序绝对路径 `/icons/...`；
- `registry.json` 必须与插件目录一一对应：`id` / `kind` / `version` / `path` 与 manifest 一致，不得重复 `id` / `path`，不得有未登记目录；
- 示例插件 ID 使用 `codex_sub_demo` / `qoder_ingress`，避免与内置 `codex_sub` 等规范 ID 混淆。
