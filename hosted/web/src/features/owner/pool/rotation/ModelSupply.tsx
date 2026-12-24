import { useEffect, useRef, useState } from "react";
import { readControlOnce } from "@/api/control";
import type { Rule } from "@/api/models/catalog";
import { redirectOnOwnerUnauthorized } from "@/api/owner/ownerNavigation";
import { readModelSupply, changeModelSupply, type ModelSupplyView, type SupplyPlan } from "@/api/models/modelSupply";
import { ChevronDown } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { changeFailure, readFailure } from "@/features/changeFailure";
import { ControlFailureDetails } from "@/features/ControlFailureDetails";
import { WorkspacePending } from "@/components/WorkspacePending";

const names = { api: "ownerCatalog.apiOnly", subscription: "ownerCatalog.subscriptions", backup: "ownerCatalog.withBackup" } as const;

function SupplyForm({ view, disabled, save }: { view: ModelSupplyView; disabled: boolean; save: (plan: SupplyPlan) => void }) {
  const { t } = useLocale();
  const modeOf = (plan: SupplyPlan) => plan.primary === "api" ? "api" : plan.backup_sources.length ? "backup" : "subscription";
  const [mode, setMode] = useState(() => modeOf(view));
  const [backups, setBackups] = useState(() => new Set(view.backup_sources));
  const chosen = mode === "backup" ? [...backups].sort() : [];
  const changed = mode !== modeOf(view) || chosen.join() !== [...view.backup_sources].sort().join();
  const canChange = view.subscription_qualified || view.primary === "subscription";
  const narrowing = view.primary === "subscription" && chosen.every(id => view.backup_sources.includes(id));
  const allowed = (option: keyof typeof names) => option === "api" || view.subscription_qualified ||
    view.primary === "subscription" && (option === "subscription" || view.backup_sources.length > 0);
  const canSave = changed && (mode !== "backup" || chosen.length > 0) &&
    (mode === "api" || view.subscription_qualified || narrowing) && !disabled;
  const atLoss = view.api_sources.filter(source => source.below_cost);

  return <form className="pool-model-policy" onSubmit={event => {
    event.preventDefault();
    if (canSave) save({ primary: mode === "api" ? "api" : "subscription", backup_sources: chosen });
  }}>
      <div className="pool-model-primary">
        {canChange ? <label className="owner-catalog-field">
          <span>{t("ownerCatalog.primary")}</span>
          <span className="catalog-select">
            <select value={mode} disabled={disabled} onChange={e => setMode(e.currentTarget.value as keyof typeof names)}>
              {(Object.keys(names) as (keyof typeof names)[]).map(item =>
                <option key={item} value={item} disabled={!allowed(item)}>{t(names[item])}</option>)}
            </select>
            <ChevronDown aria-hidden="true" />
          </span>
        </label> : <div className="owner-catalog-field">
          <span>{t("ownerCatalog.primary")}</span><strong>{t(names.api)}</strong>
        </div>}
        {!view.subscription_qualified && <p className="owner-catalog-note">{t("ownerCatalog.noSubscription")}</p>}
        {mode !== "backup" && atLoss.length > 0 && <div className="pool-model-risk">
          <strong>{t("ownerCatalog.belowCost")}</strong>
          <span>{atLoss.map(source => source.label).join(", ")}</span>
        </div>}
      </div>
      {mode === "backup" && <fieldset disabled={disabled} className="pool-model-backups">
        <legend>{t("ownerCatalog.backupApis")}</legend>
        <p className="owner-catalog-note">{t("ownerCatalog.backupRule")}</p>
        {view.api_sources.map(source => <label key={source.id}>
          <input type="checkbox" checked={backups.has(source.id)}
            disabled={!backups.has(source.id) && !view.backup_sources.includes(source.id) &&
              (!view.subscription_qualified || !source.eligible || !source.budgeted || source.below_cost)}
            onChange={e => {
              const next = new Set(backups);
              if (e.currentTarget.checked) next.add(source.id); else next.delete(source.id);
              setBackups(next);
            }} />
          <span>{source.label}
            {(!source.eligible || !source.budgeted || source.below_cost) &&
              <small>{t(!source.eligible ? "ownerCatalog.notEligible" : source.below_cost ? "ownerCatalog.belowCost" : "ownerCatalog.noBudget")}</small>}
          </span>
        </label>)}
        {[...backups].filter(id => !view.api_sources.some(option => option.id === id)).map(id =>
          <label key={id}><input type="checkbox" checked onChange={() => setBackups(previous => new Set([...previous].filter(key => key !== id)))} />
            <span><code>{id}</code><small>{t("ownerCatalog.notEligible")}</small></span></label>)}
      </fieldset>}
    {canChange && <div className="live-rotation-footer">
      <button type="submit" className="relay-button" disabled={!canSave}>{t("common.save")}</button>
    </div>}
  </form>;
}

