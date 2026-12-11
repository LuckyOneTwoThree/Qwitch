#!/usr/bin/env node
/**
 * UI 性能审计（Windows WebView2 定向）
 * ---------------------------------------------------------------------------
 * Qwitch 在 macOS（WKWebView）上跑得动、在 Windows（WebView2）上卡，
 * 根因不是业务逻辑，而是若干「视觉上几乎看不见、GPU 上却很贵」的写法。
 * 这份脚本把已经定位过的四类反模式固化成可执行的检查，
 * 让「不引入新的卡顿」成为 CI/提交前可验证的事实，而不是靠记忆。
 *
 * 用法：
 *   node scripts/ui-perf-audit.mjs            # 扫描 src/
 *   node scripts/ui-perf-audit.mjs --verbose  # 同时列出通过项
 *
 * 退出码：有违规返回 1，否则返回 0。
 */

import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative, extname } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = fileURLToPath(new URL("..", import.meta.url));
const SRC = join(ROOT, "src");
const VERBOSE = process.argv.includes("--verbose");

/**
 * 例外登记表 —— 全站唯一入口。
 *
 * 一条登记 = { rule?: "R4", file?: "src/...", match: /.../, why: "..." }
 * - `rule`：把例外绑定到具体规则，避免同一个正则顺手放过别的规则；
 * - `file`：把例外限定到具体文件，避免一处例外放过整站同类写法；
 * - `why` ：必填。这张表是「例外清单」不是「黑名单」，任何新增项都应被质疑。
 *
 * 登记表本身也要被审计，以下任一情况直接判失败：
 * - 缺 why、rule 不认识、file 指向不存在的文件；
 * - 登记在本次扫描里一次都没命中（过期例外），必须删掉——
 *   留着它等于给未来一段本不该放行的代码提前发了通行证。
 */
const ALLOW = [
  {
    rule: "R4",
    file: "src/pages/Dashboard.tsx",
    match: /transition-\[padding\]/,
    why: "顶栏内边距随交通灯让位变化，只影响顶栏自身子元素，不牵动主区布局",
  },
  {
    rule: "R4",
    file: "src/pages/dashboard/DashboardSidebar.tsx",
    match: /transition-\[width,padding\][^\n]*duration-\[200ms\]/,
    why: "侧栏折叠：改的是布局列宽本身，没有 transform-only 的等价写法；时长已从 240ms 压到 200ms",
  },
  {
    rule: "R4",
    file: "src/pages/dashboard/AgentBindingsView.tsx",
    match: /transition-\[width\][^\n]*duration-200/,
    why: "Agent 侧栏折叠：改的是布局列宽本身（68px ↔ 252/272px），没有 transform-only 的等价写法，与工作台侧栏同一类例外",
  },
  {
    rule: "R4",
    file: "src/components/ledger/AccountLedger.tsx",
    match: /transition-\[padding\]/,
    why: "批量操作栏让开侧栏宽度，只影响这一个 fixed 元素",
  },
  {
    rule: "R4",
    file: "src/index.css",
    match: /transition:\s*width\s*0\.4s/,
    why: ".meter-fill：水位条填充是 overflow:hidden 轨道内的一个 6px 小盒，宽度过渡不牵动外部布局",
  },
];

