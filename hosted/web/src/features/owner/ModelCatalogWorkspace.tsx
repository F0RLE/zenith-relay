import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import type { ModelGroup } from "../../../../../shared/frontend/modelCatalog";
import { components, type Prices } from "../../api/catalog";
import type { PriceDraftActions } from "../../api/priceDrafts";
import { Check, ChevronLeft, ChevronRight, Models, Search } from "../../components/Icons";
import { WorkspaceEmpty } from "../../components/WorkspaceEmpty";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";
import { formatModelPrice } from "../models/model";
import type { CatalogMove } from "../models/catalogOrder";
import { ModelGroupHeading, ModelOrderGrip } from "./ModelOrderControls";
import { OwnerPriceDrafts } from "./OwnerPriceDrafts";
import { priceLabels } from "./RulePriceStrip";
import { TariffRateLedger } from "./TariffWorkspaceFields";
import { useCatalogReorder } from "./useCatalogReorder";

export type CatalogRow = {
  id: string;
  name: string;
  publisher?: string;
  sources: number;
  status: "live" | "draft" | "inactive";
  current: Partial<Prices> | null;
  scheduled?: "price" | "withdraw";
};

type Editor = {
  tariff: ReactNode;
  templates?: (active: boolean) => ReactNode;
  supply?: (active: boolean) => ReactNode;
};
type Ordering = {
  inventory: readonly { id: string; models: readonly { id: string }[] }[];
  move: (move: CatalogMove) => void;
  reset: () => void;
  hasCustomOrder: boolean;
  blocked?: boolean;
  announcement: string;
  feedback?: ReactNode;
};

const panelNames = { tariff: "ownerCatalog.tariff", templates: "ownerCatalog.templates", supply: "ownerCatalog.supply" } as const;
type Panel = keyof typeof panelNames;
const statuses = {
  live: "catalog.published", draft: "ownerCatalog.draft", inactive: "ownerCatalog.inactive",
} satisfies Record<CatalogRow["status"], MessageKey>;

function CatalogState({ status }: { status: CatalogRow["status"] }) {
  const { t } = useLocale();
  return <span className="owner-catalog-state" data-state={status}>{t(statuses[status])}</span>;
}

export function CatalogPanelLoading() {
  const { t } = useLocale();
  return <div className="owner-catalog-loading" role="status">
    <span className="sr-only">{t("unavailable.connecting")}</span>
    <i aria-hidden="true" /><i aria-hidden="true" />
  </div>;
}

export function CurrentCatalogRates({ prices }: { prices: Partial<Prices> }) {
  const { t } = useLocale();
  return <TariffRateLedger reference={t("ownerCatalog.liveRates")} rows={components.map(key => ({
    key, label: t(priceLabels[key]), reference: prices[key],
  }))} />;
}