type SupplyProps = { csrf: string; disabled: boolean; setBusy: (busy: boolean) => void; refreshRules: () => void };

export function ModelSupply({ rules, ...props }: SupplyProps & { rules: ReadonlyMap<string, Rule[]> }) {
  const { t } = useLocale();
  const [selected, setSelected] = useState<string>();
  const model = selected && rules.has(selected) ? selected : rules.keys().next().value;
  const offers = model ? rules.get(model) : undefined;
  const basis = offers?.find(rule => rule.enabled) ?? offers?.find(rule => rule.ready) ?? offers?.[0];
  if (!basis) return null;
  return <div className="pool-model-routing">
    <label className="owner-catalog-field">
      <span>{t("common.model")}</span>
      <span className="catalog-select">
        <select value={model} disabled={props.disabled || rules.size === 1} onChange={e => setSelected(e.currentTarget.value)}>
          {Array.from(rules.keys(), id => <option key={id} value={id}>{id}</option>)}
        </select>
        <ChevronDown aria-hidden="true" />
      </span>
    </label>
    <SupplyPolicy key={basis.id} item={basis.id} {...props} />
  </div>;
}

function SupplyPolicy({ item, csrf, disabled, setBusy, refreshRules }: SupplyProps & { item: string }) {
  const { t } = useLocale();
  const [view, setView] = useState<ModelSupplyView>();
  const [loadFailed, setLoadFailed] = useState<{ cause: unknown }>();
  const [change, setChange] = useState<"saved" | { cause: unknown }>();
  const [revision, reload] = useState(0);
  const pending = useRef<{ signature: string; id: string }>(undefined);
  const writing = useRef(false);
  useEffect(() => readControlOnce(signal => readModelSupply(item, signal), value => {
    setView(value);
    setLoadFailed(undefined);
    setChange(current => current === "saved" ? undefined : current);
  }, e => {
    if (!redirectOnOwnerUnauthorized(e)) setLoadFailed({ cause: e });
  }), [item, revision]);
  async function save(plan: SupplyPlan) {
    if (!view || disabled || writing.current || loadFailed) return;
    const signature = JSON.stringify([view.revision, plan]);
    if (pending.current?.signature !== signature) pending.current = { signature, id: crypto.randomUUID() };
    writing.current = true; setBusy(true); setChange(undefined);
    try {
      await changeModelSupply(item, csrf, { ...plan, operation_id: pending.current.id, expected_revision: view.revision });
      pending.current = undefined;
      setChange("saved");
    } catch (e) {
      if (redirectOnOwnerUnauthorized(e)) return;
      setChange({ cause: e });
    } finally { writing.current = false; setBusy(false); }
    setView(undefined);
    reload(n => n + 1);
    if (!pending.current) refreshRules();
  }
  const failure = change && change !== "saved" ? change : undefined;
  return <>
    {(failure || loadFailed) && <FailureNotice
      message={t(failure ? changeFailure(failure.cause, "ownerCatalog.supplyFailed")
        : change === "saved" ? "change.stale" : readFailure(loadFailed?.cause))}
      details={<ControlFailureDetails error={(failure ?? loadFailed)?.cause} />}>
      {loadFailed && <button type="button" className="relay-button" onClick={() => {
        setLoadFailed(undefined); reload(n => n + 1);
      }}>{t("change.check")}</button>}
    </FailureNotice>}
    {!view ? !loadFailed && <WorkspacePending />
      : <SupplyForm key={view.revision} view={view} disabled={disabled} save={plan => void save(plan)} />}
  </>;
}
