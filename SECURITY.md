# 安全策略 / Security Policy

Qwitch 在本地管理用户的 AI 账号凭据、加密数据库与回环网关，我们非常重视项目的安全性与用户隐私保护。

## 支持的版本 / Supported Versions

目前仅对以下版本提供安全修复：

| 版本 / Version | 支持状态 / Supported |
| --- | --- |
| 最新正式版（[Releases](https://github.com/LuckyOneTwoThree/Qwitch/releases/latest)） | ✅ |
| `main` 分支 | ✅ |
| 更早的历史版本 | ❌（请升级至最新版） |

## 报告安全漏洞 / Reporting a Vulnerability

**请不要在公开的 Issue、PR 或社区帖子中披露尚未修复的安全漏洞。**

报告时请勿附带任何真实的 Token、Cookie、API Key、主密钥、`qwitch.db` 数据库或导出的加密备份文件；如确需样例数据，请先构造虚拟值或彻底脱敏。

请通过 GitHub 私密安全通告渠道提交漏洞详情：

- **私密提交入口**：[Report a vulnerability](https://github.com/LuckyOneTwoThree/Qwitch/security/advisories/new)

请在报告中尽量包含：

1. 漏洞类型与影响范围（例如凭据泄露、权限绕过、命令注入、插件沙箱逃逸、网关鉴权问题等）；
2. 受影响的 Qwitch 版本与操作系统；
3. 最小复现步骤或概念验证（PoC，请确保不含真实他人或生产凭据）；
4. 你建议的修复思路（如有）。

维护者将在看到报告后尽快确认并评估严重程度，在发布修复后视报告者意愿在致谢或安全通告中署名。

---

## 安全模型与信任边界 / Security Model & Boundaries

为避免误报，以下说明 Qwitch 当前的设计边界与已知限制：

- **本地存储与加密**：账号凭据使用 AES-256-GCM 加密后写入本机 SQLite，主密钥优先存入操作系统钥匙串；跨机导出备份采用口令加密。
- **本地回环网关**：网关默认关闭，开启后仅绑定 `127.0.0.1` 本机回环地址，并为不同接入 Agent 分配独立令牌；不支持公网暴露。
- **外部插件与权限隔离**：外部插件默认不加载，需用户显式导入与启用；敏感写操作（如每日签到）需显式授权。但用户自行导入并信任的外部脚本插件本质上在本机运行，请仅安装来源可信的插件。
- **安装包签名状态**：默认未签名（macOS 支持可选的 Apple 签名 / 公证流程，由发布配置开关控制）；Windows 发布包附带 `SHA256SUMS` 供校验完整性。
- **客户端凭据交互**：切号与导入需读写目标桌面/CLI 客户端的本机配置文件或会话存储，属于项目核心能力；若你发现非预期路径读写或权限扩大，请按上述私密渠道报告。

---

## English Summary

- Only the latest release and `main` branch receive security fixes.
- **Do not** disclose vulnerabilities publicly in issues or PRs, and **never** attach real tokens, cookies, API keys, `qwitch.db`, or backup archives.
- Report vulnerabilities privately via [GitHub Security Advisories](https://github.com/LuckyOneTwoThree/Qwitch/security/advisories/new), including affected version, OS, impact, and minimal reproduction steps.
- By design: credentials are encrypted locally with AES-256-GCM (master key stored via OS keychain when available), the local gateway is disabled by default and binds strictly to `127.0.0.1`, external plugins are opt-in, and release installers are unsigned by default (macOS supports an optional signing/notarization flow; Windows releases include `SHA256SUMS`).
