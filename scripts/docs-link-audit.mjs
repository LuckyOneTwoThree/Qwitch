#!/usr/bin/env node
/**
 * 文档链接与路径审计。
 *
 * 两类检查，都是「文档会随代码改动而静默变错」的典型：
 *  1. Markdown 相对链接指向不存在的文件；
 *  2. 正文里用反引号写死的仓库路径（如 `src-tauri/src/gateway/doubao.rs`）已不存在。
 *
 * docs/archive/ 只告警不失败：归档件按定义不再维护，断链属于历史事实。
 * 含 {id} <x> * ~ 的占位符与用户主目录路径会被跳过，不算断链。
 */
import { execSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, posix } from "node:path";

const ROOT = process.cwd();
const ARCHIVE = "docs/archive/";

function listMarkdown() {
  try {
    return execSync("git -c core.quotepath=false ls-files '*.md'", {
      cwd: ROOT,
      encoding: "utf8",
    })
      .split("\n")
      .filter(Boolean);
  } catch {
    return execSync("find . -name '*.md' -not -path './node_modules/*'", {
      cwd: ROOT,
      encoding: "utf8",
    })
      .split("\n")
      .filter(Boolean)
      .map((p) => p.replace(/^\.\//, ""));
  }
}

/** 相对链接允许出现在这些目录里（会被 tsconfig/vite 解析的地址不算）。 */
const LINK_SKIP = /^(https?:|mailto:|#|\/\/)/;

const violations = [];
const warnings = [];

/** 历史留痕文件：记录的是当时的事实，不随仓库现状修正。 */
const HISTORY_EXEMPT = new Set(["CHANGELOG.md"]);

const files = listMarkdown();
const tracked = new Set(files);

for (const file of files) {
  if (HISTORY_EXEMPT.has(file)) continue;
  const text = readFileSync(join(ROOT, file), "utf8");
  const dir = dirname(file);
  const isArchive = file.startsWith(ARCHIVE);
  const report = isArchive ? warnings : violations;

  // 1. Markdown 相对链接
  for (const m of text.matchAll(/\[[^\]]*\]\(([^)\s]+)(?:\s+"[^"]*")?\)/g)) {
    const raw = m[1];
    if (LINK_SKIP.test(raw)) continue;
    const target = decodeURIComponent(raw.split("#")[0]);
    if (!target) continue;
    const resolved = posix.normalize(posix.join(dir, target));
    if (existsSync(join(ROOT, resolved))) continue;
    report.push(`${file}: 链接失效 -> ${raw}`);
  }

  // 2. 正文反引号里的仓库路径
  for (const m of text.matchAll(/`([^`\n]+)`/g)) {
    const token = m[1].trim();
    if (!/^[A-Za-z0-9_./-]+$/.test(token)) continue;
    if (!/^(src|src-tauri|scripts|docs|qwitch-plugins|examples)\//.test(token)) continue;
    if (token.includes("*")) continue;
    if (existsSync(join(ROOT, token))) continue;
    // 允许省略前缀的写法：按常见根目录兜底
    const candidates = [
      `src-tauri/src/${token}`,
      `src/${token}`,
      `docs/${token}`,
      `src-tauri/${token}`,
    ];
    if (candidates.some((c) => existsSync(join(ROOT, c)))) continue;
    report.push(`${file}: 路径不存在 -> ${token}`);
  }
}

// 3. 索引完整性：新增文档必须出现在 docs/INDEX.md
const indexFile = "docs/INDEX.md";
if (existsSync(join(ROOT, indexFile))) {
  const index = readFileSync(join(ROOT, indexFile), "utf8");
  const exempt = new Set([indexFile, "README.md", "README.en.md", "CHANGELOG.md", "AGENTS.md"]);
  for (const file of files) {
    if (exempt.has(file) || file.startsWith(ARCHIVE)) continue;
    if (!index.includes(posix.basename(file))) {
      violations.push(`${file}: 未在 docs/INDEX.md 登记`);
    }
  }
}

// 归档件只给总量与前几条样例，避免每次门禁刷屏
if (warnings.length > 0) {
  for (const w of warnings.slice(0, 5)) console.warn(`[warn] ${w}`);
  if (warnings.length > 5) console.warn(`[warn] …… 其余 ${warnings.length - 5} 条归档告警已省略`);
}
for (const v of violations) console.error(`[error] ${v}`);

console.log(
  `docs-link-audit: ${files.length} 份文档，${violations.length} 处无效，` +
    `${warnings.length} 处归档告警`,
);

if (violations.length > 0) {
  console.error(
    "\n修复方式：更新链接或在 docs/INDEX.md 登记；归档件允许保留失效链接。",
  );
  process.exit(1);
}
