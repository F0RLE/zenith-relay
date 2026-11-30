import { useEffect, useRef, useState } from "react";
import { ControlError } from "../../api/control";
import { readModelSupply, changeModelSupply, type ModelSupplyView, type SupplyPlan } from "../../api/modelSupply";
import { ChevronDown } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import { CatalogPanelLoading } from "./ModelCatalogWorkspace";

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

  return <form className="catalog-form owner-setup-form owner-catalog-supply-form" onSubmit={event => {
    event.preventDefault();
    if (canSave) save({ primary: mode === "api" ? "api" : "subscription", backup_sources: chosen });
  }}>
    <div className="owner-catalog-supply-fields">
      <div className="owner-catalog-policy">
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
        {mode !== "backup" && atLoss.length > 0 && <div className="owner-catalog-risk">
          <strong>{t("ownerCatalog.belowCost")}</strong>
          <span>{atLoss.map(source => source.label).join(", ")}</span>
        </div>}
      </div>
      {mode === "backup" && <fieldset disabled={disabled} className="owner-catalog-layer-fields owner-catalog-backups">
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
    </div>
    {canChange && <div className="catalog-actions">
      <button type="submit" className="relay-button" disabled={!canSave}>{t("common.save")}</button>
    </div>}
  </form>;
}

export function ModelSupply({ item, csrf, disabled, version, active }: {
  item: string; csrf: string; disabled: boolean; version: string; active: boolean;
}) {
  const { t } = useLocale();
  const [view, setView] = useState<ModelSupplyView>();
  const [loadFailed, setLoadFailed] = useState(false);
  const [error, setError] = useState(false);
  const [busy, setBusy] = useState(false);
  const [revision, reload] = useState(0);
  const pending = useRef<{ signature: string; id: string }>(undefined);
  const writing = useRef(false);
  useEffect(() => {
    if (!active) return;
    const abort = new AbortController();
    void readModelSupply(item, abort.signal).then(value => {
      if (!abort.signal.aborted) { setView(value); setLoadFailed(false); }
    }).catch(e => {
      if (abort.signal.aborted) return;
      if (e instanceof ControlError && e.status === 401) location.replace("/admin/login");
      else setLoadFailed(true);
    });
    return () => abort.abort();
  }, [item, active, revision, version]);
  async function save(plan: SupplyPlan) {
    if (!view || disabled || writing.current || loadFailed) return;
    const signature = JSON.stringify([view.revision, plan]);
    if (pending.current?.signature !== signature) pending.current = { signature, id: crypto.randomUUID() };
    writing.current = true; setBusy(true); setError(false);
    try {
      await changeModelSupply(item, csrf, { ...plan, operation_id: pending.current.id, expected_revision: view.revision });
      pending.current = undefined;
      try { setView(await readModelSupply(item)); }
      catch { setLoadFailed(true); }
    } catch (e) {
      if (e instanceof ControlError && e.status === 401) location.replace("/admin/login");
      else { setError(true); reload(n => n + 1); }
    } finally { writing.current = false; setBusy(false); }
  }
  if (loadFailed) return <div className="catalog-actions">
      <small role="alert">{t("unavailable.server")}</small>
      <button type="button" className="relay-button" onClick={() => reload(n => n + 1)}>{t("common.retry")}</button>
    </div>;
  return !view ? <CatalogPanelLoading /> : <>
    {error && <p role="alert">{t("ownerCatalog.supplyFailed")}</p>}
    <SupplyForm key={view.revision} view={view} disabled={disabled || busy} save={plan => void save(plan)} />
  </>;
}

export function PreviewSupply({ view, save, accounts }: { view: ModelSupplyView; save: (plan: SupplyPlan) => void; accounts: number }) {
  const { t, locale } = useLocale();
  return <>
    <div className="owner-catalog-pool-preview">
      <span>{t("ownerCatalog.apiSources", { count: view.api_sources.length.toLocaleString(locale) })}</span>
      <span>{t("ownerCatalog.accountSources", { count: accounts.toLocaleString(locale) })}</span>
    </div>
    <SupplyForm key={JSON.stringify([view.primary, view.backup_sources])} view={view} disabled={false} save={save} />
  </>;
}
