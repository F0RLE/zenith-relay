import { useId, useMemo, useRef, useState, useSyncExternalStore, type FormEvent } from "react";
import { Cpu, Globe, Link, Wallet } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { FailureDetails, FailureNotice } from "@shared/ui/FailureNotice";
import { applyGroupProtocolEdits } from "@shared/sources/sourceProtocolBindings";
import { observeSourceSheetLayout, sourceSheetOrientation } from "@shared/sources/sourceSheetLayout";
import { relayCommands } from "@/features/relay/api/commands";
import type { ConnectionProbeObservation, SourceConnectionDiagnostics, SourceSummary, SourceWireApi } from "@/features/relay/api/types";
import { ApiProviderForm, apiProviderReady, apiProviderSourceInput, defaultApiProviderValue } from "./ApiProviderForm";
import { SecretField, Button, Dialog, IconButton, OptionMenu, Tabs } from "../Ui";
import { ErrorDetailsDialog } from "../ui/ErrorDetailsDialog";
import { SourcePriceEditor } from "./SourcePriceEditor";
import { parseSourcePriceDrafts, sourcePriceDrafts, type SourcePriceDrafts } from "./sourcePriceEditorModel";
import { updatePoolMembership } from "@/features/relay/poolMembership";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import type { FeedbackError } from "@/features/relay/state/feedback";
import { selectApiProvider } from "./apiProviderModel";
import { useProxyPool } from "@/features/relay/hooks/useProxyPool";
import { ProxyPoolReadNotice, ProxyPoolRetryButton } from "../ProxyPoolReadNotice";
import { sourceErrorDetails } from "./sourceError";
import { SourceGenerationSettings } from "./SourceGenerationSettings";
import "./source-sheet.css";

type SourceEditTab = "main" | "generation" | "prices";

function ConnectionResult({ http, websocket }: SourceConnectionDiagnostics) {
  const { t } = useTranslation();
  const checks: [string, ConnectionProbeObservation][] = [["HTTP", http]];
  if (websocket) checks.push(["WebSocket", websocket]);
  const reports = checks.map(([name, probe]) => {
    const failure = sourceErrorDetails(probe.status === "responded" ? probe.httpStatus ?? "unknown"
      : probe.status === "timeout" ? "timeout" : "connect", t);
    const summary = failure?.summary ?? t(probe === http ? "sources.responded"
      : probe.websocketUpgraded ? "sources.connected" : "sources.noUpgrade");
    return <div key={name}><strong>{name}</strong>: {summary}</div>;
  });
  const details = <FailureDetails label={t("feedback.technical")} fields={checks.map(([name, probe]) => [
    name, <>{probe.httpStatus && <span>HTTP {probe.httpStatus} </span>}{t("usage.durationMilliseconds", { value: probe.elapsedMs })}</>,
  ])} />;
  const failed = checks.some(([, probe]) => probe.status !== "responded" || (probe.httpStatus ?? 500) >= 400
    || (probe === websocket && !probe.websocketUpgraded));
  return <div className="source-sheet-result">{failed ? <FailureNotice message={reports} details={details} />
    : <><div role="status">{reports}</div>{details}</>}</div>;
}

function SourceProxyField({ proxyId, onChange }: { proxyId: string | null; onChange: (proxyId: string | null) => void }) {
  const { t } = useTranslation();
  const { pool, failed, load } = useProxyPool();
  const entries = pool?.entries ?? [];
  const available = pool && (entries.length > 0 || proxyId !== null);
  if (!available && !failed && proxyId === null) return null;
  return (
    <div className="relay-field source-proxy-field">
      <span>{t("sources.proxy")}</span>
      {available ? <OptionMenu
        className="field-option-menu"
        label={t("sources.proxy")}
        hint={t("sources.proxyHint")}
        value={proxyId ?? ""}
        align="start"
        options={[
          { value: "", label: t("sources.proxyNone") },
          ...(proxyId != null && !entries.some((entry) => entry.id === proxyId) ? [{ value: proxyId, label: t("sources.proxyMissing") }] : []),
          ...entries.map((entry) => ({ value: entry.id, label: entry.endpoint })),
        ]}
        onChange={(value) => onChange(value || null)}
      /> : <div className="source-proxy-read-state">
        <ProxyPoolReadNotice failed={failed} />
        {failed ? <ProxyPoolRetryButton load={load} variant="secondary" /> : null}
      </div>}
    </div>
  );
}

