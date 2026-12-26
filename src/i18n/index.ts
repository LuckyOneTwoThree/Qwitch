import { useSyncExternalStore } from "react";
import { zhCN, type MessageDictionary, type MessageKey } from "./locales/zh-CN";
import type { LocalePreference, ResolvedLocale, TranslationVars } from "./types";

export type { LocalePreference, ResolvedLocale, TranslationVars } from "./types";
export type { MessageKey, MessageDictionary } from "./locales/zh-CN";

export const LOCALE_STORAGE_KEY = "qwitch.locale";

/**
 * 词典按语种加载。
 *
 * 三份词典各约 190 kB（源码），全量静态引入会让首屏（含托盘窗口）多解析两份用不到
 * 的语言。zh-CN 既是基准词典、又是缺键回落源，始终随首屏加载；zh-TW / en 改为
 * 动态 import，切换语言或系统语言变化时按需拉取。
 *
 * `t()` 保持同步签名：语种未就位时回落到 zh-CN，语言包到位后通知订阅者重渲。
 */
const LAZY_DICTIONARIES = {
  "zh-TW": () => import("./locales/zh-TW").then((m) => m.zhTW),
  en: () => import("./locales/en").then((m) => m.en),
} satisfies Record<Exclude<ResolvedLocale, "zh-CN">, () => Promise<MessageDictionary>>;

const LOADED: Partial<Record<ResolvedLocale, MessageDictionary>> = {
  "zh-CN": zhCN,
};

const LOADING = new Map<ResolvedLocale, Promise<void>>();
const FAILED = new Map<ResolvedLocale, unknown>();

/** 预加载某个语种的词典；重复调用复用同一个 Promise。 */
export function ensureLocaleLoaded(locale: ResolvedLocale): Promise<void> {
  if (LOADED[locale]) return Promise.resolve();
  const inflight = LOADING.get(locale);
  if (inflight) return inflight;
  const loader = LAZY_DICTIONARIES[locale as Exclude<ResolvedLocale, "zh-CN">];
  if (!loader) return Promise.resolve();
  const task = loader()
    .then((dict) => {
      LOADED[locale] = dict;
      LOADING.delete(locale);
      FAILED.delete(locale);
      // 语言包迟到：订阅者先按 zh-CN 回落渲染过一帧，到位后补一次重渲。
      localeVersion += 1;
      notifyListeners();
    })
    .catch((err: unknown) => {
      LOADING.delete(locale);
      FAILED.set(locale, err);
      console.error(`[Qwitch] 语言包加载失败（${locale}），暂时回落到简中:`, err);
      // 通知订阅者展示可读提示（不自动轮询重试，由用户或下次切换触发）。
      notifyListeners();
    });
  LOADING.set(locale, task);
  return task;
}

/** 词典是否已就位（供测试与语言包迟到场景判断）。 */
export function isLocaleLoaded(locale: ResolvedLocale): boolean {
  return LOADED[locale] !== undefined;
}

/** 最近一次加载是否失败（供界面提示与重试入口判断）。 */
export function isLocaleLoadFailed(locale: ResolvedLocale): boolean {
  return FAILED.has(locale);
}

/** 手动重试加载失败的语言包；成功后清除失败状态并通知订阅者。 */
export function retryLocaleLoad(locale: ResolvedLocale): Promise<void> {
  FAILED.delete(locale);
  return ensureLocaleLoaded(locale);
}

export function normalizeLocalePreference(raw: unknown): LocalePreference {
  if (raw === "zh-CN" || raw === "zh-TW" || raw === "en" || raw === "system") {
    return raw;
  }
  return "system";
}

function isTestEnvironment(): boolean {
  try {
    return typeof import.meta !== "undefined" && import.meta.env?.MODE === "test";
  } catch {
    return false;
  }
}

/**
 * 将用户偏好解析为具体语言：
 * - 显式选择直接生效
 * - `system` 按系统/浏览器语言判定：繁中地区(TW/HK/MO/Hant) -> zh-TW，其余中文 -> zh-CN，其它语言 -> en
 * - 单元测试环境未显式传 navLang 时保持回落 zh-CN，避免既有中文断言受宿主系统语言影响
 */
