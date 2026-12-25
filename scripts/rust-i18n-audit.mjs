// Rust 侧硬编码中文审计（对应前端 i18n-hardcoded-audit.mjs）。
//
// 规则：src-tauri/src 下产品代码里的中文字面量必须「已在基线里」或「属于允许类别」，
// 否则视为新增硬编码中文并失败。基线是棘轮（scripts/rust-i18n-baseline.json）：
// 存量登记在册，只许减少；新增必须走 ERR_* 码 / 原生词典 / 前端词典。
//
// 允许类别（与 docs/I18N_GUIDE.md §3 的例外一致）：
//   1. 测试代码：#[cfg(test)] 项、*_tests.rs / tests.rs、`tests/` 目录、probe_support.rs；
//   2. 内部日志：eprintln! / println! / log:: / tracing:: 等宏的实参；
//   3. 原生层词典：src-tauri/src/i18n.rs（托盘菜单 / 信任对话框的三语文案）；
//   4. 解析关键字：与上游原文做 contains / starts_with / == 等比较或替换的字面量。
//
// 用法：
//   node scripts/rust-i18n-audit.mjs            # 校验
//   node scripts/rust-i18n-audit.mjs --update   # 确认新增是预期行为后重写基线
import fs from "node:fs";
import path from "node:path";

const ROOT = process.cwd();
const SRC = path.join(ROOT, "src-tauri/src");
const BASELINE = path.join(ROOT, "scripts/rust-i18n-baseline.json");
const NATIVE_DICT = "src-tauri/src/i18n.rs";
const CJK = /[\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/;

const LOG_MACROS = ["eprintln!", "println!", "eprint!", "print!", "dbg!", "log::", "tracing::"];
// 判断「匹配 / 替换上游原文」的上下文标记；不含 `=>`，避免把 match 分支里的 UI 文案误判成关键字。
const MATCH_TOKENS = [
  ".contains(",
  ".starts_with(",
  ".ends_with(",
  ".find(",
  ".rfind(",
  ".split(",
  ".split_once(",
  ".rsplit(",
  ".strip_prefix(",
  ".strip_suffix(",
  ".trim_start_matches(",
  ".trim_end_matches(",
  ".replace(",
  ".replacen(",
  ".eq(",
  ".eq_ignore_ascii_case(",
  ".matches(",
  ".is_match(",
  "matches!(",
  "==",
  "!=",
  "Regex",
  "regex::",
];

// 测试文件判定：`*_tests.rs` / `tests.rs`，以及 `.../tests/` 目录下的任意文件
// （测试体量够大时会按主题拆成 `tests/<topic>.rs`，它们同属测试代码）。
const isTestFile = (rel) =>
  /(^|_)tests?\.rs$/.test(path.basename(rel)) || /(^|\/)tests\//.test(rel);

function collect(dir, out = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (entry.name === "target" || entry.name === "node_modules") continue;
      collect(full, out);
      continue;
    }
    if (entry.name.endsWith(".rs")) out.push(full);
  }
  return out;
}

