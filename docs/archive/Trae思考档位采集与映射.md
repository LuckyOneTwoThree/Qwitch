# Trae 思考档位采集与映射

## Context

订阅类工具（CodeArts/Qoder/WorkBuddy/龙虾）已能按客户端显式请求的思考强度改写上游字段，但 Trae 仍整体降级：`gateway/reasoning.rs` 里 `trae_cn` 直接返回 `degraded`，`build_trae_body_with_route` 从不发送 `reasoning_effort`。

参考 Magpie 的成熟实现（`~/.config/magpie/plugins/node_modules/@magpie-community/opencode-trae-auth/index.mjs`）：

- Trae 模型条目（`function_configs[].config_info_list[]`）自带 `reasoning_effort_config.options`，取值是 Trae 拼写：`light | medium | high | extra_high | max`；
- 请求体里同名 `reasoning_effort` 才生效；**模型没声明某档位时不能发**，否则 Trae 直接拒绝；
- 映射关系：`low→light`、`medium→medium`、`high→high`、`xhigh→extra_high`、`max→max`；若模型以 `extra_high` 封顶（无 `max`），则 `max→extra_high`；
- 条目没有 `reasoning_effort_config` 时一律不发，保持上游默认。

目标：把 Trae 每个模型真实支持的档位采下来，落到模型元数据与实时注册表，请求时只在模型声明过该档位时才写 `reasoning_effort`，未指定思考时行为完全不变。

## 实现步骤

### 1. 模型元数据增加档位字段

文件：`src-tauri/src/domain/pools.rs`

- `UpstreamModelOption`（L548）新增：
  ```rust
  /// Trae 模型声明的思考档位（上游拼写 light/medium/high/extra_high/max）；空表示未声明。
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub reasoning_levels: Vec<String>,
  ```
- `normalize_upstream_model` 两处结构体字面量（L1063、L1086）补 `reasoning_levels: Vec::new()`。
- `dedup_model_options`（L1166）两个合并分支都补：保留项为空且候选非空时继承候选的 `reasoning_levels`（与 Magpie「优先带档位的条目」一致，避免同模型多 function 列表合并时丢档位）。

### 2. 实时注册表保存档位

文件：`src-tauri/src/domain/pools.rs`

- 新增静态表 `LIVE_REASONING_LEVELS: RwLock<Option<HashMap<(String, String), Vec<String>>>>`。
- `register_live_wire_ids`（L57）中，对 `source ∈ {live, client, manual}` 且 `reasoning_levels` 非空的模型登记 `(tool_key, id.to_ascii_lowercase()) -> levels`；不要用空值覆盖已有非空值（静态 catalog 回退不得抹掉真实档位）。
- 新增访问器 `pub fn live_reasoning_levels(tool_id: &str, canonical_model_id: &str) -> Option<Vec<String>>`，key 规则沿用 `wire_registry_tool_key` + 小写，与 `LIVE_UPSTREAM_MODEL_NAMES` 一致。

### 3. Trae 路由元信息携带档位

文件：`src-tauri/src/domain/pools.rs`

- `TraeRouteMeta`（L39，已 `derive(Default)`）新增 `pub reasoning_levels: Vec<String>`。
- `resolve_trae_route_meta`（L131）用 `live_reasoning_levels(tool_id, trimmed)` 填充（`trimmed` 含 `@max` 后缀，与注册 key 对齐；`@max` 克隆继承基础模型档位）。

### 4. 解析 Trae 模型条目中的 `reasoning_effort_config`

文件：`src-tauri/src/storage/model_discovery.rs`

- 新增私有函数 `extract_trae_reasoning_levels(obj: &Map<String, Value>) -> Vec<String>`：
  - 读取 `obj.reasoning_effort_config.options`（数组）；
  - 只保留字符串且属于 `light/medium/high/extra_high/max` 的项，去重保序；
  - 无配置或全部未知 → 空 Vec。
- `push_trae_config_entry`（L729）在 `normalize_upstream_model` 之后赋值 `opt.reasoning_levels = extract_trae_reasoning_levels(obj);`（`@max` 克隆自动继承）。

### 5. 纯映射函数

文件：`src-tauri/src/gateway/reasoning.rs`