export function resolveLocale(pref: LocalePreference, navLang?: string): ResolvedLocale {
  if (pref !== "system") return pref;
  const lang =
    navLang !== undefined
      ? navLang
      : isTestEnvironment()
        ? "zh-CN"
        : typeof navigator !== "undefined"
          ? navigator.language || ""
          : "zh-CN";
  const lower = lang.toLowerCase();
  if (
    lower.startsWith("zh-tw") ||
    lower.startsWith("zh-hk") ||
    lower.startsWith("zh-mo") ||
    lower.includes("hant")
  ) {
    return "zh-TW";
  }
  if (lower.startsWith("zh")) {
    return "zh-CN";
  }
  return lower ? "en" : "zh-CN";
}

function readStoredPreference(): LocalePreference {
  if (typeof window === "undefined") return "system";
  try {
    return normalizeLocalePreference(window.localStorage.getItem(LOCALE_STORAGE_KEY));
  } catch {
    return "system";
  }
}

function applyHtmlLang(resolved: ResolvedLocale): void {
  if (typeof document !== "undefined" && document.documentElement) {
    document.documentElement.lang = resolved;
  }
}

let currentPreference: LocalePreference = readStoredPreference();
let currentResolved: ResolvedLocale = resolveLocale(currentPreference);
applyHtmlLang(currentResolved);

const listeners = new Set<() => void>();

/**
 * 语言包版本号。
 *
 * `useI18n` 的订阅快照里带上它：切语言时偏好立刻变、词典可能是几百毫秒后才到，
 * 只有版本号变化才能让「包到了」这一事件触发重渲，否则界面会停在回落语种。
 */
let localeVersion = 0;

function notifyListeners(): void {
  for (const listener of listeners) listener();
}

/** 偏好为 system 时，跟随操作系统/浏览器语言变化即时刷新。 */
function refreshSystemLocale(): void {
  if (currentPreference !== "system") return;
  const next = resolveLocale("system");
  if (next === currentResolved) return;
  currentResolved = next;
  applyHtmlLang(next);
  void ensureLocaleLoaded(next);
  notifyListeners();
}

if (
  typeof window !== "undefined" &&
  typeof window.addEventListener === "function"
) {
  window.addEventListener("languagechange", refreshSystemLocale);
}

export function getLocalePreference(): LocalePreference {
  return currentPreference;
}

export function getResolvedLocale(): ResolvedLocale {
  return currentResolved;
}

export function setGlobalLocale(pref: LocalePreference, persist = true): void {
  const normalized = normalizeLocalePreference(pref);
  const nextResolved = resolveLocale(normalized);
  const changed = normalized !== currentPreference || nextResolved !== currentResolved;
  currentPreference = normalized;
  currentResolved = nextResolved;
  if (persist && typeof window !== "undefined") {
    try {
      window.localStorage.setItem(LOCALE_STORAGE_KEY, normalized);
    } catch {
      /* ignore storage errors */
    }
  }
  applyHtmlLang(nextResolved);
  // 语言包可能在首帧之后才到位：先按偏好切换、同步通知一次，包到了再补一次重渲。
  void ensureLocaleLoaded(nextResolved);
  if (changed) notifyListeners();
}

