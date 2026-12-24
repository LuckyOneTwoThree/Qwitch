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

- `schemaVersion` 必须等于主仓 Rust 常量 `plugins::MANIFEST_SCHEMA_VERSION`（以主仓为准，不在此写死数字）；
- `id` 匹配 `^[a-z0-9][a-z0-9_-]{0,63}$`，全仓唯一；
- `version` / `minQwitchVersion` 必须是合法 semver；
- external 插件 `transport` 只能是 `declarative` 或 `subprocess`；
- `subprocess` 的 `entry.command` 只允许受控解释器（`node` / `python3` 等）或插件目录内脚本；
- `egress` / `hybrid` 必须声明 `egressProfile.wireProtocols`；
- `ingress` / `hybrid` 必须声明 `ingressProfile.wireProtocols`；
- `brand.icon` 使用插件内相对路径，不得超过 256KB，不得引用主程序 `/icons/...`。
