import { useState } from "react";
import { groupModels, modelIdKey } from "../../../../../shared/frontend/modelCatalog";
import { ChevronDown, Search } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";
import "./owner-pool-member-editor.css";

export type ModelControls = {
  flags: ReadonlyMap<string, boolean>;
  disabled: boolean;
  change: (model: string, allowed: boolean) => void;
};

export function MemberEditorTabs<T extends string>({ id, label, tabs, active, select, disabled }: {
  id: string; label: string; tabs: readonly { id: T; label: string }[]; active: T;
  select: (tab: T) => void; disabled?: boolean;
}) {
  return <div className="owner-member-tabs relay-tabs" role="tablist" aria-label={label} onKeyDown={event => {
    const index = tabs.findIndex(tab => tab.id === active);
    const last = tabs.length - 1;
    const next = event.key === "Home" ? 0 : event.key === "End" ? last
      : event.key === "ArrowRight" ? (index + 1) % tabs.length
      : event.key === "ArrowLeft" ? (index + last) % tabs.length : -1;
    if (next < 0 || disabled) return;
    event.preventDefault();
    select(tabs[next]!.id);
    event.currentTarget.querySelectorAll<HTMLButtonElement>("button")[next]?.focus();
  }}>
    {tabs.map(tab => <button key={tab.id} type="button" role="tab" id={`${id}-${tab.id}`}
      aria-selected={active === tab.id} aria-controls={`${id}-panel`} tabIndex={active === tab.id ? 0 : -1}
      data-initial-focus={active === tab.id ? "" : undefined} disabled={disabled}
      className={active === tab.id ? "active" : ""} onClick={() => select(tab.id)}>{tab.label}</button>)}
  </div>;
}

function MemberModelSwitch({ model, allowed, controls }: {
  model: string; allowed: boolean; controls: ModelControls;
}) {
  const { t } = useLocale();
  return <input type="checkbox" role="switch" className="owner-member-switch"
    aria-label={t("pool.allowMemberModel", { model })} checked={allowed} disabled={controls.disabled}
    onChange={event => controls.change(model, event.currentTarget.checked)} />;
}

function MemberModelSearch({ value, onChange }: { value: string; onChange: (value: string) => void }) {
  const { t } = useLocale();
  return <label className="owner-member-search"><Search aria-hidden="true" />
    <input type="search" aria-label={t("pool.searchMemberModels")} placeholder={t("pool.searchMemberModels")}
      value={value} onChange={event => onChange(event.currentTarget.value)} />
  </label>;
}

export function MemberModelList({ models, controls, publishers, empty = "pool.noMemberModels", notice }: {
  models: readonly string[]; controls?: ModelControls | undefined;
  publishers?: ReadonlyMap<string, string | null> | undefined;
  empty?: MessageKey; notice?: MessageKey | undefined;
}) {
  const { t, locale } = useLocale();
  const [search, setSearch] = useState("");
  const query = modelIdKey(search);
  const label = t(controls ? "pool.allowedModels" : "pool.memberModels");
  const groups = groupModels(models.filter(model => modelIdKey(model).includes(query)), {
    metadata: model => ({ catalogProvider: publishers?.get(model) ?? null }),
  });
  const count = (ids: readonly string[]) => controls
    ? `${ids.filter(model => controls.flags.get(model)).length.toLocaleString(locale)} / ${ids.length.toLocaleString(locale)}`
    : ids.length.toLocaleString(locale);
  const rows = (ids: readonly string[]) => <ul>{ids.map(model => {
    const allowed = controls?.flags.get(model);
    return <li key={model} data-enabled={allowed}>{controls && allowed !== undefined
      ? <label><code>{model}</code><MemberModelSwitch model={model} allowed={allowed} controls={controls} /></label>
      : <code className="owner-member-readonly-model">{model}</code>}</li>;
  })}</ul>;
  return <section className="owner-member-models owner-provider-models" aria-label={label}>
    {models.length > 0 && <div className="owner-member-model-heading"><strong>{label}</strong><span>{count(models)}</span></div>}
    {notice && <p className="owner-member-error" role="status">{t(notice)}</p>}
    {models.length > 6 && <MemberModelSearch value={search} onChange={setSearch} />}
    {groups.length ? groups.length === 1 && groups[0]?.provider === "other"
      ? <div className="owner-member-model-group">{rows(groups[0].models)}</div>
      : groups.map(group => <details key={`${group.id}:${!!query}`} className="owner-member-model-group" open>
        <summary>
          <strong>{group.provider === "other" ? t("modelCatalog.otherCompany") : group.label}</strong>
          <span>{count(group.models)}</span><ChevronDown aria-hidden="true" />
        </summary>
        {rows(group.models)}
      </details>)
      : <p className="owner-member-empty" role="status">{t(models.length ? "pool.noMatchingModels" : empty)}</p>}
  </section>;
}

export function MemberModelActions({ close, save, busy = false, canSave, retry = false }: {
  close: () => void; save: () => void; busy?: boolean; canSave: boolean; retry?: boolean;
}) {
  const { t } = useLocale();
  return <>
    {busy && <p className="sr-only" role="status">{t("unavailable.connecting")}</p>}
    <footer className="owner-member-footer">
      <button type="button" className="relay-button" disabled={busy} onClick={close}>{t("common.cancel")}</button>
      <button type="button" className="relay-button primary" disabled={!canSave} aria-disabled={busy || undefined}
        onClick={() => { if (!busy) save(); }}>{t(retry ? "common.retry" : "common.save")}</button>
    </footer>
  </>;
}
