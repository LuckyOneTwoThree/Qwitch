import { existsSync, lstatSync, readFileSync, readdirSync, statSync } from "node:fs";
import { dirname, join, relative, resolve, sep } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

/**
 * qwitch-plugins manifest 校验。
 *
 * 与 Rust 侧 `plugins::installer::validate_plugin_dir` 保持同一套硬约束：
 * - ID 必须是 `^[a-z0-9][a-z0-9_-]{0,63}$`；
 * - schemaVersion 必须与 Rust 常量 `plugins::MANIFEST_SCHEMA_VERSION` 一致；
 * - external 插件不得声明 `transport: builtin`；
 * - subprocess 必须声明 entry，且只允许受控解释器 / 插件目录内脚本；
 * - `minQwitchVersion` 必须是合法 semver；
 * - ingress / egress 必须声明对应 profile 与 wireProtocols。
 *
 * 脚本零外部依赖，CI 与本地都可直接 `node scripts/validate-manifests.mjs`。
 */

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const MAX_MANIFEST_BYTES = 256 * 1024;
const PLUGIN_ID = /^[a-z0-9][a-z0-9_-]{0,63}$/;
const SEMVER =
  /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;
const KINDS = new Set(["egress", "ingress", "hybrid"]);
const TRANSPORTS = new Set(["declarative", "subprocess"]);
const WIRE_PROTOCOLS = new Set(["openai_chat", "anthropic_messages", "openai_responses"]);
const AUTH_METHODS = new Set(["webview_oauth", "local_import", "token_paste"]);
const PLATFORMS = new Set(["macos", "windows", "linux"]);
const ALLOWED_ENTRY_INTERPRETERS = new Set(["python3", "python", "node", "deno", "bun", "ruby"]);
const HEX_COLOR = /^#[0-9a-fA-F]{6}$/;

/**
 * 期望的 manifest schema 版本：以主仓 Rust 常量 `plugins::MANIFEST_SCHEMA_VERSION`
 * 为唯一真相源，避免 Rust 升级 schema 后本脚本仍按旧版本放行。
 * 插件仓库脱离主仓单独分发（找不到 Rust 源）时回退到基线值并告警。
 */
function readRustManifestSchemaVersion() {
  const rustSource = resolve(ROOT, "..", "src-tauri", "src", "plugins", "mod.rs");
  if (!existsSync(rustSource)) return { version: null, error: null };
  const source = readFileSync(rustSource, "utf8");
  const match = source.match(/pub const MANIFEST_SCHEMA_VERSION:\s*u32\s*=\s*(\d+)\s*;/);
  if (!match) {
    return {
      version: null,
      error: `无法从 ${rustSource} 解析 MANIFEST_SCHEMA_VERSION；若常量已重命名或移除，请同步更新本脚本`,
    };
  }
  return { version: Number(match[1]), error: null };
}
const RUST_SCHEMA = readRustManifestSchemaVersion();
const EXPECTED_SCHEMA_VERSION = RUST_SCHEMA.version ?? 2;
if (RUST_SCHEMA.version === null && !RUST_SCHEMA.error) {
  console.warn(`[warn] 未找到主仓 Rust 源码，schemaVersion 校验回退为 ${EXPECTED_SCHEMA_VERSION}`);
}

/**
 * 从主仓 Rust 源码读取内置 ID 与历史别名，避免在插件仓库里复制一份会漂移的清单。
 * 找不到主仓源码时返回空集合（独立分发场景由 Rust 侧安装校验兜底）。
 */
