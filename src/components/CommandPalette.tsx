import React, { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { LucideIcon } from "lucide-react";
import { CornerDownLeft, Search } from "lucide-react";
import { ToolBrandIcon } from "./ToolBrandIcon";
import { usePresence } from "./ui/usePresence";
import { useI18n } from "../i18n";

export interface CommandItem {
  id: string;
  group: string;
  label: string;
  /** 右侧副信息：账号水位、快捷键、数量等 */
  meta?: string;
  /** 额外的匹配词：UID、工具名、拼音首字母等 */
  keywords?: string;
  icon: LucideIcon;
  /** 账号条目展示真实品牌图标，优先于 icon */
  toolId?: string;
  run: () => void;
}

/**
 * 快捷键提示：把文案开头的一串按键符号（↑↓ / ↵ 等）拆出来做成 kbd 芯片，
 * 其余文字保持普通排版。
 *
 * 为什么不用「整句塞进 kbd」：中文提示是「↑↓ 选择」、英文是「↑↓ Navigate」，
 * 混在同一个盒子里会显得像一串乱码。拆分后键盘部分有独立的视觉重量，
 * 说明文字仍是正文，读者一眼知道「哪几个键」和「按了会怎样」。
 */
function KbdHint({ text }: { text: string }) {
  const match = /^([\u2190-\u21FF\u21B5\u2318\u2325\u23CF]+)\s*(.*)$/.exec(text);
  const keys = match?.[1] ?? "";
  const label = match?.[2] ?? text;
  return (
    <span className="inline-flex items-center gap-1">
      {keys && (
        <kbd className="rounded border border-zinc-200 bg-white px-1 py-px font-mono leading-none text-zinc-500 dark:border-zinc-700 dark:bg-zinc-800/80 dark:text-zinc-400">
          {keys}
        </kbd>
      )}
      <span>{label}</span>
    </span>
  );
}

/**
 * ⌘K 命令面板。
 *
 * 之前的 ⌘K 只是把焦点塞进搜索框——那只能筛当前视图，
 * 不能「跳到某个账号」也不能「执行一个动作」。这里把两者合并：
 * 输入即搜账号，输错也没关系，下面永远有可执行的操作兜底。
 */
export function CommandPalette({
  open,
  onClose,
  items,
}: {
  open: boolean;
  onClose: () => void;
  items: CommandItem[];
}) {
  const { t } = useI18n();
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);
  const previousFocusRef = useRef<HTMLElement | null>(null);
  // 退场动画期间（140ms）父层可能已将 items 清空为 []，保留最后一次打开时的列表避免闪现空态
  const cachedItemsRef = useRef<CommandItem[]>(items);
  if (open && items.length > 0) {
    cachedItemsRef.current = items;
  }
  const activeItems = open ? items : cachedItemsRef.current;

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return activeItems;
    return activeItems.filter((it) => {
      const hay = `${it.label} ${it.meta ?? ""} ${it.keywords ?? ""} ${it.group}`.toLowerCase();
      return hay.includes(q);
    });
  }, [activeItems, query]);

  // 分组保序渲染
  const grouped = useMemo(() => {
    const map = new Map<string, CommandItem[]>();
    for (const it of filtered) {
      const list = map.get(it.group) ?? [];
      list.push(it);
      map.set(it.group, list);
    }
    return [...map.entries()];
  }, [filtered]);

  const ranActionRef = useRef(false);

  useEffect(() => {
    if (!open) {
      setQuery("");
      setActive(0);
      const prev = previousFocusRef.current;
      previousFocusRef.current = null;
      if (ranActionRef.current) {
        ranActionRef.current = false;
        return;
      }
      if (prev && prev.isConnected) {
        prev.focus();
      }
      return;
    }
    ranActionRef.current = false;
    previousFocusRef.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    inputRef.current?.focus();
  }, [open]);

  useEffect(() => {
    setActive(0);
  }, [query]);

  // 让高亮项始终可见
  useEffect(() => {
    listRef.current
      ?.querySelector<HTMLElement>(`[data-index="${active}"]`)
      ?.scrollIntoView({ block: "nearest" });
  }, [active]);

  const { mounted, state } = usePresence(open, 140);

  if (!mounted) return null;

  const isClosing = state === "closed";

  const runAt = (index: number) => {
    const target = filtered[index];
    if (!target) return;
    ranActionRef.current = true;
    onClose();
    // 先关闭再执行：动作可能触发路由跳转或打开抽屉，先关面板避免遮罩残留
    target.run();
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    if ((e.metaKey || e.ctrlKey) && !e.altKey && e.key.toLowerCase() === "k") {
      e.preventDefault();
      e.stopPropagation();
      onClose();
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      onClose();
    } else if (e.key === "Tab") {
      const container = dialogRef.current;
      if (!container) return;
      const focusables = Array.from(
        container.querySelectorAll<HTMLElement>(
          'input, button:not([disabled]), [tabindex]:not([tabindex="-1"])'
        )
      );
      if (focusables.length === 0) return;
      const idx = focusables.indexOf(document.activeElement as HTMLElement);
      if (e.shiftKey) {
        e.preventDefault();
        focusables[(idx - 1 + focusables.length) % focusables.length]?.focus();
      } else {
        e.preventDefault();
        focusables[(idx + 1) % focusables.length]?.focus();
      }
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      setActive((i) => (filtered.length ? (i + 1) % filtered.length : 0));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setActive((i) => (filtered.length ? (i - 1 + filtered.length) % filtered.length : 0));
    } else if (e.key === "Enter") {
      if (e.target instanceof HTMLButtonElement) return;
      if (e.nativeEvent.isComposing) return;
      e.preventDefault();
      runAt(active);
    }
  };

  let cursor = -1;

  const content = (
    <div
      className={`fixed inset-0 z-[60] flex items-start justify-center bg-zinc-950/35 px-4 pt-[12vh] ${
        isClosing ? "pointer-events-none animate-backdrop-out" : "animate-backdrop-in"
      }`}
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        data-command-palette="true"
        aria-label={t("palette.label")}
        onKeyDown={onKeyDown}
        className={`flex max-h-[60vh] w-full max-w-[560px] flex-col overflow-hidden rounded-xl border border-zinc-200 bg-white shadow-2xl dark:border-white/[0.1] dark:bg-[#15171c] ${
          isClosing ? "animate-palette-out" : "animate-palette-in"
        }`}
      >
        <div className="flex shrink-0 items-center gap-2 border-b border-zinc-200/80 bg-zinc-50/60 px-3.5 dark:border-white/[0.07] dark:bg-white/[0.02]">
          <Search className="h-4 w-4 shrink-0 text-zinc-400" aria-hidden="true" />
          <input
            ref={inputRef}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t("palette.placeholder")}
            aria-label={t("palette.searchAria")}
            role="combobox"
            aria-expanded="true"
            aria-controls="command-list"
            aria-autocomplete="list"
            className="h-11 w-full bg-transparent text-body text-zinc-900 outline-none placeholder:text-zinc-400 dark:text-zinc-100"
          />
          <kbd className="shrink-0 rounded border border-zinc-200 bg-white px-1.5 py-0.5 font-mono text-label-xs leading-none text-zinc-500 dark:border-zinc-700 dark:bg-zinc-800/80 dark:text-zinc-400">
            ESC
          </kbd>
        </div>

        <div ref={listRef} id="command-list" role="listbox" className="min-h-0 flex-1 overflow-y-auto py-1.5">
          {filtered.length === 0 ? (
            <p className="px-3.5 py-8 text-center text-label-sm text-zinc-500 dark:text-zinc-400">
              {t("palette.empty")}
            </p>
          ) : (
            grouped.map(([group, list]) => (
              <div key={group} className="py-1">
                <div className="eyebrow px-3.5 py-1.5">
                  {group}
                </div>
                {list.map((item) => {
                  cursor += 1;
                  const index = cursor;
                  const selected = index === active;
                  const Icon = item.icon;
                  return (
                    <button
                      key={item.id}
                      type="button"
                      role="option"
                      aria-selected={selected}
                      data-index={index}
                      onMouseMove={() => setActive(index)}
                      onClick={() => runAt(index)}
                      className={`flex w-full items-center gap-2.5 px-3.5 py-1.5 text-left text-body transition-colors ${
                        selected
                          ? "bg-brand-500/10 font-semibold text-brand-800 dark:bg-brand-400/12 dark:text-brand-200"
                          : "text-zinc-700 hover:bg-zinc-100 dark:text-zinc-300 dark:hover:bg-white/[0.04]"
                      }`}
                    >
                      {item.toolId ? (
                        <ToolBrandIcon toolId={item.toolId} size="xs" decorative />
                      ) : (
                        <Icon
                          className={`h-3.5 w-3.5 shrink-0 ${selected ? "text-brand-700 dark:text-brand-300" : "text-zinc-400"}`}
                          aria-hidden="true"
                        />
                      )}
                      <span className="min-w-0 flex-1 truncate">{item.label}</span>
                      {item.meta && (
                        <span className="shrink-0 font-mono text-label-xs text-zinc-400 dark:text-zinc-500">
                          {item.meta}
                        </span>
                      )}
                      {selected && (
                        <CornerDownLeft className="h-3.5 w-3.5 shrink-0 text-brand-600 dark:text-brand-300" aria-hidden="true" />
                      )}
                    </button>
                  );
                })}
              </div>
            ))
          )}
        </div>

        <div className="flex shrink-0 items-center gap-3 border-t border-zinc-200/80 bg-zinc-50/60 px-3.5 py-1.5 text-label-xs text-zinc-400 dark:border-white/[0.07] dark:bg-white/[0.02] dark:text-zinc-500">
          <KbdHint text={t("palette.hintSelect")} />
          <KbdHint text={t("palette.hintRun")} />
          <span className="ml-auto tabular-nums">{t("palette.count", { count: filtered.length })}</span>
        </div>
      </div>
    </div>
  );

  return typeof document !== "undefined" ? createPortal(content, document.body) : content;
}
