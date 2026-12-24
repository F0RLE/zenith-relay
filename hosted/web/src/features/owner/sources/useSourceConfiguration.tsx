import { useEffect, useId, useState } from "react";
import { ApiProviderIdentity } from "@shared/sources/ApiProviderSetup";
import type { SavedSource } from "@/api/connections/connections";
import { ControlError, readControlOnce } from "@/api/control";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { readFailure } from "@/features/changeFailure";
import { qualifiedSourceEndpoint, readSourceConfiguration, validSourceKey, type SourceConfiguration } from "@/api/connections/sourceIntake";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { ApiSourceKeyField } from "./ApiSourceKeyField";
import { ConnectionRouteField, useRouteProxies } from "../connections/ConnectionRouteField";
import { useSourceSave } from "./useSourceSave";

type Draft = { name: string; endpoint: string; route: string };

export function useSourceConfiguration({ source, csrf, enabled, blocked, saved }: {
  source: SavedSource; csrf: string; enabled: boolean; blocked: boolean; saved: () => void;
}) {
  const { t } = useLocale();
  const id = source.id;
  const form = useId();
  const hint = useId();
  const [configuration, setConfiguration] = useState<SourceConfiguration | null>();
  const [draft, setDraft] = useState<Draft>();
  const [key, setKey] = useState("");
  const [proxy, setProxy] = useState("");
  const [reload, setReload] = useState(0);
  const [touched, setTouched] = useState(false);
  const { operation, issue, status, setIssue, busy, save, resolve } = useSourceSave({
    csrf, source: id, onSaved: saved, onSending: () => { setKey(""); setProxy(""); },
  });

  useEffect(() => {
    if (!enabled || operation) return;
    return readControlOnce(signal => readSourceConfiguration(id, signal), settings => {
      setConfiguration(settings);
      setDraft({ name: settings.label, endpoint: settings.endpoint, route: "keep" });
    }, error => {
      if (redirectOnOwnerUnauthorized(error)) return;
      if (error instanceof ControlError && error.status === 404) setConfiguration(null);
      else setIssue(readFailure(error));
    });
  }, [id, enabled, reload, setIssue, operation]);
  const { proxies, feedback } = useRouteProxies(enabled && !!configuration?.routeEditable && !operation);

  const endpoint = qualifiedSourceEndpoint(draft?.endpoint ?? "");
  const label = draft?.name.trim() ?? "";
  const routeEditable = configuration?.routeEditable && !source.serving?.in_pool && !source.serving?.draining;
  const replacing = !!key;
  const routeChanged = !!draft && (endpoint !== configuration?.endpoint || draft.route !== "keep");
  const selectedProxy = proxies.find(item => item.id === draft?.route);
  const validRoute = draft && (draft.route === "keep" || draft.route === "direct"
    || (draft.route === "proxy" ? !!proxy.trim() : !!selectedProxy));
  const changed = !!configuration && (label !== configuration.label || routeChanged || replacing);
  const canSave = enabled && !blocked && !busy && !operation && issue !== "source.configurationChanged"
    && changed && !!endpoint && !!label && !/\p{Cc}/u.test(label) && !!validRoute
    && (!replacing || !!routeEditable && validSourceKey(key)) && (!routeChanged || replacing);
  const locked = blocked || busy || !!operation;
  const reset = () => {
    setConfiguration(undefined); setDraft(undefined); setTouched(false); setIssue(undefined);
    setKey(""); setProxy(""); setReload(n => n + 1);
  };

  function submit() {
    if (!canSave || !endpoint || !configuration || !draft) return;
    const route = draft.route === "keep" || draft.route === "direct" ? draft.route : "proxy";
    const proxyInput = route === "proxy" ? selectedProxy ? `saved:${selectedProxy.id}` : proxy.trim() : undefined;
    void save({ label, endpoint, key, proxy: proxyInput, edit: { source: id, expected_revision: configuration.revision, route } });
  }

  const invalid = touched && !endpoint;
  const content = <>
    {enabled && configuration && draft ? <form id={form} className="owner-source-form" onSubmit={event => {
      event.preventDefault(); submit();
    }}>
      <div className="owner-source-fields">
        <ApiProviderIdentity name={{ label: t("common.name"), value: draft.name, maxLength: 80, disabled: locked,
          onChange: event => setDraft({ ...draft, name: event.currentTarget.value }) }}
          endpoint={{ label: t("source.endpoint"), value: draft.endpoint, maxLength: 256, disabled: locked,
            readOnly: !routeEditable, "aria-invalid": invalid || undefined, "aria-describedby": invalid ? hint : undefined,
            onBlur: () => setTouched(true), onChange: event => setDraft({ ...draft, endpoint: event.currentTarget.value }) }}
          feedback={invalid && <p id={hint} className="source-form-error" role="alert">{t("sourceIntake.endpoint")}</p>} />
        <ApiSourceKeyField edit value={key} disabled={locked || !routeEditable} hint={t("source.keepKey")} onChange={setKey} />
        <ConnectionRouteField value={draft.route} current={configuration} proxies={proxies} disabled={locked || !routeEditable}
          onChange={value => { setProxy(""); setDraft({ ...draft, route: value }); }} />
        {feedback}
        {draft.route === "proxy" && <label><span>{t("sourceIntake.proxyUrl")}</span>
          <input type="password" value={proxy} maxLength={2048} autoComplete="new-password" disabled={locked || !routeEditable}
            onChange={event => setProxy(event.currentTarget.value)} /></label>}
      </div>
      {!routeEditable ? <small className="source-sheet-note">{t("source.routeLocked")}</small>
        : routeChanged && !replacing && <small className="source-sheet-note">{t("source.routeNeedsKey")}</small>}
    </form> : enabled && configuration === undefined && !status ? <WorkspacePending />
      : (!enabled || configuration === null) && <dl className="owner-source-details">
        {source.endpoint && <div><dt>{t("source.endpoint")}</dt><dd>{source.endpoint}</dd></div>}
        <div><dt>{t("sourceIntake.route")}</dt>
          <dd>{t(source.proxy_bound ? "connections.proxyAssigned" : "sourceIntake.direct")}</dd></div>
      </dl>}
    {status && <div className="source-editor-feedback">
      <small role="status">{t(status)}</small>
      <div className="button-row">
        {operation ? <>
          <button type="button" className="relay-button" disabled={busy} onClick={() => void resolve(true)}>{t("sourceIntake.cancelSave")}</button>
          <button type="button" className="relay-button primary" disabled={busy} onClick={() => void resolve()}>{t("copy.checkResult")}</button>
        </> : (issue === "source.configurationChanged" || !configuration) &&
          <button type="button" className="relay-button" disabled={busy} onClick={reset}>{t("source.reload")}</button>}
      </div>
    </div>}
  </>;
  return { content, form, busy, canSave, editing: enabled && !!configuration && !operation };
}
