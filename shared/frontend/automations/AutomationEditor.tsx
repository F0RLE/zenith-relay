import { useId, useState, type ComponentType, type ReactNode } from "react";
import { automationActions, automationReadiness,
  type AutomationAccount, type AutomationDraft, type AutomationKind } from "./automationModels";
import { weeklyResetThresholdBasisPoints } from "../quota/weeklyQuotaReset";
import { RotateCcw, Timer } from "../ui/Icons";
import "./automation-editor.css";

type Action = typeof automationActions[AutomationKind];
type EditorMessage = Action["label" | "hint"] | "common.cancel" | "common.save" | "common.model" | "common.unknown"
  | `automations.${"add" | "edit" | "type" | "accountSelection" | "allEligible" | "selectedAccounts" | "accountsRequired"
    | "lightest" | "noPoolModels" | "modelUnavailable" | "selectedModelUnavailable" | "unavailableModel"
    | "weeklyTiming" | "weeklyReserve" | "weeklyThreshold" | "weeklyRemainingPercent" | "weeklyThresholdHelp" | "weeklyThresholdInvalid"}`;

type DialogProps = { title: string; className: string; onClose: () => void; dismissible: boolean; children: ReactNode; footer: ReactNode };
type MenuProps = { label: string; className: string; value: string; options: { value: string; label: string }[];
  disabled?: boolean; onChange: (value: string) => void };
type Selector = "all_eligible" | "account_ids" | "tags";
const kinds = Object.keys(automationActions) as AutomationKind[];
const icons = { quota_full: <Timer />, weekly: <RotateCcw /> };

