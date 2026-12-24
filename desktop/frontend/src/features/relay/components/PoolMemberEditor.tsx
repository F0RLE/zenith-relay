import { useCallback, useId, useMemo, useState, useSyncExternalStore } from "react";
import { Models, Pause, RotateCcw, Settings, Wallet } from "@shared/ui/Icons";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import { relayCommands } from "../api/commands";
import { SourcePriceEditor } from "./sources/SourcePriceEditor";
import { parseSourcePriceDrafts, sourcePriceDrafts, type SourcePriceDrafts } from "./sources/sourcePriceEditorModel";
import { Button, Dialog, OptionMenu, Tabs, ToggleSwitch } from "./Ui";
import { MemberModelList } from "@shared/models/MemberModelList";
import type { PoolMember } from "../poolHelpers";
import { groupModels, modelIdKey } from "@shared/models/modelCatalog";
import { modelSelectionPayload } from "@shared/models/modelSelection";
import { memberModelCatalog, orderModelIdsBySnapshot } from "../modelCatalogSnapshot";
import { useRelayState } from "../state/RelayStateProvider";
import { modelSelectionForMember } from "./poolMemberEditorModel";
import { observeSourceSheetLayout, sourceSheetOrientation } from "@shared/sources/sourceSheetLayout";

export function PoolMemberEditor({ member, onClose, focusCost = false }: { member: PoolMember; onClose: () => void; focusCost?: boolean }) {
  const { t } = useTranslation();
  const { mode, runtime, perform, busy } = useRelayState();
  const canSave = mode === "local";
  const savedRecoveryDelaySeconds = member.kind === "source" ? member.recoveryDelaySeconds ?? 0 : 0;
  const [recoveryDelaySeconds, setRecoveryDelaySeconds] = useState(savedRecoveryDelaySeconds);
  const recoveryDelayOptions = Array.from(new Set([0, 5, 30, 60, 300, 900, savedRecoveryDelaySeconds]))
    .sort((left, right) => left - right)
    .map((seconds) => ({
      value: String(seconds),
      label: seconds === 0 ? t("sources.recoveryAutomatic") : formatRecoveryDelay(seconds, t),
    }));
  const [tab, setTab] = useState(focusCost ? "settings" : "models");
  const panelId = useId();
  const orientation = useSyncExternalStore(observeSourceSheetLayout, sourceSheetOrientation);
  const [search, setSearch] = useState("");
  const { modelIds, enabledModels: initialEnabledModels } = modelSelectionForMember(member);
  const [enabledModels, setEnabledModels] = useState(initialEnabledModels);
  const changeModels = useCallback((models: readonly string[], allowed: boolean) => {
    const ids = new Set(models);
    setEnabledModels(current => allowed ? [...new Set([...current, ...ids])] : current.filter(model => !ids.has(model)));
  }, []);
  const enabledIds = new Set(enabledModels);
  const [draining, setDraining] = useState(member.draining);
  const [sourcePriceDraftsState, setSourcePriceDrafts] = useState<SourcePriceDrafts>(() => sourcePriceDrafts(member.kind === "source" ? member.modelPriceOverrides ?? {} : {}));
  const sourcePriceOverrides = useMemo(() => parseSourcePriceDrafts(sourcePriceDraftsState), [sourcePriceDraftsState]);
  const [purchaseCost, setPurchaseCost] = useState(member.kind === "account" && member.purchaseCostMicroUsd ? String(member.purchaseCostMicroUsd / 1_000_000) : "");
  const purchaseCostUsd = purchaseCost.trim() === "" ? 0 : Number(purchaseCost);
  const purchaseCostValid = Number.isFinite(purchaseCostUsd) && purchaseCostUsd >= 0 && purchaseCostUsd <= 1_000_000;
  const orderedModels = orderModelIdsBySnapshot(modelIds, runtime?.gateway.models ?? [], runtime?.gateway.modelCatalog);
  const catalog = memberModelCatalog(runtime?.gateway);
  const modelGroups = groupModels(orderedModels, {
    metadata: (model) => catalog.get(modelIdKey(model)),
    isNativeChatGpt: () => member.kind === "account",
  });
  const memberName = member.kind === "source" ? member.name : member.label;
  const tabs = [
    { id: "models", label: t("common.models"), icon: <Models /> },
    ...(member.kind === "source" ? [{ id: "prices", label: t("sources.editorPricesTab"), icon: <Wallet /> }] : []),
    { id: "settings", label: t("nav.settings"), icon: <Settings /> },
  ];
  const valid = member.kind === "source" ? !!sourcePriceOverrides : purchaseCostValid;
  const save = async () => {
    if (busy || !canSave || !valid) return;
    const { allowedModels, excludedModels } = modelSelectionPayload(modelIds, enabledModels);
    const persist = () => {
      if (member.kind === "account") {
        return relayCommands.updateAccount({
          accountId: member.id, allowedModels, excludedModels, draining,
          purchaseCostMicroUsd: Math.round(purchaseCostUsd * 1_000_000),
        });
      }
      const protocolBindings = member.protocolBindings ?? [];
      const sourceUpdate = { allowedModels, excludedModels, draining, priority: member.priority, weight: member.weight, recoveryDelaySeconds, modelPriceOverrides: sourcePriceOverrides ?? {}, protocolBindings };
      const sourceCommand = { sourceId: member.id, name: member.name, baseUrl: member.baseUrl, wireApi: member.wireApi, models: member.models, ...sourceUpdate };
      return relayCommands.updateSource(sourceCommand);
    };
    const ok = await perform(`member-${member.id}`, persist, "feedback.saved", { backgroundRefresh: true });
    if (ok) onClose();
  };
  return (
    <Dialog
      className="relay-editor-dialog source-sheet member-policy-dialog"
      title={t("pool.editMember")}
      subtitle={(
        <div className="member-editor-identity">
          <span data-relay-tooltip={memberName}>{memberName}</span>
          <small>{t(`pool.types.${member.kind}`)}</small>
        </div>
      )}
      onClose={onClose}
      footer={(
        <>
          <Button variant="secondary" onClick={onClose}>{t("common.cancel")}</Button>
          <Button
            variant="primary"
            busy={busy === `member-${member.id}`}
            disabled={!canSave || !valid}
            title={!canSave ? t("common.unsupported") : undefined}
            onClick={() => void save()}
          >
            {t("pool.savePolicy")}
          </Button>
        </>
      )}
    >
      <div className="source-sheet-workspace" data-source-member={member.kind === "source" || undefined}>
        <Tabs value={tab} items={tabs} onChange={setTab} label={t("pool.editMember")} panelId={panelId} orientation={orientation} />
        <div key={tab} className="source-sheet-panel" id={panelId} role="tabpanel" aria-labelledby={`${panelId}-${tab}`}>
          {tab === "models" ? (
            <section className="member-model-rules">
              <MemberModelList groups={modelGroups} search={search} onSearch={setSearch} showEmptyHeading
                controls={{ enabled: model => enabledIds.has(model), disabled: !!busy, change: changeModels }}
                labels={{
                  title: t("pool.allowedModels"), search: t("pool.searchMemberModels"), other: t("modelGroups.other"),
                  empty: t("models.emptyDescription"), noResults: t("common.noResults"),
                  allowGroup: group => t("pool.allowMemberModelGroup", { group }), allowModel: model => t("pool.allowMemberModel", { model }),
                }}
                classes={{ headingClass: "member-model-heading", searchClass: "member-model-search", groupClass: "member-model-group",
                  toggleClass: "relay-switch member-model-switch", emptyClass: "form-note" }} />
            </section>
          ) : null}
          {tab === "prices" && member.kind === "source" ? (
            <SourcePriceEditor
              source={member}
              drafts={sourcePriceDraftsState}
              onChange={setSourcePriceDrafts}
              presentation="member"
            />
          ) : null}
          {tab === "settings" ? (
            <div className="member-editor-settings">
              {member.kind === "source" ? (
                <div className="member-editor-setting" data-member-setting="recovery">
                  <span className="member-setting-label"><RotateCcw aria-hidden /><span>{t("sources.recoveryDelay")}</span></span>
                  <OptionMenu
                    className="field-option-menu"
                    label={t("sources.recoveryDelay")}
                    value={String(recoveryDelaySeconds)}
                    onChange={(secondsText) => setRecoveryDelaySeconds(Number(secondsText))}
                    options={recoveryDelayOptions}
                  />
                </div>
              ) : (
                <>
                  <label className="member-editor-setting" data-member-setting="drain">
                    <span className="member-setting-label"><Pause aria-hidden /><span>{t("pool.assignRequests")}</span></span>
                    <ToggleSwitch
                      className="member-model-switch"
                      role="switch"
                      label={t("pool.assignRequests")}
                      checked={!draining}
                      onChange={allowed => setDraining(!allowed)}
                    />
                  </label>
                  <label className="member-editor-setting" data-member-setting="cost">
                    <span className="member-setting-label">
                      <Wallet />
                      <span>{t("pool.subscriptionCost")}</span>
                    </span>
                    <input
                      type="number"
                      min="0"
                      max="1000000"
                      step="0.01"
                      data-initial-focus={focusCost || undefined}
                      aria-invalid={!purchaseCostValid || undefined}
                      value={purchaseCost}
                      onChange={(event) => setPurchaseCost(event.target.value)}
                      placeholder={t("pool.purchaseCostNotSet")}
                    />
                  </label>
                </>
              )}
            </div>
          ) : null}
        </div>
      </div>
    </Dialog>
  );
}

function formatRecoveryDelay(seconds: number, t: TFunction) {
  return seconds < 60 ? t("sources.recoverySeconds", { count: seconds }) : t("sources.recoveryMinutes", { count: seconds / 60 });
}
