# P0-B：网关用量与性能面板技术方案（定稿）

- **文档状态**：已确认产品决策并定稿（可直接进入开发）
- **目标版本**：Qwitch v0.12.0（紧接 P0-A v0.11.0）
- **最后更新**：2026-12-09
- **关联规划**：`docs/strategy/v0.11+功能迭代规划与深度审查.md`

---

## 1. 目标与已确认决策

在不引入重型外部图表库与多币种阶梯价目表的前提下，彻底打通 Qwitch 本地网关的用量、缓存命中率、多维归因与延迟/吞吐可观测性：

1. **页面入口**：将现有「路由观测（`RoutingTraceView`）」升级为双子视图 Tab：**「用量与性能」** + **「请求流水」**，并在单条流水详情里同步展示 5 项 Token 拆分与总耗时。
2. **范围边界**：聚焦 4 个核心可行动指标（Token 消耗趋势、真实缓存命中率、四维归因排行、TTFT/吞吐与稳定性），并一并纳入 **可选 `api_*` 参考单价估算**（仅针对已定价 API 资产，不绑架订阅号）与 **CSV 对账导出**。
3. **与 P0-A 备份联动**：将 `gateway_usage_daily` 最近 90 天汇总数据纳入 `.qwitch-backup` Payload（`#[serde(default)]` 向后兼容旧版备份）。

---

## 2. 核心指标与三态口径（防假账原则）

### 2.1 三态计量来源（`UsageSource`）

- `measured`：上游明确返回了真实 `usage` 结构体。
- `estimated`：无上游 `usage` 时由本机估算（如 Codex 自有账号直通的 `(resp_len / 4)`）。
- `unmeasured`：上游未返回 `usage`（如部分国产私有协议）或请求失败。

> **口径纪律**：真实缓存命中率与实测用量汇总只计入 `measured` 请求，并在界面明确披露「实测覆盖率（如基于 86% 已上报用量的请求）」，与现有路由页的 `cacheAffinityHit`（会话账号亲和复用率）严格区分。

### 2.2 协议归一化互斥分量

不同协议对缓存 Token 的包含关系不同，采集入口必须统一归一化为互斥分量：

- **Anthropic Messages**：`input_tokens` 不含缓存，总输入 = `input + cache_read_input_tokens + cache_creation_input_tokens`。
- **OpenAI Chat / Responses**：`prompt_tokens` / `input_tokens` 已包含 `cached_tokens`，采集时自动执行 `net_input = raw_input.saturating_sub(cache_read)`，避免缓存被重复计入分母。

归一化后的统一公式：
- `total_input = input_tokens + cache_read_tokens + cache_write_tokens`
- `total_tokens = total_input + output_tokens`（`reasoning_tokens` 为输出子集，单独展示不重复累加）
- `cache_hit_rate = cache_read_tokens / total_input`（仅统计 `measured` 且 `total_input > 0` 的请求）

### 2.3 P95 TTFT 与真实输出吞吐（tok/s）

- **P95 TTFT（10 桶固定直方图）**：`ttft_hist_json` 记录 `[200, 500, 1000, 2000, 3000, 5000, 8000, 15000, 30000, +∞]` ms 边界的请求计数，跨日/跨维度查询只需合并桶向量即可线性插值出准确 P95，零明细扫描开销。
- **真实输出吞吐**：流式请求排除首字等待，使用 `generation_ms = duration_ms.saturating_sub(ttft_ms)` 作为分母，计算 `gen_output_tokens * 1000 / gen_duration_ms`。

---

## 3. 数据库 Schema 与时区约定

### 3.1 `gateway_request_logs` 扩展（保留 2,000 条滚动上限）

通过幂等 `exec_add_column` 追加 8 列：
- `final_account_id TEXT NOT NULL DEFAULT ''`
- `input_tokens INTEGER NOT NULL DEFAULT 0`
- `output_tokens INTEGER NOT NULL DEFAULT 0`
- `cache_read_tokens INTEGER NOT NULL DEFAULT 0`
- `cache_write_tokens INTEGER NOT NULL DEFAULT 0`
- `reasoning_tokens INTEGER NOT NULL DEFAULT 0`
- `duration_ms INTEGER NOT NULL DEFAULT 0`
- `usage_source TEXT NOT NULL DEFAULT 'unmeasured'`

### 3.2 新增永久日聚合表 `gateway_usage_daily`

- **时区统一**：`date` 按北京时间 `cst_offset()`（UTC+8，与 `account_pools.stats_date` 一致）。
- **防级联删史**：不设 `ON DELETE CASCADE` 外键；在聚合表冗余保留 `account_label` / `pool_name` 快照，删号/删池后历史月报依然完整可查（界面标注已删除状态）。
- **冷启动回填**：首次建表且未回填时（`app_settings` 键 `storage.usage_daily_backfilled`），将已有 `gateway_request_logs` 一次性按北京时间聚合写入 `gateway_usage_daily`。

---

## 4. 网关全 6 条路径采集与二阶段收尾

1. **统一提取器**：`gateway/ir.rs` 新增 `extract_usage_from_value(v, protocol) -> Option<IrUsage>`，覆盖 Anthropic / OpenAI Chat / OpenAI Responses 三协议的净输入、缓存读/写与推理 Token。
2. **全通道覆盖**：
   - 同协议 SSE 透传（`relay_sse_stream` → `usage_of_frame`）
   - 4 条跨协议流式状态机（`relay_anthropic_to_openai_chat`、`relay_openai_chat_to_anthropic`、`relay_openai_chat_to_responses`、`relay_anthropic_to_responses`）
   - 缓冲非流式响应（`ir.rs` + `gateway/mod.rs`）
   - 私有协议转 OpenAI SSE（`tokens_of_trae`）
   - Codex 自有账号直通（标为 `estimated`）与失败请求路径（无候选 / 429 / 5xx）
3. **二阶段收尾原子事务 `finalize_routing_trace`**：
   - 流式请求不再在 `INSERT` 时累加聚合表；无论 `relay_*` 正常结束还是客户端中途断流/超时，均在收尾阶段单事务回填 `gateway_request_logs` 并原子累加 `gateway_usage_daily`。

---

## 5. 接口、前端与验证规划

- **后端模块**：`src-tauri/src/storage/usage.rs`、`src-tauri/src/commands/usage.rs`（4 个命令同步注册至 `lib.rs`、`build.rs`、`capabilities/default.json`）。
- **前端模块**：`src/types/usage.ts`、`src/components/usage/GatewayUsagePanel.tsx`（原生 SVG 堆叠柱状图 + 四维归因排行 + API 单价弹窗 + CSV 导出）、`src/pages/dashboard/RoutingTraceView.tsx`（双 Tab + 流水详情 Token 拆分）。
- **验证矩阵**：协议归一化去重单测、10 桶直方图 P95 插值单测、`finalize_routing_trace` 二阶段原子性与断流单测、删号防级联保留单测、CSV 防注入转义单测、P0-A 备份包含 `gateway_usage_daily` 往返单测、`command_acl` 与前端 `i18n.test.ts` + `vite build`。