export function AutomationEditor({ Dialog, OptionMenu, t, initial, accounts, modelOrder, legacyTags, lockKind, busy,
  blocked, error, onClose, onSave }: {
  Dialog: ComponentType<DialogProps>; OptionMenu: ComponentType<MenuProps>;
  t: (key: EditorMessage, params?: { model: string }) => string;
  initial?: AutomationDraft | undefined; accounts: readonly AutomationAccount[]; modelOrder?: readonly string[];
  legacyTags?: { label: string; warning: string } | undefined;
  lockKind?: boolean; busy?: boolean; blocked?: boolean; error?: string | undefined;
  onClose: () => void; onSave: (draft: AutomationDraft) => void | Promise<void>;
}) {
  const formId = useId();
  const thresholdHelpId = useId();
  const [kind, setKind] = useState<AutomationKind>(initial?.kind ?? "quota_full");
  const [selector, setSelector] = useState<Selector>(legacyTags ? "tags" : initial?.accounts != null ? "account_ids" : "all_eligible");
  const [accountIds, setAccountIds] = useState(initial?.accounts ?? []);
  const [model, setModel] = useState(initial?.model ?? "");
  const [hasThreshold, setHasThreshold] = useState(initial?.thresholdBasisPoints != null);
  const [percent, setPercent] = useState(String((initial?.thresholdBasisPoints ?? 0) / 100));
  const weekly = kind === "weekly";
  const selected = selector === "account_ids" ? accountIds : null;
  const { scope, resolvedModel, modelMissing, warning } = automationReadiness(accounts, kind, selected, model, modelOrder);
  const threshold = weekly && hasThreshold ? weeklyResetThresholdBasisPoints(percent) : null;
  const valid = selector !== "tags" && !warning && (!weekly || !hasThreshold || threshold != null);
  const options = [
    { value: "all_eligible", label: t("automations.allEligible") },
    { value: "account_ids", label: t("automations.selectedAccounts") },
    ...(selector === "tags" && legacyTags ? [{ value: "tags", label: legacyTags.label }] : []),
  ];
  const modelOptions = [
    ...(scope.lightest || !model ? [{ value: "", label: t(scope.lightest ? "automations.lightest" : "automations.noPoolModels") }] : []),
    ...(modelMissing ? [{ value: model, label: t("automations.unavailableModel", { model }) }] : []),
    ...scope.models.map(value => ({ value, label: value })),
  ];
  const checked = new Set(accountIds);
  const eligible = new Set(scope.eligible.map(account => account.id));
  const choices = accounts.filter(account => eligible.has(account.id) || checked.has(account.id));
  const present = new Set(choices.map(account => account.id));

  return <Dialog className="automation-dialog" title={t(initial ? "automations.edit" : "automations.add")}
    onClose={onClose} dismissible={!busy} footer={<>
      <button type="button" className="relay-button secondary" disabled={busy} onClick={onClose}>{t("common.cancel")}</button>
      <button type="submit" form={formId} className="relay-button primary" aria-busy={busy || undefined}
        disabled={!valid || busy || blocked}>{t("common.save")}</button>
    </>}>
    <form id={formId} className="automation-form" aria-busy={busy} onSubmit={event => {
      event.preventDefault();
      if (valid && !busy && !blocked) void onSave({ kind, accounts: selected, model: weekly ? null : resolvedModel || null, thresholdBasisPoints: threshold });
    }}>
      <fieldset className="automation-action-picker">
        <legend className="sr-only">{t("automations.type")}</legend>
        <div>
          {(lockKind ? [kind] : kinds).map(value => {
            const { label, hint } = automationActions[value];
            return <label key={value} data-relay-tooltip={t(hint)}>
              <input type="radio" className="sr-only" name={formId} checked={kind === value} aria-description={t(hint)}
                autoFocus={kind === value} data-initial-focus={kind === value || undefined} onChange={() => setKind(value)} />
              {icons[value]}<span>{t(label)}</span>
            </label>;
          })}
        </div>
      </fieldset>
      <div className="automation-target-grid">
        <div className="relay-field">
          <span>{t("automations.accountSelection")}</span>
          <OptionMenu className="field-option-menu" label={t("automations.accountSelection")} value={selector} options={options}
            onChange={value => { if (value === "all_eligible" || value === "account_ids") setSelector(value); }} />
        </div>
        {weekly ? <div className="relay-field">
          <span>{t("automations.weeklyTiming")}</span>
          <OptionMenu className="field-option-menu" label={t("automations.weeklyTiming")} value={hasThreshold ? "threshold" : "reserve"}
            options={[{ value: "reserve", label: t("automations.weeklyReserve") }, { value: "threshold", label: t("automations.weeklyThreshold") }]}
            onChange={value => setHasThreshold(value === "threshold")} />
        </div> : <div className="relay-field">
          <span>{t("common.model")}</span>
          <OptionMenu className="field-option-menu" label={t("common.model")} value={resolvedModel || model}
            options={modelOptions} disabled={!scope.lightest && scope.models.length === 0} onChange={setModel} />
        </div>}
        {weekly && hasThreshold && <label className="relay-field automation-threshold-field" data-relay-tooltip={t("automations.weeklyThresholdHelp")}>
          <span>{t("automations.weeklyRemainingPercent")}</span>
          <input type="number" min={0} max={100} step={1} inputMode="numeric" value={percent}
            onChange={event => setPercent(event.currentTarget.value)} aria-invalid={threshold == null}
            aria-describedby={threshold == null ? thresholdHelpId : undefined} />
          {threshold == null && <small id={thresholdHelpId} role="alert" className="automation-validation">{t("automations.weeklyThresholdInvalid")}</small>}
        </label>}
      </div>
      {selected && (choices.length > 0 || selected.length > 0) && <fieldset className="automation-account-picker">
        <legend className="sr-only">{t("automations.selectedAccounts")}</legend>
        <div className="scope-grid">
          {[...choices, ...selected.filter(id => !present.has(id)).map(id => ({ id, name: t("common.unknown") }))]
            .map(({ id, name }) => <label key={id}>
              <input type="checkbox" checked={checked.has(id)} onChange={() => setAccountIds(current =>
                current.includes(id) ? current.filter(accountId => accountId !== id) : [...current, id])} />
              <span>{name}</span>
            </label>)}
        </div>
      </fieldset>}
      {selector === "tags" ? <p role="alert" className="automation-validation">{legacyTags?.warning}</p>
        : warning ? <p role="alert" className="automation-validation">{t(warning)}</p> : null}
      {error && <p role="alert" className="automation-validation">{error}</p>}
    </form>
  </Dialog>;
}