export function ModelCatalogWorkspace({ groups, active, order, canReorder = true, priceDrafts, children }: {
  groups: ModelGroup<CatalogRow>[]; active: boolean; order: Ordering; canReorder?: boolean;
  priceDrafts?: PriceDraftActions;
  children: (row: CatalogRow) => Editor;
}) {
  const { t, locale } = useLocale();
  const [selected, setSelected] = useState<string>();
  const [search, setSearch] = useState("");
  const [collapsed, setCollapsed] = useState(() => new Set<string>());
  const [company, setCompany] = useState<{ publisher: string; name: string }>();
  const [priceBatch, setPriceBatch] = useState<{ action: "save" | "publish"; count: number }>();
  const rowBase = useId(), dragHelp = useId(), unit = useId();
  const input = useRef<HTMLInputElement>(null);
  const opener = useRef<HTMLButtonElement>(null);
  const row = selected ? groups.flatMap(group => group.models).find(item => item.id === selected) : undefined;
  const query = search.trim().toLocaleLowerCase(locale);
  const groupName = (group: ModelGroup<CatalogRow>) => group.provider === "other" ? t("modelCatalog.otherCompany") : group.label;
  const visible = query ? groups.map(group => ({ ...group, models: group.models.filter(item =>
    [item.name, item.id, groupName(group)].some(value => value.toLocaleLowerCase(locale).includes(query)),
  ) })).filter(group => group.models.length) : groups;
  const reorder = useCatalogReorder(order.inventory, order.move, active && !row && !query && canReorder && !order.blocked);
  const resetDisabled = !order.hasCustomOrder || order.blocked;
  const grip = (kind: CatalogMove["kind"], id: string, name: string, available: boolean) =>
    canReorder && !query && available && <ModelOrderGrip kind={kind} id={id} name={name}
      busy={!!order.blocked} help={dragHelp} reorder={reorder} />;
  const rowId = (id: string) => `${rowBase}-${encodeURIComponent(id)}`;
  function toggle(id: string) {
    setCollapsed(current => {
      const next = new Set(current);
      if (next.has(id)) next.delete(id); else next.add(id);
      return next;
    });
  }

  return <section ref={reorder.root} className="owner-catalog" aria-label={t("nav.models")}>
    <span className="sr-only" id={dragHelp}>{t("modelRules.dragHelp")}</span>
    <span className="sr-only" aria-live="polite" aria-atomic="true">{order.announcement}</span>
    {!row && order.feedback}
    {groups.length ? <div className="owner-catalog-frame" hidden={!!row}>
      <div className="owner-catalog-toolbar">
        <label className="owner-catalog-search">
          <Search aria-hidden="true" />
          <input ref={input} type="search" value={search} aria-label={t("ownerCatalog.search")}
            placeholder={t("ownerCatalog.search")} onChange={event => setSearch(event.currentTarget.value)} />
        </label>
        <span className="owner-catalog-drafts-saved" role="status">{priceBatch && <>
          <Check aria-hidden="true" />{t(priceBatch.action === "save" ? "priceDrafts.saved" : "priceDrafts.published",
            { count: priceBatch.count.toLocaleString(locale) })}
        </>}</span>
        <div className="owner-catalog-tools">
          {canReorder && <button className="text-button owner-catalog-reset" type="button"
            aria-disabled={resetDisabled || undefined} onClick={() => { if (!resetDisabled) order.reset(); }}>
            {t("modelRules.resetOrder")}
          </button>}
          <span className="owner-catalog-unit" id={unit}>{t("modelRules.units")}</span>
        </div>
      </div>
      {visible.length ? <table className="owner-catalog-table" role="table" aria-label={t("nav.models")} aria-describedby={unit}>
          <thead role="rowgroup"><tr role="row">
            <th scope="col" role="columnheader" className="owner-catalog-col-model">{t("modelRules.model")}</th>
            <th scope="col" role="columnheader" className="owner-catalog-col-status">{t("common.status")}</th>
            {components.map(key => <th scope="col" role="columnheader" key={key} className="owner-catalog-col-rate">{t(priceLabels[key])}</th>)}
            <th scope="col" role="columnheader" className="owner-catalog-col-sources">{t("ownerCatalog.sourceCount")}</th>
            <td role="cell" className="owner-catalog-col-arrow" />
          </tr></thead>
          {visible.map(group => {
            const expanded = !!query || !collapsed.has(group.id);
            const name = groupName(group);
            const movable = order.inventory.find(item => item.id === group.id);
            return <tbody key={group.id} role="rowgroup" data-group-id={group.id} {...reorder.state("group", group.id)}>
              <tr className="owner-catalog-group" role="row">
                <td role="cell" colSpan={components.length + 4}>
                  <ModelGroupHeading name={name} count={group.models.length} expanded={expanded}
                    controls={group.models.map(model => rowId(model.id)).join(" ")}
                    grip={grip("group", group.id, name, !!movable && order.inventory.length > 1)}
                    action={priceDrafts && group.provider !== "other" && <button
                      className="owner-model-group-action" type="button" aria-haspopup="dialog"
                      aria-label={t("priceDrafts.title", { company: name })}
                      disabled={priceDrafts.blocked} onClick={() => {
                        setPriceBatch(undefined);
                        setCompany({ publisher: group.provider, name });
                      }}>{t("catalog.reviewPrices")}</button>}
                    toggle={query ? undefined : () => toggle(group.id)} />
                </td>
              </tr>
              {group.models.map(item => <tr key={item.id} id={rowId(item.id)} role="row" hidden={!expanded}
                data-model-id={item.id} {...reorder.state("model", item.id)}>
                <th scope="row" role="rowheader" className="owner-catalog-col-model">
                  <div className="owner-catalog-model-name">
                    {grip("model", item.id, item.name, !!movable && movable.models.length > 1 && movable.models.some(model => model.id === item.id))}
                    <div>
                      <button className="owner-catalog-open" type="button" aria-label={t("ownerCatalog.open", { model: item.name })}
                        onClick={event => { opener.current = event.currentTarget; setSelected(item.id); }}>
                        <bdi>{item.name}</bdi>
                      </button>
                      {item.name !== item.id && <span className="owner-catalog-meta"><code>{item.id}</code></span>}
                    </div>
                  </div>
                </th>
                <td role="cell" className="owner-catalog-col-status">
                  <CatalogState status={item.status} />
                  {item.scheduled && <small className="owner-catalog-scheduled">
                    {t(item.scheduled === "price" ? "catalog.priceScheduled" : "catalog.withdrawalScheduled")}
                  </small>}
                </td>
                {components.map(key => <td role="cell" key={key} className="owner-catalog-col-rate" data-component={key}>
                  <span className="owner-catalog-narrow-label" aria-hidden="true">{t(priceLabels[key])}</span>
                  <span>{formatModelPrice(item.current?.[key] ?? null, locale)}</span>
                </td>)}
                <td role="cell" className="owner-catalog-col-sources">
                  <span className="owner-catalog-narrow-label" aria-hidden="true">{t("ownerCatalog.sourceCount")}</span>
                  <span>{item.sources.toLocaleString(locale)}</span>
                </td>
                <td role="cell" className="owner-catalog-col-arrow"><ChevronRight aria-hidden="true" /></td>
              </tr>)}
            </tbody>;
          })}
      </table> : <WorkspaceEmpty icon={Search} title={t("ownerCatalog.noMatches")} />}
    </div> : <WorkspaceEmpty icon={Models} title={t("modelRules.empty")} />}
    {row && <CatalogDetail key={row.id} row={row} editor={children(row)} visible={active} back={() => {
      setSelected(undefined);
      requestAnimationFrame(() => {
        if (document.activeElement !== document.body) return;
        (opener.current?.isConnected ? opener.current : input.current)?.focus();
      });
    }} />}
    {active && company && priceDrafts && <OwnerPriceDrafts key={company.publisher} company={company.name}
      publisher={company.publisher} actions={priceDrafts} close={() => setCompany(undefined)}
      names={new Map(groups.find(group => group.provider === company.publisher)?.models.map(item => [item.id, item.name]))}
      done={(action, count) => { setCompany(undefined); setPriceBatch({ action, count }); }} />}
  </section>;
}

