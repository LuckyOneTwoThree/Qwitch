# Trae CN 上游返回 DSML 乱码：根因诊断

> 现象：把 Trae CN（`trae_cn/deepseek-v4.1-flash`）接到网关后，客户端（DSH）把模型回复当成纯文本显示成这样——
>
> ```
> <｜｜DSML｜｜ calls>
> <｜｜DSML｜｜ invoke name="bash">
> <｜｜DSML｜｜ parameter name="command" string="true">pwd; ls -la | head -40</｜｜DSML｜｜ parameter>
> <｜｜DSML｜｜ parameter name="description" string="true">查看当前工作目录内容</｜｜DSML｜｜ parameter>
> </｜｜DSML｜｜ invoke>
> </｜｜DSML｜｜ calls>
> ```
>
> 排查日期：2026-12-01 ｜ 涉及版本：v0.9.9

---

## 1. 结论

不是「乱码」，是 **DeepSeek 的原生工具调用标记（DSML）以纯文本形式漏到了 `delta.content`**，客户端不认识这种文本格式，就原样显示成一堆标签。

网关在 Trae 这条上游路径上同时缺了两件事，缺任一件都必现：

| # | 缺陷 | 位置 | 后果 |
| --- | --- | --- | --- |
| **A** | 请求侧丢弃 `tools` / `tool_choice`（还压平了 `tool_calls` 与 `tool_call_id`） | `src-tauri/src/gateway/mod.rs:2138-2152` | 模型拿不到函数 schema，只能凭训练先验把工具调用「写」成文本 |
| **B** | 响应侧没有「文本工具调用」反解，全部塞进 `content` | `src-tauri/src/gateway/mod.rs:2661-2800`（`trae_sse_to_openai`） | DSML 文本原样下发；`finish_reason` 恒为 `stop`，客户端永远不会执行工具 |

A 是因，B 是果被放大的地方。其它上游（WorkBuddy / LobsterAI / 码道 / 豆包）走的是 `to_upstream_openai_chat_body`，`tools` 在 `gateway/ir.rs:849-855` 正常透传，模型直接返回结构化 `tool_calls`，所以不出现这个现象——**这也是为什么只有接 Trae 时才「一直有问题」**。

---

## 2. 证据链（四层，逐层可复现）

### 第 1 层：客户端确实在发原生工具调用

`.dsh/sessions/.../session.v4.jsonl` 的 `request/header` 里带着完整的 36 个工具：

```
tools: ask_user_question, bash, create_goal, edit, get_goal, glob, grep, job_kill,
       job_list, job_output, list_agents, ..., read, read_image, skill, subagent,
       todo_write, web_fetch, web_search, workflow, write
```

即 DSH 走的是标准 OpenAI function calling，不是文本约定。

### 第 2 层：网关在 Trae 路径上把 tools 丢了

`gateway/mod.rs:2138` 先用 `to_upstream_openai_chat_body` 生成了含 `tools` 的请求体，但紧接着 2139-2153 行的循环**只取 `role` 和 `content` 文本**重建 messages，最后 2159-2166 行另起一个 body：

```rust
// 2138: 此时 openai_body 里明明有 tools
let openai_body = to_upstream_openai_chat_body(ir_req, wire_model, true);
...
// 2152: 只留 role + 纯文本，tool_calls / tool_call_id / images 全部蒸发
messages.push(json!({ "role": role, "content": [{ "text": text }] }));
...
// 2159: 新 body 里没有 tools、没有 tool_choice
let mut body = json!({ "messages": messages, "function": "chat_v3", ... });
```

历史遗留原因很清楚：`send_trae_stream` 写于「网关透传 tools」修复（commit `042109f`）之前，那次修复只覆盖了 `send_standard_http_stream` / `send_codearts_stream` 这类走 IR 统一出口的分支，**手写的 Trae 私有协议分支没跟上**。

### 第 3 层：模型于是改用文本写工具调用

DeepSeek 系模型在没有 schema 时不会「什么都不做」，而是按训练里的原生标记把调用写成文本。这一行为在姊妹项目 magpie 里已被记录（`internal/gateway/textcalls_pipes_test.go` 的注释，issue #2623）：

> `observedPipes` is the one reply a model wrote on its own, in real use: deepseek-flash, offered web_search, wrote the call as text with **two full-width pipes and a space before each tag's name**.

所以 `<｜｜DSML｜｜ calls>`（双全角竖线、标签名前多一个空格、`tool_calls` 被简写成 `calls`、闭合标签漏 `｜`）**是模型自己写出来的原生形态，不是网关转码损坏**——仓库内 `grep '｜'` 无任何匹配，网关从未改动过这些字符。

