// 规则 1：扫描 TS/TSX 中直接写死的中文：
//         - TSX：JSX 文本节点与字符串属性（aria-label/title/placeholder 等）；
//         - TS：字符串字面量与模板字面量（context/、domain/ 等产品代码）。
// 规则 2：扫描 `*_META` 元数据表里内嵌的中文字面量——这类表是「样式 + 文案」的常见藏身处，
//         可见文案必须走词典键（`t()`），否则中文会在英文界面直接漏出。
// 允许中文只存在于 t()/词典/测试/夹具；本脚本只检查产品代码。
// 确属例外的（解析关键字、内部日志、预览夹具等）在下方 ALLOW 表登记并写明理由。
import fs from "node:fs";
import path from "node:path";
import ts from "typescript";

const ROOT = process.cwd();
const SRC = path.join(ROOT, "src");
const CJK = /[\u4e00-\u9fff]/;

const isTest = (name) => /\.test\.tsx?$/.test(name);

/**
 * 例外登记表 —— 与 ui-perf-audit.mjs 同一约定。
 *
 * 一条登记 = { file?: "src/...", match: /.../, why: "..." }
 * - `file`：限定到具体文件，避免一处例外放过整站同类写法；
 * - `match`：对命中的字面量文本（JSX 文本/属性值/字符串内容）做匹配；
 * - `why` ：必填，写明为何不是可见文案（解析关键字、内部日志、预览夹具等）。
 *
 * 登记表自身也要被审计：缺 why、file 指向不存在的文件、本次扫描一次都没命中
 * （过期例外）都会直接失败。
 */
const ALLOW = [
  {
    file: "src/domain/accountLabel.ts",
    match: /^ 账号$/,
    why: "兼容历史自动标签后缀 \"{tool_id} 账号\" 的比较关键字，不是展示文案",
  },
  {
    file: "src/domain/batchOutcome.ts",
    match: /^(失败|失敗)$/,
    why: "旧后端 / mock 摘要文案的解析关键字，用于兼容历史载荷",
  },
  {
    file: "src/domain/pluginCatalog.ts",
    match: /^\[Qwitch\] 读取插件目录失败:$/,
    why: "内部 console 日志，不进入界面文案",
  },
  {
    file: "src/domain/quotaText.ts",
    match: /^(API 密钥|尚未刷新额度|积分|次|额度)$/,
    why: "旧池成员 quotaText 的解析关键字，命中后按词典键渲染",
  },
  {
    file: "src/pages/Dashboard.tsx",
    match: /^(claim|refresh|import|gateway|theme|sidebar|accounts|api key|agent pool|routing trace|logs|settings) /,
    why: "命令面板的多语言搜索别名，只参与匹配、不直接展示",
  },
  {
    file: "src/pages/TrayPopover.tsx",
    match: /^\[Qwitch\] 修复 Agent 漂移失败:$/,
    why: "内部 console.warn 日志，不进入界面文案",
  },
  {
    file: "src/domain/poolDomain.ts",
    match:
      /当前未挂载号池|未挂载号池|未写入 Qwitch provider|关联 Catalog 暴露的模型清单|解绑时仅还原顶层 model_provider|检测缺失 QWITCH_GATEWAY_KEY|桌面端强依赖|暴露清单（共 |非 Anthropic 名自动正则伪装|^Qwitch 号池网关$| 原始配置$| Qwitch 网关注入 \(/,
    why: "预览/模拟配置片段（与后端生成的配置注释保持一致），不是界面文案；后端同类文案属 E2 存量",
  },
];

function collect(dir, skipDirs, accept) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (skipDirs.has(entry.name)) continue;
      out.push(...collect(full, skipDirs, accept));
      continue;
    }
    if (accept(entry.name)) out.push(full);
  }
  return out;
}

// 规则 1 沿用既有范围：产品代码（不含 i18n 词典与 data 夹具），TSX 与 TS 都覆盖。
const componentFiles = collect(
  SRC,
  new Set(["i18n", "data", "node_modules"]),
  (name) => /\.tsx?$/.test(name) && !isTest(name)
);
// 规则 2 需要覆盖 data/：元数据表就在那里。
const metaFiles = collect(
  SRC,
  new Set(["i18n", "node_modules"]),
  (name) => /\.tsx?$/.test(name) && !isTest(name)
);

function parse(file) {
  return ts.createSourceFile(
    file,
    fs.readFileSync(file, "utf8"),
    ts.ScriptTarget.Latest,
    true,
    file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS
  );
}

function lineOf(source, node) {
  return source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1;
}