function readRustReservedIds() {
  const repoRoot = resolve(ROOT, "..");
  const ingressIds = new Set();
  const aliases = new Set();
  const ingressDir = resolve(repoRoot, "src-tauri/src/plugins/ingress");
  if (existsSync(ingressDir)) {
    for (const name of readdirSync(ingressDir)) {
      if (!name.endsWith(".rs")) continue;
      const source = readFileSync(join(ingressDir, name), "utf8");
      for (const match of source.matchAll(/const AGENT_ID:\s*&str\s*=\s*"([^"]+)"/g)) {
        ingressIds.add(match[1]);
      }
    }
    const agentIdPath = resolve(repoRoot, "src-tauri/src/domain/agent_id.rs");
    if (existsSync(agentIdPath)) {
      const source = readFileSync(agentIdPath, "utf8");
      const enumMatch = source.match(/pub enum TargetAgentId \{([\s\S]*?)\}/);
      if (enumMatch) {
        for (const match of enumMatch[1].matchAll(/^\s*([A-Z][A-Za-z0-9]*),/gm)) {
          ingressIds.add(
            match[1].replace(/([a-z0-9])([A-Z])/g, "$1_$2").toLowerCase()
          );
        }
      }
    }
  }
  const providersDir = resolve(repoRoot, "src-tauri/src/providers");
  if (existsSync(providersDir)) {
    for (const name of readdirSync(providersDir)) {
      const modPath = join(providersDir, name, "mod.rs");
      if (!existsSync(modPath)) continue;
      const source = readFileSync(modPath, "utf8");
      const aliasMatch = source.match(/aliases:\s*&\[([^\]]*)\]/);
      if (aliasMatch) {
        for (const match of aliasMatch[1].matchAll(/"([^"]+)"/g)) aliases.add(match[1]);
      }
    }
  }
  return { ingressIds, aliases };
}

const RUST_RESERVED = readRustReservedIds();

function toPosix(path) {
  return path.split(sep).join("/");
}

