import { useRef, useState } from "react";
import { pendingSourceSave, validSourceKey } from "@/api/connections/sourceIntake";
import { Dialog } from "@/components/Dialog";
import { Clock3 } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { ConnectionRouteField, useRouteProxies } from "../connections/ConnectionRouteField";
import { ApiSourceKeyField } from "./ApiSourceKeyField";
import { SourceEditor } from "./SourceEditor";
import { ResourceAddButton } from "../connections/ResourceAddButton";
import type { OwnerSourceConfiguration } from "./sourcePresentation";
import { useSourceSave } from "./useSourceSave";

export function ApiSourceIntake({ csrf, onSaved }: { csrf: string; onSaved: () => void }) {
  const { t } = useLocale();
  const [open, setOpen] = useState(false);
  const checking = !!pendingSourceSave();
  return <>
    <ResourceAddButton variant="primary" label={t(checking ? "sourceIntake.check" : "connections.addSource")} onClick={() => setOpen(true)}
      icon={checking ? <Clock3 aria-hidden="true" /> : undefined} />
    {open && <ApiSourceIntakeDialog csrf={csrf} onSaved={onSaved} onClose={() => setOpen(false)} />}
  </>;
}

export function ApiSourceIntakeDialog({ csrf, onSaved, onClose }: {
  csrf: string; onSaved: () => void; onClose: () => void;
}) {
  const { t } = useLocale();
  const key = useRef<HTMLInputElement>(null);
  const proxy = useRef<HTMLInputElement>(null);
  const [route, setRoute] = useState("direct");
  const [keyReady, setKeyReady] = useState(false);
  const [proxyReady, setProxyReady] = useState(false);
  const { operation, status, busy, inFlight, save, resolve } = useSourceSave({
    csrf, onSaved: () => { resetCredentials(); onSaved(); onClose(); },
    onCancelled: onClose, onUnconfirmed: resetCredentials,
  });
  const { proxies: available, feedback } = useRouteProxies(!operation);
  const savedRoute = available.find(item => item.id === route);
  const ready = keyReady && (route === "direct" || (route === "proxy" ? proxyReady : !!savedRoute));

  function clearKey() {
    if (key.current) key.current.value = "";
    setKeyReady(false);
  }

  function resetCredentials() {
    clearKey();
    if (proxy.current) proxy.current.value = "";
    setProxyReady(false); setRoute("direct");
  }

  function close() { if (!inFlight()) onClose(); }

  function submit(draft: OwnerSourceConfiguration) {
    if (!ready || !key.current) return;
    void save({
      label: draft.name.trim(), endpoint: draft.baseUrl, key: key.current.value,
      proxy: savedRoute ? `saved:${savedRoute.id}` : route === "proxy" ? proxy.current?.value.trim() : undefined,
    });
  }

  return operation
      ? <Dialog className="owner-source-dialog" title={t("sourceIntake.check")} onClose={close} dismissible={!busy}>
        {status && <p className="form-note" role="status">{t(status)}</p>}
        <div className="button-row owner-source-form-actions">
          <button type="button" className="button" onClick={() => void resolve(true)} disabled={busy}>
            {t("sourceIntake.cancelSave")}
          </button>
          <button type="button" className="button primary-button" data-initial-focus="true" onClick={() => void resolve()} disabled={busy}>
            {t("copy.checkResult")}
          </button>
        </div>
      </Dialog>
      : <SourceEditor onSave={submit} onClose={close} intake={{
        ready, busy, onProviderChange: clearKey,
        feedback: status && <p className="form-note source-form-error" role="alert">{t(status)}</p>,
        keyField: keyPage => <ApiSourceKeyField key={`key:${keyPage ?? "custom"}`} input={key} disabled={busy} keyPage={keyPage}
          onChange={value => setKeyReady(validSourceKey(value))} />,
        routeFields: <>
          <ConnectionRouteField value={route} proxies={available} disabled={busy} onChange={value => {
            if (value === route) return;
            setRoute(value); setProxyReady(false);
          }} />
          {feedback}
          {route === "proxy" && <label>{t("sourceIntake.proxyUrl")}<input ref={proxy} type="password" maxLength={2048} autoComplete="new-password" disabled={busy}
            onChange={event => setProxyReady(!!event.currentTarget.value.trim())} /></label>}
        </>,
      }} />;
}
