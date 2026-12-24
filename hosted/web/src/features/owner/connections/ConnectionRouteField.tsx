import { useEffect, useState } from "react";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { readSavedProxies, type SavedProxy } from "@/api/connections/savedProxies";
import { readControlOnce } from "@/api/control";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { Globe, Network, Pencil } from "@/components/Icons";
import { OptionMenu } from "@/components/OptionMenu";
import { useLocale } from "@/i18n/LocaleProvider";
import "../sources/owner-source-editor.css";

type RouteProxy = Pick<SavedProxy, "id" | "label" | "endpoint">;

export function useRouteProxies(enabled: boolean) {
  const { t } = useLocale();
  const [proxies, setProxies] = useState<SavedProxy[]>([]);
  const [failed, setFailed] = useState(false);
  const [reload, setReload] = useState(0);
  useEffect(() => {
    setFailed(false);
    if (!enabled) { setProxies([]); return; }
    return readControlOnce(readSavedProxies, setProxies, error => {
      if (!redirectOnOwnerUnauthorized(error)) setFailed(true);
    });
  }, [enabled, reload]);
  return { proxies, feedback: failed && <FailureNotice message={t("source.proxiesFailed")}>
    <button className="relay-button" type="button" onClick={() => setReload(n => n + 1)}>{t("common.retry")}</button>
  </FailureNotice> };
}

export function ConnectionRouteField({ value, onChange, disabled, proxies = [], current }: {
  value: string; onChange: (value: string) => void; disabled: boolean; proxies?: readonly RouteProxy[];
  current?: { proxied: boolean; proxyId: string | null };
}) {
  const { t } = useLocale();
  const label = t("sourceIntake.route");
  const selected = proxies.find(proxy => proxy.id === (value === "keep" ? current?.proxyId : value));
  const saved = current?.proxyId ? proxies.find(proxy => proxy.id === current.proxyId) : undefined;
  const direct = { value: "direct", label: t("sourceIntake.direct"), icon: <Globe aria-hidden /> };
  return <div className="owner-source-protocol-field">
    <span>{label}</span>
    <OptionMenu label={label} value={value} onChange={onChange} disabled={disabled}
      triggerClassName="owner-route-trigger" listClassName="owner-route-options"
      {...(selected && { tooltip: selected.endpoint })}
      options={[
        ...(current ? [{ value: "keep", label: current.proxied
          ? saved?.label || saved?.endpoint || t("connections.proxyAssigned") : direct.label,
          icon: current.proxied ? <Network aria-hidden /> : direct.icon }] : []),
        ...(!current || current.proxied ? [direct] : []),
        { value: "proxy", label: t("sourceIntake.manualProxy"), icon: <Pencil aria-hidden="true" /> },
        ...proxies.filter(proxy => proxy.id !== current?.proxyId).map(proxy => ({
          value: proxy.id, label: proxy.label || proxy.endpoint, icon: <Network aria-hidden="true" />,
          ...(proxy.label && proxy.label !== proxy.endpoint && { detail: proxy.endpoint }),
        })),
      ]} />
  </div>;
}