### 第 4 层：转换器原样下发，客户端只好当正文显示

`trae_sse_to_openai`（mod.rs:2661 起）把所有 `output` 事件的文本增量无条件转成 `{"delta":{"content": text}}`（mod.rs:2786），末尾固定发 `finish_reason: "stop"`。整条链路没有任何 DSML 识别：

```
$ grep -rn "DSML" src-tauri/src   → 无匹配
```

DSH 侧落盘即为 `stopReason: "stop"`，消息 `blocks` 里只有一个 `text` 块——工具从未被执行，模型「说了」一段 XML 而已。

---

## 3. 同一路径上的连带问题（一并确认）

| 问题 | 证据 | 影响 |
| --- | --- | --- |
| 多轮工具调用必然错位 | `mod.rs:2152` 丢弃 `tool_call_id`，`role:"tool"` 结果被当普通消息推给上游 | 即使 B 修好，第二轮 Trae 也认不出结果对应哪次调用（Trae 要求 `{role:"tool", tool_call_id, text}`） |
| usage 丢失 | 网关日志 `total_tokens = 0`，而 DSH 记录 `input 9020 / output 199 / total 9219` | 用量统计、成本核算对 Trae 全为 0；`tokens_of_trae` 只认 `prompt_tokens/completion_tokens`，Trae 的 `token_usage` 事件字段名不一致 |
| 日志文案不实 | 该次请求 attempts 写着「网关实时流式透传成功（首字节后锁定上游）」 | `send_trae_stream` 实际是 `read_bounded_response_text` 读全量再转换（缓冲），并非逐帧透传，排障时会被误导 |

---

## 4. 修复方案

### P0-1 请求侧：把 tools 按 Trae 的形态发出去

参考实现（`~/.config/magpie/plugins/node_modules/@magpie-community/opencode-trae-auth/index.mjs:1536-1544, 1738-1744`）明确：Trae 的 `llm_utils_chat` **接受** `tools`，但 `function.parameters` 必须是 **JSON 字符串**而不是对象。

```rust
// send_trae_stream 中，body 组装后补：
let tools = tools_to_openai_chat(&ir_req.tools);   // ir.rs:645 已有，需提为 pub(crate)
if !tools.is_empty() {
    body["tools"] = Value::Array(tools.into_iter().map(|t| {
        let mut f = t["function"].clone();
        if let Some(p) = f.get("parameters") {
            if !p.is_string() { f["parameters"] = Value::String(p.to_string()); }
        }
        json!({ "type": "function", "function": f })
    }).collect());
    // tool_choice: 对象形式降级为函数名，字符串原样
}
```

### P0-2 响应侧：从文本里反解 DSML（不能只修 A）

只修 A 仍会翻车——模型偶尔还是写文本（magpie 注释：`the text form is read for when it is not`）。需要移植 magpie 的 `internal/gateway/textcalls.go`（约 1 千行，含 15 个测试文件）中的 `dsmlMark` / `dsmlCall` 语义，要点：

1. **容忍式标记匹配**，不要写死字面量：
   ```rust
   // magpie 的做法：`<\s*/?\s*[|｜][\s|｜]*DSML[\s|｜]*`
   // 竖线个数 1~N、全角/半角混用、标签名前可带空格、闭合可漏 `｜`
   ```
2. 解析出 `invoke name="..."` + 若干 `parameter name="..." string="true|false"` → 组装成 JSON 参数（`string="false"` 时按 JSON 解析，否则按字符串）。
3. 文本流里 **剔除 DSML 片段**，只把真实正文作为 `content` 增量下发；检测到调用则 `finish_reason = "tool_calls"`。
4. 按 `index` 逐块发 `delta.tool_calls`（`mod.rs:3369-3379` 已有同类拼装可复用）。
5. 跨协议（Anthropic 入口）走 `drain_openai_events_to_anthropic` 时，文本工具调用需转 `tool_use` 块——这条链路已经有 4 个集成测试覆盖，需补一个 DSML 用例。

### P1 多轮对齐：保留 Trae 的原生回合

按参考实现改写 messages 映射（`index.mjs:1305-1345`）：

- 有 `tools` 时，历史 assistant 的 `tool_calls` 发原生 `calls`（`function_call.{name,arguments}`）；
- `role:"tool"` 保留 `tool_call_id` 与文本，**空输出要补占位**（Trae 4027：调用回合读作未应答）；
- 无 `tools`（`tool_choice:"none"`、摘要类请求）时才降级成 `<tool_call>{json}</tool_call>` 文本。

