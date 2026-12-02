import React, { useEffect, useRef, useState } from "react";
import { Check, ChevronDown, Layers } from "lucide-react";
import { ToolBrandIcon } from "../ToolBrandIcon";
import type { VisibleToolEntry } from "../../domain/toolRegistry";
import { useI18n } from "../../i18n";
import type { ClientHostStatus, ToolId } from "../../types/qwitch";

export const ToolScopeDropdown = React.memo(function ToolScopeDropdown({
  loading,
  tools,
  activeToolId,
  activeToolName,
  activeToolCount,
  totalCount,
  accountCountByTool,
  clientStatuses,
  onSelect,
}: {
  loading: boolean;
  tools: VisibleToolEntry[];
  activeToolId?: ToolId;
  activeToolName?: string;
  activeToolCount: number;
  totalCount: number;
  accountCountByTool: Map<string, number>;
  clientStatuses: Record<string, ClientHostStatus>;
  onSelect: (id: "all" | ToolId) => void;
}) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const containerRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    setOpen(false);
  }, [activeToolId]);

  useEffect(() => {
    if (!open) return;
    const onMouseDown = (e: MouseEvent) => {
      if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setOpen(false);
      }
    };
    document.addEventListener("mousedown", onMouseDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onMouseDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  if (loading) {
    return <div aria-hidden="true" className="skeleton h-[30px] w-24 shrink-0 rounded-lg" />;
  }

  if (tools.length === 0) {
    return null;
  }

  return (
    <div ref={containerRef} className="relative shrink-0">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={t("dashboard.navToolsAria")}
        className={`inline-flex h-[30px] items-center gap-1.5 rounded-[var(--radius-control)] border px-2.5 text-xs font-medium shadow-2xs transition ${
          activeToolId
            ? "border-brand-500/35 bg-white text-zinc-900 dark:border-brand-400/35 dark:bg-zinc-800/90 dark:text-zinc-50"
            : "border-zinc-200/80 bg-white text-zinc-700 hover:border-zinc-300 hover:bg-zinc-50 hover:text-zinc-900 dark:border-white/[0.09] dark:bg-white/[0.05] dark:text-zinc-200 dark:hover:border-white/[0.15] dark:hover:bg-white/[0.08]"
        }`}
      >
        {activeToolId && activeToolName ? (
          <>
            <ToolBrandIcon toolId={activeToolId} size="xs" decorative />
            <span className="max-w-[112px] truncate">{activeToolName}</span>
            {Boolean(clientStatuses[activeToolId]?.isRunning) && (
              <span
                aria-hidden="true"
                className="h-1.5 w-1.5 shrink-0 rounded-full bg-emerald-500"
              />
            )}
            <span className="rounded-full bg-brand-500/12 px-1.5 py-0.2 text-[10.5px] tabular-nums text-brand-700 dark:bg-brand-400/15 dark:text-brand-300">
              {activeToolCount}
            </span>
          </>
        ) : (
          <>
            <Layers className="h-3.5 w-3.5 shrink-0 text-brand-600 dark:text-brand-400" aria-hidden="true" />
            <span>{t("dashboard.allTools")}</span>
            <span className="rounded-full bg-zinc-100 px-1.5 py-0.2 text-[10.5px] tabular-nums text-zinc-500 dark:bg-white/[0.08] dark:text-zinc-300">
              {totalCount}
            </span>
          </>
        )}
        <ChevronDown
          className={`h-3.5 w-3.5 shrink-0 text-zinc-400 transition-transform ${
            open ? "rotate-180" : ""
          }`}
          aria-hidden="true"
        />
      </button>

      {open && (
        <div
          role="menu"
          aria-label={t("dashboard.navToolsAria")}
          className="surface-card shadow-float absolute top-full left-0 z-30 mt-1.5 min-w-[216px] max-w-[260px] rounded-xl p-1.5"
        >
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              setOpen(false);
              onSelect("all");
            }}
            className={`flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs transition ${
              !activeToolId
                ? "bg-brand-500/10 font-semibold text-brand-800 dark:bg-brand-400/15 dark:text-brand-200"
                : "text-zinc-700 hover:bg-zinc-100 dark:text-zinc-200 dark:hover:bg-white/[0.06]"
            }`}
          >
            <Layers className="h-3.5 w-3.5 shrink-0 text-brand-600 dark:text-brand-400" aria-hidden="true" />
            <span className="min-w-0 flex-1 truncate">{t("dashboard.allTools")}</span>
            <span className="shrink-0 text-[11px] tabular-nums text-zinc-400 dark:text-zinc-500">
              {totalCount}
            </span>
            {!activeToolId && (
              <Check className="h-3.5 w-3.5 shrink-0 text-brand-600 dark:text-brand-400" aria-hidden="true" />
            )}
          </button>

          <div className="my-1 h-px bg-zinc-200/70 dark:bg-white/[0.06]" />

          <div className="max-h-64 space-y-0.5 overflow-y-auto">
            {tools.map((tool) => {
              const count = accountCountByTool.get(tool.id) ?? 0;
              const running = Boolean(clientStatuses[tool.id]?.isRunning);
              const active = activeToolId === tool.id;
              return (
                <button
                  key={tool.id}
                  type="button"
                  role="menuitem"
                  onClick={() => {
                    setOpen(false);
                    onSelect(tool.id);
                  }}
                  className={`flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs transition ${
                    active
                      ? "bg-brand-500/10 font-semibold text-brand-800 dark:bg-brand-400/15 dark:text-brand-200"
                      : "text-zinc-700 hover:bg-zinc-100 dark:text-zinc-200 dark:hover:bg-white/[0.06]"
                  }`}
                >
                  <ToolBrandIcon toolId={tool.id} size="xs" decorative />
                  <span className="min-w-0 flex-1 truncate">{tool.name}</span>
                  {running && count > 0 && (
                    <span
                      aria-hidden="true"
                      title={t("dashboard.clientRunning")}
                      className="h-1.5 w-1.5 shrink-0 rounded-full bg-emerald-500"
                    />
                  )}
                  <span className="shrink-0 text-[11px] tabular-nums text-zinc-400 dark:text-zinc-500">
                    {count}
                  </span>
                  {active && (
                    <Check className="h-3.5 w-3.5 shrink-0 text-brand-600 dark:text-brand-400" aria-hidden="true" />
                  )}
                </button>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
});