/** 扫描源码：返回掩码文本（注释与字符串内容替换为空格）与字符串字面量列表。 */
function scan(source) {
  const masked = source.split("");
  const literals = [];
  const blank = (from, to) => {
    for (let i = from; i < to && i < masked.length; i += 1) {
      if (masked[i] !== "\n") masked[i] = " ";
    }
  };
  const n = source.length;
  let i = 0;
  while (i < n) {
    const c = source[i];
    const next = source[i + 1];
    if (c === "/" && next === "/") {
      let j = i + 2;
      while (j < n && source[j] !== "\n") j += 1;
      blank(i, j);
      i = j;
      continue;
    }
    if (c === "/" && next === "*") {
      let depth = 1;
      let j = i + 2;
      while (j < n && depth > 0) {
        if (source[j] === "/" && source[j + 1] === "*") {
          depth += 1;
          j += 2;
        } else if (source[j] === "*" && source[j + 1] === "/") {
          depth -= 1;
          j += 2;
        } else {
          j += 1;
        }
      }
      blank(i, j);
      i = j;
      continue;
    }
    // 原始字符串 r"..." / r#"..."# / br#"..."#
    const raw = /^(b?)r(#*)"/.exec(source.slice(i, i + 16));
    if (raw && (i === 0 || !/[A-Za-z0-9_]/.test(source[i - 1]))) {
      const hashes = raw[2];
      const open = i + raw[0].length;
      const closeToken = `"${hashes}`;
      const end = source.indexOf(closeToken, open);
      if (end < 0) {
        i = n;
        continue;
      }
      literals.push({ start: i, end: end + closeToken.length, text: source.slice(open, end) });
      blank(open, end);
      i = end + closeToken.length;
      continue;
    }
    if (c === '"') {
      let j = i + 1;
      while (j < n) {
        if (source[j] === "\\") {
          j += 2;
          continue;
        }
        if (source[j] === '"') break;
        j += 1;
      }
      literals.push({ start: i, end: j + 1, text: source.slice(i + 1, j) });
      blank(i + 1, j);
      i = j + 1;
      continue;
    }
    if (c === "'") {
      if (next === "\\") {
        let j = i + 2;
        while (j < n && source[j] !== "'") j += 1;
        i = j + 1;
        continue;
      }
      if (source[i + 2] === "'") {
        i += 3;
        continue;
      }
      i += 1; // 生命周期标注
      continue;
    }
    i += 1;
  }
  return { masked: masked.join(""), literals };
}

/** 计算 #[cfg(test)] / #[cfg(all(test, ...))] 覆盖的区间（从属性起到该项结束）。 */
function testRegions(masked) {
  const regions = [];
  const re = /#\[cfg\(([^\]]*?)\)\]/g;
  let m = re.exec(masked);
  while (m) {
    const predicate = m[1];
    if (!/\btest\b/.test(predicate) || /not\s*\(\s*test\s*\)/.test(predicate)) {
      m = re.exec(masked);
      continue;
    }
    const itemStart = m.index + m[0].length;
    let i = itemStart;
    let end = masked.length;
    let paren = 0;
    let bracket = 0;
    let angle = 0;
    while (i < masked.length) {
      const c = masked[i];
      if (c === "(") paren += 1;
      else if (c === ")") paren = Math.max(0, paren - 1);
      else if (c === "[") bracket += 1;
      else if (c === "]") bracket = Math.max(0, bracket - 1);
      else if (c === "<") angle += 1;
      else if (c === ">") {
        if (masked[i - 1] !== "-") angle = Math.max(0, angle - 1);
      } else if (c === "{") {
        let depth = 0;
        let j = i;
        while (j < masked.length) {
          if (masked[j] === "{") depth += 1;
          else if (masked[j] === "}") {
            depth -= 1;
            if (depth === 0) break;
          }
          j += 1;
        }
        end = j + 1;
        break;
      } else if (c === ";") {
        end = i + 1;
        break;
      } else if (c === "," && paren === 0 && bracket === 0 && angle === 0) {
        // `,` 只结束结构体字段（如 `#[cfg(test)] api_base_override: Option<String>,`）：
        // 不在这里收尾会一路扫到下一个 `{`（后面的 impl 块），把整段产品代码误判成测试代码。
        // 函数/impl 等项声明里的逗号（参数表、泛型、where 子句）不能当结束符，
        // 否则多参数 `#[cfg(test)] fn` 的函数体会失去测试豁免。
        const head = masked.slice(itemStart, i).trimStart();
        const isItem =
          /^(?:pub(?:\([^)]*\))?\s+)?(?:unsafe\s+|async\s+|default\s+|extern\s+"[^"]*"\s+)*(?:fn|impl|mod|struct|enum|trait|const|static|use|type|union|macro_rules!)\b/.test(
            head
          );
        if (!isItem) {
          end = i + 1;
          break;
        }
      }
      i += 1;
    }
    regions.push([m.index, end]);
    re.lastIndex = end;
    m = re.exec(masked);
  }
  return regions;
}

