<div align="center">

<img src="docs/assets/qwitch-icon.png" alt="Qwitch" width="112" />

# Qwitch

### Local-First AI Subscription Vault & Multi-Agent Gateway.

Track 5h/7d & monthly quotas, switch desktop/CLI logins safely, and route subscriptions + API keys with automatic 429 failover to Claude Code CLI, Codex, OpenCode, and Zed.<br>
Accounts, credentials, and logs stay on your machine—encrypted locally, never uploaded to the cloud.

[![Release](https://img.shields.io/github/v/release/LuckyOneTwoThree/Qwitch?label=release&color=111111)](https://github.com/LuckyOneTwoThree/Qwitch/releases/latest)
[![CI](https://github.com/LuckyOneTwoThree/Qwitch/actions/workflows/ci.yml/badge.svg)](https://github.com/LuckyOneTwoThree/Qwitch/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-MIT-111111)](LICENSE)
![macOS](https://img.shields.io/badge/macOS-000000?logo=apple&logoColor=white)
![Windows](https://img.shields.io/badge/Windows-0078D4?logo=windows&logoColor=white)

**[⬇ Download Release](https://github.com/LuckyOneTwoThree/Qwitch/releases/latest)**

[简体中文](README.md) · **English**

</div>

<details>
<summary>Table of Contents</summary>

- [How It Works](#how-it-works) · [Quick Start](#quick-start) · [Core Capabilities](#core-capabilities)
- [Supported Accounts & Agents](#supported-accounts--agents) · [Security & Privacy](#security--privacy) · [FAQ](#faq)
- [Development](#development) · [Documentation](#documentation) · [Current Limitations](#current-limitations)

</details>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screenshots/dashboard-dark.png?v=2">
  <img src="docs/assets/screenshots/dashboard-light.png?v=2" width="900" alt="Qwitch main window: account quotas, daily check-in status, and desktop account switching">
</picture>

<p align="center"><sub>Main window · Account quotas and daily check-in overview (follows system light/dark theme)</sub></p>


## How It Works

Qwitch brings multi-tool account assets, a local multi-protocol gateway, and Agent config wiring into one desktop app—keeping all traffic on `127.0.0.1` loopback.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/diagrams/architecture-en-dark.svg">
    <img src="docs/assets/diagrams/architecture-en-light.svg" width="900" alt="Qwitch overall architecture: Agents connect via the local 3-protocol gateway and account pool to subscription accounts, API assets, and dual-end plugins">
  </picture>
  <br><sub>Architecture · Agents connect through the local 3-protocol gateway &amp; account pool to subscriptions, API assets, and plugins</sub>
</p>

- **Local Vault**: Accounts, AES-256-GCM encrypted credentials, quota snapshots, and action logs live in local SQLite; the master key prefers your OS keychain.
- **Local Gateway**: Listens only on `127.0.0.1:8187` (off by default), translates bidirectionally between OpenAI Chat, OpenAI Responses, and Anthropic Messages, and routes via per-tool pools with per-agent tokens—never silently substituting tools or swapping models.
- **Agent Wiring**: Writes config transactionally for 7 built-in Agents (Claude Code CLI, Codex CLI & Desktop, OpenCode, Claude Desktop, DeepSeek Harness, MiMo Code, ZCode) plus declarative plugins (e.g. Zed Editor) with encrypted backups, post-write self-checks, and clean restore.
- **Plugin Runtime (Experimental)**: Built-in tools and Agent integrations share the same plugin manifest and compatibility engine; external plugins stay disabled by default.

Built for people juggling multiple AI tools, accounts, or desktop Agents. If you only use one account in one official client, it won't add much. Qwitch intentionally does not do cloud sync, team sharing, remote gateways, or bulk registration, and never bypasses platform billing or limits.

## Quick Start

1. **Install**: Download the installer for your platform from [Releases](https://github.com/LuckyOneTwoThree/Qwitch/releases/latest) (macOS Apple Silicon 11+ / Intel 10.15+, Windows x64 10+).
2. **Import accounts**: Go to **Accounts → Import Account**, pick a tool, and sign in, read from the local client, or paste a token.
3. **Check quotas & claim**: Account cards display quotas, billing cycles, and today's check-in status; click **Claim** or use top-bar batch actions.
4. **Switch desktop accounts**: Click **Switch** to stop the client → back up → write target credentials → relaunch, rolling back automatically on error.
5. **Wire up Agents (optional)**: Start the local gateway (off by default), select models, set defaults and failover order, then restart your Agent client.

> Installers are currently unsigned. On macOS, follow the [FAQ](#faq) if Gatekeeper blocks first launch; on Windows, SmartScreen may prompt "Run anyway". On startup, Qwitch checks GitHub Releases for updates—Windows verifies SHA-256 before auto-updating, while macOS points to the matching architecture installer and Gatekeeper instructions.

## Core Capabilities

### Accounts, Quotas, and Check-ins

- **Three views**: Ledger list (aligned columns, sortable), Grouped (default), and Grid (cards); collapsible sidebar (`⌘\`).
- **Account drawer**: Press `Enter` or double-click to inspect quota buckets, device identity, refresh strategy, and recent actions; press `⌘K` for the command palette to search accounts, claim, refresh, or toggle the gateway.
- **Batch actions**: Select multiple accounts for batch refresh, claim, or disable with live progress and per-item errors; Doubao Work uses manual guided check-in from the account card/drawer and is excluded from batch/auto claims to avoid interrupting active work.
- **Honest status**: Distinguishes "Claimable / Claimed / Unverified / Unsupported" and displays real server numbers without fabricating balances from percentages.
- **Action logs**: Supports archiving, restoration, filtering, export, and configurable retention.

### Desktop Account Switching

Switching is transactional: stop client → encrypt & back up current session → write target credentials → relaunch & verify alive. Any failure or timeout restores the original session. Batch switching runs serially with randomized jitter.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/diagrams/switch-flow-en-dark.svg">
    <img src="docs/assets/diagrams/switch-flow-en-light.svg" width="900" alt="Transactional desktop account switch pipeline: stop client, encrypt backup, write credentials, relaunch, verify alive, with auto rollback on failure">
  </picture>
  <br><sub>Switch pipeline · 5-step transactional flow with automatic rollback on any failure in Steps 02–05</sub>
</p>

### Local Gateway & Account Pools

- **3-protocol translation**: OpenAI Chat, OpenAI Responses, and Anthropic Messages—with streaming and tool calls.
- **10 built-in subscription tools**: All talk to upstreams via native Rust protocols with no third-party bridge (with strict compliance boundaries on Claude Pro/Max).
- **Account pools**: Select accounts within the same tool by priority, remaining quota, or round-robin; session affinity keeps ongoing conversations on the same account to preserve upstream Prompt Cache.
- **Failover**: 429 triggers cooldown & account switch; 401 runs single-flight credential refresh and persists back to the encrypted vault; 502/503 surfaces upstream error summaries; optional API Key fallback.
- **Anti-kick protection**: "Skip active desktop account" is on by default and activates only when the desktop client process is actually running (exempt for LobsterAI and Qoder CN).
- Text-encoded tool calls (DeepSeek DSML) are parsed back into structured `tool_calls`, and streaming `usage` is backfilled into routing logs.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/diagrams/gateway-flow-en-dark.svg">
    <img src="docs/assets/diagrams/gateway-flow-en-light.svg" width="900" alt="Local gateway request and failover pipeline: inbound auth, unified IR translation, account selection, upstream dispatch, and 429/401/5xx retry loop">
  </picture>
  <br><sub>Gateway pipeline · Inbound auth, 3-protocol IR bridge, pool selection, and automated 429 / 401 / 5xx recovery</sub>
</p>

### Agent Wiring & Restore

- **Model plans**: Select models per tool, set defaults and priority order, and copy/sync plans across subscriptions.
- **Live model catalog**: Automatically probes upstream models (live + local cache), labels sources, filters by Selected / Low-cost / Flagship, and propagates tiered context windows to Agent configs.
- **Safe writes**: Shows diffs and encrypts backups before editing; supports drift detection, one-click repair, clean unbind/restore, and force cleanup (including stripping invalid Claude `deploymentMode`, cleaning dangling DSH defaults, and writing version-appropriate OpenCode `provider`/`providers`).
- **Restart tracking**: Captures running PIDs on write and automatically clears "Restart required" once the client restarts.
- **Compatibility badges**: Every tool displays Compatible / Degraded / Incompatible at a glance.
- Changing the gateway port offers one-click restart for running wired Agents (uninstalled clients hide the restart button).

<p align="center">
  <img src="docs/assets/screenshots/agents-dark.png?v=2" alt="Agent wiring and pool scheduling: Agent list on the left, subscription selector and model toggles on the right" />
  <br><sub>Agent wiring &amp; scheduling · Model plans can be copied or synced across subscriptions</sub>
</p>

### Plugin Extensions (Experimental)

The local Plugin Center (**Settings → Plugins**) supports two plugin directions, each available in declarative or script form:

- **Ingress plugins**: Wire additional clients into the gateway by declaring protocol, capability requirements, and config patch rules.
- **Egress plugins**: Turn additional subscriptions or API keys into pool upstreams by declaring upstream protocol and capabilities.

Security boundary: External plugins are disabled by default and require a native OS confirmation dialog on install. Plugin directories are pinned by content SHA-256 and verified on startup and before every invocation—any tampering is rejected. Subprocess entrypoints use an executable allowlist with sanitized environment variables, and declarative config patches are restricted to `.json` / `.jsonc`. Every Ingress × Egress pair is evaluated live as Compatible / Degraded / Incompatible.

See examples in [`examples/plugins/`](examples/plugins/) and the full architecture in [`docs/PLUGIN_ARCHITECTURE_DESIGN.md`](docs/PLUGIN_ARCHITECTURE_DESIGN.md).

### Routing Observability

Every request through the gateway (including 503 no-account-available) logs the source Agent, subscription tool, model, final account, protocol translation, hop-by-hop decisions, latency, and token usage (timestamps in local system time). Filter by Agent, tool, keyword, failures only, or failovers only, and click any row to inspect the full timeline.

Built-in connectivity probes—direct pass, injected 429, injected 401 refresh, and consecutive same-session bursts—let you verify cooldown failover and cache affinity. For deep debugging, set `QWITCH_TRACE_TRAE_RAW` locally to dump raw upstream event streams (contains full conversation payloads; temporary local use only).

<p align="center">
  <img src="docs/assets/screenshots/routing-dark.png?v=2" alt="Routing observability: request list, KPI bar, and hop-by-hop decision timeline" />
  <br><sub>Routing observability · Every request's source, model, account, and hop-by-hop decision is traced</sub>
</p>

### System Tray

Closing the main window minimizes to the system tray by default. Left-click opens the popover; right-click opens the native menu. The popover has two tabs—**Accounts & Check-in** (check quotas, claim, switch) and **Agent Wiring** (gateway status, start/stop, hot-switch models, fix drift, launch/restart client, or unbind).

| Accounts & Check-in (Light) | Accounts & Check-in (Dark) | Agent Wiring (Dark) |
| :---: | :---: | :---: |
| <img src="docs/assets/screenshots/tray-light.png?v=2" width="240" alt="Tray Accounts & Check-in Light" /> | <img src="docs/assets/screenshots/tray-dark.png?v=2" width="240" alt="Tray Accounts & Check-in Dark" /> | <img src="docs/assets/screenshots/tray-agents-dark.png?v=2" width="240" alt="Tray Agent Wiring Dark" /> |

### Settings & Environment

Configure language (Simplified Chinese / Traditional Chinese / English / Follow System—covering UI, native tray menu, and OS dialogs), theme, close behavior, launch at login, gateway port, auto-refresh, auto check-in, log retention, and custom client paths. Changing the gateway port checks port availability first and syncs all wired Agents.

<p align="center">
  <img src="docs/assets/screenshots/settings-dark.png?v=2" alt="Settings & Environment: theme, language, gateway port, port check, and client paths" />
  <br><sub>Settings &amp; Environment · Five sections, with port conflict checks and wired-Agent restart prompts</sub>
</p>

<details>
<summary>Common settings & defaults</summary>

| Setting | Default | Notes |
| --- | --- | --- |
| Language | Follow System | Simplified Chinese / Traditional Chinese / English / Follow System (incl. native tray & dialogs) |
| Theme | Follow System | Light / Dark / Follow System |
| Close main window | Minimize to tray | Optionally quit directly |
| Launch at login / Start minimized | Off | Opt-in |
| Local gateway port | `8187` | Loopback `127.0.0.1` only; port check & persistence |
| Refresh on startup | Off | Runs once on main-window startup when enabled (skipped in tray) |
| Scheduled background refresh | Off | 15 / 30 / 60 / 120 min; runs only while main window is visible |
| Auto background check-in | Off | Requires explicit confirmation before enabling |
| Jitter interval | 1500–3500ms | Backend floor 500ms |
| Log archive / active cap | 14 days / 200 rows | Auto-archived; restorable & exportable |
| Custom client paths | Auto-detected | Per-tool override |
| External plugin trust | Untrusted | Requires native OS confirmation dialog |

</details>

### Automation & Boundaries

Account actions are manual by default: quota checks, check-ins, switches, and starting the gateway are all user-triggered. Startup refresh, scheduled refresh, and auto check-in are off by default.

The only automatic background task is **credential keepalive** (no UI toggle): starting 45 seconds after launch and running every 20 minutes, it checks active accounts—preferring fresh credentials from local desktop clients, otherwise running OAuth refresh or cookie keepalive (6-hour backoff on expiry, 10 minutes on transient errors). It only maintains login state and never queries quotas, claims check-ins, or switches accounts.

Batch operations run strictly serially with randomized jitter: 401 marks expired, 403/429 pauses and circuit-breaks that tool, and 3 consecutive 5xx responses also trip the breaker.

## Supported Accounts & Agents

### Subscription Accounts & API Assets

Upstreams come in two flavors: **10 built-in subscription tools** (3 international + 7 China-edition), plus standalone **API Assets**—43 provider presets (international direct / aggregators / custom local endpoints / coding plans / China direct), supporting any OpenAI / Anthropic / Responses-compatible endpoint and multi-key pools per provider. The API Assets view uses a master-detail layout with search, categories, batch key import, and per-key connectivity probing.

| Tool | Quotas & Check-in | Import Methods | Account Switch | Account Pool |
| --- | --- | --- | --- | --- |
| **Codex Subscription (ChatGPT Plus/Pro)** | 5h / 7d rolling window quotas | Local `~/.codex/auth.json` / Token paste | Supported (`~/.codex/auth.json`) | Supported (Native Responses + OAuth refresh) |
| **GitHub Copilot** | Monthly Premium Requests quota | Local `apps.json` / `hosts.json` / OAuth token | — | Supported (auto short-lived token exchange) |
| **Claude Pro / Max (Compliance Mode)** | 5h / 7d rolling window quotas | Local `~/.claude/.credentials.json` / macOS Keychain / Token | Supported (Claude Code credentials) | Restricted (compliance mode: no cross-tool OAuth proxy) |
| **Trae CN** | Quotas & plan; daily check-in Credits | Embedded web login / Local read / Token | Supported | Supported |
| **WorkBuddy** | Check-in status; daily check-in & points | Embedded login / Local credentials / Token | Supported | Supported |
| **Qoder CN** | Campaign Credits; one-click claim | Local read / Embedded OAuth (PKCE) / PAT | Supported | Supported |
| **MiniMax Code CN** | Point balance; daily check-in | Local read / Device-code OAuth / Token | Supported | Supported |
| **LobsterAI (有道龙虾)** | Point balance; daily check-in | Embedded OAuth / Local read / Token | Supported | Supported |
| **Doubao Work (豆包工作)** | Multi-bucket quotas & packs; daily check-in (manual guided client check-in) | Embedded web login (Cookie) / Local read / Cookie or cURL | Supported (requires local profile snapshot) | Supported |
| **CodeArts (码道)** | Point balance; one-click daily check-in | Local read / Standalone OAuth / Token | Supported (macOS only, requires local session snapshot) | Supported (local read-only / standalone OAuth) |
| **API Assets (Multi-provider)** | Connectivity & latency probe (no fake progress bars) | 43 presets (incl. OpenAI, Anthropic, Gemini, Z.ai, MiniMax Global, Moonshot Global, DeepInfra, SambaNova, Hugging Face, OpenRouter, Ollama) + batch multi-key import | — | Supported (first-class, priority/round-robin) |

Notes:

- All 10 built-in subscription tools talk to upstreams via **native Rust protocols**; both tools and Agent integrations run through unified plugin manifests toggleable in the Plugin Center.
- **Claude Pro / Max (Compliance Mode)**: To respect Anthropic Consumer Terms of Service and prevent account bans, `claude_sub` is intentionally restricted to 5h/7d quota monitoring and safe local Claude Code account switching—cross-tool OAuth proxying is disabled by default.
- **Doubao Work**: Native HTTP/SSE upstream with streaming/non-streaming support and temporary conversation cleanup. Desktop switching requires associating the local profile first (saving a full profile snapshot); writing cookies alone is not enough.
- **CodeArts**: Huawei Cloud signed upstream supporting `USER_LOGIN` daily check-in. Local read-only credentials participate in pool scheduling without consuming single-use `refreshToken`s; macOS supports two-way switching and captures rotated tokens automatically.
- **API Assets probing**: Beyond listing models, Qwitch sends a minimal completion request to prevent false positives on zero-balance or unauthorized keys; accounts are degraded only on explicit upstream rejection (401/402/403).

<details>
<summary>API Assets view: Provider directory + details (dark)</summary>

<img src="docs/assets/screenshots/api-assets-dark.png?v=2" alt="API Assets view: provider directory on the left, keys, models, and endpoints on the right" />

</details>

### Wired Agents

Qwitch writes configuration directly for 7 built-in Agents, provides declarative plugins (such as Zed Editor), and exposes quick-copy presets for popular IDE extensions.

| Agent | Protocol | What Qwitch Writes |
| --- | --- | --- |
| **Claude Code CLI** | Anthropic Messages | Patches `~/.claude/settings.json` `env` (`ANTHROPIC_BASE_URL` without `/v1`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_MODEL`), preserving existing permissions and env vars. |
| **Codex (CLI & Desktop)** | OpenAI Responses | Writes an isolated `qwitch` provider and model catalog in `~/.codex/config.toml`; works for CLI-only setups too. |
| **OpenCode** | OpenAI Chat | Writes the `qwitch` provider into `opencode.jsonc` / `opencode.json`, supporting both v1 and v2 schemas. |
| **Claude Desktop** | Anthropic Messages | Writes gateway config; non-Anthropic models are aliased as `mythos-qwitch-*` to pass the whitelist; macOS uses an isolated copy (`Claude-3p/`) without touching the stock app. |
| **DeepSeek Harness (DSH)** | OpenAI Chat | Patches `llm-pi-ai` and credentials inside the selected profile, touching only Qwitch-managed sections. |
| **MiMo Code** | OpenAI Chat | Writes `~/.config/mimocode/mimocode.jsonc`; takes effect after restart. |
| **ZCode** | Anthropic Messages | Writes `~/.zcode/v2/config.json` and `provider_config.json`; takes effect after restart. |
| **Zed Editor (Declarative Plugin)** | OpenAI Chat | Available in `qwitch-plugins/ingress/zed/` to configure `language_models.openai_compatible.qwitch` in Zed `settings.json`. |
| **Generic Endpoint** | OpenAI / Anthropic | One-click copy tabs for **Shell Env**, **Cline / Roo / Kilo**, and **Cursor / Windsurf**. |

Every write creates an encrypted backup and previews the diff first; if parsing the existing file fails, Qwitch aborts instead of overwriting with an empty config. After writing, Qwitch runs a post-write self-check against the target client's real schema constraints (enum values, required fields, provider schema generation) and rolls back with the exact offending field if anything fails.

Need to wire another OpenAI/Anthropic-compatible IDE or CLI? You can add a declarative **Ingress Plugin** without modifying Qwitch—see [Plugin Extensions](#plugin-extensions-experimental).

<details>
<summary>Config file paths by Agent</summary>

| Agent | Files |
| --- | --- |
| Claude Code CLI | `~/.claude/settings.json` |
| Codex (CLI & Desktop) | `~/.codex/config.toml` + `~/.codex/qwitch_models.json` |
| OpenCode | `opencode.jsonc` / `opencode.json` |
| Claude Desktop | `Claude/claude_desktop_config.json` + `Claude-3p/` |
| DeepSeek Harness | `~/.dsh/profiles/*/cordis.patch.yml` + `.env` + `.credentials.yaml` |
| MiMo Code | `~/.config/mimocode/mimocode.jsonc` |
| ZCode | `~/.zcode/v2/config.json` + `~/.zcode/v2/provider_config.json` |

</details>

## Security & Privacy

Qwitch has no cloud account and collects zero telemetry. Accounts, credentials, session snapshots, pool configs, and action logs all stay local.

**What leaves your machine**

- Quota checks, check-ins, account switches, and gateway model calls talk directly to the corresponding tool's servers using that account's credentials; background credential keepalive also calls auth/refresh endpoints every 20 minutes (starting 45 seconds after launch).
- Agent model requests are forwarded upstream through the local gateway; Qwitch records only model, account, latency, and token usage—never prompts or responses.
- On startup, the main window and tray each perform one silent check against GitHub Releases with no account or usage data.

**What stays local**

- Credentials and Agent config backups are encrypted with AES-256-GCM bound to account context (AAD); deleted records are zeroed on SQLite pages.
- The master key prefers your OS keychain; Windows/Linux never write plaintext when the keychain is available, while macOS keeps a `0600` recovery mirror (`master.key`). If no matching master key is found for existing encrypted data, Qwitch **refuses to start** rather than overwriting data with a new key.
- Database and export files default to current-user-only permissions; logs redact emails, phone numbers, UIDs, cookies, and tokens.
- If a legacy security migration is incomplete on startup, Qwitch displays a warning dialog listing degraded protections without blocking startup.

**Gateway & config protection**

- Listens only on `127.0.0.1` and defaults to off; per-agent random tokens (401 on missing/invalid); validates `Host` and blocks cross-site requests.
- Upstream `base_url` allowlist, 16 MB request cap, 64 MB non-streaming response cap; custom providers follow same-host redirects only.
- Encrypted backup before Agent config writes, abort on parse error, multi-file rollback on failure, and automatic cleanup of temporary credential files.
- External plugins are disabled by default, confirmed via native OS dialog, and pinned by directory SHA-256.

**Data directory**

| Platform | Path |
| --- | --- |
| macOS | `~/Library/Application Support/qwitch` |
| Windows | `%APPDATA%\qwitch` |

Upgrading from the legacy `Quiver` name automatically migrates the data directory and keychain master key.

## FAQ

<details>
<summary><b>macOS says "Qwitch is damaged" or "cannot verify developer"</b></summary>

Drag `Qwitch.app` into `/Applications` first—do not run it directly from Downloads or the mounted DMG.

If macOS says it cannot verify the developer: open **System Settings → Privacy & Security**, click **Open Anyway** under Security, then double-click the app to confirm.

If macOS says the app is damaged (quarantine attribute):

```bash
xattr -dr com.apple.quarantine /Applications/Qwitch.app
```

</details>

<details>
<summary><b>Startup error: Master key mismatch</b></summary>

Qwitch detected existing encrypted data but could not find a master key matching the fingerprint and ciphertext sample, so it **refuses to start** instead of generating a new key that would corrupt old data. Restore the original keychain entry (on macOS, check the `0600` `master.key` mirror in the data directory; on Windows/Linux, check Credential Manager / Secret Service). If unrecoverable, clear the data directory and re-import your accounts. Do not delete key or database files prematurely.

</details>

<details>
<summary><b>Startup warning: "Security upgrade incomplete"</b></summary>

At least one legacy migration step (salted credential fingerprints, AAD ciphertext binding, or historical PII redaction) did not finish, or some accounts remain in pre-AAD ciphertext format. The app remains usable with the listed protections degraded; re-importing any legacy-format accounts listed in the prompt completes the upgrade.

</details>

<details>
<summary><b>How do already-open Agents pick up a gateway port change?</b></summary>

When you change the port, Qwitch checks availability, restarts the gateway, and rewrites all wired Agent configs. Clients that load configs on startup (Claude, Codex, MiMo Code, ZCode) can be batch-restarted under **Settings → Client Environment** or individually restarted in **Agent Wiring**.

</details>

<details>
<summary><b>Could this trigger platform rate limits or risk controls?</b></summary>

Quota checks, check-ins, and switches are manual by default; batch tasks run serially with random jitter and cool down or circuit-break on rate limits; auto-refresh, auto check-in, and the gateway are off by default. Background credential keepalive still contacts upstream auth endpoints periodically (see [Automation & Boundaries](#automation--boundaries)). Any automation or local proxy carries platform policy risk—please follow each provider's terms of service at your own discretion.

</details>

## Development

Requires Node.js 22+, Rust 1.88+, and a macOS or Windows desktop environment.

> Windows note: After installing Rust, verify `cargo --version` works in a **new terminal**; otherwise `npm run tauri dev` / `build` will fail with `program not found`. Adding `src-tauri/target` to antivirus real-time scan exclusions also significantly speeds up initial builds.

```bash
npm install
npm run dev          # Browser mock preview
npm run tauri dev    # Desktop app dev mode
npm run build        # Type check + production bundle
npm run lint         # ESLint (--max-warnings=0)
npm test             # Frontend unit, i18n & component tests
cd src-tauri && cargo test   # Backend unit & ACL integration tests
cargo fmt --check && cargo clippy --all-targets -- -D warnings
```

CI runs `npm audit`, ESLint, frontend build & tests, Rust `fmt` / `clippy` / full test suite, and Tauri `--no-bundle` smoke builds on both macOS and Windows; Linux additionally runs `shellcheck` and `cargo audit`.

Releases are triggered by `v*` tags: CI validates version alignment across all manifests and `CHANGELOG.md`, then builds macOS (Apple Silicon / Intel) and Windows x64 installers with `SHA256SUMS`.

<details>
<summary>Tech stack & project structure</summary>

| Layer | Stack |
| --- | --- |
| Desktop shell | Tauri v2 (`tray-icon`, macOS private API, `single-instance`) |
| Frontend | React 18, TypeScript strict, Tailwind CSS 4, Vite 6, Vitest |
| Backend | Rust 1.88+, tokio, rusqlite, reqwest (rustls), keyring, aes-gcm |
| Quality gates | cargo fmt / clippy `-D warnings` / test, cargo audit, tsc, ESLint, Vitest, wiremock, npm audit |

```
Qwitch/
├─ src/                      # Frontend
│  ├─ pages/                 # Dashboard main window / TrayPopover
│  │  └─ dashboard/          # ApiAssetsView / AgentBindingsView / RoutingTraceView / LogsView / SettingsView
│  ├─ components/            # Account ledger & drawer, import/switch/API modals, command palette, Plugin Center, ui/
│  ├─ context/               # Accounts / API assets / Logs / Settings / Feedback / Pool gateway workspace
│  ├─ domain/                # Stats & tool registry
│  ├─ i18n/                  # Trilingual engine & dictionaries (zh-CN / zh-TW / en)
│  └─ data/                  # Browser dev mock
├─ src-tauri/                # Rust backend
│  └─ src/
│     ├─ commands/           # Tauri IPC commands (accounts / api_providers / plugins / pools / settings ...)
│     ├─ gateway/            # Local multi-protocol gateway (ir.rs 3-protocol IR / scheduler.rs / textcalls.rs)
│     ├─ plugins/            # Dual-end plugin system: manifest / registry / compat engine / installer / subprocess host
│     ├─ agent_wiring/       # Agent discovery, transactional writes, backup/restore, drift check & PID reconciliation
│     ├─ adapter/            # 7 built-in adapters + external JSON-RPC protocol
│     ├─ scheduler/          # Serial anti-rate-limit scheduler
│     ├─ platform/           # Keychain / process / paths / autostart
│     ├─ storage/            # SQLite / crypto / pools / model discovery / plugin state / migrations
│     ├─ domain/             # Domain models, API providers & settings
│     └─ i18n.rs             # Trilingual native tray menu & OS dialogs
├─ examples/plugins/         # Ingress / Egress plugin examples
├─ scripts/                  # macOS Trae CN troubleshooting & migration scripts
├─ docs/                     # Design docs, assets/ (icons/screenshots/diagrams), and archive/
└─ .github/workflows/        # Dual-platform CI gates + Release pipeline
```

The backend registers 91 IPC commands, all explicitly allowlisted in `build.rs` and `capabilities/*.json`; `main` and `tray` permissions are kept 1:1 aligned and guarded by `tests/command_acl.rs`.

</details>

## Documentation

| Document | Contents |
| --- | --- |
| [Changelog](CHANGELOG.md) | Per-release additions, fixes, breaking changes, and upgrade notes |
| [Plugin Architecture](docs/PLUGIN_ARCHITECTURE_DESIGN.md) | Dual-end plugin model, manifest contract, trust & install flow, compatibility engine |
| [API Assets Design](docs/API_ASSETS_DESIGN.md) | Multi-provider API assets, 34 presets, and multi-key pooling |
| [Architecture & Baseline](docs/ARCHITECTURE.md) | Scope, module boundaries, rate-limit policy, non-goals, and roadmap |
| [Core Contracts & Schema](docs/CORE_DESIGN.md) | Domain models, Rust traits, JSON-RPC protocol, SQLite schema, IPC contracts |
| [Built-in Adapter Spec](docs/ADAPTER_SPEC.md) | Local paths, encryption formats, upstream APIs, and idempotency rules |
| [Pool & Gateway Architecture](docs/POOL_GATEWAY_DESIGN.md) | Account pools, protocol translation, upstream auth, and Agent wiring |
| [Product & UX Spec](docs/POOL_GATEWAY_PRD_UX.md) | Information architecture, Agent wiring, routing trace, and tray UX |
| [Archive](docs/archive/) | Release audits, diagnostics, optimization roadmaps, and UI reviews |

## Current Limitations

- UI screenshots are taken from the browser mock preview using sample accounts and quotas.
- macOS and Windows installers are unsigned; first launch requires manual approval.
- Cross-protocol incremental streaming for OpenAI Responses is **on by default** (so Codex Desktop receives the body chunk by chunk instead of one buffered dump at the end); set `QWITCH_GATEWAY_RESPONSES_STREAMING=0` to temporarily fall back to buffered mode.
- The private SSE upstreams of Trae CN / Qoder CN are likewise **converted frame by frame by default**: the gateway turns upstream events into standard chunks as they arrive, so the body streams incrementally (it used to read the whole response first, so the body always arrived as one block). Set `QWITCH_GATEWAY_PRIV_STREAMING=0` to temporarily fall back to buffered mode if the upstream protocol changes.
- The plugin system is experimental: capability probing is manifest-based, declarative config patching supports JSON / JSONC only, and subprocess plugins are Egress-only.
- Background credential keepalive has no UI toggle; custom API providers follow same-host redirects only.
- No cloud sync, team sharing, remote gateway access, or unattended bulk registration.

<details>
<summary>Tool-specific limitations</summary>

- **CodeArts switching** requires a local session snapshot: the switch button appears after logging into the desktop client and running a local import once; writes back via `safeStorage` re-encryption (macOS only due to Windows DPAPI limits) and captures the outgoing account's latest `refreshToken` before switching. Standalone OAuth accounts have no snapshot and cannot switch desktop logins, though they still participate in gateway pools.
- **Doubao Work check-in** is strictly manual from the account card or drawer: Qwitch guides you to open the desktop client (switching to that account if needed) to complete check-in and polls for completion, without background HTTP or batch/auto claims. Campaigns reset daily per account with no per-device daily block.
- **Doubao multi-account detection** tracks `Local State.profile.last_used`; associating local follows the active client profile, and switching updates the active profile accordingly.

</details>

## Contributing

Issues and PRs are welcome. Before opening a PR, make sure `npm test`, `cargo test`, and `cargo clippy --all-targets -- -D warnings` pass. Use conventional commit prefixes (`feat:`, `fix:`, `docs:`, etc.) and describe your changes and verification steps in the PR.

Found a bug, a broken tool/Agent integration, or want to discuss a feature? Open an [Issue](https://github.com/LuckyOneTwoThree/Qwitch/issues).

## Acknowledgements

Thanks to the [LINUX DO](https://linux.do/) community for open-source support, promotion, and feedback.

## License & Disclaimer

[MIT](LICENSE) © Qwitch Contributors

Qwitch is intended solely for managing accounts you legitimately own. Do not use it for bulk registration, account resale, billing bypass, or circumventing platform limits. You are solely responsible for any account anomalies or compliance risks resulting from its use.

Qwitch is not affiliated with Trae, WorkBuddy, Qoder, MiniMax, LobsterAI, Doubao, Huawei Cloud, OpenAI, Anthropic, Codex, or Claude.
