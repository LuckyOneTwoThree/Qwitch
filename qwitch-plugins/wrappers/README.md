# wrappers

用于存放 `transport: subprocess` 插件的包装入口脚本约定。

- 包装脚本必须位于插件目录内，并可由 `node` / `python3` 等受控解释器启动；
- `manifest.json` 的 `entry.args` 只引用插件目录内的相对路径，禁止内联执行参数；
- 包装脚本通过 stdin / stdout 交换 JSON-RPC（见 `egress/codex-sub/plugin.mjs` 示例）；
- 不要在此目录放置跨插件共享的可执行文件，避免打包时越界引用。