const RULES = [
  {
    id: "R1",
    title: "大面积 backdrop-filter",
    hint: "半透明底色上挂毛玻璃：视觉收益趋零，但 Chromium 每帧都要回读背景并做高斯模糊。改为不透明底色 + 1px 分隔线。",
    test: (code) => /backdrop-blur-(md|lg|xl|2xl|3xl)\b/.test(code),
  },
  {
    id: "R2",
    title: "大面积高斯模糊图层",
    hint: "blur-2xl / blur-3xl 需要对大面积做高斯模糊，且一旦被 scale 动画会逐帧重新栅格化。大面积辉光改用 radial-gradient。",
    test: (code) => /(?<![\w-])blur-(2xl|3xl)\b/.test(code),
  },
  {
    id: "R3",
    title: "transition-all",
    hint: "transition-all 会把没打算动画的属性也纳入过渡 unpredictably；应显式列出属性。",
    test: (code) => /transition-all\b/.test(code),
  },
  {
    id: "R4",
    title: "动画了 layout 属性",
    hint: "width/height/top/left/padding/margin 的过渡会逐帧触发布局重排。只动 transform 与 opacity。",
    test: (code) =>
      /transition-\[[^\]]*(width|height|padding|margin|(^|[\s,])(top|left|right|bottom|inset))/.test(
        code
      ) ||
      /transition\s*:[^;}]*(width|height|padding|margin)([^;}]*)/.test(code),
  },
  {
    id: "R5",
    title: "CSS 动画里使用 filter: blur()",
    hint: "祖先元素带 filter 会强制整棵子树进入独立渲染面并逐帧重新栅格化。",
    test: (code) => /filter:\s*blur\(/.test(code),
  },
  {
    id: "R6",
    title: "内联 filter: blur()",
    hint: "同上，且内联样式无法被主题统一治理。",
    test: (code) => /filter:\s*["']?blur\(/.test(code) && !/\.css["']?$/.test(code),
  },
];

const EXTS = new Set([".ts", ".tsx", ".css"]);
const violations = [];
const scanned = [];

/**
 * 去掉注释再匹配——注释里出现「filter: blur()」是设计说明，不是代码。
 * 用空格替换而非删除，保证行号不变，报告仍然可点击定位。
 */
function stripComments(code, file) {
  const isCss = file.endsWith(".css");
  let out = code;
  out = out.replace(/\/\*[\s\S]*?\*\//g, (m) => m.replace(/[^\n]/g, " "));
  if (!isCss) {
    out = out.replace(/(^|[^:])\/\/[^\n]*/g, (m, p1) => p1 + " ".repeat(m.length - p1.length));
  }
  return out;
}

function walk(dir) {
  for (const entry of readdirSync(dir)) {
    if (entry === "node_modules" || entry.startsWith(".")) continue;
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) {
      walk(full);
      continue;
    }
    if (!EXTS.has(extname(full))) continue;
    // 测试文件里的字面量不构成线上开销
    if (/\.(test|spec)\.[cm]?[jt]sx?$/.test(full)) continue;
    scanned.push(full);
  }
}

/** 命中的例外索引 → 命中次数，用于识别「过期登记」。 */
const allowHits = new Map();

/** 命中则返回登记索引（并计数），否则 -1。 */
function findAllow(text, file, ruleId) {
  for (let index = 0; index < ALLOW.length; index += 1) {
    const a = ALLOW[index];
    if (a.file && a.file !== file) continue;
    if (a.rule && a.rule !== ruleId) continue;
    if (!a.match.test(text)) continue;
    allowHits.set(index, (allowHits.get(index) ?? 0) + 1);
    return index;
  }
  return -1;
}

/**
 * 登记表自身的问题：写得不全、指向不存在的文件、指向不认识的规则。
 * 在扫描前检查，避免「表里有、实际永远不生效」。
 */
function validateAllowTable() {
  const problems = [];
  const ruleIds = new Set(RULES.map((r) => r.id));
  ALLOW.forEach((a, index) => {
    const label = `ALLOW[${index}]`;
    if (!a.why || !a.why.trim()) {
      problems.push(`${label} 缺少 why（例外必须写明理由）`);
    }
    if (!(a.match instanceof RegExp)) {
      problems.push(`${label} 的 match 不是正则`);
    }
    if (a.rule && !ruleIds.has(a.rule)) {
      problems.push(`${label} 指向不存在的规则 ${a.rule}`);
    }
    if (a.file && !existsSync(join(ROOT, a.file))) {
      problems.push(`${label} 指向不存在的文件 ${a.file}（文件被移动或删除后必须同步更新登记表）`);
    }
  });
  return problems;
}

walk(SRC);

const allowProblems = validateAllowTable();

for (const file of scanned) {
  const raw = readFileSync(file, "utf8");
  const code = stripComments(raw, file);
  const rel = relative(ROOT, file).replace(/\\/g, "/");
  for (const rule of RULES) {
    if (!rule.test(code)) continue;
    const lines = code.split("\n");
    lines.forEach((line, i) => {
      if (!rule.test(line)) return;
      const allowIndex = findAllow(line, rel, rule.id);
      if (allowIndex !== -1) {
        if (VERBOSE) {
          console.log(`  ✓ ${rel}:${i + 1}  [${rule.id} 例外] ${ALLOW[allowIndex].why}`);
        }
        return;
      }
      violations.push({ rule, rel, line: i + 1, text: line.trim() });
    });
  }
}

// 过期登记：本次扫描一次都没用上的例外，说明对应代码已经不存在或换了写法。
const staleAllow = ALLOW.map((a, index) => ({ a, index })).filter(
  ({ index }) => !allowHits.has(index)
);
for (const { a, index } of staleAllow) {
  allowProblems.push(
    `ALLOW[${index}] 未命中任何代码（过期例外）：${a.file ?? "<任意文件>"} ${a.match}`
  );
}

console.log(`\nUI 性能审计 · 扫描 ${scanned.length} 个源文件`);
console.log(`例外登记 ${ALLOW.length} 条，本次命中 ${allowHits.size} 条\n`);

if (allowProblems.length > 0) {
  console.log(`❌ 例外登记表有问题（${allowProblems.length} 处）`);
  for (const p of allowProblems) console.log(`   ${p}`);
  console.log("\n请修正或删除上述登记项后重试。\n");
  process.exit(1);
}

if (violations.length === 0) {
  console.log("✅ 未发现性能反模式。\n");
  process.exit(0);
}

const byRule = new Map();
for (const v of violations) {
  if (!byRule.has(v.rule.id)) byRule.set(v.rule.id, []);
  byRule.get(v.rule.id).push(v);
}

for (const [id, items] of byRule) {
  const rule = items[0].rule;
  console.log(`❌ ${id} ${rule.title}（${items.length} 处）`);
  console.log(`   ${rule.hint}\n`);
  for (const v of items) {
    console.log(`   ${v.rel}:${v.line}`);
    console.log(`     ${v.text.slice(0, 120)}`);
  }
  console.log("");
}

console.log(
  `合计 ${violations.length} 处违规。若确属必要例外，请在本脚本的 ALLOW 表中登记并写明理由。\n`
);
process.exit(1);
