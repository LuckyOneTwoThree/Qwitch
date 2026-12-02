# 网关「文本工具调用」覆盖面审计与旁路缺陷盘点

> 前置：`docs/TRAE_DSML_TOOLCALL_DIAG_2026-12-01.md`（Trae DSML 乱码的定性、修复与落地记录）。
> 本篇回答两个问题：**同样的坑还有多少处**、**其他方向还有哪些实打实的缺陷**。
> 排查日期：2026-12-01 ｜ 版本：v0.9.9 + 本地未提交改动

---

## 0. 结论摘要

| # | 问题 | 性质 | 证据强度 | 建议 |
| --- | --- | --- | --- | --- |
| **A1** | 通用同协议透传（`forward_sse_passthrough`）对文本工具调用**零处理**，字节级转发 | **已确证的同类缺陷** | 探针实测：`PROBE_DSML_PRESENT=true` / `PROBE_TOOLCALLS_PRESENT=false` | P0 修（代码资产 / 第三方中转全覆盖） |
| **A2** | Qoder 转换器只认 `delta.tool_calls`，同样不认文本 | 同类缺陷 | 代码 | P1，随 A1 一起抽公共件 |
| **B1** | `session_id` 每请求新 UUID，Trae 侧每次当新会话 | Trae 残留 | 代码 + 参考实现注释 | P1，需产品决策（有串会话风险） |
| **B2** | Trae 分支静默丢弃图片 | Trae 残留 | 代码 | P2，需模型多模态开关 |
| **B3** | Trae 用量仍恒为 0 | Trae 残留 | DB：请求 1174 `total_tokens=0`，DSH 侧 17474 | P1，需抓一次原始 SSE 定形状 |
| **C1** | **所有流式请求的 token 用量恒记为 0**（trace 里硬编码） | 观测缺陷 | DB：529 次 workbuddy 有数、511 次 lobsterai / 50 次 codearts 全 0 | P1 |
| **C2** | WorkBuddy 永不走流式：客户端要流式，网关对上游仍 `stream:false` 全量等 | 性能缺陷 | DB：529 次平均首字节 4059ms、最坏 33183ms | P2，先验上游 SSE 可用性 |
| **C3** | Trae / Qoder 的 `ttft_ms` 记的是整段耗时，不是首字节 | 观测缺陷 | 代码（缓冲后转换）+ DB：trae 1964ms | P2，一行文案 + 字段拆分 |
| **C4** | `accounts` 表 30MB（两份豆包 15MB profile 快照），整库 47MB | 规模问题 | dbstat | P3，压缩或移出 DB |

---

## 1. 同类问题：文本工具调用（TTC）的泄漏面

修复前，全仓没有任何 DSML 处理；修复后只有 `trae_cn` 这一条分支会反解。逐条上游的响应处理方式：

| 上游 | 响应路径 | 认原生 `tool_calls` | 认文本调用 | 结论 |
| --- | --- | --- | --- | --- |
| `trae_cn` | `trae_sse_to_openai`（缓冲转换） | —（上游只回文本） | ✅ 本轮修复 | 已覆盖 |
| `qoder_cn` | `qoder_sse_to_openai`（缓冲转换） | ✅ 透传 `delta.tool_calls` | ❌ | **A2** |
| `doubaowork` | `gateway/doubao.rs` 自建流式状态机 | ✅（`extract_tool_json` 反解 JSON 约定） | ⚠️ 只认自家 JSON 协议 | 独立协议，风险低 |
| `minimax_code_cn` | Anthropic 协议上游 → 跨协议 relay | ✅ | ❌ | 与 A1 同类 |
| `codearts` | **同协议 passthrough** | ✅（上游给的是结构化） | ❌ | **A1** |
| `workbuddy` / `lobsterai` | **同协议 passthrough** | ✅ | ❌ | **A1** |
| API 资产（自定义 base_url） | **同协议 passthrough** | ✅ | ❌ | **A1（最危险）** |

### A1：实测复现

用 wiremock 造一个「不做 DSML 解析」的 OpenAI 兼容上游（就是自建 vLLM / Ollama / 第三方中转的典型形态），客户端带 `tools` 请求，上游把调用写进正文。跑完后从客户端拿到的 body：

```
PROBE_DSML_PRESENT=true
PROBE_TOOLCALLS_PRESENT=false
```

