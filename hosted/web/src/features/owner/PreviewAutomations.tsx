import { useEffect, useState } from "react";
import { selectAutomationTargetModels } from "../../../../../shared/frontend/automationModels";
import { modelIdKey, uniqueModelIds } from "../../../../../shared/frontend/modelCatalog";
import { weeklyResetThresholdBasisPoints } from "../../../../../shared/frontend/weeklyQuotaReset";
import { Dialog } from "../../components/Dialog";
import { Pencil, Timer, Trash } from "../../components/Icons";
import { OptionMenu } from "../../components/OptionMenu";
import { WorkspaceEmpty } from "../../components/WorkspaceEmpty";
import { ResourceMenu } from "../../components/ResourceMenu";
import { useLocale } from "../../i18n/LocaleProvider";
import type { OwnerConnection } from "./model";

const kinds = [
  { value: "quota_full", label: "automations.countdown" },
  { value: "weekly", label: "automations.reset" },
] as const;
type Kind = (typeof kinds)[number]["value"];
type PreviewRule = {
  id: string; kind: Kind; name: string; enabled: boolean;
  accounts: string[] | null; model: string | null; thresholdBasisPoints: number | null;
};

function eligibleAccounts(connections: readonly OwnerConnection[]) {
  return connections.filter(account => account.kind === "account" && account.inPool && !account.paused && !account.trashed);
}

function automationModels(accounts: readonly OwnerConnection[], requireAll: boolean) {
  return uniqueModelIds(selectAutomationTargetModels(accounts.map(({ models, modelPolicy }) => ({
    models, allowedModels: modelPolicy?.allowedModels ?? [], excludedModels: modelPolicy?.excludedModels ?? [],
  })), requireAll));
}

function AutomationForm({ rule, accounts, onSave, onClose }: {
  rule?: PreviewRule; accounts: OwnerConnection[]; onSave: (rule: PreviewRule) => void; onClose: () => void;
}) {
  const { t } = useLocale();
  const [kind, setKind] = useState<Kind>(rule?.kind ?? "quota_full");
  const [name, setName] = useState(rule?.name ?? "");
  const [fixed, setFixed] = useState(rule?.accounts != null);
  const [checked, setChecked] = useState<string[]>(rule?.accounts ?? []);
  const [model, setModel] = useState<string | null>(rule?.model ?? null);
  const [hasThreshold, setHasThreshold] = useState(rule?.thresholdBasisPoints != null);
  const [percent, setPercent] = useState(String((rule?.thresholdBasisPoints ?? 0) / 100));
  const targets = fixed ? accounts.filter(account => checked.includes(account.id)) : accounts;
  const available = automationModels(targets, fixed);
  const explicitModel = model == null ? available[0] : available.find(id => modelIdKey(id) === modelIdKey(model));
  const validTargets = targets.length > 0 && (!fixed || targets.length === checked.length);
  const threshold = kind === "weekly" && hasThreshold ? weeklyResetThresholdBasisPoints(percent) : null;
  const valid = validTargets && (kind === "weekly" ? !hasThreshold || threshold != null : explicitModel != null);
  const modelOptions = available.map(value => ({ value, label: value }));
  const kindLabel = t(kind === "weekly" ? "automations.reset" : "automations.countdown");
  return <Dialog title={t(rule ? "automations.edit" : "automations.add")} onClose={onClose}>
    <form className="demo-form" onSubmit={event => {
      event.preventDefault();
      if (!valid) return;
      onSave({
        id: rule?.id ?? crypto.randomUUID(), kind, name: name.trim(), enabled: rule?.enabled ?? true,
        accounts: fixed ? checked : null, model: kind === "quota_full" ? explicitModel ?? null : null,
        thresholdBasisPoints: threshold,
      });
    }}>
      <label>{t("common.name")}<input data-initial-focus maxLength={80} value={name} placeholder={kindLabel}
        onChange={event => setName(event.currentTarget.value)} /></label>
      <div className="owner-automation-fields">
        <div><span>{t("automations.type")}</span><OptionMenu label={t("automations.type")} value={kind}
          options={kinds.map(option => ({ value: option.value, label: t(option.label) }))}
          onChange={value => { const option = kinds.find(item => item.value === value); if (option) setKind(option.value); }} /></div>
        <div><span>{t("connections.accounts")}</span><OptionMenu label={t("connections.accounts")} value={fixed ? "selected" : "all"}
          options={[{ value: "all", label: t("automations.allEligible") }, { value: "selected", label: t("automations.selectedAccounts") }]}
          onChange={value => { setFixed(value === "selected"); setModel(null); }} /></div>
        {kind === "weekly" ? <>
          <div><span>{t("automations.weeklyTiming")}</span><OptionMenu label={t("automations.weeklyTiming")} value={hasThreshold ? "threshold" : "reserve"}
            options={[{ value: "reserve", label: t("automations.weeklyReserve") }, { value: "threshold", label: t("automations.weeklyThreshold") }]}
            onChange={value => setHasThreshold(value === "threshold")} /></div>
          {hasThreshold && <label>{t("automations.weeklyPercent")}
            <input type="number" min={0} max={100} step={1} inputMode="numeric" value={percent}
              aria-invalid={threshold == null} onChange={event => setPercent(event.currentTarget.value)} />
          </label>}
        </> : <div><span>{t("common.model")}</span><OptionMenu label={t("common.model")} value={explicitModel ?? ""}
          disabled={modelOptions.length === 0} onChange={setModel}
          options={explicitModel ? modelOptions : [{ value: "", label: t("automations.noPoolModels") }, ...modelOptions]} /></div>}
      </div>
      {fixed && accounts.length > 0 && <fieldset className="hosted-fieldset"><legend>{t("automations.selectedAccounts")}</legend>
        {accounts.map(account => <label className="checkbox-row" key={account.id}><input type="checkbox" checked={checked.includes(account.id)}
          onChange={() => {
            setChecked(current => current.includes(account.id) ? current.filter(id => id !== account.id) : [...current, account.id]);
            setModel(null);
          }} />{account.name}</label>)}
      </fieldset>}
      {!validTargets && <p className="form-note">{t("automations.accountsRequired")}</p>}
      <div className="button-row owner-source-form-actions"><button type="submit" className="button primary-button" disabled={!valid}>{t("common.save")}</button></div>
    </form>
  </Dialog>;
}

