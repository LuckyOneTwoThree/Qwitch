#!/usr/bin/env bash
# =============================================================================
# 协议样本库：录制、脱敏与 golden 更新入口
# -----------------------------------------------------------------------------
# 子命令：
#   update-goldens
#       用当前样本重算 SSE golden 与协议 golden（更新后必须人工 git diff 核对）。
#   sanitize <input> <output>
#       把真机录制的原始响应脱敏成可提交样本。
#   record <tool_id> <output-file> [sse|json]
#       跑真机录制探针，把原始上游响应脱敏后写入 output-file。
#       需要 QWITCH_PROBE_ACCOUNT=<账号ID>；豆包工作固定走原始字节探针。
#
# 典型流程：
#   1. QWITCH_PROBE_ACCOUNT=<账号ID> ./scripts/record-protocol-fixtures.sh \
#        record trae_cn src-tauri/tests/fixtures/sse/upstream/trae_cn.txt sse
#   2. ./scripts/record-protocol-fixtures.sh update-goldens
#   3. git diff src-tauri/tests/fixtures 并人工确认每一处变化
#   4. npm run audit:fixtures && cd src-tauri && cargo test --lib protocol_fixture_
# =============================================================================
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

RECORD_TMP=""
cleanup() {
  if [ -n "$RECORD_TMP" ]; then
    rm -f "$RECORD_TMP"
  fi
}
trap cleanup EXIT

usage() {
  sed -n '2,20p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

cmd_update_goldens() {
  echo "== 重算 SSE golden =="
  (cd src-tauri && PHASE0_UPDATE_GOLDEN=1 cargo test --locked --lib phase0_)
  echo "== 重算协议 golden =="
  (cd src-tauri && PROTOCOL_FIXTURE_UPDATE=1 cargo test --locked --lib protocol_fixture_ -- --test-threads=1)
  echo "== 样本变更摘要（请人工核对） =="
  git diff --stat -- src-tauri/tests/fixtures
}

cmd_sanitize() {
  local input="${1:-}"
  local output="${2:-}"
  if [ -z "$input" ] || [ -z "$output" ]; then
    echo "用法：$0 sanitize <input> <output>" >&2
    exit 2
  fi
  node scripts/sanitize-fixture.mjs "$input" "$output"
}

cmd_record() {
  local tool="${1:-}"
  local output="${2:-}"
  local kind="${3:-sse}"
  if [ -z "$tool" ] || [ -z "$output" ]; then
    echo "用法：$0 record <tool_id> <output-file> [sse|json]" >&2
    exit 2
  fi
  if [ -z "${QWITCH_PROBE_ACCOUNT:-}" ]; then
    echo "缺少 QWITCH_PROBE_ACCOUNT=<账号ID>：录制探针需要真实账号。" >&2
    exit 2
  fi
  RECORD_TMP="$(mktemp "${TMPDIR:-/tmp}/qwitch-record.XXXXXX")"
  echo "== 录制 $tool（kind=$kind）到临时文件 =="
  if [ "$tool" = "doubaowork" ]; then
    (cd src-tauri && QWITCH_PROBE_RECORD_PATH="$RECORD_TMP" \
      cargo test --locked --lib probe_real_doubaowork_raw_upstream_chunk_timing \
      -- --ignored --nocapture --test-threads=1)
  else
    (cd src-tauri && QWITCH_PROBE_TOOL="$tool" QWITCH_PROBE_RECORD_PATH="$RECORD_TMP" \
      QWITCH_PROBE_RECORD_KIND="$kind" \
      cargo test --locked --lib probe_real_record_upstream_sample \
      -- --ignored --nocapture --test-threads=1)
  fi
  node scripts/sanitize-fixture.mjs "$RECORD_TMP" "$output"
  echo "== 已写入 $output；下一步：$0 update-goldens，并人工核对 git diff =="
}

case "${1:-}" in
  update-goldens)
    cmd_update_goldens
    ;;
  sanitize)
    shift
    cmd_sanitize "$@"
    ;;
  record)
    shift
    cmd_record "$@"
    ;;
  -h|--help|help|"")
    usage
    ;;
  *)
    echo "未知子命令：$1" >&2
    usage >&2
    exit 2
    ;;
esac