const inRegions = (regions, index) => regions.some(([a, b]) => index >= a && index < b);

function statementContext(masked, start) {
  const from = Math.max(0, start - 800);
  const window = masked.slice(from, start);
  const cut = Math.max(window.lastIndexOf(";"), window.lastIndexOf("{"), window.lastIndexOf("}"));
  return cut < 0 ? window : window.slice(cut + 1);
}

const files = collect(SRC).sort();
const flagged = new Map(); // 相对路径 -> Set(字面量)
const stats = { test: 0, log: 0, native: 0, match: 0, visible: 0 };

for (const file of files) {
  const rel = path.relative(ROOT, file).split(path.sep).join("/");
  const source = fs.readFileSync(file, "utf8");
  const { masked, literals } = scan(source);
  const regions = testRegions(masked);
  const fileIsTest = isTestFile(rel) || path.basename(file) === "probe_support.rs";
  for (const lit of literals) {
    if (!CJK.test(lit.text)) continue;
    if (fileIsTest || inRegions(regions, lit.start)) {
      stats.test += 1;
      continue;
    }
    if (rel === NATIVE_DICT) {
      stats.native += 1;
      continue;
    }
    const ctx = statementContext(masked, lit.start);
    if (LOG_MACROS.some((macro) => ctx.includes(macro))) {
      stats.log += 1;
      continue;
    }
    if (MATCH_TOKENS.some((token) => ctx.includes(token))) {
      stats.match += 1;
      continue;
    }
    stats.visible += 1;
    if (!flagged.has(rel)) flagged.set(rel, new Set());
    flagged.get(rel).add(lit.text);
  }
}

const current = {};
for (const [rel, set] of [...flagged.entries()].sort(([a], [b]) => a.localeCompare(b))) {
  current[rel] = [...set].sort((a, b) => a.localeCompare(b));
}

if (process.argv.includes("--update")) {
  fs.writeFileSync(BASELINE, `${JSON.stringify({ version: 1, files: current }, null, 2)}\n`);
  const total = Object.values(current).reduce((sum, list) => sum + list.length, 0);
  console.log(
    `[rust-i18n] 基线已重写：${Object.keys(current).length} 个文件，${total} 条字面量`
  );
  process.exit(0);
}

let baseline = { version: 1, files: {} };
if (fs.existsSync(BASELINE)) {
  baseline = JSON.parse(fs.readFileSync(BASELINE, "utf8"));
}

const violations = [];
const stale = [];
for (const [rel, list] of Object.entries(current)) {
  const known = new Set(baseline.files[rel] ?? []);
  for (const text of list) {
    if (!known.has(text)) violations.push(`${rel}: "${text}"`);
  }
}
for (const [rel, list] of Object.entries(baseline.files)) {
  const now = new Set(current[rel] ?? []);
  for (const text of list) {
    if (!now.has(text)) stale.push(`${rel}: "${text}"`);
  }
}

console.log(
  `[rust-i18n] 扫描 ${files.length} 个文件：` +
    `测试 ${stats.test} / 日志 ${stats.log} / 原生词典 ${stats.native} / ` +
    `解析关键字 ${stats.match} / 存量可见文案 ${stats.visible}`
);

if (stale.length > 0) {
  console.warn(`[rust-i18n] ${stale.length} 条基线已不存在，运行 --update 收紧棘轮：`);
  for (const line of stale) console.warn(`  ${line}`);
}

if (violations.length > 0) {
  console.error(`[rust-i18n] ${violations.length} 处新增硬编码中文（不在基线里）：`);
  for (const line of violations) console.error(`  ${line}`);
  console.error(
    "  处理：返回 ERR_* 码 / 走前端词典 / 放进原生词典 i18n.rs；" +
      "确属例外（日志、解析关键字、持久化标签）再运行 --update 登记。"
  );
  process.exit(1);
}

console.log("[rust-i18n] 无新增硬编码中文");
