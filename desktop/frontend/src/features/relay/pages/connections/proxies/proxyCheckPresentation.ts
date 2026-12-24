import type { TFunction } from "i18next";
import { CircleAlert, CircleCheck, Globe, Loader } from "@shared/ui/Icons";
import type { ProxyCheckResult } from "@/features/relay/api/types";
import { formatShortDateTime } from "@/features/relay/dateFormatting";
import { proxyCountryName } from "./proxyStorageModel";

const proxyCheckStates = {
  pending: { label: "proxies.checking", tone: "info", Icon: Loader },
  success: { label: "proxies.checkSuccess", tone: "ready", Icon: CircleCheck },
  failed: { label: "proxies.checkFailed", tone: "error", Icon: CircleAlert },
  unknown: { label: "proxies.notChecked", tone: "disabled", Icon: Globe },
} as const;

export function proxyCheckPresentation(check: ProxyCheckResult | undefined, pending: boolean, language: string, t: TFunction) {
  const success = Boolean(check?.ip && !check.errorCode);
  const state = pending ? "pending" : success ? "success" : check ? "failed" : "unknown";
  const { label, tone, Icon } = proxyCheckStates[state];
  const country = check?.countryCode ? proxyCountryName(check.countryCode, language) : null;
  const location = [...new Set([country, check?.city ?? check?.region].filter(Boolean))].join(" · ");
  const checkedAt = check ? t("proxies.checkedAt", { time: formatShortDateTime(check.checkedAtMs, language) }) : null;
  const error = check?.errorCode && t(`proxies.checkErrors.${check.errorCode}`, { defaultValue: t("proxies.checkFailed") });
  const locationError = check?.locationErrorCode && t(`proxies.locationErrors.${check.locationErrorCode}`, { defaultValue: t("proxies.geoUnknown") });
  const networkDetails = [
    check?.ipv4 ? `IPv4: ${check.ipv4}` : check?.ip !== check?.ipv6 && check?.ip,
    check?.ipv6 ? `IPv6: ${check.ipv6}` : null,
    check?.timezone, locationError,
  ];
  return { state, success, label: t(label), tone, Icon, location, checkedAt, error, locationError, networkDetails };
}
