#!/usr/bin/env bash
# T4.1 录制脚本：重新生成 Phase 4 搬迁回归基线。
#   - 内置 7 个 Egress：tests/fixtures/sse/upstream/*.txt -> tests/fixtures/sse/*.json
#   - 内置 6 个 Agent：tests/fixtures/agent_wiring/*.txt
# 录制后请用 `git diff src-tauri/tests/fixtures` 检查差异，并立即跑一次不带环境变量的
# `cargo test --lib phase0_` 确认零 diff。
set -euo pipefail

cd "$(dirname "$0")/../src-tauri"
PHASE0_UPDATE_GOLDEN=1 cargo test --lib phase0_