即：**网关把整段 `<｜｜DSML｜｜ calls>…` 原样转给了客户端，且没有任何 `tool_calls`**——和 Trae 那个 bug 的现象一模一样，只是换了个上游。原因很直白，`forward_sse_passthrough`（`gateway/mod.rs:4041`）就是 `resp.chunk()` → `stream.write_all()` 的字节搬运，连 JSON 都不解。

### 为什么现在没爆

扫了本机 7615 条 DSH assistant 消息：只有 Trae 那两次会话出现过标记文本，WorkBuddy / 码道 / LobsterAI 一次都没有——说明这些上游自己的服务端做了 DSML 解析。所以 A1 是**结构性风险**而非当前故障：一旦用户接一个不做解析的中转（文档明确支持「任意 OpenAI 兼容中转」），立刻复现。

### 建议修法（保零拷贝）

不要给热路径加全量 JSON 解析。用「看到可疑前缀才切换」的模式：

1. 原样字节转发，同时维护一个 8 字节尾巴窗口；
2. 尾巴命中 `<\s*/?\s*[|｜]` 或 `<tool_call` 的**前缀**时才进入改写态：停发原始字节，把该帧起的内容攒进缓冲；
3. 结尾（`finish_reason` / `[DONE]`）跑 `textcalls::split_text_calls`，发剥净的正文 + `delta.tool_calls` + 修正后的 `finish_reason`；
4. 全程没命中 → 零解析、零拷贝，行为与今天完全一致。

复用现成的 `textcalls` 模块即可，Anthropic 协议出口同理（转 `tool_use` 块）。

---

## 2. Trae 分支的残留问题

### B1　`session_id` 每请求新 UUID（影响缓存与延迟）

`gateway/mod.rs`（`build_trae_body`）里：

```rust
"request_id": Uuid::new_v4().to_string(),
"session_id": Uuid::new_v4().to_string(),   // ← 每次请求都换
```

参考实现 `opencode-trae-auth` 专门为这件事修过一次，注释写得很清楚：

> a salt new in each process gave every conversation going on then a session of its new own — **Trae counting it as a conversation started anew, with nothing of the one before**

也就是说 Trae 服务端按 `session_id` 组织会话状态（前缀缓存就在这层）。我们每次都换 id，等于每一轮都让上游从零 prefill 一份 17k token 的 36 工具提示词。

**但不要顺手改**：`session_id` 若真是服务端会话键，用「首条用户消息哈希」当 id 会让同开口的会话互相串味。安全做法是把网关已有的 `session_key`（会话亲和键）透传进 `send_trae_stream`，用它做 session id。

### B2　图片被静默丢弃

`trae_message_text()` 只拼 `content[]` 里的 `text` 字段。`to_upstream_openai_chat_body` 产出的 `image_url` 块直接消失——多模态请求（Claude 桌面版转 OpenAI 协议打 Trae）模型看不到图，且**没有任何报错**。

参考实现按模型的 `multimodal` 标记决定发不发（不支持的模型塞占位文案）。要修就得把模型元数据带进 `send_trae_stream`，比 B1 麻烦。

### B3　用量仍是 0

DB 里请求 1174（11:38，修复后）`total_tokens=0`，而同一条 DSH 侧记录是 `17474`。本轮给 `tokens_of_trae` 加了 `input_tokens/output_tokens` 兼容，仍然取不到，说明要么事件名不是 `token_usage`，要么 usage 挂在嵌套字段里。

现在只能猜。最快的定形方式：给 `send_trae_stream` 加一个临时开关（如 `QWITCH_TRACE_TRAE_RAW=/tmp/x.sse`）把原始 SSE 落一份，跑一次就能看到真实事件名与字段。

---

## 3. 其他方向的缺陷

### C1　流式请求的 token 用量恒为 0（影响面最大）

`gateway/mod.rs` 流式分支写 trace 时 `total_tokens: 0` 是**硬编码**，全仓没有「事后回填用量」的接口。结果：

| 工具 | 请求数 | 平均 total_tokens |
| --- | --- | --- |
| workbuddy（缓冲路径） | 529 | 58270 |
| lobsterai（流式透传） | 511 | **0** |
| codearts（流式透传） | 50 | **0** |
| trae_cn | 2 | **0** |

也就是说日志页 / 统计里，绝大多数真实流量记的都是 0。修法：relay 函数在转发过程中顺手累积 `usage`（OpenAI 的 `usage` 帧、Anthropic 的 `message_delta.usage`、Trae 的 token_usage），结束后 `UPDATE gateway_request_logs SET total_tokens=?`。

