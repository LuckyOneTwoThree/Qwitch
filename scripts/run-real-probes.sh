#!/usr/bin/env bash
# =============================================================================
# 真机探针执行器（对应源码里 #[ignore] 的 probe_real_* 测试）
# -----------------------------------------------------------------------------
# 真机探针要读本机真实数据目录里的库与主密钥、访问真实上游并消耗少量账号额度，
# 所以永远不进 CI，只能手动跑。本脚本只做三件事：检查前置、串行执行、把输出打全。
#
# 用法：
#   QWITCH_PROBE_ACCOUNT=<账号ID> ./scripts/run-real-probes.sh            # 全部探针
#   QWITCH_PROBE_ACCOUNT=<账号ID> ./scripts/run-real-probes.sh trae       # 只跑名字含 trae 的
#
# 环境变量（详见 src-tauri/src/probe_support.rs）：
#   QWITCH_PROBE_ACCOUNT   必填，探针要用的账号 ID（Qwitch「账号」页可复制）
#   QWITCH_PROBE_DATA_DIR  可选，覆盖数据目录（缺省按平台解析）
#   QWITCH_PROBE_MODEL / QWITCH_PROBE_WIRE_MODEL / QWITCH_PROBE_PROMPT  可选，单条探针的入参
# =============================================================================
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../src-tauri"

if [ -z "${QWITCH_PROBE_ACCOUNT:-}" ]; then
  echo "缺少 QWITCH_PROBE_ACCOUNT=<账号ID>：探针需要一个真实账号，且账号厂商要与探针对应。" >&2
  echo "例：QWITCH_PROBE_ACCOUNT=xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx ./scripts/run-real-probes.sh trae" >&2
  exit 2
fi

FILTER="${1:-probe_real_}"
echo "== 真机探针：filter=${FILTER}，串行执行，会访问真实上游并消耗少量额度 =="

exec cargo test --locked --lib "${FILTER}" -- --ignored --nocapture --test-threads=1
