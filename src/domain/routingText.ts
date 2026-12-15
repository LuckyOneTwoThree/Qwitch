import { resolveMemberTierShortLabel } from "../data/mockPoolData";
import { t } from "../i18n";
import { localizeBackendError } from "../i18n/backendErrors";
import type { MemberTier } from "../types/pool";

/** 后端 detail 里的梯队只给语言无关 slug（t1_primary / t2_backup / t3_fallback）。 */
const TIER_SLUG = /\b(t1_primary|t2_backup|t3_fallback)\b/g;

/**
 * 路由轨迹 / 号池模拟里的文案本地化。
 *
 * attempt.detail 与 finalAccountLabel 可能由后端 `ERR_GATEWAY_*` 码拼接而成，
 * 逐段按当前语种渲染；detail 里的梯队 slug 再换成当前语种的短标签。
 */
export function localizeRoutingText(raw: string): string {
  const bySegment = raw
    .split(" | ")
    .map((segment) => localizeBackendError(segment.trim()))
    .join(" | ");
  // 兼容嵌套码（如 401 原因里再嵌一个 ERR_GATEWAY_* 码，含带数字的码名）
  const rendered = bySegment.replace(/ERR_GATEWAY_[A-Z0-9_]+(?:\|[^|]+)?/g, (token) =>
    localizeBackendError(token)
  );
  return rendered.replace(TIER_SLUG, (slug) =>
    resolveMemberTierShortLabel(slug as MemberTier, (key) => t(key))
  );
}
