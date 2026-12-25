// @ts-expect-error -- Vitest 运行在 Node 环境；应用 tsconfig 未引入 @types/node。
import { existsSync, readFileSync, statSync } from "node:fs";
// @ts-expect-error -- 同上。
import { dirname, relative, resolve } from "node:path";
// @ts-expect-error -- 同上。
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");

function parseSources(cssFile: string): string[] {
  const css = readFileSync(resolve(root, cssFile), "utf8");
  const sources: string[] = [];
  const re = /@source\s+"([^"]+)"/g;
  let match: RegExpExecArray | null;
  while ((match = re.exec(css))) sources.push(match[1]);
  return sources;
}

function resolveImport(fromFile: string, spec: string): string | null {
  if (!spec.startsWith(".")) return null;
  const base = resolve(dirname(fromFile), spec);
  for (const ext of ["", ".ts", ".tsx", "/index.ts", "/index.tsx"]) {
    const candidate = base + ext;
    if (existsSync(candidate) && statSync(candidate).isFile()) return candidate;
  }
  return null;
}

function staticImportClosure(entries: string[]): string[] {
  const seen = new Set<string>();
  const stack = entries.map((entry) => resolve(root, entry));
  while (stack.length > 0) {
    const file = stack.pop()!;
    if (seen.has(file)) continue;
    seen.add(file);
    const src = readFileSync(file, "utf8");
    const re =
      /(?:^|\n)\s*(?:import\s+(?:type\s+)?(?:[^'"]*?from\s+)?|export\s+(?:type\s+)?(?:\*(?:\s+as\s+\w+)?|\{[^}]*\})\s*from\s*)["']([^"']+)["']/g;
    let match: RegExpExecArray | null;
    while ((match = re.exec(src))) {
      if (match[0].includes("import(")) continue;
      const dep = resolveImport(file, match[1]);
      if (dep && !seen.has(dep)) stack.push(dep);
    }
  }
  return [...seen];
}

function isCovered(file: string, sources: string[], cssDir: string): boolean {
  const rel = relative(cssDir, file).replace(/\\/g, "/");
  return sources.some((raw) => {
    const pattern = raw.replace(/^\.\//, "");
    const re = new RegExp(
      "^" + pattern.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*") + "$"
    );
    return re.test(rel);
  });
}

const CASES = [
  {
    css: "src/tray.css",
    entries: [
      "src/pages/TrayPopover.tsx",
      "src/App.tsx",
      "src/components/ui/ToastViewport.tsx",
      "src/components/ui/ErrorBoundary.tsx",
    ],
  },
  {
    css: "src/capsule.css",
    entries: [
      "src/pages/CapsuleWindow.tsx",
      "src/App.tsx",
      "src/components/ui/ErrorBoundary.tsx",
      "src/components/ui/ToastViewport.tsx",
    ],
  },
];

describe("独立窗口样式入口的 @source 覆盖", () => {
  for (const { css, entries } of CASES) {
    it(`${css} 覆盖其入口静态依赖树中的全部 .tsx 组件`, () => {
      const cssDir = dirname(resolve(root, css));
      const sources = parseSources(css);
      const tsx = staticImportClosure(entries).filter((file) => file.endsWith(".tsx"));
      const missing = tsx
        .filter((file) => !isCovered(file, sources, cssDir))
        .map((file) => relative(root, file));
      expect(missing).toEqual([]);
    });
  }

  it("静态依赖闭包会跟随 export ... from 再导出", () => {
    const closure = staticImportClosure(["src/context/usePoolPrototypeStore.tsx"]).map((file) =>
      relative(root, file)
    );
    expect(closure).toContain("src/context/poolStore/PoolPrototypeProvider.tsx");
    expect(closure).toContain("src/context/poolStore/cooldownClock.tsx");
  });
});
