import { useMemo } from "react";
import { CircleAlert, Pencil, RotateCcw, Timer, Trash, TriangleAlert } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { relayCommands } from "@/features/relay/api/commands";
import type { WakeHistory, WakeTask } from "@/features/relay/api/types";
import { ActionMenu, ActionMenuItem, Dialog, EmptyState, IconButton, OptionMenu, ToggleSwitch, useConfirm } from "@/features/relay/components/Ui";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { usePendingFlag } from "@shared/hooks/usePendingFlag";
import { AutomationEditor } from "@shared/automations/AutomationEditor";
import { automationRuleState } from "@shared/automations/automationModels";
import { automationAccounts, automationPoolModels, automationSettings, buildAutomationSubmission } from "./automationModel";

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
    const key = `${event.taskId}:${event.trigger?.kind ?? "quota_full"}`;
    if ((lastResults.get(key)?.completedAtMs ?? 0) <= event.completedAtMs) lastResults.set(key, event);
  }
  const accountsById = new Map(runtime.accounts.map((account) => [account.id, account.label]));
  const poolAccounts = automationAccounts(runtime.accounts);
  const poolModels = automationPoolModels(runtime.gateway);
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
            const weekly = task.trigger.kind === "weekly";
            const lastResult = lastResults.get(`${task.id}:${task.trigger.kind}`);
            const selector = task.accountSelector;
            const settings = automationSettings(task);
            const { model } = settings;
            const { action, status, thresholdPercent, warning } = automationRuleState(poolAccounts, settings, lastResult?.outcome, poolModels);
            const actionLabel = t(action.label);
            const actionHint = weekly
              ? thresholdPercent == null
                ? t("automations.weeklyReserveHint")
                : t("automations.weeklyThresholdCondition", { percent: thresholdPercent })
              : t(action.hint);
            const ruleHint = [
              task.enabled ? "" : `${t("common.disabled")}.`,
              actionHint,
              !weekly && !warning ? `${t("common.model")}: ${model || t("automations.lightest")}` : "",
            ].filter(Boolean).join(" ");
            const eventHint = lastResult ? [
              t(`${weekly ? "automations.weeklyResult" : "wake"}.${lastResult.outcome}`, {
                defaultValue: t("common.unknown"),
              }),
              lastResult.modelId ? `${t("common.model")}: ${lastResult.modelId}` : "",
            ].filter(Boolean).join(". ") : undefined;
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
                      {warning ? <small className="automation-rule-warning" role="status">
                        {warning === "automations.selectedModelUnavailable" ? t("automations.unavailableModel", { model }) : t(warning)}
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
                        icon={<Trash />}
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
  const initial = task ? automationSettings(task) : undefined;
  return <AutomationEditor Dialog={Dialog} OptionMenu={OptionMenu} t={(key, params) => t(key, params ?? {})}
    initial={initial} accounts={automationAccounts(runtime?.accounts ?? [])}
    modelOrder={runtime ? automationPoolModels(runtime.gateway) : []} lockKind={mode !== "local"}
    legacyTags={task?.accountSelector.kind === "tags"
      ? { label: t("automations.matchingTags"), warning: t("automations.legacyTags") } : undefined}
    busy={busy === (task ? `automation-update-${task.id}` : "automation-create")}
    onClose={onClose}
    onSave={async draft => {
      const { operationId, base } = buildAutomationSubmission(task, draft);
      if (await perform(operationId, () => task ? relayCommands.updateAutomation(task.id, base) : relayCommands.createAutomation(base),
        task ? "feedback.saved" : "feedback.automationAdded", { backgroundRefresh: true })) onClose();
    }} />;
}
