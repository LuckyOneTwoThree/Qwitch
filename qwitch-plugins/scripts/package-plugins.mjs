import { execFileSync } from "node:child_process";
import { mkdirSync, rmSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { validateAll } from "./validate-manifests.mjs";

/**
 * 将 qwitch-plugins 下的插件目录打成 `.zip`。
 *
 * - `node scripts/package-plugins.mjs --check`：只校验，不产出包（CI PR 用）。
 * - `node scripts/package-plugins.mjs`：校验后输出到 `dist/<id>-<version>.zip`。
 *
 * 包内 `manifest.json` 位于 zip 根目录，可直接导入 Qwitch 插件中心，
 * 不需要重新编译主程序。
 */

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const DIST = join(ROOT, "dist");
const checkOnly = process.argv.includes("--check");

function zipDirectory(sourceDir, outFile) {
  if (process.platform === "win32") {
    execFileSync(
      "powershell",
      [
        "-NoProfile",
        "-Command",
        `Compress-Archive -Path '${sourceDir}\\*' -DestinationPath '${outFile}' -Force`,
      ],
      { stdio: "inherit" }
    );
    return;
  }
  try {
    execFileSync("zip", ["-qr", "-X", outFile, ".", "-x", ".*", "-x", "*/.*"], {
      cwd: sourceDir,
      stdio: "inherit",
    });
  } catch (error) {
    if (error?.code === "ENOENT") {
      throw new Error("未找到 zip 命令，请先安装 zip（Ubuntu: apt-get install zip）。");
    }
    throw error;
  }
}

function main() {
  const { ok, errors, plugins } = validateAll();
  if (!ok) {
    console.error(`✗ 插件校验失败（${errors.length} 项），已停止打包：`);
    for (const error of errors) console.error(`  - ${error}`);
    process.exitCode = 1;
    return;
  }

  if (checkOnly) {
    console.log(`✓ 插件校验通过（--check，不产出包）：${plugins.length} 个插件`);
    return;
  }

  rmSync(DIST, { recursive: true, force: true });
  mkdirSync(DIST, { recursive: true });

  for (const plugin of plugins) {
    const sourceDir = join(ROOT, plugin.path);
    const outFile = join(DIST, `${plugin.manifest.id}-${plugin.manifest.version}.zip`);
    zipDirectory(sourceDir, outFile);
    console.log(
      `  → ${relative(ROOT, outFile)} (${plugin.manifest.id}@${plugin.manifest.version})`
    );
  }
  console.log(`✓ 已打包 ${plugins.length} 个插件到 ${relative(ROOT, DIST)}/`);
}

main();
