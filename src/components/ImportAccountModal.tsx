import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  Copy,
  FileArchive,
  FolderOpen,
  Globe,
  HardDriveDownload,
  KeyRound,
  Loader2,
  Puzzle,
  X,
} from "lucide-react";
import { useFeedback, useQwitch } from "../context/QwitchContext";
import { getVisibleTools } from "../domain/toolRegistry";
import { usePluginCatalog } from "../domain/pluginCatalog";
import { ToolBrandIcon } from "./ToolBrandIcon";
import { Modal } from "./ui/Modal";
import { useI18n } from "../i18n";
import { localizeBackendError } from "../i18n/backendErrors";
import type { AccountSummary, AuthMethod, ProfileInspectResult, ToolId } from "../types/qwitch";

type DevicePlatform = "mac" | "win";

function detectImportPlatform(): DevicePlatform {
  if (typeof navigator !== "undefined") {
    const p = `${navigator.platform ?? ""} ${navigator.userAgent ?? ""}`;
    if (/Win/i.test(p)) return "win";
  }
  return "mac";
}

export function ImportAccountModal({
  open,
  onClose,
  targetAccount,
  defaultToolId,
  defaultMethod,
  onOpenPluginSettings,
}: {
  open: boolean;
  onClose: () => void;
  targetAccount?: AccountSummary | null;
  defaultToolId?: ToolId;
  defaultMethod?: AuthMethod;
  onOpenPluginSettings?: () => void;
}) {
  const { t, resolvedLocale } = useI18n();
  const { adapters, importAccount, pickFolder, pickFile, inspectProfileDir } = useQwitch();
  const { showToast } = useFeedback();
  // 订阅插件目录：插件被停用/移除后，弹窗必须立即收起对应工具，而不是等适配器刷新。
  const pluginCatalog = usePluginCatalog();
  const enabledPluginIds = useMemo(
    () =>
      new Set(
        pluginCatalog
          .filter(
            (plugin) =>
              plugin.enabled &&
              plugin.added !== false &&
              (plugin.kind === "egress" || plugin.kind === "hybrid")
          )
          .map((plugin) => plugin.id)
      ),
    [pluginCatalog]
  );
  const titleId = useId();
  const visibleTools = useMemo(
    // 停用的插件不接受新账号导入；已有账号仍在订阅资产页保留。
    () =>
      getVisibleTools(adapters, resolvedLocale).filter(
        (tool) =>
          tool.enabled &&
          // 目录尚未加载成功时不做二次过滤，避免误伤全部工具。
          (pluginCatalog.length === 0 || enabledPluginIds.has(tool.id))
      ),
    [adapters, resolvedLocale, pluginCatalog.length, enabledPluginIds]
  );

  const [toolId, setToolId] = useState<ToolId>("trae_cn");
  const [label, setLabel] = useState("");
  const [method, setMethod] = useState<AuthMethod>("local_import");
  const [rawInput, setRawInput] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [profileMode, setProfileMode] = useState<"default" | "device">("default");
  const [profileDir, setProfileDir] = useState("");
  const [devicePlatform, setDevicePlatform] = useState<DevicePlatform>(detectImportPlatform);
  const [inspectResult, setInspectResult] = useState<ProfileInspectResult | null>(null);
  const [inspectError, setInspectError] = useState<string | null>(null);
  const [inspecting, setInspecting] = useState(false);

  const wasOpenRef = useRef(false);
  const lastTargetIdRef = useRef<string | undefined>(undefined);

  // 用 useCallback 固定引用：否则每次渲染都是新函数，作为 effect 依赖会引发无限循环
  const getSupportedMethods = useCallback(
    (tid: ToolId): AuthMethod[] => {
      const adapter = adapters.find((a) => a.id === tid);
      const declared = adapter?.capabilities.authMethods ?? ["local_import", "webview_oauth"];
      const set = new Set<AuthMethod>(declared);
      // 所有内置适配器均实现 parse_manual_token，默认开放手动 Token/JSON 粘贴补充通道
      if (adapter?.isBuiltin ?? true) {
        set.add("token_paste");
      }
      return Array.from(set);
    },
    [adapters]
  );

  // 仅在弹窗打开瞬间或切换 targetAccount 时初始化表单，避免后台 syncFromBackend 更新 adapters 引用重置用户输入
  useEffect(() => {
    const justOpened = open && !wasOpenRef.current;
    const targetChanged = open && targetAccount?.id !== lastTargetIdRef.current;
    wasOpenRef.current = open;

    if (!open) {
      lastTargetIdRef.current = undefined;
      setLabel("");
      setRawInput("");
      setInspectResult(null);
      setInspectError(null);
      setInspecting(false);
      return;
    }

    if (!justOpened && !targetChanged) {
      return;
    }

    lastTargetIdRef.current = targetAccount?.id;
    setSubmitting(false);
    setLabel("");
    setRawInput("");
    setProfileMode("default");
    setProfileDir("");
    setInspectResult(null);
    setInspectError(null);
    setInspecting(false);
    setDevicePlatform(detectImportPlatform());

    if (targetAccount) {
      setToolId(targetAccount.toolId);
      const methods = getSupportedMethods(targetAccount.toolId);
      if (defaultMethod && methods.includes(defaultMethod)) {
        setMethod(defaultMethod);
      } else if (targetAccount.hasApiToken === false && methods.includes("webview_oauth")) {
        setMethod("webview_oauth");
      } else if (
        targetAccount.hasLocalSnapshot === false &&
        methods.includes("local_import") &&
        adapters.find((a) => a.id === targetAccount.toolId)?.capabilities.supportsClientSwitch === true
      ) {
        setMethod("local_import");
      } else {
        setMethod(methods[0] ?? "local_import");
      }
      return;
    }

    const fallbackTool = visibleTools[0]?.id;
    if (!fallbackTool) return;
    const initialTool =
      defaultToolId && visibleTools.some((t) => t.id === defaultToolId)
        ? defaultToolId
        : fallbackTool;
    setToolId(initialTool);
    const methods = getSupportedMethods(initialTool);
    if (defaultMethod && methods.includes(defaultMethod)) {
      setMethod(defaultMethod);
    } else if (methods.includes("local_import")) {
      setMethod("local_import");
    } else {
      setMethod(methods[0] ?? "webview_oauth");
    }
  }, [open, targetAccount, defaultToolId, defaultMethod, visibleTools, getSupportedMethods, adapters]);

  // 若后台适配器列表更新导致当前选中方式不再受支持，仅校正导入方式，不清空用户输入的别名或 Token
  useEffect(() => {
    if (!open) return;
    const methods = getSupportedMethods(toolId);
    if (methods.length > 0 && !methods.includes(method)) {
      setMethod(methods[0]);
    }
  }, [open, toolId, method, getSupportedMethods]);

  // 当前工具被停用/移除后自动切到仍可用的工具；编辑既有账号时保持原工具不变。
  useEffect(() => {
    if (!open || targetAccount) return;
    if (visibleTools.some((tool) => tool.id === toolId)) return;
    const next = visibleTools[0]?.id;
    if (next) setToolId(next);
  }, [open, targetAccount, visibleTools, toolId]);

  const noAvailableTools = visibleTools.length === 0;

  const supportedMethods = getSupportedMethods(toolId);
  // 目前仅 Trae CN 支持“隔离设备 profile”多开签到；后续可依 adapter 能力位扩展
  const supportsDeviceProfile = toolId === "trae_cn";

  // 设备目录变化时做只读预检（是否含 storage.json / 设备 ID / 是否与本机相同）
  useEffect(() => {
    if (!open || !supportsDeviceProfile || method !== "local_import" || profileMode !== "device") {
      setInspectResult(null);
      setInspectError(null);
      setInspecting(false);
      return;
    }
    const dir = profileDir.trim();
    if (!dir) {
      setInspectResult(null);
      setInspectError(null);
      setInspecting(false);
      return;
    }
    let cancelled = false;
    setInspectResult(null);
    setInspectError(null);
    setInspecting(true);
    const timer = window.setTimeout(async () => {
      try {
        const res = await inspectProfileDir(toolId, dir);
        if (!cancelled) {
          setInspectResult(res);
          setInspectError(null);
        }
      } catch (err) {
        if (!cancelled) {
          setInspectResult(null);
          setInspectError(localizeBackendError(err instanceof Error ? err.message : String(err)));
        }
      } finally {
        if (!cancelled) setInspecting(false);
      }
    }, 350);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [open, supportsDeviceProfile, method, profileMode, profileDir, toolId, inspectProfileDir]);

  const handlePickFolder = async () => {
    try {
      const picked = await pickFolder(profileDir.trim() || undefined);
      if (picked) setProfileDir(picked);
    } catch (err) {
      showToast(t("import.pickFolderFailed", { err: localizeBackendError(String(err)) }), "error");
    }
  };

  const handlePickFile = async () => {
    try {
      const picked = await pickFile(profileDir.trim() || undefined);
      if (picked) setProfileDir(picked);
    } catch (err) {
      showToast(t("import.pickFileFailed", { err: localizeBackendError(String(err)) }), "error");
    }
  };

  const exportCommand = (os: DevicePlatform): string =>
    os === "win"
      ? `$d="$env:APPDATA\\Trae CN"; if(-not (Test-Path "$d\\User\\globalStorage\\storage.json")){Write-Error "storage.json not found"; return}; $w="$env:TEMP\\TraeCN-profile"; $t="$w\\Trae CN"; Remove-Item -Recurse -Force $w -ErrorAction SilentlyContinue; try { New-Item -ItemType Directory -Force "$t\\User\\globalStorage","$t\\aha" | Out-Null; Copy-Item "$d\\User\\globalStorage\\storage.json" "$t\\User\\globalStorage\\" -Force; if(Test-Path "$d\\User\\globalStorage\\state.vscdb"){Copy-Item "$d\\User\\globalStorage\\state.vscdb" "$t\\User\\globalStorage\\" -Force}; if(Test-Path "$d\\aha"){Copy-Item "$d\\aha\\*" "$t\\aha\\" -Recurse -Force}; $o="$env:USERPROFILE\\Desktop\\TraeCN-profile.zip"; if(Test-Path $o){Remove-Item $o}; Compress-Archive -Path "$t\\*" -DestinationPath $o -Force; Write-Host "Exported -> $o" } finally { Remove-Item -Recurse -Force $w -ErrorAction SilentlyContinue }`
      : `D="$HOME/Library/Application Support/Trae CN"; W="$(mktemp -d)"; T="$W/Trae CN"; trap 'rm -rf "$W"' EXIT; [ -f "$D/User/globalStorage/storage.json" ] || { echo "storage.json not found"; exit 1; }; mkdir -p "$T/User/globalStorage" "$T/aha"; cp "$D/User/globalStorage/storage.json" "$T/User/globalStorage/" && ([ -f "$D/User/globalStorage/state.vscdb" ] && cp "$D/User/globalStorage/state.vscdb" "$T/User/globalStorage/" || true) && ([ -d "$D/aha" ] && cp -R "$D/aha/." "$T/aha/" || true) && O="$HOME/Desktop/TraeCN-profile.zip" && rm -f "$O" && ditto -c -k --sequesterRsrc "$T" "$O" && echo "Exported -> $O"`;

  const handleCopyExport = async () => {
    try {
      await navigator.clipboard.writeText(exportCommand(devicePlatform));
      showToast(t("import.exportCommandCopied"), "success");
    } catch {
      showToast(t("import.copyFailed"), "error");
    }
  };

  const isDeviceProfile =
    supportsDeviceProfile && method === "local_import" && profileMode === "device";

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (submitting) return;
    if (method === "token_paste" && !rawInput.trim()) {
      showToast(t("import.invalidToken"), "warning");
      return;
    }
    if (isDeviceProfile) {
      if (!profileDir.trim()) {
        showToast(t("import.selectDeviceSource"), "warning");
        return;
      }
      if (inspecting) {
        showToast(t("import.validatingDevice"), "info");
        return;
      }
      if (inspectError || (inspectResult && !inspectResult.hasStorage)) {
        showToast(
          inspectError || t("import.invalidStorage"),
          "warning"
        );
        return;
      }
      // 与本机同一设备的 profile 仅提示风险（多设备每日签到可能受限），不阻断多账号切号/网关导入
      if (inspectResult?.sameAsLocal === true) {
        showToast(t("import.sameAsLocal"), "warning");
      }
    }
    setSubmitting(true);
    try {
      await importAccount(
        toolId,
        label,
        method,
        method === "token_paste" ? rawInput : undefined,
        targetAccount?.id,
        supportsDeviceProfile && method === "local_import" && profileMode === "device"
          ? profileDir.trim()
          : undefined,
        supportsDeviceProfile && method === "local_import" && profileMode === "device"
          ? devicePlatform
          : undefined
      );
      if (
        supportsDeviceProfile &&
        method === "local_import" &&
        profileMode === "device" &&
        profileDir.trim()
      ) {
        try {
          localStorage.setItem("qwitch.lastDeviceProfileDir", profileDir.trim());
        } catch {
          // ignore storage errors
        }
      }
      setLabel("");
      setRawInput("");
      onClose();
    } catch {
      // 失败时保留弹窗与已粘贴凭据，错误 Toast 已由 context 展示
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Modal
      open={open}
      onClose={onClose}
      labelledBy={titleId}
      disableClose={submitting}
      maxWidthClass="max-w-lg"
    >
      <form onSubmit={handleSubmit} className="flex max-h-[calc(100vh-5rem)] flex-col">
        <div className="flex shrink-0 items-start justify-between gap-3 border-b border-zinc-100 pb-3 dark:border-zinc-800">
          <div>
            <h3 id={titleId} className="text-sm font-semibold text-zinc-900 dark:text-zinc-100">
              {targetAccount
                ? t("import.titleUpdate", { label: targetAccount.label })
                : t("import.titleNew")}
            </h3>
            <p className="mt-0.5 text-xs text-zinc-600 dark:text-zinc-400">
              {targetAccount
                ? t("import.subtitleUpdate")
                : t("import.subtitleNew")}
            </p>
          </div>
          <button
            type="button"
            disabled={submitting}
            onClick={onClose}
            aria-label={t("import.closeAria")}
            className="btn btn-icon btn-ghost shrink-0"
          >
            <X className="h-4 w-4" aria-hidden="true" />
          </button>
        </div>

        <div className="mt-4 min-h-0 flex-1 space-y-4 overflow-y-auto pr-1">
          <div>
            <span className="mb-1.5 block text-xs font-medium text-zinc-700 dark:text-zinc-300">
              {t("import.targetTool")}
            </span>
            <div className="grid grid-cols-2 gap-2 sm:grid-cols-3">
              {visibleTools.map((tool) => {
                const active = toolId === tool.id;
                return (
                  <button
                    key={tool.id}
                    type="button"
                    aria-pressed={active}
                    disabled={Boolean(targetAccount)}
                    onClick={() => {
                      setToolId(tool.id);
                      const nextMethods = getSupportedMethods(tool.id);
                      if (!nextMethods.includes(method)) {
                        setMethod(nextMethods[0] ?? "local_import");
                      }
                    }}
                    className={`flex items-center gap-2.5 rounded-xl border p-2.5 text-left transition ${
                      targetAccount && !active
                        ? "cursor-not-allowed border-zinc-100 bg-zinc-50 text-zinc-400 dark:border-zinc-800/60 dark:bg-zinc-900/40 dark:text-zinc-500"
                        : active
                          ? "border-brand-700 bg-brand-50 text-brand-900 ring-1 ring-brand-700/15 dark:border-brand-300 dark:bg-brand-500/15 dark:text-brand-100 dark:ring-brand-300/15"
                          : "border-zinc-200 text-zinc-700 hover:border-zinc-300 hover:bg-zinc-50 dark:border-zinc-700 dark:text-zinc-200 dark:hover:bg-zinc-800/60"
                    }`}
                  >
                    <ToolBrandIcon toolId={tool.id} size="sm" decorative />
                    <div className="min-w-0">
                      <div className="truncate text-xs font-semibold leading-tight" title={tool.name}>
                        {tool.name}
                      </div>
                      <div
                        className={`truncate text-xs ${
                          active
                            ? "text-brand-800/80 dark:text-brand-200/80"
                            : "text-zinc-500 dark:text-zinc-400"
                        }`}
                      >
                        {tool.shortTagline}
                      </div>
                    </div>
                  </button>
                );
              })}
              {!targetAccount && onOpenPluginSettings && (
                <button
                  type="button"
                  onClick={() => {
                    onClose();
                    onOpenPluginSettings();
                  }}
                  className="flex items-center gap-2.5 rounded-xl border border-dashed border-zinc-300 bg-zinc-50/70 p-2.5 text-left text-zinc-700 transition hover:border-brand-500/70 hover:bg-brand-50/50 hover:text-brand-900 dark:border-zinc-700 dark:bg-zinc-900/40 dark:text-zinc-200 dark:hover:border-brand-400/60 dark:hover:bg-brand-500/10 dark:hover:text-brand-100"
                >
                  <span className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg border border-dashed border-zinc-300 bg-white text-zinc-600 dark:border-zinc-600 dark:bg-zinc-900 dark:text-zinc-300">
                    <Puzzle className="h-4 w-4" aria-hidden="true" />
                  </span>
                  <div className="min-w-0">
                    <div className="truncate text-xs font-semibold leading-tight">
                      {t("import.pluginMgmt")}
                    </div>
                    <div className="truncate text-xs text-zinc-500 dark:text-zinc-400">
                      {t("import.pluginMgmtHint")}
                    </div>
                  </div>
                </button>
              )}
            </div>
          </div>

          <div>
            <span className="mb-1.5 block text-xs font-medium text-zinc-700 dark:text-zinc-300">
              {t("import.methodLabel")}
            </span>
            <div className="grid grid-cols-3 gap-2.5">
              {[
                {
                  id: "local_import" as AuthMethod,
                  label: t("import.methodLocal"),
                  desc: t("import.methodLocalDesc"),
                  icon: HardDriveDownload,
                },
                {
                  id: "webview_oauth" as AuthMethod,
                  label: t("import.methodOauth"),
                  desc: t("import.methodOauthDesc"),
                  icon: Globe,
                },
                {
                  id: "token_paste" as AuthMethod,
                  label: t("import.methodPaste"),
                  desc: t("import.methodPasteDesc"),
                  icon: KeyRound,
                },
              ].map((item) => {
                const supported = supportedMethods.includes(item.id);
                const active = method === item.id;
                const Icon = item.icon;
                return (
                  <button
                    key={item.id}
                    type="button"
                    aria-pressed={active}
                    disabled={!supported}
                    title={!supported ? t("import.methodUnsupportedTitle") : undefined}
                    onClick={() => setMethod(item.id)}
                    className={`flex flex-col items-start gap-1 rounded-xl border p-2.5 text-left transition ${
                      !supported
                        ? "cursor-not-allowed border-zinc-100 bg-zinc-50 text-zinc-400 dark:border-zinc-800/60 dark:bg-zinc-900/40 dark:text-zinc-500"
                        : active
                          ? "border-brand-700 bg-brand-50 text-brand-900 ring-1 ring-brand-700/10 dark:border-brand-300 dark:bg-brand-500/10 dark:text-brand-100 dark:ring-brand-300/10"
                          : "border-zinc-200 text-zinc-700 hover:border-zinc-300 dark:border-zinc-700 dark:text-zinc-200"
                    }`}
                  >
                    <div className="flex items-center gap-1.5 whitespace-nowrap text-xs font-semibold">
                      <Icon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                      <span>{item.label}</span>
                    </div>
                    <span className="text-xs leading-snug text-zinc-500 dark:text-zinc-400">
                      {item.desc}
                    </span>
                  </button>
                );
              })}
            </div>
          </div>

          {method === "local_import" && supportsDeviceProfile && (
            <div className="rounded-xl border border-zinc-200 p-3 dark:border-zinc-700">
              <span className="mb-1.5 block text-xs font-medium text-zinc-700 dark:text-zinc-300">
                {t("import.deviceProfileTitle")}
              </span>
              <div className="grid grid-cols-2 gap-2">
                <button
                  type="button"
                  aria-pressed={profileMode === "default"}
                  onClick={() => setProfileMode("default")}
                  className={`rounded-lg border px-2.5 py-2 text-left text-xs transition ${
                    profileMode === "default"
                      ? "border-brand-700 bg-brand-50 text-brand-900 ring-1 ring-brand-700/10 dark:border-brand-300 dark:bg-brand-500/10 dark:text-brand-100 dark:ring-brand-300/10"
                      : "border-zinc-200 text-zinc-600 hover:border-zinc-300 dark:border-zinc-700 dark:text-zinc-300"
                  }`}
                >
                  {t("import.profileDefault")}
                  <span className="mt-0.5 block text-label-xs text-zinc-500 dark:text-zinc-400">
                    {t("import.profileDefaultDesc")}
                  </span>
                </button>
                <button
                  type="button"
                  aria-pressed={profileMode === "device"}
                  onClick={() => {
                    setProfileMode("device");
                    if (!profileDir.trim()) {
                      try {
                        const last = localStorage.getItem("qwitch.lastDeviceProfileDir");
                        if (last) setProfileDir(last);
                      } catch {
                        // ignore storage errors
                      }
                    }
                  }}
                  className={`rounded-lg border px-2.5 py-2 text-left text-xs transition ${
                    profileMode === "device"
                      ? "border-brand-700 bg-brand-50 text-brand-900 ring-1 ring-brand-700/10 dark:border-brand-300 dark:bg-brand-500/10 dark:text-brand-100 dark:ring-brand-300/10"
                      : "border-zinc-200 text-zinc-600 hover:border-zinc-300 dark:border-zinc-700 dark:text-zinc-300"
                  }`}
                >
                  {t("import.profileDevice")}
                  <span className="mt-0.5 block text-label-xs text-zinc-500 dark:text-zinc-400">
                    {t("import.profileDeviceDesc")}
                  </span>
                </button>
              </div>
              {profileMode === "device" && (
                <div className="mt-2 space-y-3">
                  <div className="rounded-lg bg-zinc-50 p-2.5 dark:bg-zinc-800/40">
                    <div className="mb-1.5 text-xs font-medium text-zinc-700 dark:text-zinc-200">
                      {t("import.step1Title")}
                    </div>
                    <div className="mb-1.5 flex flex-wrap items-center gap-1.5">
                      <span className="text-xs text-zinc-500 dark:text-zinc-400">{t("import.deviceOsLabel")}</span>
                      <div className="inline-flex rounded-lg bg-zinc-200/70 p-0.5 dark:bg-zinc-700/70">
                        {(["mac", "win"] as DevicePlatform[]).map((p) => (
                          <button key={p} type="button" aria-pressed={devicePlatform === p} onClick={() => setDevicePlatform(p)}
                            className={`rounded-md px-2 py-0.5 text-label-xs font-medium transition ${devicePlatform === p ? "bg-white text-zinc-900 shadow-xs dark:bg-zinc-800 dark:text-zinc-100" : "text-zinc-600 dark:text-zinc-300"}`}>
                            {p === "mac" ? "macOS" : "Windows"}
                          </button>
                        ))}
                      </div>
                      <button type="button" onClick={() => void handleCopyExport()}
                        className="btn btn-xs btn-secondary gap-1">
                        <Copy className="h-3 w-3" aria-hidden="true" /> {t("import.copyExportCmd")}
                      </button>
                    </div>
                    <pre className="max-h-24 overflow-auto whitespace-pre-wrap break-all rounded-md border border-zinc-200 bg-white p-2 text-label-xs leading-snug text-zinc-600 dark:border-zinc-700 dark:bg-zinc-900 dark:text-zinc-300">{exportCommand(devicePlatform)}</pre>
                    <p className="mt-1 text-xs leading-snug text-zinc-500 dark:text-zinc-400">
                      {t("import.step1Hint", { shell: devicePlatform === "win" ? "PowerShell" : "Terminal" })}
                    </p>
                  </div>

                  <div>
                    <div className="mb-1.5 text-xs font-medium text-zinc-700 dark:text-zinc-200">
                      {t("import.step2Title")}
                    </div>
                    <input
                      type="text"
                      placeholder={t("import.profilePathPlaceholder")}
                      value={profileDir}
                      onChange={(e) => setProfileDir(e.target.value)}
                      aria-label={t("import.profilePathAria")}
                      className="field-input w-full py-2 font-mono text-label-xs"
                    />
                    <div className="mt-1.5 flex flex-wrap gap-2">
                      <button type="button" onClick={() => void handlePickFile()}
                        className="btn btn-sm btn-brand-soft gap-1.5">
                        <FileArchive className="h-3.5 w-3.5" aria-hidden="true" /> {t("import.pickZip")}
                      </button>
                      <button type="button" onClick={() => void handlePickFolder()}
                        className="btn btn-sm btn-secondary gap-1.5">
                        <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" /> {t("import.pickFolder")}
                      </button>
                    </div>
                    {profileDir.trim() && (
                      <p role="status" aria-live="polite" className="mt-1.5 text-xs leading-snug">
                        {inspecting ? (
                          <span className="text-zinc-500 dark:text-zinc-400">{t("import.inspecting")}</span>
                        ) : inspectError ? (
                          <span className="text-rose-600 dark:text-rose-400">{inspectError}</span>
                        ) : inspectResult ? (
                          !inspectResult.hasStorage ? (
                            <span className="text-rose-600 dark:text-rose-400">{t("import.invalidBundle")}</span>
                          ) : inspectResult.sameAsLocal ? (
                            <span className="inline-flex items-center gap-1 text-amber-600 dark:text-amber-400">
                              <AlertTriangle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                              {t("import.sameAsLocal")}
                            </span>
                          ) : (
                            <span className="inline-flex items-center gap-1 text-brand-700 dark:text-brand-300">
                              <CheckCircle2 className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                              {t("import.bundleReady", {
                                device: inspectResult.deviceIdMasked ?? t("import.unknownDevice"),
                              })}
                            </span>
                          )
                        ) : (
                          <span className="text-zinc-400">&nbsp;</span>
                        )}
                      </p>
                    )}
                  </div>
                </div>
              )}
            </div>
          )}

          <div>
            <label
              htmlFor="qwitch-import-label"
              className="mb-1 block text-xs font-medium text-zinc-700 dark:text-zinc-300"
            >
              {t("import.aliasLabel")}
            </label>
            <input
              id="qwitch-import-label"
              type="text"
              placeholder={
                targetAccount
                  ? t("import.aliasKeepPlaceholder", { label: targetAccount.label })
                  : t("import.aliasAutoPlaceholder")
              }
              value={label}
              onChange={(e) => setLabel(e.target.value)}
              className="w-full rounded-lg border border-zinc-200 bg-white px-3 py-2 text-xs text-zinc-900 focus:border-zinc-400 dark:border-zinc-700 dark:bg-zinc-800 dark:text-zinc-100"
            />
          </div>

          {method === "token_paste" && (
            <div>
              <label
                htmlFor="qwitch-import-raw"
                className="mb-1 block text-xs font-medium text-zinc-700 dark:text-zinc-300"
              >
                {t("import.credLabel")}
              </label>
              <textarea
                id="qwitch-import-raw"
                rows={4}
                spellCheck={false}
                autoComplete="off"
                autoCorrect="off"
                autoCapitalize="off"
                placeholder={t("import.credPlaceholder")}
                value={rawInput}
                onChange={(e) => setRawInput(e.target.value)}
                className="w-full rounded-lg border border-zinc-200 bg-white px-3 py-2 font-mono text-xs text-zinc-900 focus:border-zinc-400 dark:border-zinc-700 dark:bg-zinc-800 dark:text-zinc-100"
              />
            </div>
          )}

          <div className="rounded-xl bg-zinc-50 p-3 text-xs leading-relaxed text-zinc-600 dark:bg-zinc-800/60 dark:text-zinc-300">
            {method === "local_import"
              ? toolId === "qoder_cn"
                ? t("import.hintLocalQoder")
                : toolId === "doubaowork"
                  ? t("import.hintLocalDoubao")
                  : t("import.hintLocalGeneric")
              : method === "webview_oauth"
                ? t("import.hintOauth")
                : toolId === "workbuddy" || toolId === "workbuddy_ai"
                  ? t("import.hintPasteWorkbuddy")
                  : toolId === "doubaowork"
                    ? t("import.hintPasteDoubao")
                    : t("import.hintPasteGeneric")}
          </div>
        </div>

        <div className="mt-4 flex shrink-0 justify-end gap-2 border-t border-zinc-100 pt-3 dark:border-zinc-800">
          <button
            type="button"
            disabled={submitting}
            onClick={onClose}
            className="btn btn-md btn-secondary shrink-0 whitespace-nowrap"
          >
            {t("common.cancel")}
          </button>
          <button
            type="submit"
            disabled={
              submitting ||
              noAvailableTools ||
              (isDeviceProfile &&
                (inspecting ||
                  Boolean(inspectError) ||
                  Boolean(inspectResult && !inspectResult.hasStorage)))
            }
            className="btn btn-md btn-primary shrink-0 gap-1.5 whitespace-nowrap"
          >
            {submitting && <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" aria-hidden="true" />}
            {method === "webview_oauth"
              ? t("import.submitOauth")
              : targetAccount
                ? t("import.submitUpdate")
                : t("import.submitImport")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