function isObject(value) {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isNonEmptyString(value) {
  return typeof value === "string" && value.trim().length > 0;
}

function resolveInside(baseDir, candidate) {
  const abs = resolve(baseDir, candidate);
  const rel = relative(baseDir, abs);
  if (!rel || rel.startsWith("..") || resolve(baseDir, rel) !== abs) return null;
  return abs;
}

function validateEntry(pluginDir, manifest, fail) {
  if (manifest.transport !== "subprocess") return;
  const entry = manifest.entry;
  if (!isObject(entry)) {
    fail("transport=subprocess 必须声明 entry");
    return;
  }
  if (!isNonEmptyString(entry.command)) {
    fail("entry.command 必须是非空字符串");
    return;
  }
  const command = entry.command.trim();
  if (command.includes("..") || /[\u0000-\u001f]/.test(command)) {
    fail(`entry.command 非法: ${entry.command}`);
    return;
  }
  const looksLikeFile = command.includes("/") || command.includes("\\") || command.endsWith(".mjs");
  if (!looksLikeFile && !ALLOWED_ENTRY_INTERPRETERS.has(command.toLowerCase())) {
    fail(`entry.command 只允许受控解释器或插件目录内脚本: ${command}`);
  }
  if (looksLikeFile) {
    const abs = resolveInside(pluginDir, command);
    if (!abs || !statSync(abs, { throwIfNoEntry: false })?.isFile()) {
      fail(`entry.command 指向的文件不存在或越界: ${command}`);
    }
  }
  const args = entry.args ?? [];
  if (!Array.isArray(args) || args.some((arg) => typeof arg !== "string")) {
    fail("entry.args 必须是字符串数组");
    return;
  }
  for (const arg of args) {
    if (arg.includes("..") || /[\u0000-\u001f]/.test(arg)) {
      fail(`entry.args 含非法路径: ${arg}`);
      continue;
    }
    if (!looksLikeFile) {
      const lower = arg.toLowerCase();
      if (["-c", "-e", "--eval", "-p", "--print", "--command"].includes(lower)) {
        fail(`entry.args 禁止使用内联执行参数: ${arg}`);
      }
    }
    if (/\.(mjs|cjs|js|ts|py|rb)$/i.test(arg)) {
      const abs = resolveInside(pluginDir, arg);
      if (!abs || !statSync(abs, { throwIfNoEntry: false })?.isFile()) {
        fail(`entry.args 引用的脚本不存在或越界: ${arg}`);
      }
    }
  }
  if (entry.mode !== undefined && !["oneshot", "daemon"].includes(entry.mode)) {
    fail(`entry.mode 非法: ${entry.mode}`);
  }
  if (entry.timeoutMs !== undefined && (!Number.isInteger(entry.timeoutMs) || entry.timeoutMs <= 0)) {
    fail("entry.timeoutMs 必须是正整数");
  }
}

function validateProfile(manifest, fail) {
  if (manifest.kind === "egress" || manifest.kind === "hybrid") {
    const profile = manifest.egressProfile;
    if (!isObject(profile)) {
      fail("egress/hybrid 插件必须声明 egressProfile");
    } else {
      const wires = profile.wireProtocols;
      if (!Array.isArray(wires) || wires.length === 0) {
        fail("egressProfile.wireProtocols 至少声明一个协议");
      } else {
        for (const wire of wires) {
          if (!WIRE_PROTOCOLS.has(wire)) fail(`未知 wireProtocol: ${wire}`);
        }
      }
      if (!Array.isArray(profile.authMethods)) {
        fail("egressProfile.authMethods 必须是数组");
      } else {
        for (const method of profile.authMethods) {
          if (method === "webview_oauth") {
            fail(
              "外部插件不支持 authMethods: webview_oauth（仅内置厂商可用，请使用 local_import / token_paste）"
            );
          } else if (!AUTH_METHODS.has(method)) {
            fail(`未知 authMethod: ${method}`);
          }
        }
      }
      if (!isObject(profile.accountCapabilities)) {
        fail("egressProfile.accountCapabilities 必须是对象");
      }
    }
  }
  if (manifest.kind === "ingress" || manifest.kind === "hybrid") {
    const profile = manifest.ingressProfile;
    if (!isObject(profile)) {
      fail("ingress/hybrid 插件必须声明 ingressProfile");
    } else {
      const wires = profile.wireProtocols;
      if (!Array.isArray(wires) || wires.length === 0) {
        fail("ingressProfile.wireProtocols 至少声明一个协议");
      } else {
        for (const wire of wires) {
          if (!WIRE_PROTOCOLS.has(wire)) fail(`未知 wireProtocol: ${wire}`);
        }
      }
    }
  }
}

function validateBrand(pluginDir, manifest, fail) {
  if (manifest.brand === undefined) return;
  if (!isObject(manifest.brand)) {
    fail("brand 必须是对象");
    return;
  }
  if (manifest.brand.shortTagline !== undefined && typeof manifest.brand.shortTagline !== "string") {
    fail("brand.shortTagline 必须是字符串");
  }
  if (manifest.brand.tagline !== undefined && typeof manifest.brand.tagline !== "string") {
    fail("brand.tagline 必须是字符串");
  }
  const accent = manifest.brand.accentColor;
  if (accent !== undefined && !HEX_COLOR.test(accent)) {
    fail(`brand.accentColor 必须是 #RRGGBB: ${accent}`);
  }
  const icon = manifest.brand.icon;
  if (icon === undefined) return;
  if (typeof icon !== "string" || icon.trim().length === 0) {
    fail("brand.icon 必须是非空字符串");
    return;
  }
  if (icon.startsWith("data:")) {
    if (!/^data:image\/(png|jpeg|webp|gif|svg\+xml|x-icon|vnd\.microsoft\.icon);/i.test(icon)) {
      fail("brand.icon data URI 仅允许安全图片 MIME 类型");
    }
    return;
  }
  if (/^https:\/\//i.test(icon)) return;
  if (/^http:\/\//i.test(icon)) {
    fail("brand.icon 不允许明文 http://，请改用 https://、data:image/ 或插件内相对路径");
  }
  if (icon.startsWith("/")) {
    fail("外部插件 brand.icon 不能引用主程序绝对路径，请使用插件内相对路径");
    return;
  }
  const abs = resolveInside(pluginDir, icon);
  if (!abs) {
    fail(`brand.icon 越界: ${icon}`);
    return;
  }
  const meta = statSync(abs, { throwIfNoEntry: false });
  if (!meta?.isFile()) {
    fail(`brand.icon 文件不存在: ${icon}`);
    return;
  }
  if (meta.size > MAX_MANIFEST_BYTES) {
    fail(`brand.icon 超过 256KB: ${icon}`);
  }
}

function validateManifest(pluginDir, relDir, errors) {
  const fail = (message) => errors.push(`${relDir}: ${message}`);
  const manifestPath = join(pluginDir, "manifest.json");
  const meta = lstatSync(manifestPath, { throwIfNoEntry: false });
  if (!meta || !meta.isFile() || meta.isSymbolicLink()) {
    fail("缺少 manifest.json，或它是符号链接");
    return null;
  }
  if (meta.size > MAX_MANIFEST_BYTES) {
    fail("manifest.json 超过 256KB");
    return null;
  }

  let manifest;
  try {
    manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
  } catch (error) {
    fail(`manifest.json 解析失败: ${error.message}`);
    return null;
  }
  if (!isObject(manifest)) {
    fail("manifest.json 顶层必须是对象");
    return null;
  }

  if (manifest.schemaVersion !== EXPECTED_SCHEMA_VERSION) {
    fail(
      `schemaVersion 必须为 ${EXPECTED_SCHEMA_VERSION}（与 Rust MANIFEST_SCHEMA_VERSION 一致），实际为 ${manifest.schemaVersion}`
    );
  }
  if (!isNonEmptyString(manifest.id) || !PLUGIN_ID.test(manifest.id)) {
    fail(`非法插件 ID: ${manifest.id}`);
  } else {
    if (manifest.id.startsWith("api_") || manifest.id === "custom_api_key") {
      fail(`插件 ID 与 API 资产保留前缀冲突: ${manifest.id}`);
    }
    if (RUST_RESERVED.aliases.has(manifest.id)) {
      fail(`插件 ID 与内置厂商历史别名冲突: ${manifest.id}`);
    }
    const normalized = manifest.id.replace(/_/g, "-");
    if (
      !RUST_RESERVED.ingressIds.has(manifest.id) &&
      [...RUST_RESERVED.ingressIds].some((id) => id.replace(/_/g, "-") === normalized)
    ) {
      fail(`插件 ID 归一化后与内置 Agent 令牌冲突: ${manifest.id}`);
    }
  }
  if (!isNonEmptyString(manifest.name)) fail("name 必须是非空字符串");
  if (!isNonEmptyString(manifest.version) || !SEMVER.test(manifest.version)) {
    fail(`version 必须是合法 semver: ${manifest.version}`);
  }
  if (!KINDS.has(manifest.kind)) fail(`kind 非法: ${manifest.kind}`);
  if (!TRANSPORTS.has(manifest.transport)) {
    fail(`transport 必须是 declarative/subprocess（external 插件不得为 builtin）: ${manifest.transport}`);
  }
  const expectedKind = relDir.split("/")[0];
  if (expectedKind === "ingress" && manifest.kind === "egress") {
    fail("ingress/ 目录下不能放 kind=egress 插件");
  }
  if (expectedKind === "egress" && manifest.kind === "ingress") {
    fail("egress/ 目录下不能放 kind=ingress 插件");
  }
  if (manifest.platforms !== undefined) {
    if (!Array.isArray(manifest.platforms)) {
      fail("platforms 必须是数组");
    } else {
      for (const platform of manifest.platforms) {
        if (!PLATFORMS.has(platform)) fail(`未知平台: ${platform}`);
      }
    }
  }
  if (manifest.minQwitchVersion !== undefined && !SEMVER.test(manifest.minQwitchVersion)) {
    fail(`minQwitchVersion 必须是合法 semver: ${manifest.minQwitchVersion}`);
  }
  if (manifest.reasoningEfforts !== undefined) {
    if (
      !Array.isArray(manifest.reasoningEfforts) ||
      manifest.reasoningEfforts.some((value) => !isNonEmptyString(value))
    ) {
      fail("reasoningEfforts 必须是非空字符串数组");
    }
  }

  validateBrand(pluginDir, manifest, fail);
  validateProfile(manifest, fail);
  validateEntry(pluginDir, manifest, fail);

  return { manifest, path: relDir };
}

function discoverPluginDirs() {
  const dirs = [];
  for (const kindDir of ["ingress", "egress"]) {
    const abs = join(ROOT, kindDir);
    if (!existsSync(abs)) continue;
    const entries = readdirSync(abs, { withFileTypes: true });
    for (const entry of entries) {
      if (!entry.isDirectory()) continue;
      const rel = `${kindDir}/${entry.name}`;
      dirs.push({ abs: join(abs, entry.name), rel });
    }
  }
  return dirs.sort((a, b) => a.rel.localeCompare(b.rel));
}

function validateRegistry(plugins, errors) {
  const registryPath = join(ROOT, "registry.json");
  let registry;
  try {
    registry = JSON.parse(readFileSync(registryPath, "utf8"));
  } catch (error) {
    errors.push(`registry.json 解析失败: ${error.message}`);
    return;
  }
  if (!isObject(registry) || registry.schemaVersion !== 1 || !Array.isArray(registry.plugins)) {
    errors.push("registry.json 必须是 { schemaVersion: 1, plugins: [...] }");
    return;
  }

  const byPath = new Map(plugins.map((plugin) => [plugin.path, plugin]));
  const seenIds = new Set();
  const seenPaths = new Set();

  for (const [index, item] of registry.plugins.entries()) {
    const where = `registry.json plugins[${index}]`;
    if (!isObject(item)) {
      errors.push(`${where} 必须是对象`);
      continue;
    }
    if (!isNonEmptyString(item.id) || !PLUGIN_ID.test(item.id)) {
      errors.push(`${where} 的 id 非法: ${item.id}`);
    }
    if (!isNonEmptyString(item.version) || !SEMVER.test(item.version)) {
      errors.push(`${where} 的 version 非法: ${item.version}`);
    }
    if (typeof item.path !== "string") {
      errors.push(`${where} 缺少 path`);
      continue;
    }
    const posixPath = toPosix(item.path);
    if (posixPath.startsWith("/") || posixPath.includes("..")) {
      errors.push(`${where} 的 path 非法: ${item.path}`);
      continue;
    }
    if (seenIds.has(item.id)) errors.push(`registry.json 重复 id: ${item.id}`);
    if (seenPaths.has(posixPath)) errors.push(`registry.json 重复 path: ${posixPath}`);
    seenIds.add(item.id);
    seenPaths.add(posixPath);

    const plugin = byPath.get(posixPath);
    if (!plugin) {
      errors.push(`${where} 指向不存在的插件目录: ${posixPath}`);
      continue;
    }
    if (plugin.manifest.id !== item.id) {
      errors.push(`${posixPath}: manifest.id=${plugin.manifest.id} 与 registry.id=${item.id} 不一致`);
    }
    if (plugin.manifest.kind !== item.kind) {
      errors.push(`${posixPath}: manifest.kind=${plugin.manifest.kind} 与 registry.kind=${item.kind} 不一致`);
    }
    if (plugin.manifest.version !== item.version) {
      errors.push(
        `${posixPath}: manifest.version=${plugin.manifest.version} 与 registry.version=${item.version} 不一致`
      );
    }
    byPath.delete(posixPath);
  }

  for (const orphan of byPath.values()) {
    errors.push(`插件目录未登记到 registry.json: ${orphan.path} (${orphan.manifest.id})`);
  }
}

export function validateAll() {
  const errors = [];
  if (RUST_SCHEMA.error) errors.push(RUST_SCHEMA.error);
  const pluginDirs = discoverPluginDirs();
  if (pluginDirs.length === 0) {
    errors.push("未发现任何插件目录（ingress/* 或 egress/*）");
  }
  const plugins = [];
  for (const { abs, rel } of pluginDirs) {
    const result = validateManifest(abs, rel, errors);
    if (result) plugins.push(result);
  }
  validateRegistry(plugins, errors);
  return { ok: errors.length === 0, errors, plugins };
}

function main() {
  const { ok, errors, plugins } = validateAll();
  if (!ok) {
    console.error(`✗ 插件校验失败（${errors.length} 项）：`);
    for (const error of errors) console.error(`  - ${error}`);
    process.exitCode = 1;
    return;
  }
  console.log(`✓ 插件校验通过：${plugins.length} 个插件`);
  for (const plugin of plugins) {
    console.log(`  - ${plugin.manifest.id}@${plugin.manifest.version} (${plugin.path})`);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  main();
}