const allowHits = new Map();

function findAllow(text, rel) {
  for (let index = 0; index < ALLOW.length; index += 1) {
    const entry = ALLOW[index];
    if (entry.file && entry.file !== rel) continue;
    if (!entry.match.test(text)) continue;
    allowHits.set(index, (allowHits.get(index) ?? 0) + 1);
    return index;
  }
  return -1;
}

function validateAllowTable() {
  const problems = [];
  ALLOW.forEach((entry, index) => {
    const label = `ALLOW[${index}]`;
    if (!entry.why || !entry.why.trim()) {
      problems.push(`${label} 缺少 why（例外必须写明理由）`);
    }
    if (!(entry.match instanceof RegExp)) {
      problems.push(`${label} 的 match 不是正则`);
    }
    if (entry.file && !fs.existsSync(path.join(ROOT, entry.file))) {
      problems.push(`${label} 指向不存在的文件 ${entry.file}（文件被移动或删除后必须同步更新登记表）`);
    }
  });
  return problems;
}

const allowProblems = validateAllowTable();
const violations = [];
for (const file of componentFiles) {
  const rel = path.relative(ROOT, file).replace(/\\/g, "/");
  const isTsx = file.endsWith(".tsx");
  const source = parse(file);
  const report = (node, text, describe) => {
    if (findAllow(text, rel) !== -1) return;
    violations.push(`${rel}:${lineOf(source, node)} ${describe}`);
  };
  const visit = (node) => {
    if (ts.isJsxText(node) && CJK.test(node.text.trim())) {
      report(node, node.text.trim(), `JSX text: ${node.text.trim()}`);
    }
    if (
      ts.isJsxAttribute(node) &&
      node.initializer &&
      ts.isStringLiteral(node.initializer) &&
      CJK.test(node.initializer.text)
    ) {
      report(
        node,
        node.initializer.text,
        `${node.name.getText(source)}=${node.initializer.text}`
      );
    }
    if (
      (ts.isStringLiteral(node) ||
        ts.isNoSubstitutionTemplateLiteral(node) ||
        ts.isTemplateHead(node) ||
        ts.isTemplateMiddle(node) ||
        ts.isTemplateTail(node)) &&
      CJK.test(node.text) &&
      !(ts.isStringLiteral(node) && ts.isJsxAttribute(node.parent))
    ) {
      report(node, node.text, `${isTsx ? "TSX" : "TS"} string: ${node.text}`);
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
}

const metaViolations = [];
for (const file of metaFiles) {
  const source = parse(file);
  const visit = (node) => {
    if (ts.isVariableStatement(node)) {
      for (const decl of node.declarationList.declarations) {
        if (
          !ts.isIdentifier(decl.name) ||
          !/_META$/.test(decl.name.text) ||
          !decl.initializer
        ) {
          continue;
        }
        const table = decl.name.text;
        const scan = (n) => {
          if (
            (ts.isStringLiteral(n) || ts.isNoSubstitutionTemplateLiteral(n)) &&
            CJK.test(n.text)
          ) {
            metaViolations.push(
              `${path.relative(ROOT, file)}:${lineOf(source, n)} ${table}: ${n.text}`
            );
          }
          ts.forEachChild(n, scan);
        };
        scan(decl.initializer);
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
}

const staleAllow = ALLOW.map((entry, index) => ({ entry, index })).filter(
  ({ index }) => !allowHits.has(index)
);
for (const { entry, index } of staleAllow) {
  allowProblems.push(
    `ALLOW[${index}] 未命中任何代码（过期例外）：${entry.file ?? "<任意文件>"} ${entry.match}`
  );
}

if (allowProblems.length) {
  console.error(`[i18n] ${allowProblems.length} problem(s) in hardcoded-CJK allow table:`);
  for (const line of allowProblems) console.error(`  ${line}`);
}
if (violations.length) {
  console.error(`[i18n] ${violations.length} hardcoded CJK string(s) in TS/TSX source:`);
  for (const line of violations) console.error(`  ${line}`);
}
if (metaViolations.length) {
  console.error(
    `[i18n] ${metaViolations.length} hardcoded CJK string(s) in *_META table(s) (use a dictionary key + t() instead):`
  );
  for (const line of metaViolations) console.error(`  ${line}`);
}
if (allowProblems.length || violations.length || metaViolations.length) {
  process.exit(1);
}

console.log(
  `[i18n] no hardcoded CJK in ${componentFiles.length} TS/TSX source file(s) and ${metaFiles.length} *_META table file(s)`
);
