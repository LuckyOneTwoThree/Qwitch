# Qwitch Overseas P0 Plan (v0.11+ Internationalization & Ecosystem Expansion)

> **Goal**: Establish the minimum viable international loop for Qwitch so overseas developers (GitHub / Reddit / Hacker News) have familiar subscription assets, top coding agents, overseas API presets, and an international-first default experience.

---

## Wave 1 — Foundation, API Presets & Agent Ingress (Done)

| ID | Item | Scope | Status |
| :--- | :--- | :--- | :--- |
| **P0-8** | Overseas API Presets & Category Ordering | Add `z_ai`, `minimax_global`, `moonshot_global`, `dashscope_intl`, `deepinfra`, `sambanova`, `huggingface`; sort `international` / `aggregator` / `local_custom` first in English locale. | Done |
| **P0-5** | `Codex (CLI & Desktop)` Upgrade | Detect `codex` CLI on `PATH` in addition to Desktop app; update labels; allow CLI-only usage without Desktop restart errors. Keep `codex_desktop` ID for backward compatibility. | Done |
| **P0-4** | Built-in `Claude Code CLI` (`claude_code`) | Transactional read/stash/write/drift-check/restore for `~/.claude/settings.json` (`env.ANTHROPIC_BASE_URL` without `/v1`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_MODEL`). | Done |
| **P0-6** | `Zed Editor` Declarative Ingress Plugin | Zero-code JSONC plugin in `qwitch-plugins/ingress/zed/manifest.json` configuring `language_models.openai_compatible.qwitch`. | Done |
| **P0-7** | Generic Endpoint Quick-Copy Presets | Add `Shell Env`, `Cline / Roo / Kilo`, and `Cursor / Windsurf` quick-copy tabs in the Generic Endpoint card. | Done |
| **P0-10a** | Local Timezone for Routing Trace | Replace fixed Beijing `UTC+8` (`now_beijing_hms`) with `chrono::Local::now()` in gateway routing trace. | Done |

---

## Wave 2 — Overseas Subscription Assets (Done)

| ID | Item | Scope |
| :--- | :--- | :--- |
| **P0-1** | `Codex Sub` Built-in Rust Provider | Promote `codex_sub` from example plugin to built-in Rust adapter with `~/.codex/auth.json` import, OAuth refresh, 5h/7d rolling quota query, account switch, and 429 failover. |
| **P0-2** | `GitHub Copilot` Built-in Provider | Local `apps.json`/`hosts.json` + token import, Copilot token exchange, monthly Premium Requests quota query, and pool routing. |
| **P0-3** | `Claude Pro / Max` (Compliance Mode) | Local `~/.claude/.credentials.json` / Keychain import, 5h/7d quota tracking, and Claude Code local multi-account switching (cross-tool OAuth proxy disabled by default to respect Anthropic ToS). |

---

## Wave 3 — Narrative Polish (Done) & Next-Round Onboarding

| ID | Item | Scope | Status |
| :--- | :--- | :--- | :--- |
| **P0-10b** | `README.en.md` Narrative Refresh | Refocus English README on Local-First Vault, 5h/7d Quota Tracking, 429 Failover, and Safe Agent Wiring; document 10 built-in subscription tools, 43 API presets, 7 built-in ingress agents, and Zed declarative plugin. | Done |
| **Next Round** | **First-Launch Onboarding Wizard** *(replaces silent `P0-9` hiding)* | Interactive onboarding flow on first launch where users pick their active subscription/egress plugins and target ingress agent plugins, applying selections directly via `plugin_states` (`added` / `enabled`). | Planned (Next Round) |

---

## Deferred to P1

- **4th Wire Protocol (Google Gemini IR)** + `Gemini CLI` (ingress) + `Gemini Code Assist` (egress).
- **YAML / TOML Declarative Ingress** + `Continue.dev`, `Aider`, `Goose` declarative plugins.
- **Community / Long-Tail Plugins** (`Kiro`, `Grok`, `Cursor`, `Antigravity`, `Trae Global`, `Qoder Global`) in `qwitch-plugins/`.
- **Linux Packaging** (`.AppImage` / `.deb` in CI/Release).
