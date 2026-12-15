import { t, type MessageKey, type ResolvedLocale } from "../i18n";
import { WIRE_PROTOCOL_META } from "../data/mockPoolData";
import type { CompatibilityIssue } from "../types/plugin";

/**
 * 插件兼容诊断的多语渲染。
 *
 * 后端 `CompatibilityIssue` 只保证 `code` 稳定，`title` / `detail` / `suggestion`
 * 仍是中文成品串（历史行为，也是第三方插件自造 issue 的唯一来源）。这里按 code 查词典：
 * - 词典命中 → 按当前语种渲染，并把 `params` 里的语言无关 slug 换成当前语种词汇；
 * - 词典未登记（含未来新增 code、外部插件自造 code）→ 回落后端原文。
 *
 * 回落是这套方案能渐进落地的关键：绝不把裸键或裸 slug 显示给用户。
 */
export interface LocalizedCompatIssue {
  title: string;
  detail: string;
  suggestion?: string;
}

const PREFIX = "compat.issue.";

/** 后端 `WireProtocolKind` 的 wire slug → 展示名（与协议徽标共用同一份元数据）。 */
function protocolLabel(raw: string): string {
  return raw
    .split(",")
    .map((slug) => slug.trim())
    .filter((slug) => slug.length > 0)
    .map(
      (slug) =>
        WIRE_PROTOCOL_META[slug as keyof typeof WIRE_PROTOCOL_META]?.label ?? slug
    )
    .join(" / ");
}

/**
 * 词典里存在该键才返回渲染结果；否则返回 undefined。
 * `t()` 对未登记的键会回显键名，用它当「未命中」哨兵（三个语种都缺失时会落到 zh-CN，同样回显键名）。
 */
function lookup(
  code: string,
  field: "title" | "detail" | "suggestion",
  vars: Record<string, string> | undefined,
  locale?: ResolvedLocale
): string | undefined {
  const key = `${PREFIX}${code.toLowerCase()}.${field}` as MessageKey;
  const rendered = t(key, vars, locale);
  return rendered === key ? undefined : rendered;
}

export function localizeCompatIssue(
  issue: CompatibilityIssue,
  locale?: ResolvedLocale
): LocalizedCompatIssue {
  const vars: Record<string, string> = { ...(issue.params ?? {}) };
  for (const name of ["ingress", "egress"] as const) {
    if (vars[name]) vars[name] = protocolLabel(vars[name]);
  }
  const hasVars = Object.keys(vars).length > 0 ? vars : undefined;

  return {
    title: lookup(issue.code, "title", hasVars, locale) ?? issue.title,
    detail: lookup(issue.code, "detail", hasVars, locale) ?? issue.detail,
    // 后端没有 suggestion 的 code 不应凭空长出一句建议：以 code 是否带建议为准。
    suggestion: issue.suggestion
      ? (lookup(issue.code, "suggestion", hasVars, locale) ?? issue.suggestion)
      : undefined,
  };
}

/**
 * 是否值得在徽标工具提示里披露。
 *
 * `blocker` / `warning` 一律披露；`auto_shaped` 是内核「自动整形」的常态，
 * 只有会影响体验判断的那几条才需要说，否则工具提示会被整形细节淹没。
 * 跨语言守卫见 `compatIssue.test.ts`：Rust 侧每新增一个 `auto_shaped` code，
 * 这里必须显式决定要不要披露，否则单测直接失败。
 */
const DISCLOSED_AUTO_SHAPED = new Set([
  // 加密思考签名被剥离：跨协议丢的是推理连续性，不是纯实现细节。
  "REASONING_SIGNATURE_STRIPPED",
  // 跨协议工具末尾整块是 Codex 等入口的常态形态；不披露的话用户只看到
  // 「协议兼容」，却不知道工具调用是整块到达的。
  "CROSS_PROTOCOL_TOOL_BLOCKED",
  // 出口上游自身「读全量再转换」时正文成块到达，同样要如实说明，
  // 避免「协议兼容」被误读成「逐块流式」。（逐帧转换开启时后端不出这条。）
  "UPSTREAM_BUFFERS_RESPONSE",
]);

export function shouldDiscloseCompatIssue(issue: CompatibilityIssue): boolean {
  if (issue.severity !== "auto_shaped") return true;
  return (
    issue.code.startsWith("OPTIONAL_") || DISCLOSED_AUTO_SHAPED.has(issue.code)
  );
}
