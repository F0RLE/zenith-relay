import { useEffect, useId, useRef, useState } from "react";
import { ProxyRouteChoice } from "@shared/proxies/ProxyRouteChoice";
import { observeControl } from "@/api/control";
import { canUseCredentials } from "@/api/desktopAuthorization";
import type { LocalAccount, LocalAccountCommand } from "@/api/accounts/localAccounts";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { readSavedProxies, type SavedProxy } from "@/api/connections/savedProxies";
import { Dialog } from "@/components/Dialog";
import { Database, Globe, Plus, Sparkles } from "@/components/Icons";
import { OptionMenu } from "@/components/OptionMenu";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import type { useLocalAccountInventory } from "./useLocalAccountInventory";
import "./local-account-proxy.css";

type Route = "direct" | "automatic" | "stored" | "custom";

export function LocalAccountProxy({ account, local, close }: {
  account: LocalAccount; local: ReturnType<typeof useLocalAccountInventory>; close: () => void;
}) {
  const { t, locale } = useLocale();
  const storageEnabled = local.inventory?.savedProxyRoutes === true;
  const custom = canUseCredentials();
  const formId = useId();
  const [choice, setChoice] = useState<Route>(account.proxy_id && storageEnabled ? "stored" : account.proxy_endpoint ? "custom" : "direct");
  const [selected, setSelected] = useState(account.proxy_id);
  const [entries, setEntries] = useState<SavedProxy[]>();
  const [loadFailed, setLoadFailed] = useState(false);
  const [retry, setRetry] = useState(0);
  const [hasValue, setHasValue] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const busy = local.changing;
  const proxyId = selected ?? entries?.[0]?.id;
  const stored = entries?.find(entry => entry.id === proxyId);
  const storedValid = !!stored && !loadFailed;
  const storedOptions = entries?.map(entry => ({
    value: entry.id, label: entry.label || entry.endpoint, ...(entry.label && { detail: entry.endpoint }),
  })) ?? [];
  if (proxyId && !stored) {
    storedOptions.unshift({
      value: proxyId, label: (proxyId === account.proxy_id && account.proxy_endpoint) || t("common.unknown"),
    });
  }
  const canAuto = !!(entries?.length || account.proxy_endpoint);
  const blocked = busy || local.unavailable;
  const valid = choice === "direct" ? !!account.proxy_endpoint : choice === "automatic" ? canAuto
    : choice === "stored" ? storedValid : custom && hasValue;

  useEffect(() => {
    if (!storageEnabled) return;
    return observeControl(readSavedProxies, data => {
      setEntries(data);
      setLoadFailed(false);
    }, error => {
      if (!redirectOnOwnerUnauthorized(error)) setLoadFailed(true);
    });
  }, [storageEnabled, retry]);

  const cancel = () => { local.clearWriteFailure(); close(); };
  function save() {
    if (!valid || blocked) return;
    let command: LocalAccountCommand;
    switch (choice) {
      case "automatic": command = { action: "automatic_proxy" }; break;
      case "stored":
        if (!proxyId) return;
        command = { action: "stored_proxy", proxy_id: proxyId };
        break;
      case "direct": command = { action: "proxy", url: null }; break;
      case "custom":
        if (!input.current?.value.trim()) return;
        command = { action: "proxy", url: input.current.value.trim() };
        break;
    }
    void local.configure(account, command).then(saved => { if (saved) close(); });
  }
  function choose(route: Route) {
    setChoice(route);
    setHasValue(false);
    local.clearWriteFailure();
  }
  return <Dialog title={t("localAccounts.proxyTitle")} subtitle={account.label} className="local-account-proxy-dialog"
    dismissible={!busy} onClose={cancel} footer={<>
      <button className="button secondary-button" type="button" disabled={busy} onClick={cancel}>{t("common.cancel")}</button>
      <button className="button primary-button" type="submit" form={formId} disabled={!valid || blocked}>{t("common.save")}</button>
    </>}>
    <form id={formId} aria-busy={busy} onSubmit={event => { event.preventDefault(); save(); }}>
      <fieldset className="proxy-route-choices" disabled={blocked}>
        <legend className="sr-only">{t("sourceIntake.route")}</legend>
        <ProxyRouteChoice name={formId} checked={choice === "direct"} initialFocus disabled={blocked} icon={<Globe />}
          label={t("localAccounts.proxyDirect")} onChange={() => choose("direct")} />
        {storageEnabled && <>
          <ProxyRouteChoice name={formId} checked={choice === "automatic"} disabled={!canAuto} icon={<Sparkles />}
            label={t("localAccounts.proxyAutomatic")} hint={entries && t("localAccounts.proxySavedCount", { count: entries.length.toLocaleString(locale) })}
            onChange={() => choose("automatic")} />
          <ProxyRouteChoice name={formId} checked={choice === "stored"} initialFocus disabled={blocked || !entries?.length} icon={<Database />}
            label={t("localAccounts.proxyStored")} onChange={() => choose("stored")} />
        </>}
        {custom && <ProxyRouteChoice name={formId} checked={choice === "custom"} initialFocus disabled={blocked} icon={<Plus />}
          label={t("localAccounts.proxyCustom")} onChange={() => choose("custom")} />}
      </fieldset>
      {choice === "stored" && proxyId && <div className="local-account-proxy-field">
        <OptionMenu label={t("localAccounts.proxyStored")} value={proxyId} onChange={id => { setSelected(id); local.clearWriteFailure(); }}
          options={storedOptions} disabled={blocked || loadFailed || !entries?.length} />
      </div>}
      {choice === "stored" && entries && !storedValid && !loadFailed && <p className="form-note" role="status">{t("localAccounts.proxyUnavailable")}</p>}
      {custom && choice === "custom" && <label className="local-account-proxy-field">
        <span className="sr-only">{t("sourceIntake.proxyUrl")}</span>
        <input ref={input} type="password" autoComplete="new-password" spellCheck={false} maxLength={2048}
          placeholder={account.proxy_endpoint ?? t("localAccounts.proxyAddressPlaceholder")} disabled={blocked}
          onChange={event => { setHasValue(!!event.currentTarget.value.trim()); local.clearWriteFailure(); }} />
      </label>}
      {storageEnabled && !entries && !loadFailed && <WorkspacePending as="p" className="form-note" />}
      {loadFailed && <FailureNotice message={t("localAccounts.proxyLoadFailed")}>
        <button className="button secondary-button" type="button" disabled={busy}
          onClick={() => { setLoadFailed(false); setRetry(value => value + 1); }}>{t("common.retry")}</button>
      </FailureNotice>}
      {local.writeFailed && <FailureNotice message={t(local.writeFailed)} />}
    </form>
  </Dialog>;
}
