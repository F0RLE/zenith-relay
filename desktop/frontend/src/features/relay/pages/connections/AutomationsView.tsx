import { useId, useMemo, useState } from "react";
import { CircleAlert, Pencil, RotateCcw, Timer, Trash2, TriangleAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import { relayCommands } from "../../api/commands";
import type { WakeHistory, WakeTask } from "../../api/types";
import { ActionMenu, ActionMenuItem, Button, Dialog, EmptyState, IconButton, OptionMenu, ToggleSwitch, useConfirm } from "../../components/Ui";
import { useRelayState } from "../../state/RelayStateProvider";
import { usePendingFlag } from "../../state/usePendingFlag";
import {
  automationAccountSelectionValid,
  automationType,
  automationTypes,
  availableAutomationModels,
  buildAutomationSubmission,
  eligibleAutomationAccounts,
  lightestAutomationModelAvailable,
  resolveAutomationModel,
  selectedAutomationAccounts,
  weeklyResetThresholdBasisPoints,
} from "./automationModel";

function RuleIcon({ trigger, status }: { trigger: WakeTask["trigger"]["kind"]; status?: "ready" | "disabled" | "warning" | "error" }) {
  const Icon = status === "error" ? CircleAlert : status === "warning" ? TriangleAlert
    : trigger === "weekly" ? RotateCcw : Timer;
  return <Icon aria-hidden />;
}

function AutomationEnabledControl({ task, actionLabel }: { task: WakeTask; actionLabel: string }) {
  const { t } = useTranslation();
  const { perform } = useRelayState();
  const pending = usePendingFlag(task.enabled);
  return <ToggleSwitch
    checked={pending.checked}
    disabled={pending.saving}
    label={`${t("common.enabled")} · ${actionLabel}`}
    aria-busy={pending.checked !== task.enabled}
    onChange={(enabled) => pending.select(enabled, () => perform(
      `automation-${task.id}`,
      () => relayCommands.setAutomationEnabled(task.id, enabled),
      "feedback.saved",
      { backgroundRefresh: true, uiLock: false },
    ))}
  />;
}

export function AutomationsList({ onEdit }: { onEdit: (task: WakeTask) => void }) {
  const { t, i18n } = useTranslation();
  const { runtime, perform } = useRelayState();
  const confirm = useConfirm();
  const time = useMemo(() => new Intl.DateTimeFormat(i18n.resolvedLanguage, {
    dateStyle: "short", timeStyle: "short",
  }), [i18n.resolvedLanguage]);
  if (!runtime?.automations.length) return <EmptyState title={t("automations.emptyTitle")} />;

  const lastResults = new Map<string, WakeHistory>();
  for (const event of runtime.wakeHistory) {
    if ((lastResults.get(event.taskId)?.completedAtMs ?? 0) <= event.completedAtMs) lastResults.set(event.taskId, event);
  }
  const accountsById = new Map(runtime.accounts.map((account) => [account.id, account.label]));
  const poolAccounts = eligibleAutomationAccounts(runtime.accounts);
  return (
    <div className="automation-list">
      <div className="relay-table-wrap">
        <table className="relay-table automation-table" aria-label={t("connections.automations")} role="table">
          <thead role="rowgroup"><tr role="row">
            <th role="columnheader" scope="col">{t("automations.rule")}</th>
            <th role="columnheader" scope="col">{t("automations.accountSelection")}</th>
            <th role="columnheader" scope="col">{t("automations.lastEvent")}</th>
            <th role="columnheader" scope="col"><span className="sr-only">{t("common.actions")}</span></th>
          </tr></thead>
          <tbody role="rowgroup">{runtime.automations.map((task) => {
            const triggerType = automationType(task.trigger.kind);
            const actionLabel = t(triggerType.labelKey);
            const lastResult = triggerType.requiresModel ? lastResults.get(task.id) : undefined;
            const status = !task.enabled ? "disabled" : lastResult?.outcome === "failed" ? "error"
              : lastResult?.outcome === "unconfirmed" ? "warning" : "ready";
            const actionHint = task.trigger.kind === "weekly"
              ? task.weeklyResetRemainingBasisPoints == null
                ? t("automations.weeklyReserveHint")
                : t("automations.weeklyThresholdCondition", { percent: task.weeklyResetRemainingBasisPoints / 100 })
              : t(triggerType.hintKey);
            const targetAccounts = task.accountSelector.kind === "account_ids"
              ? selectedAutomationAccounts(poolAccounts, task.accountSelector.values)
              : poolAccounts;
            const model = task.modelPolicy.kind === "explicit" ? task.modelPolicy.value : "";
            const modelUnavailable = triggerType.requiresModel
              && Boolean(model)
              && !resolveAutomationModel(availableAutomationModels(runtime.gateway, targetAccounts, task.accountSelector.kind), model);
            const ruleHint = [
              task.enabled ? "" : `${t("common.disabled")}.`,
              actionHint,
              triggerType.requiresModel && !modelUnavailable ? `${t("common.model")}: ${model || t("automations.lightest")}` : "",
            ].filter(Boolean).join(" ");
            const eventHint = lastResult ? [
              t(`wake.${lastResult.outcome}`, { defaultValue: t("common.unknown") }),
              lastResult.modelId ? `${t("common.model")}: ${lastResult.modelId}` : "",
            ].filter(Boolean).join(". ") : undefined;
            const selector = task.accountSelector;
            const scope = selector.kind === "all_eligible" ? t("automations.allEligible")
              : selector.kind === "tags" ? t("automations.matchingTags")
                : selector.values.length === 1 ? accountsById.get(selector.values[0] ?? "") ?? t("accounts.importUnknownAccount")
                  : t("pool.selectionCount", { count: selector.values.length });
            return (
              <tr className="automation-row" role="row" key={task.id}>
                <td className="automation-rule-cell" role="cell">
                  <div className="automation-identity" data-relay-tooltip={ruleHint} tabIndex={0}>
                    <span className="automation-rule-icon" data-status={status} data-relay-tooltip={task.enabled ? eventHint : undefined}>
                      <RuleIcon trigger={task.trigger.kind} status={status} />
                    </span>
                    <div>
                      <strong>{actionLabel}</strong>
                      {modelUnavailable ? <small className="automation-rule-warning">
                        {t("automations.unavailableModel", { model })}
                      </small> : null}
                    </div>
                  </div>
                </td>
                <td className="automation-scope-cell" role="cell"><span>{scope}</span></td>
                <td className="automation-time-cell" role="cell">
                  {lastResult
                    ? <time tabIndex={0} data-relay-tooltip={eventHint} dateTime={new Date(lastResult.completedAtMs).toISOString()}>{time.format(lastResult.completedAtMs)}</time>
                    : "—"}
                </td>
                <td className="automation-controls-cell" role="cell">
                  <div className="row-actions">
                    <AutomationEnabledControl task={task} actionLabel={actionLabel} />
                    <IconButton label={t("common.edit")} icon={<Pencil aria-hidden />} onClick={() => onEdit(task)} />
                    <ActionMenu>
                      <ActionMenuItem
                        danger
                        icon={<Trash2 aria-hidden />}
                        onClick={() => void confirm(t("automations.deleteConfirm"), { danger: true }).then((accepted) => accepted && perform(
                          `delete-${task.id}`,
                          () => relayCommands.deleteAutomation(task.id),
                          "feedback.deleted",
                          { backgroundRefresh: true },
                        ))}
                      >
                        {t("common.delete")}
                      </ActionMenuItem>
                    </ActionMenu>
                  </div>
                </td>
              </tr>
            );
          })}</tbody>
        </table>
      </div>
    </div>
  );
}

export function AutomationDialog({ task, onClose }: { task: WakeTask | null; onClose: () => void }) {
  const { t } = useTranslation();
  const { mode, runtime, perform, busy } = useRelayState();
  const actionFieldId = useId();
  const thresholdHelpId = useId();
  const [triggerKind, setTriggerKind] = useState<WakeTask["trigger"]["kind"]>(task?.trigger.kind ?? "quota_full");
  const [selectorKind, setSelectorKind] = useState<WakeTask["accountSelector"]["kind"]>(task?.accountSelector.kind ?? "all_eligible");
  const [accountIds, setAccountIds] = useState<string[]>(task?.accountSelector.kind === "account_ids" ? task.accountSelector.values : []);
  const [modelId, setModelId] = useState(task?.modelPolicy.kind === "explicit" ? task.modelPolicy.value : "");
  const [weeklyThresholdEnabled, setWeeklyThresholdEnabled] = useState(task?.weeklyResetRemainingBasisPoints != null);
  const [weeklyThresholdPercent, setWeeklyThresholdPercent] = useState(String((task?.weeklyResetRemainingBasisPoints ?? 0) / 100));
  const weeklyThreshold = weeklyResetThresholdBasisPoints(weeklyThresholdPercent);
  const accounts = runtime?.accounts ?? [];
  const poolAccounts = eligibleAutomationAccounts(accounts);
  const selectedAccounts = selectedAutomationAccounts(poolAccounts, accountIds);
  const weekly = triggerKind === "weekly";
  const targetAccounts = selectorKind === "account_ids" ? selectedAccounts : selectorKind === "all_eligible" ? poolAccounts : [];
  const availableModels = runtime && !weekly ? availableAutomationModels(runtime.gateway, targetAccounts, selectorKind) : [];
  const lightestAvailable = !weekly && runtime
    ? lightestAutomationModelAvailable(runtime.gateway, targetAccounts, selectorKind)
    : false;
  const toggleAccount = (accountId: string) => setAccountIds((previousAccountIds) => previousAccountIds.includes(accountId)
    ? previousAccountIds.filter((selectedId) => selectedId !== accountId)
    : [...previousAccountIds, accountId]);
  const accountSelectionValid = automationAccountSelectionValid(selectorKind, poolAccounts, accountIds, selectedAccounts);
  const selectedModel = resolveAutomationModel(availableModels, modelId);
  const modelUnavailable = Boolean(modelId && !selectedModel);
  const modelValid = modelId ? Boolean(selectedModel) : lightestAvailable;
  const valid = accountSelectionValid && (weekly
    ? !weeklyThresholdEnabled || weeklyThreshold != null
    : modelValid);
  const selectorOptions = [
    { value: "all_eligible", label: t("automations.allEligible") },
    { value: "account_ids", label: t("automations.selectedAccounts") },
    ...(selectorKind === "tags" ? [{ value: "tags", label: t("automations.matchingTags") }] : []),
  ];
  const actions = automationTypes.filter((option) => mode === "local" || option.triggerKind === triggerKind);
  const modelOptions = [
    ...(lightestAvailable ? [{ value: "", label: t("automations.lightest") }] : []),
    ...(modelUnavailable ? [{ value: modelId, label: t("automations.unavailableModel", { model: modelId }) }] : []),
    ...availableModels.map((model) => ({ value: model, label: model })),
  ];
  if (!modelId && !lightestAvailable) modelOptions.unshift({ value: "", label: t("automations.noPoolModels") });
  const save = async () => {
    if (!valid) return;
    const submission = buildAutomationSubmission({
      task, triggerKind, selectorKind, accountIds, selectedModel,
      weeklyResetRemainingBasisPoints: weeklyThresholdEnabled ? weeklyThreshold : null,
    });
    const ok = await perform(
      submission.operationId,
      () => task
        ? relayCommands.updateAutomation(task.id, submission.base)
        : relayCommands.createAutomation(submission.base),
      task ? "feedback.saved" : "feedback.automationAdded",
      { backgroundRefresh: true },
    );
    if (ok) onClose();
  };
  return (
    <Dialog
      className="automation-dialog"
      title={task ? t("automations.edit") : t("automations.add")}
      onClose={onClose}
      footer={(
        <>
          <Button variant="secondary" onClick={onClose}>{t("common.cancel")}</Button>
          <Button
            variant="primary"
            busy={busy === (task ? `automation-update-${task.id}` : "automation-create")}
            disabled={!valid}
            onClick={save}
          >
            {t("common.save")}
          </Button>
        </>
      )}
    >
      <div className="automation-form">
        <fieldset className="automation-action-picker">
          <legend className="sr-only">{t("automations.type")}</legend>
          <div>
            {actions.map((action) => <label key={action.triggerKind} data-relay-tooltip={t(action.hintKey)}>
              <input type="radio" className="sr-only" name={actionFieldId} checked={triggerKind === action.triggerKind}
                onChange={() => setTriggerKind(action.triggerKind)} />
              <RuleIcon trigger={action.triggerKind} />
              <span>{t(action.labelKey)}</span>
            </label>)}
          </div>
        </fieldset>
        <div className="automation-target-grid">
          <div className="relay-field">
            <span>{t("automations.accountSelection")}</span>
            <OptionMenu
              className="field-option-menu"
              label={t("automations.accountSelection")}
              value={selectorKind}
              onChange={(value) => setSelectorKind(value as WakeTask["accountSelector"]["kind"])}
              options={selectorOptions}
            />
          </div>
          {weekly ? <div className="relay-field">
            <span>{t("automations.weeklyTiming")}</span>
            <OptionMenu className="field-option-menu" label={t("automations.weeklyTiming")}
              value={weeklyThresholdEnabled ? "threshold" : "reserve"}
              onChange={(value) => setWeeklyThresholdEnabled(value === "threshold")}
              options={[
                { value: "reserve", label: t("automations.weeklyReserve") },
                { value: "threshold", label: t("automations.weeklyThreshold") },
              ]} />
          </div> : <div className="relay-field">
            <span>{t("common.model")}</span>
            <OptionMenu className="field-option-menu" label={t("common.model")}
              value={modelUnavailable ? modelId : selectedModel} onChange={setModelId}
              options={modelOptions} disabled={!lightestAvailable && !availableModels.length} />
          </div>}
          {weekly && weeklyThresholdEnabled ? <label className="relay-field automation-threshold-field"
            data-relay-tooltip={t("automations.weeklyThresholdHelp")}>
            <span>{t("automations.weeklyRemainingPercent")}</span>
            <input type="number" min={0} max={100} step={1} inputMode="numeric"
              value={weeklyThresholdPercent} onChange={(event) => setWeeklyThresholdPercent(event.target.value)}
              aria-invalid={weeklyThreshold == null} aria-describedby={weeklyThreshold == null ? thresholdHelpId : undefined} />
            {weeklyThreshold == null ? <small id={thresholdHelpId} role="alert" className="automation-validation">{t("automations.weeklyThresholdInvalid")}</small> : null}
          </label> : null}
        </div>
        {selectorKind === "account_ids" ? (
          <fieldset className="automation-account-picker">
            <legend className="sr-only">{t("automations.selectedAccounts")}</legend>
            <div className="scope-grid">
              {poolAccounts.map((account) => <label key={account.id}>
                <input type="checkbox" checked={accountIds.includes(account.id)} onChange={() => toggleAccount(account.id)} />
                <span>{account.label}</span>
              </label>)}
            </div>
          </fieldset>
        ) : null}
        {selectorKind === "tags" ? <p role="alert" className="automation-validation">{t("automations.legacyTags")}</p> : null}
        {!accountSelectionValid && selectorKind !== "tags" ? <p role="alert" className="automation-validation">{t("automations.accountsRequired")}</p> : null}
        {!weekly && accountSelectionValid && !modelValid ? <p role="alert" className="automation-validation">{t(modelUnavailable ? "automations.selectedModelUnavailable" : "automations.modelUnavailable")}</p> : null}
      </div>
    </Dialog>
  );
}