### C2　WorkBuddy 永不走流式

`stream_kind` 的判定里明确排除了它：`ir_req.stream && cand.tool_id != "workbuddy"`（commit `75b657d` 引入，无注释说明原因）。于是客户端要流式，网关对上游发的是 `stream: false`，等整段生成完再合成 SSE。

实测代价：529 次请求平均「首字节」4059ms、最坏 33183ms；同期 lobsterai（真流式）平均 1202ms。要放开得先确认 WorkBuddy 上游的 SSE 帧格式可用（当年排除它大概率是因为帧不规范）。

### C3　`ttft_ms` 语义不一致

缓冲路径（trae / qoder / workbuddy）里 `ttft_ms` 记的是**整段往返**，透传路径记的是**首字节**。同一个字段两种含义，日志里对比工具性能会得出错误结论。修法：拆成 `ttfb_ms` 与 `total_ms`，或在详情里标明「缓冲」。

### C4　`accounts` 表 30MB

```
accounts            30.35 MB   ← 14 行，豆包两份 encrypted_credential 各约 15MB
gateway_request_logs  0.65 MB   ← 1174 行
```

豆包切号要整份 profile 快照（设计如此），但 15MB/账号意味着 8 个豆包账号就是 120MB，且每次切号重写大 blob → WAL 膨胀（当前 freelist 3974 页 ≈ 16MB 空闲）。建议压缩后入库（profile 里大量可压的 JSON/Cookie 文本），或落到文件系统只存路径。

---

## 4. 建议顺序

1. **A1 + A2**：把 `textcalls` 挂到同协议透传与 Qoder 转换器（用一个「可疑前缀才切换」的门，保住零拷贝）。
2. **C1**：流式用量回填——纯观测收益，风险低，改完统计才有意义。
3. **B1**：用 `session_key` 派生 Trae `session_id`，拿回前缀缓存。
4. **B3**：加原始 SSE dump 开关，抓到一次真实 `token_usage` 再改解析。
5. **B2 / C2 / C3 / C4**：按需排期。

---

## 5. 落地记录（2026-12-01 第二轮）

| 项 | 状态 | 实现要点 |
| --- | --- | --- |
| **A1** | ✅ 已修 | 新增 `gateway/textguard.rs`（`TextCallGuard`）：同协议透传时逐帧过一遍护栏。**未命中标记的帧逐字节原样转发**，只有正文出现标记起点（含尾部半截前缀）才进入扣留态；扣留后在流尾统一反解，发正文 + `delta.tool_calls` + 修正后的收尾帧。带 `tools` 的 OpenAI Chat 请求才挂护栏；上游自己返回结构化 `tool_calls` 时自动停用反解。 |
| **A2** | ✅ 已修 | `qoder_sse_to_openai` 正文改为先攒后转，流尾同样走 `textcalls` 反解。 |
| **C1** | ✅ 已修 | 新增 `StreamUsage` + `usage_of_frame`（只在帧内出现 `usage` 字样时解析，避免热路径全量解析）；`forward_sse_passthrough` 改为 `relay_sse_stream` 并返回用量，dispatch 结束后 `update_trace_tokens` 回填。跨协议 relay 暂无回填（未在本次范围）。 |
| **B3** | ✅ 已加 | `QWITCH_TRACE_TRAE_RAW=/path` 落原始 SSE（含对话内容，仅本地排障）。 |
| **B1** | ⏸ 未做 | 需要把 `session_key` 穿到 `EgressTransport::send_stream`（影响全部出口实现），且 `session_id` 语义直接关系到 Trae 服务端会话，先用 B3 的 dump 观察再定。 |
| **B2 / C2 / C3 / C4** | ⏸ 未做 | 见第 2、3 节。 |

### 新增测试

- `textguard` 7 例：普通正文逐字节等价、`Vec<T>` / `a < b` 不被误扣、标记跨帧、正文+调用混排、原生调用停用反解、尾部半截前缀、收尾帧带 usage。
- `gateway_passthrough_reads_text_calls_and_backfills_usage`：wiremock 造「不解析 DSML 的 OpenAI 兼容上游」+ 带 tools 请求，断言客户端拿到 `tool_calls`、无标记，且 trace 的 `total_tokens` 回填为 18。
- `qoder_sse_to_openai_reads_text_calls`：Qoder 文本调用反解。

`cargo test --lib` 397 passed；clippy 0 warning；fmt 通过。
