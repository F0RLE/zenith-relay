import { useCallback, useEffect, useState, type RefObject } from "react";
import { AutomationEditor } from "@shared/automations/AutomationEditor";
import { automationActions, automationRuleState, type AutomationAccount } from "@shared/automations/automationModels";
import { usePendingFlag } from "@shared/hooks/usePendingFlag";
import type { AutomationRule, AutomationSettings } from "@/api/accounts/localAutomations";
import { ActionConfirmationDialog } from "@/components/ActionConfirmationDialog";
import { Dialog } from "@/components/Dialog";
import { Pencil, Timer, Trash } from "@/components/Icons";
import { OptionMenu } from "@/components/OptionMenu";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { WorkspacePending } from "@/components/WorkspacePending";
import { ResourceMenu } from "@/components/ResourceMenu";
import "@/components/owner-switch.css";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { WorkspaceFailure } from "@/features/app/WorkspaceFeedback";
import "./owner-automations.css";

function AutomationSwitch({ enabled, label, disabled, save }: {
  enabled: boolean; label: string; disabled: boolean; save: (enabled: boolean) => Promise<boolean>;
}) {
  const pending = usePendingFlag(enabled);
  return <label className="owner-switch-target">
    <input type="checkbox" className="owner-member-switch" role="switch" checked={pending.checked} aria-label={label}
      aria-busy={pending.saving || undefined} disabled={disabled || pending.saving}
      onChange={event => {
        const next = event.currentTarget.checked;
        pending.select(next, () => save(next));
      }} />
  </label>;
}

export function AutomationWorkspace({ rules, accounts, active, adding, onCloseAdd, addButton,
  busy = false, unavailable = false, error, onSave, onEnable, onRemove, clearError }: {
  rules: readonly AutomationRule[] | undefined; accounts: readonly AutomationAccount[];
  active: boolean; adding: boolean; onCloseAdd: () => void; addButton: RefObject<HTMLButtonElement | null>;
  busy?: boolean; unavailable?: boolean; error?: string | undefined;
  onSave: (rule: AutomationRule | undefined, settings: AutomationSettings) => Promise<boolean>;
  onEnable: (rule: AutomationRule, enabled: boolean) => Promise<boolean>;
  onRemove: (rule: AutomationRule) => Promise<boolean>;
  clearError: () => void;
}) {
  const { t, locale } = useLocale();
  const focusAdd = useCallback(() => addButton.current?.focus({ preventScroll: true }), [addButton]);
  const [editing, setEditing] = useState<AutomationRule>();
  const [removing, setRemoving] = useState<AutomationRule>();
  useEffect(() => { if (!active) { setEditing(undefined); setRemoving(undefined); } }, [active]);

  const ruleTitle = (rule: AutomationRule) => t(automationActions[rule.kind].label);
  const closeEdit = () => { setEditing(undefined); clearError(); onCloseAdd(); };
  const closeRemove = () => { setRemoving(undefined); clearError(); };
  const blocked = busy || unavailable || !rules;
  const guard = (rule: AutomationRule) => rules?.some(item => item.id === rule.id && item.revision === rule.revision);
  return <div hidden={!active} className="owner-automations">
    {active && !editing && !adding && !removing && error && <WorkspaceFailure message={error} />}
    {!rules ? !unavailable && <WorkspacePending className="form-note" />
      : rules.length === 0 ? <WorkspaceEmpty heading icon={Timer} title={t("automations.empty")} /> : <>
      <div className="owner-automation-list">{rules.map(rule => {
        const title = ruleTitle(rule);
        const { status, thresholdPercent, warning } = automationRuleState(accounts, rule, rule.lastEvent?.outcome);
        const condition = rule.kind !== "weekly" ? t("automations.primaryRecovery")
          : thresholdPercent == null ? t("automations.weeklyReserve")
          : t("automations.thresholdCondition", { percent: thresholdPercent.toLocaleString(locale) });
        return <article key={rule.id} className="owner-automation-card" aria-label={title} data-status={status}>
          <header>
            <h2>{title}</h2>
            <AutomationSwitch enabled={rule.enabled} label={t("automations.enabled", { action: title })}
              disabled={blocked} save={enabled => onEnable(rule, enabled)} />
            <button type="button" className="relay-icon-button" aria-label={t("automations.edit")} aria-haspopup="dialog"
              data-relay-tooltip={t("common.edit")} disabled={blocked}
              onClick={() => { clearError(); setEditing(rule); }}><Pencil aria-hidden="true" /></button>
            <ResourceMenu name={title} active={active} actions={[{ label: t("automations.delete"), icon: <Trash aria-hidden />,
              danger: true, disabled: blocked, dialog: true,
              run: () => { clearError(); setRemoving(rule); } }]} />
          </header>
          <dl>
            <div><dt>{t("automations.condition")}</dt><dd>{condition}</dd></div>
            <div><dt>{t("connections.accounts")}</dt><dd>{rule.accounts == null ? t("automations.allEligible")
              : rule.accounts.map(id => accounts.find(row => row.id === id)?.name ?? t("common.unknown")).join(", ")}</dd></div>
            {rule.kind === "quota_full" && <div><dt>{t("common.model")}</dt><dd>{rule.model ?? t("automations.lightest")}</dd></div>}
            {rule.lastEvent && <div><dt>{t("automations.lastEvent")}</dt><dd>
              <time dateTime={new Date(rule.lastEvent.atMs).toISOString()} data-relay-tooltip={t(`automations.event.${rule.lastEvent.outcome}`)}
                tabIndex={0}>{new Date(rule.lastEvent.atMs).toLocaleString(locale, { dateStyle: "short", timeStyle: "short" })}</time>
            </dd></div>}
          </dl>
          {warning && <p className="form-note" role="status">{t(warning)}</p>}
        </article>;
      })}</div>
    </>}
    {active && (adding || editing) && <AutomationEditor key={editing?.id ?? "new"} Dialog={Dialog} OptionMenu={OptionMenu} t={t}
      initial={editing} accounts={accounts} busy={busy} blocked={blocked || !!editing && !guard(editing)}
      error={error ?? (editing && !guard(editing) ? t("automations.changed") : undefined)} onClose={closeEdit}
      onSave={async draft => {
        if (await onSave(editing, { ...draft, enabled: editing?.enabled ?? true })) closeEdit();
      }} />}
    {active && removing && <ActionConfirmationDialog title={t("automations.delete")} subject={ruleTitle(removing)}
      consequence={t("automations.deleteConfirm")} confirmLabel={t("automations.delete")} destructive busy={busy}
      blocked={blocked || !guard(removing)} close={closeRemove} focusFallback={focusAdd}
      confirm={() => { void onRemove(removing).then(removed => { if (removed) closeRemove(); }); }}>
      {(error || !guard(removing)) && <FailureNotice message={error ?? t("automations.changed")} />}
    </ActionConfirmationDialog>}
  </div>;
}