export function SourceDialog({ source: initialSource, onClose, addToPool = false }: { source: SourceSummary | null; onClose: () => void; addToPool?: boolean }) {
  const { t } = useTranslation();
  const { mode: relayMode, runtime, perform, busy } = useRelayState();
  const [savedSource, setSavedSource] = useState(initialSource);
  const createdSourceId = useRef<string | null>(null);
  const source = runtime?.sources.find((sourceOption) => sourceOption.id === savedSource?.id) ?? savedSource;
  const [provider, setProvider] = useState(() => selectApiProvider(defaultApiProviderValue(), "custom"));
  const [name, setName] = useState(source?.name ?? "");
  const [baseUrl, setBaseUrl] = useState(source?.baseUrl ?? "");
  const [apiKey, setApiKey] = useState("");
  const [proxyId, setProxyId] = useState<string | null>(source?.proxyId ?? null);
  const [priceDrafts, setPriceDrafts] = useState<SourcePriceDrafts>(() => sourcePriceDrafts(source?.modelPriceOverrides ?? {}));
  const [groupEdits, setGroupEdits] = useState<Record<string, SourceWireApi | null>>({});
  const groupProtocols = applyGroupProtocolEdits(source?.protocolConfig?.groupOverrides, groupEdits);
  const [activeTab, setActiveTab] = useState<SourceEditTab>("main");
  const panelId = useId();
  const addressId = useId();
  const orientation = useSyncExternalStore(observeSourceSheetLayout, sourceSheetOrientation);
  const [operationError, setOperationError] = useState<{ error: FeedbackError; messageKey: string } | null>(null);
  const reportOperationError = (error: FeedbackError, messageKey: string) => setOperationError({ error, messageKey });
  const [connectionResult, setConnectionResult] = useState<{ target: string; result: SourceConnectionDiagnostics } | null>(null);
  const connectionTarget = source && !apiKey && baseUrl === source.baseUrl && proxyId === (source.proxyId ?? null)
    ? JSON.stringify([source.id, source.baseUrl, source.proxyId, source.wireApi, source.protocolBindings]) : null;
  const checkConnection = () => {
    if (!source || !connectionTarget || busy) return;
    const target = connectionTarget;
    setConnectionResult(null);
    void perform("source-network", async () => {
      setConnectionResult({ target, result: await relayCommands.checkSourceConnection(source.id) });
    }, undefined, { skipRefresh: true, reportError: false, onError: reportOperationError });
  };
  const modelPriceOverrides = useMemo(() => parseSourcePriceDrafts(priceDrafts), [priceDrafts]);
  const detailsReady = Boolean(name.trim()) && URL.canParse(baseUrl);
  const sourceEditTabs = [
    { id: "main", label: t("sources.editorMainTab"), icon: <Link /> },
    { id: "generation", label: t("sources.generationTab"), icon: <Cpu /> },
    { id: "prices", label: t("sources.editorPricesTab"), icon: <Wallet aria-hidden /> },
  ];

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (source && (!detailsReady || !modelPriceOverrides)) return;
    setOperationError(null);
    let committed: string | undefined;
    const ok = await perform("source-save", async () => {
      if (!source) {
        if (!createdSourceId.current) {
          const sourceInput = apiProviderSourceInput(provider);
          const proxyInput = proxyId ? { proxyId } : {};
          const created = await relayCommands.createSource({ ...sourceInput, ...proxyInput }) as { id: string };
          // Creation has committed even if the following snapshot or membership
          // operation fails. A retry must continue with this source's identity.
          createdSourceId.current = created.id;
        }
        committed = "feedback.sourceCreated";
        const latestSource = (await relayCommands.localState()).sources.find((sourceOption) => sourceOption.id === createdSourceId.current);
        if (latestSource) {
          setSavedSource(latestSource);
          setName(latestSource.name);
          setBaseUrl(latestSource.baseUrl);
          setProxyId(latestSource.proxyId ?? null);
          setPriceDrafts(sourcePriceDrafts(latestSource.modelPriceOverrides ?? {}));
          setProvider(defaultApiProviderValue());
        }
        // Membership depends on the saved source, not generation evidence.
        if (addToPool && !latestSource?.inPool) {
          committed = "feedback.membershipUnknown";
          await updatePoolMembership(relayMode, { accountIds: [], sourceIds: [createdSourceId.current], inPool: true });
        }
        return;
      }
      const update = {
        name,
        baseUrl,
        pricingProvider: source.pricingProvider ?? null,
        officialProviderFamily: source.officialProviderFamily ?? null,
        wireApi: source.wireApi,
        protocolBindings: source.protocolBindings ?? [],
        models: source.models,
        allowedModels: source.allowedModels,
        excludedModels: source.excludedModels,
        draining: source.draining,
        priority: source.priority,
        weight: source.weight,
        recoveryDelaySeconds: source.recoveryDelaySeconds,
        modelPriceOverrides: modelPriceOverrides ?? {},
        ...(Object.keys(groupEdits).length ? { groupProtocolOverrides: groupProtocols } : {}),
      };
      await relayCommands.updateSource({ sourceId: source.id, ...update, proxyId });
      committed = "feedback.keyUnknown";
      if (apiKey) await relayCommands.rotateSourceKey(source.id, apiKey);
      committed = "feedback.membershipUnknown";
      if (addToPool && !initialSource && !source.inPool) {
        const latestSource = (await relayCommands.localState()).sources.find((sourceOption) => sourceOption.id === source.id);
        if (latestSource && !latestSource.inPool) {
          await updatePoolMembership(relayMode, { accountIds: [], sourceIds: [source.id], inPool: true });
        }
      }
    }, source ? "feedback.saved" : "feedback.sourceAdded", {
      backgroundRefresh: true,
      refreshOnError: true,
      reportError: false,
      onError: (error, key) => reportOperationError(error, committed ?? key),
    });
    if (ok) onClose();
  };
  const dialogClassName = source ? "source-sheet source-edit-dialog" : "source-add-dialog";
  const formRef = useRef<HTMLFormElement>(null);
  const saving = busy === "source-save";
  const footer = (
    <>
      <Button onClick={onClose} disabled={saving}>{t("common.cancel")}</Button>
      <Button
        variant="primary"
        busy={saving}
        disabled={source ? !detailsReady || !modelPriceOverrides : !apiProviderReady(provider)}
        onClick={() => formRef.current?.requestSubmit()}
      >
        {t(source ? "common.save" : "sources.add")}
      </Button>
    </>
  );
  return (
    <>
      <Dialog
        wide
        className={`relay-editor-dialog ${dialogClassName}`}
        title={source ? t("sources.edit") : addToPool ? t("sources.addToPool") : t("sources.add")}
        subject={source?.name}
        dismissible={!saving}
        onClose={onClose}
        footer={source || provider.kind ? footer : undefined}
      >
        <form ref={formRef} className={source ? "source-sheet-workspace" : "relay-form source-form"} onSubmit={submit} inert={saving}>
          {source ? (
            <>
              <Tabs value={activeTab} items={sourceEditTabs} orientation={orientation} panelId={panelId}
                onChange={(tab) => setActiveTab(tab as SourceEditTab)} label={t("sources.editorTabsLabel")} />
              <section key={activeTab} id={panelId} className="source-sheet-panel" role="tabpanel" aria-labelledby={`${panelId}-${activeTab}`}>
                {activeTab === "main" && <div className="source-sheet-fields">
                  <label className="relay-field"><span>{t("common.name")}</span><input value={name} onChange={(event) => setName(event.target.value)} autoComplete="off" required /></label>
                  <div className="relay-field">
                    <label htmlFor={addressId}>{t("sources.address")}</label>
                    <div className="source-sheet-address">
                      <input id={addressId} type="url" value={baseUrl} onChange={(event) => setBaseUrl(event.target.value)}
                        spellCheck={false} autoComplete="off" placeholder={t("sources.addressPlaceholder")} required />
                      {relayMode === "local" && <IconButton label={t("sources.check")} icon={<Globe />}
                        disabled={!connectionTarget || Boolean(busy)} busy={busy === "source-network"} onClick={checkConnection} />}
                    </div>
                    {connectionResult?.target === connectionTarget && <ConnectionResult {...connectionResult.result} />}
                  </div>
                  <SecretField label={t("sources.replaceKey")} value={apiKey} onChange={setApiKey} copyable={false}
                    placeholder={source.secretAvailable ? "••••••••" : ""} hint={source.secretAvailable ? t("sources.keepKeyHint") : undefined} />
                  <SourceProxyField proxyId={proxyId} onChange={setProxyId} />
                </div>}
                {activeTab === "generation" && <SourceGenerationSettings source={source} catalog={runtime?.gateway.modelCatalog}
                  choices={groupProtocols} onChange={(group, wire) => setGroupEdits((edits) => ({ ...edits, [group]: wire ?? null }))} />}
                {activeTab === "prices" && <SourcePriceEditor source={source} drafts={priceDrafts} onChange={setPriceDrafts} presentation="tab" />}
              </section>
            </>
          ) : <ApiProviderForm value={provider} onChange={setProvider}>
            <SourceProxyField proxyId={proxyId} onChange={setProxyId} />
          </ApiProviderForm>}
        </form>
      </Dialog>
      {operationError ? (
        <ErrorDetailsDialog error={operationError.error} message={t(operationError.messageKey)} onClose={() => setOperationError(null)} />
      ) : null}
    </>
  );
}
