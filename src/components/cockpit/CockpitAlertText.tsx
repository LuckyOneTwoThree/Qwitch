import { useI18n } from "../../i18n";
import { localizeBackendError } from "../../i18n/backendErrors";
import type { CockpitAlertDto } from "../../types/qwitch";

export function cockpitAlertText(
  alert: CockpitAlertDto,
  t: ReturnType<typeof useI18n>["t"]
): string {
  const bucketPart = alert.bucketLabel ? ` [${localizeBackendError(alert.bucketLabel)}]` : "";
  if (alert.kind === "recovery") {
    return alert.recoveryReason === "window_elapsed"
      ? t("cockpit.banner.alertRecoveryWindow", {
          account: alert.previousAccountLabel || alert.accountLabel,
          model: alert.modelId ?? "",
        })
      : t("cockpit.banner.alertRecovery", {
          account: alert.previousAccountLabel || alert.accountLabel,
          model: alert.modelId ?? "",
        });
  }
  if (alert.kind === "upstream_error") {
    return t("cockpit.banner.alertUpstreamError", { account: alert.accountLabel });
  }
  return t("cockpit.banner.alertLowQuota", {
    account: alert.accountLabel,
    bucket: bucketPart,
    quota: localizeBackendError(alert.quotaText),
  });
}

export function CockpitAlertText({ alert }: { alert: CockpitAlertDto }) {
  const { t } = useI18n();
  return <>{cockpitAlertText(alert, t)}</>;
}