export function PreviewAutomations({ connections, active, adding, onCloseAdd }: {
  connections: readonly OwnerConnection[]; active: boolean; adding: boolean; onCloseAdd: () => void;
}) {
  const { t, locale } = useLocale();
  const [rules, setRules] = useState<PreviewRule[]>([]);
  const [editing, setEditing] = useState<PreviewRule>();
  const [removing, setRemoving] = useState<PreviewRule>();
  const accounts = eligibleAccounts(connections);
  useEffect(() => { if (!active) { setEditing(undefined); setRemoving(undefined); } }, [active]);

  const displayName = (rule: PreviewRule) => rule.name || t(rule.kind === "weekly" ? "automations.reset" : "automations.countdown");
  const save = (rule: PreviewRule) => {
    setRules(current => current.some(existing => existing.id === rule.id)
      ? current.map(existing => existing.id === rule.id ? rule : existing) : [...current, rule]);
    setEditing(undefined); onCloseAdd();
  };
  return <div hidden={!active} className="owner-automations">
    {rules.length === 0 ? <WorkspaceEmpty heading icon={Timer} title={t("automations.empty")}
      description={t("automations.emptyHint")} /> : <>
      <p className="form-note">{t("automations.previewNote")}</p>
      <div className="owner-automation-list">{rules.map(rule => {
        const name = displayName(rule);
        const targets = rule.accounts == null ? accounts : accounts.filter(account => rule.accounts?.includes(account.id));
        const targetsMissing = targets.length === 0 || rule.accounts != null && targets.length !== rule.accounts.length;
        const model = rule.model;
        const modelMissing = model && !automationModels(targets, !!rule.accounts).some(id => modelIdKey(id) === modelIdKey(model));
        const condition = rule.kind !== "weekly" ? t("automations.primaryRecovery")
          : rule.thresholdBasisPoints == null ? t("automations.weeklyReset")
          : t("automations.thresholdCondition", { percent: (rule.thresholdBasisPoints / 100).toLocaleString(locale) });
        return <article key={rule.id} className="owner-automation-card" aria-label={name}>
          <header>
            <input type="checkbox" className="owner-member-switch" role="switch" checked={rule.enabled} aria-label={t("automations.enabled", { name })}
              onChange={event => {
                const enabled = event.currentTarget.checked;
                setRules(current => current.map(existing => existing.id === rule.id ? { ...existing, enabled } : existing));
              }} />
            <h2>{name}</h2>
            <button type="button" className="relay-icon-button" aria-label={t("automations.edit")} aria-haspopup="dialog"
              data-relay-tooltip={t("common.edit")} onClick={() => setEditing(rule)}><Pencil aria-hidden="true" /></button>
            <ResourceMenu name={name} active={active} actions={[{ label: t("automations.delete"), danger: true, run: () => setRemoving(rule) }]} />
          </header>
          <dl>
            <div><dt>{t("automations.condition")}</dt><dd>{condition}</dd></div>
            <div><dt>{t("connections.accounts")}</dt><dd>{rule.accounts == null ? t("automations.allEligible") : connections
              .filter(account => rule.accounts?.includes(account.id)).map(account => account.name).join(", ") || "—"}</dd></div>
            {rule.model && <div><dt>{t("common.model")}</dt><dd>{rule.model}</dd></div>}
          </dl>
          {(targetsMissing || modelMissing) && <p className="form-note" role="status">{t(targetsMissing ? "automations.accountsRequired" : "automations.noPoolModels")}</p>}
        </article>;
      })}</div>
    </>}
    {active && (adding || editing) && <AutomationForm key={editing?.id ?? "new"} {...(editing ? { rule: editing } : {})}
      accounts={accounts} onSave={save} onClose={() => { setEditing(undefined); onCloseAdd(); }} />}
    {active && removing && <Dialog title={t("automations.delete")} onClose={() => setRemoving(undefined)}>
      <p className="form-note">{t("automations.deleteConfirm")}</p>
      <div className="button-row">
        <button type="button" data-initial-focus className="button" onClick={() => setRemoving(undefined)}>{t("common.cancel")}</button>
        <button type="button" className="button danger-button" onClick={() => {
          setRules(current => current.filter(rule => rule.id !== removing.id)); setRemoving(undefined);
        }}><Trash aria-hidden="true" />{t("automations.delete")}</button>
      </div>
    </Dialog>}
  </div>;
}
