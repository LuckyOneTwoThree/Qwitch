<div align="center">

<img src="docs/assets/qwitch-icon.png" alt="Qwitch" width="112" />

# Qwitch

### Local-First AI Subscription Vault & Multi-Agent Gateway.

Track 5h/7d & monthly quotas, switch desktop/CLI logins safely, keep an eye on bottlenecks & live throughput with an optional floating cockpit, and route subscriptions + API keys with automatic 429 failover to Claude Code CLI, Codex, OpenCode, MiniMax Code, and Zed.<br>
Accounts, credentials, usage metrics, and logs stay on your machine—encrypted locally, never uploaded to the cloud.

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
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screenshots/dashboard-dark.png?v=3">
  <img src="docs/assets/screenshots/dashboard-light.png?v=3" width="900" alt="Qwitch main window: account quotas, daily check-in status, and desktop account switching">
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

- **Local Vault**: Accounts, AES-256-GCM encrypted credentials, quota snapshots, usage metrics, and action logs live in local SQLite; the master key prefers your OS keychain, with encrypted full-asset backup and cross-machine migration.
- **Local Gateway**: Listens only on `127.0.0.1:8187` (off by default), translates bidirectionally between OpenAI Chat, OpenAI Responses, and Anthropic Messages with long-stream keepalive, and routes via per-tool pools with per-agent tokens—never silently substituting tools or swapping models.
- **Floating Cockpit & Quota Alerts**: An optional edge handle + drawer cockpit (off by default) that shows the current bottleneck outlet, live per-Agent speed, and in-flight state at a glance, with in-place same-model quick switching, Agent pause, and gateway toggle—plus opt-in OS notifications and a light main-window action banner for low quota, recovery switch-back, and repeated upstream failures.
- **Agent Wiring**: Writes config transactionally for built-in desktop/CLI Agents (Claude Code CLI, Codex CLI & Desktop, OpenCode, Claude Desktop, DeepSeek Harness, MiMo Code, MiniMax Code, ZCode, Hermes Agent) plus declarative plugins (e.g. Zed, Qoder) with encrypted backups, post-write self-checks, and clean restore.
- **Plugin Architecture V2**: Built-in subscription tools and built-in Agents share one manifest and compatibility engine and can be added, disabled, removed, or reordered in the Plugin Center; external plugins (directory / `.zip` / declarative `.json`) stay disabled by default.

Built for people juggling multiple AI tools, accounts, or desktop/CLI Agents. If you only use one account in one official client, it won't add much. Qwitch intentionally does not do cloud sync, team sharing, remote gateways, or bulk registration, and never bypasses platform billing or limits.

## Quick Start

