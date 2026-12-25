import type { WireProtocolKind } from "./pool";
import type { AuthMethod } from "./qwitch";

export type PluginKind = "egress" | "ingress" | "hybrid";
export type PluginTransport = "builtin" | "declarative" | "subprocess";
export type PluginSource = "builtin" | "external";
export type PluginCapability = "client_switch" | "daily_claim";
export type TokenSwitchPolicy = "never" | "always" | "requires_session_snapshot";

/** 插件品牌信息：图标与品牌色由后端单一真相源下发，内置文案仍走 i18n。 */
export interface PluginBrand {
  shortTagline: string;
  tagline?: string;
  icon?: string;
  accentColor?: string;
}

export interface EgressAccountCapabilities {
  supportsQuotaQuery: boolean;
  supportsDailyClaim: boolean;
  supportsClientSwitch: boolean;
  claimRequiresClientSwitch: boolean;
  supportsMultiInstance: boolean;
  concurrentWithDesktopClient: boolean;
  tokenSwitch: TokenSwitchPolicy;
  localSnapshotTokenFiles: string[];
}

export interface EgressProfile {
  wireProtocols: WireProtocolKind[];
  authMethods: AuthMethod[];
  accountCapabilities: EgressAccountCapabilities;
  provides: Record<string, boolean>;
  constraints: Record<string, unknown>;
  declarativeHttp?: Record<string, unknown>;
  defaultModels: string[];
}

export interface IngressProfile {
  wireProtocols: WireProtocolKind[];
  requires: Record<string, boolean>;
  optional: Record<string, boolean>;
  quirks: Record<string, unknown>;
  declarativeWiring?: Record<string, unknown>;
}

export interface PluginItemDto {
  id: string;
  name: string;
  version: string;
  /** 兼容字段：Egress 取出口位次，Ingress-only 取入口位次。 */
  order: number;
  kind: PluginKind;
  transport: PluginTransport;
  source: PluginSource;
  enabled: boolean;
  /** 是否已加入用户插件集合；false 时只在“可添加”区展示。 */
  added: boolean;
  /** 出口方向的用户排序位次；非 Egress 插件为空。 */
  egressOrder?: number;
  /** 入口方向的用户排序位次；非 Ingress 插件为空。 */
  ingressOrder?: number;
  pinnedHash?: string;
  overridesBuiltin: boolean;
  shortTagline: string;
  brand: PluginBrand;
  accountCapabilities?: EgressAccountCapabilities;
  egressProfile?: EgressProfile;
  ingressProfile?: IngressProfile;
  /** 支持的思考档位；空数组表示不得显示思考强度控件。 */
  reasoningEfforts: string[];
  minQwitchVersion?: string;
  wireProtocols: WireProtocolKind[];
  providesTools?: boolean;
  requiresTools?: boolean;
  permissions: PluginCapability[];
  /** 安装时发现的清单告警（如未知字段）；仅安装命令返回。 */
  warnings?: string[];
}

export type CompatibilityLevel = "compatible" | "degraded" | "incompatible";
export type TransportMode =
  | "passthrough"
  | "incremental_translate"
  | "buffered_translate"
  | "unsupported";
export type ProbeStatus = "unverified" | "verified" | "probe_failed";
export type IssueSeverity = "blocker" | "warning" | "auto_shaped";

export interface CompatibilityIssue {
  severity: IssueSeverity;
  code: string;
  title: string;
  detail: string;
  suggestion?: string;
  /** 语言无关的渲染参数（如协议 slug），供词典插值；缺省表示该 code 不需要参数。 */
  params?: Record<string, string>;
}

export interface CompatibilityReport {
  level: CompatibilityLevel;
  selectedIngressProtocol?: WireProtocolKind;
  selectedEgressProtocol?: WireProtocolKind;
  transportMode: TransportMode;
  autoShapers: string[];
  issues: CompatibilityIssue[];
  probeStatus: ProbeStatus;
}

export interface StoredCapabilityProbe {
  egressPluginId: string;
  modelId: string;
  probeJson: string;
  verifiedAt: string;
  errorSummary?: string;
}