function CatalogDetail({ row, editor, back, visible }: { row: CatalogRow; editor: Editor; back: () => void; visible: boolean }) {
  const { t, locale } = useLocale();
  const base = useId();
  const heading = useRef<HTMLHeadingElement>(null);
  const [section, setSection] = useState<Panel>("tariff");
  const panels = (Object.keys(panelNames) as Panel[]).filter(panel => panel === "tariff" || editor[panel]);
  const active = panels.includes(section) ? section : "tariff";
  useEffect(() => { heading.current?.focus(); }, []);

  return <section className="owner-catalog-detail" aria-labelledby={`${base}-model`}>
    <div className="owner-catalog-detail-top">
      <button className="owner-catalog-back" type="button" onClick={back}><ChevronLeft aria-hidden="true" />{t("ownerCatalog.allModels")}</button>
      <span>{t("ownerCatalog.sources", { count: row.sources.toLocaleString(locale) })}</span>
    </div>
    <header className="owner-catalog-detail-header">
      <div className="owner-catalog-detail-title">
        <h2 ref={heading} id={`${base}-model`} tabIndex={-1}><bdi>{row.name}</bdi></h2>
        {row.status !== "live" && <CatalogState status={row.status} />}
      </div>
      <div className="owner-catalog-meta">
        {row.publisher && <bdi>{row.publisher}</bdi>}
        {row.name !== row.id && <code>{row.id}</code>}
      </div>
    </header>
    <div className="owner-catalog-tabs" role="tablist" aria-label={row.name} onKeyDown={event => {
      const current = panels.indexOf(active);
      const index = event.key === "Home" ? 0 : event.key === "End" ? panels.length - 1
        : event.key === "ArrowLeft" ? (current + panels.length - 1) % panels.length
        : event.key === "ArrowRight" ? (current + 1) % panels.length : -1;
      const next = panels[index];
      if (!next) return;
      event.preventDefault();
      setSection(next);
      event.currentTarget.querySelectorAll("button")[index]?.focus();
    }}>
      {panels.map(panel => <button key={panel} type="button" role="tab"
        id={`${base}-${panel}-tab`} aria-controls={`${base}-${panel}`} aria-selected={active === panel}
        tabIndex={active === panel ? 0 : -1}
        onClick={() => setSection(panel)}>{t(panelNames[panel])}</button>)}
    </div>
    {panels.map(panel => <section key={panel} className="owner-catalog-panel" id={`${base}-${panel}`}
      role="tabpanel" aria-labelledby={`${base}-${panel}-tab`} hidden={active !== panel}
      tabIndex={panels.length === 1 ? 0 : undefined}>
      {panel === "tariff" ? editor.tariff : editor[panel]?.(visible && active === panel)}
    </section>)}
  </section>;
}