### P1 顺带修

- `tokens_of_trae` 兼容 `input_tokens/output_tokens`；
- 该路径 attempts 文案改为「缓冲转换（非逐帧透传）」。

---

## 5. 验收标准

1. 单测：把上面那段真实字节（含 `<｜｜DSML｜｜ calls>`、缺 `tool_call_id`、双竖线）作为 fixture，断言输出 `tool_calls` 且 `content` 中不含 `DSML`、`finish_reason == "tool_calls"`。
2. 单测：`tools` 经 Trae 分支后 `body.tools[0].function.parameters` 是 **字符串**。
3. 真机：DSH 接 `trae_cn/deepseek-v4.1-flash` 连续跑两轮工具调用（读文件 → 改文件），确认不再出现文本标记、第二轮结果能对上 call id。
4. 回归：`cargo test` + `cargo clippy -- -D warnings`，并确认 WorkBuddy / 码道 / 豆包路径行为无变化。

---

## 6. 一句话给用户

> Trae 那条手写协议分支漏了 `tools` 透传，模型只好把工具调用写成 DeepSeek 原生 DSML 文本，而响应转换器又没有文本反解，于是整段标签落进了 `content` 被当成正常回复显示。别指望换模型绕过去——凡是走 Trae 上游的 DeepSeek 模型都会这样。

---

## 7. 落地记录（2026-12-01 修复）

### 改动

| 文件 | 内容 |
| --- | --- |
| `src-tauri/src/gateway/textcalls.rs`（新增 613 行） | 文本工具调用反解：`split_text_calls(text, tool_names)`。按「标记」而非字面量匹配 DSML（竖线 1~N 根、全半角混用、标签名前空格、闭合漏竖线），参数按 `string="true/false"` 取字符串或 JSON；另支持 `<tool_call>{json}</tool_call>` 形态。任何不自洽（工具名未声明、参数未闭合、块内无法归属的文本）都原文交回——半截参数的调用比不调用更危险。 |
| `gateway/mod.rs` `build_trae_body` | 从 `to_upstream_openai_chat_body` 的产物重建请求：`tools[].function.parameters` 序列化为 JSON 字符串、`tool_choice` 降级为字符串或函数名；assistant 回合带 `tool_calls`（`function_call.{name,arguments}`）、tool 回合带 `tool_call_id`；`tool_choice:"none"` 或无 tools 时退回 `<tool_call>` 文本。 |
| `gateway/mod.rs` `trae_sse_to_openai` | 正文先攒后转：先跑反解，再发 `content` + `delta.tool_calls`（首帧 id/name、次帧 arguments），有调用则 `finish_reason = "tool_calls"`。 |
| `gateway/mod.rs` `tokens_of_trae` | 兼容 `input_tokens` / `output_tokens` / camelCase 变体。 |
| `gateway/ir.rs` | 新增 `declared_tool_names()`，供反解校验工具名（协议无关，复用 `canonical_tools`）。 |
| `gateway/mod.rs` 路由详情 | `trae_cn` / `qoder_cn` 标注为「缓冲转换后转发（非逐帧透传）」。 |

### 验证

- 新增 13 个 `textcalls` 单测（真实双竖线形态、原生单竖线、半角竖线、JSON 包裹、多调用、截断、未知工具名、正文保留等）。
- 新增 `build_trae_body` 2 个单测（工具透传形状、无工具时降级）。
- 新增 `trae_sse_to_openai` 2 个单测（文本调用转 tool_calls、usage 命名兼容）。
- 新增 wiremock 端到端用例 `gateway_trae_passes_tools_and_converts_text_calls`：客户端带 tools → 上游只回 DSML 正文 → 断言请求体 `parameters` 为字符串、响应无 `DSML` 且 `finish_reason=tool_calls`。
- `cargo test --lib` 388 passed；`cargo clippy --all-targets -D warnings` 0 warning；`cargo fmt --check` 通过。

### 仍需真机确认

单元与 mock 覆盖不到 Trae 对 `tools` / `tool_calls` 字段的真实接受度（`function_call` 这一形状取自 `opencode-trae-auth` 的实现）。需要重启客户端后，用 DSH 接 `trae_cn/deepseek-v4.1-flash` 连跑两轮工具调用（读文件 → 改文件）确认：无模板文本、第二轮结果能按 `tool_call_id` 对上。