1. **Install**: Download the installer for your platform from [Releases](https://github.com/LuckyOneTwoThree/Qwitch/releases/latest) (macOS Apple Silicon 11+ / Intel 10.15+, Windows x64 10+).
2. **First-run onboarding**: On first launch, a 3-step full-window wizard walks you through picking a starter preset (Global / China / Auto-detected / All), subscription tools, and wired Agents, with a live `127.0.0.1:8187` routing topology preview. Migrating from another machine? You can restore an encrypted backup directly from Step 1, or re-open the wizard anytime from **Settings → Plugins**.
3. **Import accounts**: Go to **Accounts → Import Account**, pick a tool, and sign in via OAuth/web login, read from the local client, or paste a token.
4. **Check quotas & claim**: Account cards display 5h/7d rolling windows, monthly quotas, billing cycles, or daily check-ins; click **Claim** or use top-bar batch actions.
5. **Switch desktop / CLI accounts**: Click **Switch** to stop the client (or reclaim fresh tokens from disk) → back up → write target credentials → relaunch, rolling back automatically on error.
6. **Wire up Agents (optional)**: Start the local gateway (off by default), select models, set defaults and failover order, then restart your desktop client (CLI Agents pick up changes on the next invocation).
7. **Floating cockpit & quota alerts (optional)**: Enable the edge cockpit under **Settings → General → Desktop & startup → Floating cockpit**; enable low-quota / recovery / upstream-error alerts and tune the threshold under **Settings → Automation & Logs → Quota alerts & cockpit notifications**. Both are off by default and neither turns on background polling.

> Installers are currently unsigned. On macOS, follow the [FAQ](#faq) if Gatekeeper blocks first launch; on Windows, SmartScreen may prompt "Run anyway". On startup, Qwitch checks GitHub Releases for updates—Windows verifies SHA-256 before auto-updating, while macOS points to the matching architecture installer and Gatekeeper instructions.

## Core Capabilities

### Accounts, Quotas, and Check-ins

- **Three views**: Ledger list (aligned columns, sortable), Grouped (default), and Grid (cards); collapsible sidebar (`⌘\`).
- **Account drawer**: Press `Enter` or double-click to inspect quota buckets, device identity, refresh strategy, and recent actions; press `⌘K` for the command palette to search accounts, claim, refresh, or toggle the gateway.
- **Batch actions**: Select multiple accounts for batch refresh, claim, or disable with live progress and per-item errors; Doubao Work uses manual guided check-in from the account card/drawer and is excluded from batch/auto claims to avoid interrupting active work.
- **Honest status**: Distinguishes "Claimable / Claimed / Unverified / Unsupported", tracks 5h/7d rolling windows (Codex, Claude Pro/Max), monthly Premium Requests (GitHub Copilot), and daily check-in points, and displays real server numbers without fabricating balances from percentages.
- **Action logs**: Supports archiving, restoration, filtering, export, and configurable retention.

### Desktop & CLI Account Switching

Desktop switching is transactional: stop client → encrypt & back up current session → write target credentials → relaunch & verify alive. Any failure or timeout restores the original session. CLI/subscription switches (such as Codex and Claude Pro/Max) reclaim the latest credentials from disk before refresh/writeback and commit atomically to reduce cross-process overwrite and kick risks. Batch switching runs serially with randomized jitter.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/diagrams/switch-flow-en-dark.svg">
    <img src="docs/assets/diagrams/switch-flow-en-light.svg" width="900" alt="Transactional desktop account switch pipeline: stop client, encrypt backup, write credentials, relaunch, verify alive, with auto rollback on failure">
  </picture>
  <br><sub>Switch pipeline · 5-step transactional flow with automatic rollback on any failure in Steps 02–05</sub>
</p>

### Local Gateway & Account Pools

- **Routing plans (shared schemes)**: Pools are organized as **routing plans**—each plan bundles member tiers (primary / backup / fallback), model policies (enabled models, default and fallback models), and scheduling strategy (session affinity, cooldown, auto-refresh on 401, skip-active-account, and more). A plan can be shared by multiple Agents: each Agent binds to a plan, and rebinding or unbinding only affects that Agent—never the plan itself or other Agents.
- **3-protocol translation**: OpenAI Chat, OpenAI Responses, and Anthropic Messages—with streaming, vision, and tool calls.
- **Built-in subscription tools** (list defined by `ALL` in `src-tauri/src/providers/mod.rs`): All talk to upstreams via native Rust protocols with no third-party bridge (with strict compliance boundaries on Claude Pro/Max).
- **Account pools**: Select accounts within the same tool by priority, remaining quota, or round-robin; session affinity keeps ongoing conversations on the same account to preserve upstream Prompt Cache.
- **Failover**: 429 triggers cooldown & account switch; 401 runs single-flight credential refresh and persists back to the encrypted vault; 502/503 surfaces upstream error summaries; optional API Key fallback.
- **Long-stream stability & enterprise TLS**: Streaming upstreams disable total request timeouts, use TCP keepalive plus 180s response-header/idle timeouts, and emit 15s downstream SSE keepalive frames (Anthropic `event: ping` / OpenAI `: keep-alive`). Underlying disconnect error chains are expanded and redacted automatically, and custom corporate CA certificates are supported via `SSL_CERT_FILE` / `CURL_CA_BUNDLE`.
- **Anti-kick protection**: "Skip active desktop account" is on by default and activates only when the desktop client process is actually running; whether a tool is exempt is driven by the plugin manifest's `concurrent_with_desktop_client` (currently `true` for LobsterAI, Qoder CN, Doubao Work, CodeArts, Codex Subscription, GitHub Copilot, and Claude Subscription; see each `providers/*/manifest.rs`).
- Text-encoded tool calls (DeepSeek DSML) are parsed back into structured `tool_calls`, and streaming `usage` is backfilled into routing logs and usage metrics.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/diagrams/gateway-flow-en-dark.svg">
    <img src="docs/assets/diagrams/gateway-flow-en-light.svg" width="900" alt="Local gateway request and failover pipeline: inbound auth, unified IR translation, account selection, upstream dispatch, and 429/401/5xx retry loop">
  </picture>
  <br><sub>Gateway pipeline · Inbound auth, 3-protocol IR bridge, pool selection, and automated 429 / 401 / 5xx recovery</sub>
</p>

### Quota Alerts & Floating Capsule Cockpit

- **Quota alerts & main-window actions**: With **Quota alerts & cockpit notifications** enabled, low quota, recovery switch-back, and repeated upstream failures trigger trilingual OS notifications and a light action banner at the top of the main window; the banner offers one-click switching to a same-model backup outlet, switching back to the original account, pausing/resuming an Agent, and dismissing the alert. The threshold defaults to 20% (adjustable 5%–50%); low-quota alerts dedupe by account / quota bucket / reset window (falling back to the calendar day when no reset time exists), and 429 cooldowns do not trigger false low-quota alerts.
- **Off by default, opt-in**: Enable it under **Settings → General → Desktop & startup → Floating cockpit** and an edge handle appears on screen; single-click opens the drawer, while `Esc`, focus loss, or clicking the transparent backdrop collapses it. Supports snapping to the nearest left/right edge and clamping to the active monitor's work area (resets when a monitor disconnects); once expanded, the drawer is top-anchored and fits its content height live with no transparent dead zone below.
- **Pinned always-on mode**: Pin the drawer and drag it freely; its position persists across restarts, stays above all Spaces and full-screen apps without stealing focus from the main window, and returns to the edge handle when unpinned.
- **At-a-glance awareness**: Shows gateway status with a one-click start/stop control, the focused Agent's bottleneck outlet (remaining quota, reset time, data timestamp), per-Agent measured output speed (`tok/s` and time to first token), and in-flight request count—scoped to the active routing plan and a single outlet, never aggregating percentages across tools.
- **One-step actions**: Manual same-model quick switch and one-click restore default (runtime override without touching pool config); pause/resume an Agent and abort its in-flight SSE stream (session-only, no local client config writes); switch-back hints after the original account recovers; claimable badges jump to the matching accounts view in the main window.
- **Expanded overview**: Other accounts in the same plan are grouped by provider and collapsed by default, with claimable markers; when multiple Agents are active you can focus one or view all, with idle Agents tucked into a collapsible section.
- **Privacy & restraint**: Content protection (`set_content_protected`) hides the capsule from screen share/capture; during meetings you can temporarily hide / restore the capsule from the tray right-click menu (without changing the enabled setting). Disabling the feature destroys both windows to release memory. The always-on surface only shows cached quota snapshots with their timestamps—**no default background polling** (see [Automation & Boundaries](#automation--boundaries) for the gateway-side passive refresh limits).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screenshots/capsule-dark.png">
    <img src="docs/assets/screenshots/capsule-light.png" width="352" alt="Floating cockpit expanded: Agent focus rail, current bottleneck outlet and measured speed, same-model backup quick switch, and other accounts in the same plan grouped by provider" />
  </picture>
  <br><sub>Floating cockpit · Expanded view (browser mock preview, sample data): Agent focus, bottleneck outlet &amp; measured speed, same-model quick switch, and grouped accounts in the same plan</sub>
</p>

### Agent Wiring & Restore

- **Model plans**: Select models per tool, set defaults and priority order, and copy/sync plans across subscriptions.
- **Live model catalog**: Automatically probes upstream models (live + local cache), labels sources, filters by Selected / Low-cost / Flagship, and propagates tiered context windows to Agent configs.
- **Safe writes**: Shows diffs and encrypts backups before editing; supports drift detection, one-click repair, clean unbind/restore, and force cleanup (stripping invalid Claude `deploymentMode`, cleaning dangling DSH defaults, writing version-appropriate OpenCode `provider`/`providers`, preserving existing Claude Code env/permissions and MiniMax Code YAML anchors; Hermes Agent restores surgically by removing only `providers.qwitch` while keeping other providers, comments, and later user edits).
- **Restart tracking**: Captures running PIDs on write and automatically clears "Restart required" once the client restarts.
- **Compatibility badges**: Every tool displays Compatible / Degraded / Incompatible at a glance.
- Changing the gateway port offers one-click restart for running wired Agents (uninstalled clients hide the restart button).

<p align="center">
  <img src="docs/assets/screenshots/agents-dark.png?v=3" alt="Agent wiring: Agent list on the left, bound routing schemes, model selection, and config drift repair on the right" />
  <br><sub>Agent wiring &amp; scheduling · Left: Agent list; right: scheme workspace (one scheme shareable by multiple Agents), with model selection and config drift repair</sub>
</p>

### Plugin Extensions (V2 Architecture)

The local Plugin Center (**Settings → Plugins**) manages both built-in and external **Ingress** (additional clients) and **Egress** (additional subscriptions/API upstreams) plugins in declarative or script form:

- **Flexible installation**: Install external plugins from a local directory, `.zip` archive, or single declarative `.json` file (`schemaVersion` follows `plugins::MANIFEST_SCHEMA_VERSION`, with `minQwitchVersion` checks and ZIP path-traversal, symlink, size, and depth guards).
- **Modular built-ins**: Built-in subscription tools and Agents can be added, disabled, removed (with optional residual data purge), and reordered directly in the Plugin Center.
- **Dual script modes**: Egress script plugins support both **subprocess** (short-lived per-call) and **daemon** (long-lived pooled process with multiplexing, idle reclaim, and clean shutdown on disable/uninstall/exit).
- **Security hardening**: External plugins are disabled by default and require a native OS confirmation dialog on install; directories are pinned by content SHA-256 and verified on startup and before every invocation; write permissions (cold switch / daily claim) default to deny with sliding-window rate limits and audit logging; external Ingress slugs colliding with built-in Agents are blocked; cross-pool isolation rejects unmounted external Ingress (403); declarative patches are restricted to `.json` / `.jsonc`.

See official plugins in [`qwitch-plugins/`](qwitch-plugins/) (`ingress/zed`, `ingress/qoder`, `egress/codex-sub`) and the full architecture in [`docs/PLUGIN_ARCHITECTURE_DESIGN.md`](docs/PLUGIN_ARCHITECTURE_DESIGN.md).

### Routing Observability & Usage Dashboard

Every request through the gateway (including 503 no-account-available) logs the source Agent, subscription tool, model, final account, protocol translation, hop-by-hop decisions, latency, and token usage (timestamps in local system time). Filter by Agent, tool, keyword, failures only, or failovers only, and click any row to inspect the full timeline.

The Routing view also embeds a **Gateway Usage & Performance Dashboard**:

- **Time & scope filters**: Switch between Today / 7d / 30d and filter by Agent, Pool, or Tool.
- **Four KPI cards**: Total Tokens (input / cache read / output / reasoning / estimated + optional API cost estimate), Prompt Cache Hit Rate (with measured coverage %), Average & P95 TTFT plus average output throughput (`tok/s`), and Request Stability (direct / failover / failed). Unmeasured metrics display `—` instead of fake zeros or 100%.
- **Trends & breakdowns**: Stacked trend chart plus a 4-dimension breakdown table (Account / Pool / Agent / Model), lightweight API reference pricing modal (USD / CNY per 1M tokens), and one-click CSV export.

Built-in connectivity probes—direct pass, injected 429, injected 401 refresh, and consecutive same-session bursts—let you verify cooldown failover and cache affinity. For deep debugging, set `QWITCH_TRACE_TRAE_RAW` locally to dump raw upstream event streams (contains full conversation payloads; temporary local use only).

<p align="center">
  <img src="docs/assets/screenshots/routing-dark.png?v=3" alt="Routing observability: success &amp; failover overview, request ledger, and per-request hop-by-hop decision timeline" />
  <br><sub>Routing observability · Success / failover overview, request ledger, and hop-by-hop timeline (incl. 429 cooldown switching); usage &amp; performance dashboard lives in the "Usage &amp; Performance" tab</sub>
</p>

### Encrypted Backup & Cross-Machine Migration

Export and import full-asset encrypted `.qwitch-backup` archives from **Settings → General** (or Step 1 of Onboarding / empty workspace):

- **Strong encryption**: `.qwitch-backup` v1 uses **PBKDF2-HMAC-SHA256 (600,000 iterations) + AES-256-GCM (Header JSON as AAD) + Deflate compression**, with Deflate bomb limits (64 MiB standard / 1 GiB large snapshot).
- **Full asset coverage (see `BackupPayload` in `src-tauri/src/storage/backup.rs`)**: Subscription accounts, API providers, account pools & members, model policies, discovered model catalogs, Agent bindings, sanitized settings, built-in plugin states/orders, latest quota snapshots, external plugin hints, 90-day daily gateway usage aggregates, and API model reference pricing.
- **Two modes**:
  - **Migration**: Strips OS/machine-bound session blobs while keeping portable tokens, flagging accounts that require sign-in or local rebind (`needs_reauth` / `cold_switch_needs_rebind`).
  - **Disaster Recovery**: Preserves full same-machine state (optionally including large desktop snapshots).
- **Anti-kick & safe import**: Exporting activates a **migration freeze mode** (pauses background refresh/auto-claim until resumed so the old machine does not kick the new one). Importing uses a two-phase read-only diff preview with `skip`/`overwrite` conflict strategies, gateway port conflict checks, empty dedicated pool auto-merge, and an automatic `qwitch.db.pre-import.bak` rollback copy.

### System Tray

Closing the main window minimizes to the system tray by default. Left-click opens the popover; right-click opens the native menu. The popover has two tabs—**Accounts & Check-in** (check quotas, claim, switch) and **Agent Wiring** (gateway status, start/stop, hot-switch models, fix drift, launch/restart client, or unbind). The right-click menu can open the main panel, Agent Wiring, toggle the gateway, or quit; once the floating cockpit is enabled it also offers **Show / Hide Floating Capsule** (also the restore path after meeting-mode hide).

| Accounts & Check-in (Light) | Accounts & Check-in (Dark) | Agent Wiring (Dark) |
| :---: | :---: | :---: |
| <img src="docs/assets/screenshots/tray-light.png?v=3" width="240" alt="Tray Accounts & Check-in Light" /> | <img src="docs/assets/screenshots/tray-dark.png?v=3" width="240" alt="Tray Accounts & Check-in Dark" /> | <img src="docs/assets/screenshots/tray-agents-dark.png?v=3" width="240" alt="Tray Agent Wiring Dark" /> |

### Settings & Environment

Organized into 5 tabs (**General**, **Automation & Logs**, **Client Environment**, **Plugins**, **About & Updates**) with clear instant-effect vs. explicit-save badges: language (Simplified Chinese / Traditional Chinese / English / Follow System—covering UI, structured backend error codes (see `docs/ERROR_CODES.md`), audit logs, tray, and OS dialogs), theme, close behavior, floating cockpit (enable + content protection), launch at login, encrypted backup & migration, gateway port, auto-refresh, quota alerts & cockpit notifications (toggle and 5%–50% threshold), auto check-in (dedicated Danger Zone confirmation), log retention, custom client paths, Plugin Center, and updates. Changing the gateway port checks port availability first and syncs all wired Agents.

<p align="center">
  <img src="docs/assets/screenshots/settings-dark.png?v=3" alt="Settings & Environment: General section with theme, language, and close-window behavior" />
  <br><sub>Settings &amp; Environment · Five sections (General, Automation &amp; Logs, Client Environment, Plugins, About &amp; Updates); shown: General</sub>
</p>

<details>
<summary>Common settings & defaults</summary>

| Setting | Default | Notes |
| --- | --- | --- |
| Language | Follow System | Simplified Chinese / Traditional Chinese / English / Follow System (incl. native tray, dialogs & backend error codes) |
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
| Floating cockpit | Off | Edge handle + drawer cockpit; position, pin and enabled state are not included in encrypted backup migration |
| Content protection (screen share / capture) | Off | Hides the floating capsule from screen share/capture when enabled (requires Floating cockpit) |
| Quota alerts & cockpit notifications | Off | Enables threshold (default 20%, range 5%–50%) and linked recovery switch-back alerts; no default background polling |

</details>

### Automation & Boundaries

Account actions are manual by default: quota checks, check-ins, switches, and starting the gateway are all user-triggered. Startup refresh, scheduled refresh, and auto check-in are off by default.

The floating cockpit's always-on surface only reads cached quota snapshots with timestamps and performs **no default background polling**. When the floating cockpit or low-quota alerts are enabled, a successful gateway request may trigger one throttled passive quota check (10-minute cooldown) for the single account that just served traffic, subject to migration freeze, backup read/write locks, and concurrency gates.

Another automatic background task is **credential keepalive** (no UI toggle): starting 45 seconds after launch and running every 20 minutes, it checks active accounts—preferring fresh credentials from local desktop clients, otherwise running OAuth refresh or cookie keepalive (6-hour backoff on expiry, 10 minutes on transient errors). It only maintains login state and never queries quotas, claims check-ins, or switches accounts (and pauses during migration freeze mode).

Batch operations run strictly serially with randomized jitter: 401 marks expired, 403/429 pauses and circuit-breaks that tool, and 3 consecutive 5xx responses also trip the breaker.

## Supported Accounts & Agents

### Subscription Accounts & API Assets

Upstreams come in two flavors: **built-in subscription tools** (list defined by `ALL` in `src-tauri/src/providers/mod.rs`), plus standalone **API Assets**—**built-in provider presets** (list defined by `API_PROVIDER_PRESETS` in `src/types/apiProvider.ts`; international direct / aggregators / custom local endpoints / coding plans / China direct), supporting any OpenAI / Anthropic / Responses-compatible endpoint and multi-key pools per provider. The API Assets view uses a master-detail layout with search, categories, batch key import, and per-key connectivity probing.

| Tool | Quotas & Check-in | Import Methods | Account Switch | Account Pool |
| --- | --- | --- | --- | --- |
| **Codex Subscription (ChatGPT Plus/Pro)** | 5h / 7d rolling window quotas | Built-in OAuth (PKCE) / Local `~/.codex/auth.json` / Token or JSON | Supported (`~/.codex/auth.json`, pre-refresh disk reclaim) | Supported (Native Responses streaming, vision, encrypted reasoning) |
| **GitHub Copilot** | Monthly Premium Requests quota | Built-in Device Flow OAuth / Local `apps.json`, `hosts.json`, or `gh` CLI / Token | — | Supported (auto short-lived token exchange, vision) |
| **Claude Pro / Max (Compliance Mode)** | 5h / 7d rolling window quotas | Delegated isolated `claude auth login` / Local `~/.claude/.credentials.json` or macOS Keychain / Token | Supported (local Claude Code credentials, read-only disk reclaim) | Restricted (compliance mode: no cross-tool OAuth proxy) |
| **Trae CN** | Quotas & plan; daily check-in Credits | Embedded web login / Local read / Token | Supported | Supported |
| **WorkBuddy** | Check-in status; daily check-in & points | Embedded login / Local credentials / Token | Supported | Supported |
| **WorkBuddy AI (Global)** | Check-in status; daily check-in & points | Embedded login / Local credentials / Token | Supported | Supported |
| **Qoder CN** | Campaign Credits; one-click claim | Local read / Embedded OAuth (PKCE) / PAT | Supported | Supported |
| **MiniMax Code CN** | Point balance; daily check-in | Local read / Device-code OAuth / Token | Supported | Supported |
| **LobsterAI (有道龙虾)** | Point balance; daily check-in | Embedded OAuth / Local read / Token | Supported | Supported |
| **Doubao Work (豆包工作)** | Multi-bucket quotas & packs; daily check-in (manual guided client check-in) | Embedded web login (Cookie) / Local read / Cookie or cURL | Supported (requires local profile snapshot) | Supported |
| **CodeArts (码道)** | Point balance; one-click daily check-in | Local read / Standalone OAuth / Token | Supported (macOS only, requires local session snapshot) | Supported (local read-only / standalone OAuth) |
| **API Assets (Multi-provider)** | Connectivity & latency probe (no fake progress bars) | Built-in presets (list defined by `API_PROVIDER_PRESETS` in `src/types/apiProvider.ts`; incl. OpenAI, Anthropic, Gemini, Z.ai, MiniMax Global, Moonshot Global, DeepInfra, SambaNova, Hugging Face, OpenRouter, Ollama, plus China direct & coding plans) + batch multi-key import | — | Supported (first-class, priority/round-robin) |

Notes:

- All built-in subscription tools (list defined by `ALL` in `src-tauri/src/providers/mod.rs`) talk to upstreams via **native Rust protocols**; both tools and Agent integrations run through unified plugin manifests toggleable in the Plugin Center.
- **Claude Pro / Max (Compliance Mode)**: To respect Anthropic Consumer Terms of Service and prevent account bans, `claude_sub` is intentionally restricted to 5h/7d quota monitoring and safe local Claude Code account switching—cross-tool OAuth proxying is disabled by default.
- **Doubao Work**: Native HTTP/SSE upstream with streaming/non-streaming support and temporary conversation cleanup. Desktop switching requires associating the local profile first (saving a full profile snapshot); writing cookies alone is not enough.
- **CodeArts**: Huawei Cloud signed upstream supporting `USER_LOGIN` daily check-in. Local read-only credentials participate in pool scheduling without consuming single-use `refreshToken`s; macOS supports two-way switching and captures rotated tokens automatically.
- **API Assets probing**: Beyond listing models, Qwitch sends a minimal completion request to prevent false positives on zero-balance or unauthorized keys; accounts are degraded only on explicit upstream rejection (401/402/403).

<details>
<summary>API Assets view: Provider directory + details (dark)</summary>

<img src="docs/assets/screenshots/api-assets-dark.png?v=3" alt="API Assets view: provider directory on the left, keys, models, and endpoints on the right" />

</details>

### Wired Agents

Qwitch writes configuration directly for built-in desktop / CLI Agents, ships declarative plugins in [`qwitch-plugins/`](qwitch-plugins/) (such as Zed and Qoder), and exposes quick-copy presets for popular IDE extensions.

| Agent | Protocol | What Qwitch Writes |
| --- | --- | --- |
| **Claude Code CLI** | Anthropic Messages | Patches `~/.claude/settings.json` (or `$CLAUDE_CONFIG_DIR/settings.json`) `env` (`ANTHROPIC_BASE_URL` without `/v1`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_MODEL`), preserving existing permissions and env vars; effective on each new CLI invocation. |
| **Codex (CLI & Desktop)** | OpenAI Responses | Writes an isolated `qwitch` provider and model catalog in `~/.codex/config.toml` + `~/.codex/qwitch_models.json` (including `stream_idle_timeout_ms = 600000`); works for CLI-only setups too. |
| **OpenCode** | OpenAI Chat | Writes the `qwitch` provider into `opencode.jsonc` / `opencode.json`, supporting both v1 (`provider`) and v2 (`providers`) schemas. |
| **Claude Desktop** | Anthropic Messages | Writes gateway config; non-Anthropic models are aliased as `mythos-qwitch-*` to pass the whitelist; macOS uses an isolated copy (`Claude-3p/`) without touching the stock app. |
| **DeepSeek Harness (DSH)** | OpenAI Chat | Patches `llm-pi-ai` and credentials inside the selected profile, touching only Qwitch-managed sections. |
| **MiMo Code** | OpenAI Chat | Writes `~/.config/mimocode/mimocode.jsonc`; takes effect after restart. |
| **MiniMax Code (mcode CLI)** | OpenAI Chat | Patches managed `custom_provider.qwitch` block and `defaultModel` in `~/.minimax/config.yaml` (or `$MINIMAX_HOME/config.yaml`), preserving existing providers and YAML anchors; takes effect after restart. |
| **ZCode** | Anthropic Messages | Writes `~/.zcode/v2/config.json` and `provider_config.json`; takes effect after restart. |
| **Hermes Agent** | OpenAI Chat | Writes `providers.qwitch` and the primary `model` route in `~/.hermes/config.yaml` (or `$HERMES_HOME/config.yaml`) and syncs existing named profile configs, preserving comments, other providers, and `_config_version`; takes effect after restart. |
| **Zed / Qoder (Declarative Plugins)** | OpenAI Chat | Available in [`qwitch-plugins/ingress/`](qwitch-plugins/ingress/) to wire Zed (`language_models.openai_compatible.qwitch`) or Qoder without modifying Qwitch core. |
| **Generic Endpoint** | OpenAI / Anthropic | One-click copy tabs for **Shell Env**, **Cline / Roo / Kilo**, and **Cursor / Windsurf**. |

Every write creates an encrypted backup and previews the diff first; if parsing the existing file fails, Qwitch aborts instead of overwriting with an empty config. After writing, Qwitch runs a post-write self-check against the target client's real schema constraints (enum values, required fields, provider schema generation) and rolls back with the exact offending field if anything fails.

Need to wire another OpenAI/Anthropic-compatible IDE or CLI? You can add a declarative **Ingress Plugin** without modifying Qwitch—see [Plugin Extensions](#plugin-extensions-v2-architecture).

<details>
<summary>Config file paths by Agent</summary>

| Agent | Files |
| --- | --- |
| Claude Code CLI | `~/.claude/settings.json` (or `$CLAUDE_CONFIG_DIR/settings.json`) |
| Codex (CLI & Desktop) | `~/.codex/config.toml` + `~/.codex/qwitch_models.json` |
| OpenCode | `opencode.jsonc` / `opencode.json` |
| Claude Desktop | `~/Library/Application Support/Claude/claude_desktop_config.json` + `~/Library/Application Support/Claude-3p/` |
| DeepSeek Harness | `~/.dsh/profiles/*/cordis.patch.yml` + `.env` + `.credentials.yaml` |
| MiMo Code | `~/.config/mimocode/mimocode.jsonc` |
| MiniMax Code | `~/.minimax/config.yaml` (or `$MINIMAX_HOME/config.yaml`) |
| ZCode | `~/.zcode/v2/config.json` + `~/.zcode/v2/provider_config.json` |
| Hermes Agent | `~/.hermes/config.yaml` (or `$HERMES_HOME/config.yaml`) + `profiles/*/config.yaml` |

</details>

## Security & Privacy

Qwitch has no cloud account and collects zero telemetry. Accounts, credentials, session snapshots, pool configs, usage metrics, and action logs all stay local.

**What leaves your machine**

- Quota checks, check-ins, account switches, and gateway model calls talk directly to the corresponding tool's servers using that account's credentials; background credential keepalive also calls auth/refresh endpoints every 20 minutes (starting 45 seconds after launch; paused during migration freeze mode).
- Agent model requests are forwarded upstream through the local gateway; Qwitch records only model, account, latency, and token usage—never prompts or responses.
- On startup, the main window and tray each perform one silent check against GitHub Releases with no account or usage data.

**What stays local**

- Credentials and Agent config backups are encrypted with AES-256-GCM bound to account context (AAD); deleted records are zeroed on SQLite pages.
- Exported `.qwitch-backup` files are encrypted with PBKDF2-HMAC-SHA256 (600,000 iterations) + AES-256-GCM; migration mode strips machine-bound session blobs by default.
- The master key prefers your OS keychain; Windows/Linux never write plaintext when the keychain is available, while macOS keeps a `0600` recovery mirror (`master.key`). If no matching master key is found for existing encrypted data, Qwitch **refuses to start** rather than overwriting data with a new key.
- Database and export files default to current-user-only permissions; logs and error chains redact emails, phone numbers, UIDs, cookies, and tokens.
- If a legacy security migration is incomplete on startup, Qwitch displays a warning dialog listing degraded protections without blocking startup.

**Gateway & config protection**

- Listens only on `127.0.0.1` and defaults to off; per-agent random tokens (with a per-installation master-key-derived suffix; 401 on missing/invalid); validates `Host`, blocks cross-site requests, and enforces strict cross-pool isolation.
- Upstream `base_url` allowlist, 16 MB request cap, 64 MB non-streaming response cap; custom providers follow same-host redirects only; custom corporate CA certificates supported via `SSL_CERT_FILE` / `CURL_CA_BUNDLE`.
- Encrypted backup before Agent config writes, abort on parse error, multi-file rollback on failure, and automatic cleanup of temporary credential files.
- External plugins are disabled by default, confirmed via native OS dialog, pinned by directory SHA-256, and enforce default-deny write permissions with rate limiting and audit logging.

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

When you change the port, Qwitch checks availability, restarts the gateway, and rewrites all wired Agent configs. Clients that load configs on startup (Claude Desktop, Codex, MiMo Code, ZCode, Hermes Agent) can be batch-restarted under **Settings → Client Environment** or individually restarted in **Agent Wiring**; Claude Code CLI picks up the new port on its next invocation.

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
npm run audit:i18n   # Trilingual dictionary & error-code consistency audit
npm run audit:ui     # UI system & design token audit
npm run verify       # Run lint + audit:i18n + audit:ui + audit:docs + docs:i18n:check + test + build
cd src-tauri && cargo test   # Backend unit & ACL integration tests
cargo fmt --check && cargo clippy --all-targets -- -D warnings
```

CI has three jobs: on Linux, the frontend gates (`npm audit`, ESLint, `audit:i18n` / `audit:ui`, `audit:docs`, `docs:i18n:check`, frontend tests and build); on macOS and Windows, `bash -n`, Rust `fmt` / `clippy` / full test suite, and Tauri `--no-bundle` smoke builds; and a Linux `audit` job running `shellcheck` and `cargo audit`.

Releases are triggered by `v*` tags: CI validates version alignment across all manifests and `CHANGELOG.md`, then builds macOS (Apple Silicon / Intel) and Windows x64 installers with `SHA256SUMS`.

<details>
<summary>Tech stack & project structure</summary>

| Layer | Stack |
| --- | --- |
| Desktop shell | Tauri v2 (`tray-icon`, macOS private API, `single-instance`) |
| Frontend | React 18, TypeScript strict, Tailwind CSS 4, Vite 6, Vitest |
| Backend | Rust 1.88+, tokio, rusqlite, reqwest (rustls), keyring, aes-gcm, ring, flate2 |
| Quality gates | cargo fmt / clippy `-D warnings` / test, cargo audit, tsc, ESLint, Vitest, wiremock, npm audit, `audit:i18n` / `audit:ui` / `audit:docs`, `docs:i18n:check` |

```
Qwitch/
├─ src/                      # Frontend
│  ├─ pages/                 # Dashboard main window / TrayPopover
│  │  └─ dashboard/          # ApiAssetsView / AgentBindingsView / RoutingTraceView / LogsView / SettingsView
│  ├─ components/            # Account ledger & drawer, onboarding/, usage/, backup/, Plugin Center, ui/
│  ├─ context/               # Accounts / API assets / Logs / Settings / Feedback / Pool gateway workspace
│  ├─ domain/                # Stats & tool registry
│  ├─ i18n/                  # Trilingual engine & dictionaries (zh-CN / zh-TW / en, incl. backend error-code mappings)
│  └─ data/                  # Browser dev mock
├─ src-tauri/                # Rust backend
│  └─ src/
│     ├─ commands/           # Tauri IPC commands (accounts / api_providers / plugins / pools / backup / usage / oauth / settings / cockpit / logs / profile / switch ...)
│     ├─ providers/          # Built-in subscription providers (list defined by providers/mod.rs::ALL; manifest / adapter / egress / discoverer / paths)
│     ├─ gateway/            # Local multi-protocol gateway (ir.rs 3-protocol IR / scheduler.rs / textcalls.rs / keepalive)
│     ├─ plugins/            # Plugin architecture V2: manifest / registry / compat engine / installer / subprocess & daemon host
│     ├─ agent_wiring/       # Facade for built-in Agent wiring (implemented in plugins/ingress): discovery, transactional writes, backup/restore & drift checks
│     ├─ adapter/            # Shared adapter traits + external JSON-RPC protocol
│     ├─ scheduler/          # Serial anti-rate-limit scheduler (AntiRiskScheduler)
│     ├─ platform/           # Keychain / process / paths / autostart / custom CA
│     ├─ storage/            # SQLite / crypto / pools / model discovery / backup / usage / plugin state / migrations
│     ├─ domain/             # Domain models & settings (API provider presets live in src/types/apiProvider.ts)
│     ├─ update.rs           # GitHub Releases update checker & verifier
│     └─ i18n.rs             # Trilingual native tray menu, OS dialogs & structured error codes
├─ qwitch-plugins/           # Official declarative / external plugins (ingress/zed, ingress/qoder, egress/codex-sub)
├─ scripts/                  # Troubleshooting, migration, i18n/UI/docs audit & generation scripts
├─ docs/                     # Design docs, ERROR_CODES.md, I18N_GUIDE.md, UI_SYSTEM.md, assets/, and archive/
└─ .github/workflows/        # Three-job CI gates (Linux frontend / macOS+Windows Rust & build / Linux audit) + Release pipeline
```

Every backend IPC command is declared in `lib.rs` (`generate_handler!`) and explicitly allowlisted in `build.rs` and `capabilities/*.json`; `main` and `tray` permissions are kept 1:1 aligned, with a minimal-privilege `capsule.json` (only the commands the capsule window needs, excluding high-risk commands), and guarded by `tests/command_acl.rs`.

</details>

## Documentation

| Document | Contents |
| --- | --- |
| [Docs Index](docs/INDEX.md) | Status of every document (current / reference / design / generated / archived) and known sync gaps |
| [Changelog](CHANGELOG.md) | Per-release additions, fixes, breaking changes, and upgrade notes |
| [Error Codes](docs/ERROR_CODES.md) | Trilingual reference for every backend `ERR_*` code (generated by `npm run docs:i18n`) |
| [i18n Guide](docs/I18N_GUIDE.md) | Trilingual dictionary layout, pluralization/interpolation rules, and CI gates |
| [UI Design System](docs/UI_SYSTEM.md) | Color tokens, typography, spacing, and component rules |
| [Brand Identity](docs/BRAND_IDENTITY.md) | Brand colors, icon shapes, and export rules |
| [Plugin Architecture](docs/PLUGIN_ARCHITECTURE_DESIGN.md) | Dual-end plugin model, manifest contract, trust & install flow, compatibility engine |
| [API Assets Design](docs/API_ASSETS_DESIGN.md) | Multi-provider API assets, preset catalog, and multi-key pooling |
| [Architecture & Baseline](docs/ARCHITECTURE.md) | Scope, module boundaries, rate-limit policy, non-goals, and evolution |
| [Core Contracts & Schema](docs/CORE_DESIGN.md) | Domain state machines, rate-limit flows, and pointers to source-of-truth code |
| [Built-in Adapter Spec](docs/ADAPTER_SPEC.md) | Local paths, encryption formats, upstream APIs, and idempotency rules |
| [Pool & Gateway Architecture](docs/POOL_GATEWAY_DESIGN.md) | Account pools, protocol translation, upstream auth, and Agent wiring |
| [Quota Cockpit Design](docs/QUOTA_COCKPIT_DESIGN.md) | Low-quota / recovery notifications shared base, runtime quick switching & pause breaker, cross-platform floating capsule window engineering |
| [Archive](docs/archive/) | Release audits, diagnostics, optimization roadmaps, and UI reviews |

## Current Limitations

- UI screenshots are from the current version's browser mock preview; accounts, quotas, and routing data are all sample data. The floating-cockpit screenshot shows the expanded view with sample data; interactive flows such as first-run onboarding and backup &amp; migration are not captured separately.
- The floating cockpit is off by default—enable it under **Settings → General → Desktop & startup**. Low-quota / recovery notifications are also off by default—enable them under **Settings → Automation & Logs**. The always-on surface shows only cached quota snapshots with timestamps and performs no default background polling.
- macOS and Windows installers are unsigned; first launch requires manual approval.
- Cross-protocol incremental streaming for OpenAI Responses is **on by default** (so Codex Desktop receives the body chunk by chunk instead of one buffered dump at the end); set `QWITCH_GATEWAY_RESPONSES_STREAMING=0` to temporarily fall back to buffered mode.
- The private SSE upstreams of Trae CN / Qoder CN are likewise **converted frame by frame by default**: the gateway turns upstream events into standard chunks as they arrive, so the body streams incrementally. Set `QWITCH_GATEWAY_PRIV_STREAMING=0` to temporarily fall back to buffered mode if the upstream protocol changes.
- In Plugin Architecture V2, declarative config patching supports JSON / JSONC only, and script plugins are Egress-only.
- Background credential keepalive has no UI toggle (pauses only during migration freeze mode); custom API providers follow same-host redirects only.
- No cloud sync, team sharing, remote gateway access, or unattended bulk registration.

<details>
<summary>Tool-specific limitations</summary>

- **Claude Pro / Max (Compliance Mode)**: Cross-tool OAuth gateway proxying is intentionally disabled; limited to 5h/7d quota tracking and safe local Claude Code credential switching.
- **CodeArts switching** requires a local session snapshot: the switch button appears after logging into the desktop client and running a local import once; writes back via `safeStorage` re-encryption (macOS only due to Windows DPAPI limits) and captures the outgoing account's latest `refreshToken` before switching. Standalone OAuth accounts have no snapshot and cannot switch desktop logins, though they still participate in gateway pools.
- **Doubao Work check-in** is strictly manual from the account card or drawer: Qwitch guides you to open the desktop client (switching to that account if needed) to complete check-in and polls for completion, without background HTTP or batch/auto claims. Campaigns reset daily per account with no per-device daily block.
- **Doubao multi-account detection** tracks `Local State.profile.last_used`; associating local follows the active client profile, and switching updates the active profile accordingly.

</details>

## Contributing

Issues and PRs are welcome. Before opening a PR, make sure `npm run verify:all` (frontend gates plus Rust fmt / clippy / test) passes, and review:

- [Contributing Guide (CONTRIBUTING.md)](CONTRIBUTING.md) — dev setup, engineering guardrails, commit and PR conventions
- [Security Policy (SECURITY.md)](SECURITY.md) — private vulnerability reporting and local trust boundaries (never post real credentials publicly)
- [Code of Conduct (CODE_OF_CONDUCT.md)](CODE_OF_CONDUCT.md) — community standards and acceptable-use boundaries

Found a bug, a broken tool/Agent integration, or want to discuss a feature? Open an [Issue](https://github.com/LuckyOneTwoThree/Qwitch/issues).

## Acknowledgements

Thanks to the [LINUX DO](https://linux.do/) community for open-source support, promotion, and feedback.

## License & Disclaimer

[MIT](LICENSE) © Qwitch Contributors

Qwitch is intended solely for managing accounts you legitimately own. Do not use it for bulk registration, account resale, billing bypass, or circumventing platform limits. You are solely responsible for any account anomalies or compliance risks resulting from its use.

Qwitch is not affiliated with Trae, WorkBuddy, Qoder, MiniMax, LobsterAI, Doubao, Huawei Cloud, GitHub, OpenAI, Anthropic, Codex, or Claude.