- 新增：
  ```rust
  fn trae_level_name(effort: ReasoningEffort) -> Option<&'static str> // Minimal→None, Low→light, Medium→medium, High→high, XHigh→extra_high
  fn trae_tops_at_xhigh(levels: &[String]) -> bool // 有 extra_high 且无 max
  pub fn trae_reasoning_effort(mode: ThinkingMode, levels: &[String]) -> Option<&'static str>
  ```
  `trae_reasoning_effort` 规则：
  - `Off` / `Auto` → `None`（Trae 无关闭字段，保持默认）；
  - `Budget` → 先 `ReasoningEffort::from_budget`；
  - 目标档位为 `max` 且模型 `trae_tops_at_xhigh` → 改发 `extra_high`；
  - 目标档位不在 `levels` 中 → `None`（绝不发未声明档位）。
- 说明：当前 IR 的 `ReasoningEffort` 无 `Max` 变体，`max→extra_high` 分支先按 Magpie 语义保留；客户端可见档位仍是 low/medium/high。

### 6. Trae 请求体写入档位

文件：`src-tauri/src/gateway/mod.rs`

- `build_trae_body_with_route`（L2397）在 `model_name` 之后、`max_tokens` 之前：
  ```rust
  if let Some(effort) = ir_req
      .thinking
      .and_then(|mode| reasoning::trae_reasoning_effort(mode, &route.reasoning_levels))
  {
      body["reasoning_effort"] = json!(effort);
  }
  ```
  注意：`to_upstream_openai_chat_body` 的第 4 参数仍传 `None`，Trae 的字段只加在最终的 Trae 私有 body 上，避免与通用 OpenAI 序列化混淆。

### 7. trace 反映真实发送档位

文件：`src-tauri/src/gateway/reasoning.rs`

- `trace_note`（L151）为 `trae_cn` 增加分支：查 `live_reasoning_levels(tool_id, wire_model)`，用 `trae_reasoning_effort` 得到实际发送值，输出 `thinking high -> high` 这类 note；无法发送时输出 `thinking high -> default`。
- 未指定思考（`None`）仍返回 `None`，日志保持原样。

### 8. 让客户端能看到 Trae 的档位（模型级条件）

文件：`src-tauri/src/domain/pools.rs`

- `supports_reasoning` 计算（`compute_agent_exposed_models` L1756）改为：满足模型成员匹配后，
  `tool_supports_reasoning(&m.tool_id)` 或（`m.tool_id == "trae_cn"` 且 `live_reasoning_levels("trae_cn", bare_model)` 非空）。
- 不把 `trae_cn` 直接加进 `tool_supports_reasoning`，避免给未声明档位的模型误报「可选档位」。

## 测试

1. `src-tauri/src/storage/model_discovery.rs` 现有 `parse_trae_detail_param_matches_ide_picker_visibility_and_ignores_model_detail_list`：
   - 给 DeepSeek 条目加 `"reasoning_effort_config": { "options": ["light","high","extra_high"] }`；
   - 断言 `parsed[0].reasoning_levels == [...]`，`parsed[1]`（`@max`）继承同一组；
   - GLM 条目无配置 → `reasoning_levels` 为空。
2. `src-tauri/src/domain/pools.rs`：
   - 新单测：登记带档位的 live 模型后，`resolve_trae_route_meta` 返回 `reasoning_levels`，`@max` 也能命中；catalog 条目不应登记。
   - 现有结构体字面量（L2012/2043/2121/2139/2161）与 `model_discovery.rs` 测试字面量（L3519/3524/3559）补 `reasoning_levels: Vec::new()`。
3. `src-tauri/src/gateway/reasoning.rs`：
   - `low→light`、`medium→medium`、`high→high`、`xhigh→extra_high`；
   - 模型未声明该档位 → `None`；空档位 → `None`；`Minimal`/`Off`/`Auto` → `None`；
   - `trace_note` 对 trae 返回实际档位 / `default`。
4. `src-tauri/src/gateway/mod.rs`：
   - 新增 `build_trae_body_with_route` 测试：route 带 `["light","high","extra_high"]`、IR thinking=High → body 有 `"reasoning_effort": "high"`；thinking=Low → `"light"`；档位为空 → 字段不存在；thinking=None → 字段不存在。
   - 更新 L6870 的 `TraeRouteMeta` 字面量补 `reasoning_levels: Vec::new()`。

## 验证

在 `src-tauri/` 下依次运行：

```bash
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test --lib
```

前端无逻辑改动；如 `src/types/pool.ts` 需要类型完整性，可补 `reasoningLevels?: string[]`，然后：

```bash
npx tsc --noEmit
npm run lint
```

重点回归：`None`（客户端未指定思考）时请求体与改动前完全一致；`@max` 的 1M 上下文行为不受影响。
