import {
  computeAgentExposedModels,
  formatScopedModelId,
} from "../../domain/poolDomain";
import type {
  AccountPool,
  TargetAgentId,
  UpstreamAccountCandidate,
} from "../../types/pool";

export const detectTauriRuntime = () =>
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

export function safeRandomUuid(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  // 降级路径仍需产出**合法 UUID v4**：这些 id 会作为号池/成员/路由轨迹的持久化键，
  // 用 `Date.now()-Math.random()` 拼出的非 UUID 串一旦被后端或存储层校验就会失败。
  const bytes = new Uint8Array(16);
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    crypto.getRandomValues(bytes);
  } else {
    for (let i = 0; i < bytes.length; i += 1) {
      bytes[i] = Math.floor(Math.random() * 256);
    }
  }
  bytes[6] = (bytes[6] & 0x0f) | 0x40; // version 4
  bytes[8] = (bytes[8] & 0x3f) | 0x80; // variant 10
  const hex: string[] = [];
  for (let i = 0; i < bytes.length; i += 1) {
    hex.push(bytes[i].toString(16).padStart(2, "0"));
  }
  return (
    `${hex.slice(0, 4).join("")}-${hex.slice(4, 6).join("")}-${hex.slice(6, 8).join("")}-` +
    `${hex.slice(8, 10).join("")}-${hex.slice(10, 16).join("")}`
  );
}

export function slugifyPoolName(name: string): string {
  const ascii = name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
  if (ascii.length >= 3) return ascii;
  return `pool-${Math.random().toString(36).slice(2, 7)}`;
}

export function resolveValidDefaultModelKey(
  agentId: TargetAgentId,
  mountedPoolIds: string[],
  preferredKey: string | null | undefined,
  allPools: AccountPool[]
): string | null {
  if (mountedPoolIds.length === 0) return null;
  const exposed = computeAgentExposedModels(
    { agentId, mountedPoolIds, defaultModelKey: preferredKey ?? null },
    allPools
  );
  if (exposed.length === 0) return null;
  if (preferredKey && exposed.some((e) => e.key === preferredKey)) {
    return preferredKey;
  }
  return exposed[0].key;
}

/**
 * 候选账号可用的模型 ID（已按工具前缀作用域化）。
 *
 * 历史实现给「按候选账号新建的成员」写死 `supportedModels: []`：
 * 该账号明明已被实时探测到可用模型，进入专属号池后却不贡献任何模型，
 * Agent 侧看到的就是一份**比实际更少**的模型目录。
 * 这里继承候选账号的真实模型列表（实时探测结果优先，回退到默认模型）。
 */
export function candidateScopedModels(cand: UpstreamAccountCandidate): string[] {
  const discovered = (cand.modelOptions ?? [])
    .map((opt) => opt.id?.trim())
    .filter((id): id is string => Boolean(id));
  const raw = discovered.length > 0 ? discovered : (cand.defaultModels ?? []);
  return Array.from(
    new Set(
      raw
        .map((mid) => mid.trim())
        .filter(Boolean)
        .map((mid) => formatScopedModelId(cand.toolId, mid))
    )
  );
}