export function subscribeLocale(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function formatMessage(
  template: string,
  vars?: TranslationVars
): string {
  if (!vars) return template;
  return template.replace(/\{([a-zA-Z0-9_]+)\}/g, (match, key) => {
    if (Object.prototype.hasOwnProperty.call(vars, key)) {
      return String(vars[key]);
    }
    return match;
  });
}

export function t(key: MessageKey, vars?: TranslationVars, localeOverride?: ResolvedLocale): string {
  const loc = localeOverride ?? currentResolved;
  const dict = LOADED[loc] ?? zhCN;
  const raw = dict[key] ?? zhCN[key] ?? key;
  return formatMessage(raw, vars);
}

/**
 * 复数渲染：优先取 `<key>.one` / `<key>.other`，缺省回退 `<key>`。
 * 中文/繁中通常只命中 other；英文按 Intl.PluralRules 选择。
 */
export function tn(
  key: MessageKey,
  count: number,
  vars?: TranslationVars,
  localeOverride?: ResolvedLocale
): string {
  const loc = localeOverride ?? currentResolved;
  const dict = LOADED[loc] ?? zhCN;
  let rule = "other";
  try {
    rule = new Intl.PluralRules(loc).select(count);
  } catch {
    /* keep other */
  }
  const candidates = [`${key}.${rule}`, `${key}.other`, key];
  const table = dict as Record<string, string>;
  const resolved =
    candidates.find((candidate) => table[candidate] !== undefined) ?? key;
  const raw = table[resolved] ?? (zhCN as Record<string, string>)[resolved] ?? key;
  return formatMessage(raw, { ...vars, count });
}

export function formatNumber(
  value: number,
  options?: Intl.NumberFormatOptions,
  localeOverride?: ResolvedLocale
): string {
  const loc = localeOverride ?? currentResolved;
  try {
    return value.toLocaleString(loc, options);
  } catch {
    return value.toLocaleString(undefined, options);
  }
}

export function formatTime(
  date: Date | string | number,
  options: Intl.DateTimeFormatOptions = { hour: "2-digit", minute: "2-digit" },
  localeOverride?: ResolvedLocale
): string {
  const d = date instanceof Date ? date : new Date(date);
  if (Number.isNaN(d.getTime())) return "";
  const loc = localeOverride ?? currentResolved;
  try {
    return d.toLocaleTimeString(loc, options);
  } catch {
    return d.toLocaleTimeString(undefined, options);
  }
}

export function formatDateTime(
  date: Date | string | number,
  options?: Intl.DateTimeFormatOptions,
  localeOverride?: ResolvedLocale
): string {
  const d = date instanceof Date ? date : new Date(date);
  if (Number.isNaN(d.getTime())) return "";
  const loc = localeOverride ?? currentResolved;
  try {
    return d.toLocaleString(loc, options);
  } catch {
    return d.toLocaleString(undefined, options);
  }
}

export function formatMonthDay(
  date: Date | string | number,
  localeOverride?: ResolvedLocale
): string {
  const d = date instanceof Date ? date : new Date(date);
  if (Number.isNaN(d.getTime())) return "";
  const loc = localeOverride ?? currentResolved;
  if (loc === "en") {
    try {
      return new Intl.DateTimeFormat("en", { month: "short", day: "numeric" }).format(d);
    } catch {
      return `${d.getMonth() + 1}/${d.getDate()}`;
    }
  }
  return t("time.monthDay", { month: d.getMonth() + 1, day: d.getDate() }, loc);
}

interface BoundI18nHelpers {
  t: (key: MessageKey, vars?: TranslationVars) => string;
  tn: (key: MessageKey, count: number, vars?: TranslationVars) => string;
  formatNumber: (value: number, options?: Intl.NumberFormatOptions) => string;
  formatTime: (date: Date | string | number, options?: Intl.DateTimeFormatOptions) => string;
  formatDateTime: (date: Date | string | number, options?: Intl.DateTimeFormatOptions) => string;
}

function createBoundHelpers(loc: ResolvedLocale): BoundI18nHelpers {
  return {
    t: (key, vars) => t(key, vars, loc),
    tn: (key, count, vars) => tn(key, count, vars, loc),
    formatNumber: (value, options) => formatNumber(value, options, loc),
    formatTime: (date, options) => formatTime(date, options, loc),
    formatDateTime: (date, options) => formatDateTime(date, options, loc),
  };
}

export interface UseI18nResult extends BoundI18nHelpers {
  locale: LocalePreference;
  resolvedLocale: ResolvedLocale;
}

const RESULT_CACHE = new Map<string, UseI18nResult>();

/**
 * 订阅快照：偏好 + 解析后的语种 + 语言包版本。
 *
 * 三者拼成一个字符串，React 用它的相等性判断是否重渲——语言包迟到时版本号变化
 * 同样会触发重渲，界面不会停在回落语种。
 */
function getLocaleSnapshot(): string {
  return `${currentPreference}|${currentResolved}|${localeVersion}`;
}

export function useI18n(): UseI18nResult {
  const snapshot = useSyncExternalStore(
    subscribeLocale,
    getLocaleSnapshot,
    getLocaleSnapshot
  );
  const [locale, resolvedLocale] = snapshot.split("|") as [
    LocalePreference,
    ResolvedLocale,
    string,
  ];
  // 缓存键必须包含词典就位状态：未加载时按 zh-CN 回落渲染，语言包到位后需产出新引用，
  // 否则 `useMemo(..., [t])` / `useMemo(..., [resolvedLocale])` 会永久停在回落文案。
  const loadedFlag = isLocaleLoaded(resolvedLocale) ? "1" : "0";
  const cacheKey = `${locale}|${resolvedLocale}|${loadedFlag}`;
  let cached = RESULT_CACHE.get(cacheKey);
  if (!cached) {
    cached = {
      locale,
      resolvedLocale,
      ...createBoundHelpers(resolvedLocale),
    };
    RESULT_CACHE.set(cacheKey, cached);
  }
  return cached;
}
