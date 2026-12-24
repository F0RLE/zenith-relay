import { memo, useEffect, useId, useMemo, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { sameRowProps } from "@shared/collections/sameSnapshot";
import { useRowAction } from "@shared/hooks/useRowAction";
import type { ModelGroup } from "@shared/models/modelCatalog";
import { cacheWriteComponents, catalogRateComponents,
  type CatalogRateComponent, type CatalogRates, type CatalogReference } from "@/api/models/catalog";
import type { PriceDraftActions } from "@/api/models/priceDrafts";
import { CopyButton } from "@/components/CopyButton";
import { ChevronDown, ChevronLeft, Models, Search } from "@/components/Icons";
import { useWorkspaceFeedback } from "@/features/app/WorkspaceFeedback";
import { PriceUnitMenu, priceUnits } from "@/features/models/PriceUnitMenu";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import type { Locale } from "@/i18n/catalog";
import type { MessageKey, Translator } from "@/i18n/types";
import { formatUsd } from "@/i18n/values";
import { formatModelPrice, modelRate, type ModelPriceUnit } from "@/features/models/model";
import { modelEntry, type ModelSaleRates } from "@/pricing/accountSalePricing";
import { catalogCompanyLabel, type CatalogMove } from "@/features/models/catalogOrder";
import { priceLabels } from "@/features/models/priceLabels";
import { ModelGroupHeading, ModelOrderGrip } from "./ModelOrderControls";
import { OwnerPriceDrafts, type PriceVariantLabel } from "../pricing/OwnerPriceDrafts";
import { accountPricingLabels } from "../pricing/accountPricingLabels";
import { QuoteRate, referenceLabels } from "../pricing/QuoteComparison";
import "./owner-model-catalog.css";
import { useCatalogReorder } from "./useCatalogReorder";
import { CatalogSwitch } from "./CatalogSwitch";

const clientStateLabels = {
  unpublished: "ownerCatalog.unpublished", active: "ownerCatalog.apiActive", off: "ownerCatalog.apiOff",
  needsPurchase: "ownerCatalog.apiNeedsPurchase", needsPrice: "ownerCatalog.apiNeedsPrice",
  unavailable: "ownerCatalog.apiUnavailable",
} as const satisfies Record<string, MessageKey>;

export type CatalogRow = {
  id: string;
  name: string;
  publisher?: string;
  sources: number;
  current: CatalogRates | null;
  imagePrice?: number | null;
  reference?: CatalogReference;
  sale?: ModelSaleRates;
  savedSale?: ModelSaleRates;
  hasModelPrice?: boolean;
  localMembers?: number;
  clientState?: keyof typeof clientStateLabels;
  feedback?: MessageKey;
  apiPricing?: boolean;
  canOpen?: boolean;
  access?: { enabled: boolean; mixed?: boolean; disabled?: boolean };
};

type Editor = {
  action?: ReactNode;
  tariff: ReactNode;
};
type Ordering = {
  inventory: readonly { id: string; models: readonly { id: string }[] }[];
  move: (move: CatalogMove) => void;
  reset: () => void;
  hasCustomOrder: boolean;
  blocked?: boolean;
  feedback?: ReactNode;
};

function catalogRate(row: CatalogRow, key: CatalogRateComponent) {
  const current = row.current?.[key];
  const write = key.startsWith("cacheWrite");
  // Do not complete a published window schedule with prices from other
  // suppliers or a different revision of the reference catalog.
  const pinned = write && row.current !== null;
  const component = key === "cached" ? "cacheRead" : key;
  const reference = row.reference;
  const original = pinned ? undefined : reference?.rates[key];
  const source = (write ? reference?.cache_write_kind : undefined) ?? reference?.kind;
  const sale = !pinned && current === undefined ? row.sale?.[component] : undefined;
  const changed = sale !== undefined && row.savedSale && sale !== row.savedSale[component];
  return {
    value: sale === null ? undefined : current ?? sale ?? original,
    kind: original !== undefined && current === undefined ? source : undefined,
    sale, changed, original,
  };
}

type PriceColumn = { id: string; label: string; keys: readonly CatalogRateComponent[] };

function priceColumns(groups: readonly ModelGroup<CatalogRow>[], t: Translator): PriceColumn[] {
  const present = (key: CatalogRateComponent) => groups.some(group =>
    group.models.some(row => catalogRate(row, key).value !== undefined));
  const columns: PriceColumn[] = (["input", "output", "cached"] as const)
    .filter(key => key !== "cached" || present(key))
    .map(key => ({ id: key, label: t(priceLabels[key]), keys: [key] }));
  const writes = cacheWriteComponents.filter(present);
  // Keep heterogeneous catalogs readable without a column per protocol.
  if (writes.length > 2) columns.push({ id: "writes", label: t("modelCatalog.cacheWrite"), keys: writes });
  else for (const key of writes) columns.push({ id: key, label: key === "cacheWrite"
    ? t("modelCatalog.cacheWrite") : t(`accountPricing.${key}`), keys: [key] });
  return columns;
}

const CatalogValues = memo(function CatalogValues({ row, columns, unit, expanded, hint, description, change }: {
  row: CatalogRow; columns: PriceColumn[]; unit: ModelPriceUnit; expanded: boolean;
  hint: string | undefined; description: string | undefined;
  change: (item: CatalogRow, enabled: boolean) => void;
}) {
  const { locale, t } = useLocale();
  return <>
    {row.imagePrice !== undefined
      ? <td role="cell" className="owner-catalog-col-rate owner-image-rate" colSpan={columns.length}
          data-empty={row.imagePrice === null || undefined}>
          {row.imagePrice === null ? t("ownerCatalog.setImagePrice")
            : t("ownerCatalog.perImage", { price: formatUsd(BigInt(row.imagePrice), locale) })}
        </td>
      : columns.map(column => <CatalogPrice key={column.id} row={row} column={column} unit={unit} locale={locale} t={t} />)}
    <td role="cell" className="owner-catalog-col-access">
      {expanded && <CatalogSwitch enabled={!!row.access?.enabled} disabled={!row.access || row.access.disabled}
        description={description} hint={hint} label={t("ownerCatalog.modelAccess", { name: row.name })}
        change={enabled => change(row, enabled)} />}
    </td>
  </>;
}, (a, b) => sameRowProps(a, b, ["row", "columns"]));

function CatalogPrice({ row, column, unit, locale, t }: {
  row: CatalogRow; column: PriceColumn; unit: ModelPriceUnit; locale: Locale; t: Translator;
}) {
  const format = (value: string | undefined) => formatModelPrice(value ?? null, locale, 0, unit);
  const values = column.keys.map(key => {
    const rate = catalogRate(row, key);
    if (rate.value === undefined && rate.sale !== null) return null;
    const source = rate.kind && rate.original !== undefined ? t(referenceLabels[rate.kind]) : undefined;
    const hint = rate.sale === null ? t("ownerCatalog.priceRequired")
      : source && rate.sale !== undefined ? `${source}: ${format(rate.original)}` : source;
    return <span key={key} data-component={key} className={rate.sale !== undefined ? "owner-catalog-sale" : hint ? "owner-catalog-reference" : undefined}
      data-preview={rate.changed || undefined} data-relay-tooltip={hint}
      data-relay-tooltip-press={hint ? "" : undefined}>
      {column.keys.length > 1 && key !== "cacheWrite" && key !== "input" && key !== "cached" && key !== "output"
        && <small>{t(`modelCatalog.${key}`)}</small>}
      {hint && rate.sale === undefined && <span className="sr-only">{hint}: </span>}
      <bdi>{format(rate.value)}</bdi>
      {hint && rate.sale !== undefined && <span className="sr-only"> · {hint}</span>}
    </span>;
  }).filter(Boolean);
  return <td role="cell" className="owner-catalog-col-rate" data-empty={!values.length || undefined}>
    <span className="owner-catalog-rate-label" aria-hidden="true">{column.label}</span>
    {values.length ? values : "—"}
  </td>;
}

export function CatalogPanelLoading() {
  const { t } = useLocale();
  return <WorkspacePending as="div" className="owner-catalog-loading">
    <span className="sr-only">{t("common.loading")}</span>
    <i aria-hidden="true" /><i aria-hidden="true" />
  </WorkspacePending>;
}

export function CurrentCatalogRates({ row, rangeRates, range, comparison, offers, children }: {
  row: CatalogRow; rangeRates?: ModelSaleRates | undefined; range?: ReactNode;
  comparison: { name: string; rates: ModelSaleRates } | undefined; offers: readonly { rates: ModelSaleRates }[];
  children?: ReactNode;
}) {
  const { t, locale } = useLocale();
  const basis = row.current || row.sale ? undefined : row.reference?.kind;
  const labels = accountPricingLabels(t);
  const tariff = !row.current ? "ownerCatalog.saleDraft"
    : row.clientState === "active" ? "ownerCatalog.liveRates" : "ownerCatalog.savedRates";
  const rows = catalogRateComponents.map(key => {
    const component = key === "cached" ? "cacheRead" : key;
    const rate = rangeRates
      ? { value: rangeRates[component], kind: undefined, sale: undefined } : catalogRate(row, key);
    return { key, component, ...rate, extra: key.startsWith("cacheWrite") && rate.value == null } as const;
  });
  // Size narrow previews without inserting supplier-only windows into the live tariff.
  const count = rows.filter(r => !r.extra).length;
  const capacity = offers.reduce((max, offer) => Math.max(max,
    rows.filter(r => !r.extra || offer.rates[r.component] != null).length), count);
  return <div className="owner-current-rates" data-preview={!!comparison || undefined}>
    {range}
    <table>
      <thead><tr>
        <th scope="col">{t("modelRules.units")}</th>
        <th scope="col" aria-live="polite"><span data-relay-tooltip={comparison?.name}>{comparison
          ? t("ownerCatalog.previewRates", { name: comparison.name }) : t(basis ? referenceLabels[basis] : tariff)}</span></th>
      </tr></thead>
      <tbody data-expandable={capacity > count || undefined}
        style={capacity > count ? { "--preview-rows": capacity } as CSSProperties : undefined}>
        {rows.map(({ key, component, value, kind, sale, extra }) => {
          const proposed = comparison?.rates[component];
          if (extra && proposed == null) return null;
          const changed = !!comparison && modelRate(proposed) !== modelRate(value);
          return <tr key={key} data-component={key} data-changed={changed || undefined}>
            <th scope="row">{labels[component]}</th>
            <td className="owner-rate-reference">
              {changed && value != null && <del>{formatModelPrice(value, locale)}</del>}
              <QuoteRate component={component} value={changed ? proposed : value} />
              {!comparison && sale === undefined && kind && kind !== basis && <small>{t(referenceLabels[kind])}</small>}
            </td>
          </tr>;
        })}
      </tbody>
    </table>
    {children}
  </div>;
}

export function ModelCatalogWorkspace({
  groups, active, order, canReorder = true, canMove = canReorder, saving,
  priceDrafts, variantLabel, groupAction, groupDiscounts, setAccess, children,
}: {
  groups: ModelGroup<CatalogRow>[]; active: boolean; order: Ordering; canReorder?: boolean;
  canMove?: boolean;
  saving?: boolean;
  priceDrafts?: PriceDraftActions;
  groupDiscounts?: Readonly<Record<string, number>>;
  variantLabel?: PriceVariantLabel;
  groupAction?: (group: ModelGroup<CatalogRow>) => ReactNode;
  setAccess: (rows: readonly CatalogRow[], enabled: boolean) => void;
  children: (row: CatalogRow) => Editor;
}) {
  const { t, locale } = useLocale();
  const [selected, setSelected] = useState(() => new URLSearchParams(location.search).get("model") ?? undefined);
  const [grouped, setGrouped] = useState(false);
  const [search, setSearch] = useState("");
  const [collapsed, setCollapsed] = useState(() => new Set<string>());
  const [publisher, setPublisher] = useState<string>();
  const { success } = useWorkspaceFeedback();
  const [priceUnit, setPriceUnit] = useState<ModelPriceUnit>("million");
  const rowBase = useId(), dragHelp = useId(), unit = useId(), tools = useId();
  const groupToggle = useRef<HTMLButtonElement>(null);
  const opener = useRef<HTMLElement>(null);
  const row = selected ? groups.find(group => group.models.some(item => item.id === selected))
    ?.models.find(item => item.id === selected && item.canOpen !== false) : undefined;
  const hasModels = groups.length > 0;
  const query = search.trim().toLocaleLowerCase(locale);
  const groupName = (group: ModelGroup<CatalogRow>) => catalogCompanyLabel(group, t);
  const company = groups.find(group => group.provider === publisher);
  const visible = useMemo(() => query ? groups.map(group => {
    if (catalogCompanyLabel(group, t).toLocaleLowerCase(locale).includes(query)) return group;
    return { ...group, models: group.models.filter(item => item.name.toLocaleLowerCase(locale).includes(query)
      || item.id.toLocaleLowerCase(locale).includes(query)) };
  }).filter(group => group.models.length) : groups, [groups, query, locale, t]);
  const reorder = useCatalogReorder(order.inventory, order.move, grouped && active && !row && !query && canMove && !order.blocked);
  const resetDisabled = !order.hasCustomOrder || order.blocked;
  const unitLabel = t(priceUnits[priceUnit].label);
  const columns = useMemo(() => priceColumns(groups, t), [groups, t]);
  const movableGroups = useMemo(() => new Map(order.inventory.map(group =>
    [group.id, new Set(group.models.map(item => item.id))])), [order.inventory]);
  const changeAccess = useRowAction((item: CatalogRow, enabled: boolean) => {
    if (enabled && item.imagePrice === null) {
      if (document.activeElement instanceof HTMLElement) opener.current = document.activeElement;
      setSelected(item.id);
    } else setAccess([item], enabled);
  });
  if (!active) return null;
  const grip = (kind: CatalogMove["kind"], id: string, name: string, available: boolean) =>
    grouped && canMove && !query && available && <ModelOrderGrip kind={kind} id={id} name={name}
      busy={!!order.blocked} help={dragHelp} reorder={reorder} />;
  const rowId = (id: string) => `${rowBase}-${encodeURIComponent(id)}`;
  function toggleGroups() {
    if (grouped) {
      setSearch("");
      setPriceUnit("million");
    }
    setGrouped(!grouped);
  }
  function toggle(id: string) {
    setCollapsed(current => {
      const next = new Set(current);
      if (next.has(id)) next.delete(id); else next.add(id);
      return next;
    });
  }

  const toolbar = grouped && <div id={tools} className="owner-catalog-toolbar">
    {(canMove || canReorder) && <span className="sr-only" id={dragHelp}>{t("modelRules.dragHelp")}</span>}
    <label className="owner-catalog-search">
      <Search aria-hidden="true" />
      <input type="search" value={search} aria-label={t("ownerCatalog.search")}
        placeholder={t("ownerCatalog.search")} onChange={event => setSearch(event.currentTarget.value)} />
    </label>
    <div className="owner-catalog-tools">
      {canReorder && <button className="relay-button owner-catalog-reset" type="button"
        aria-label={t("modelRules.resetOrder")} data-relay-tooltip={t("modelRules.resetOrder")}
        aria-disabled={resetDisabled || undefined} onClick={() => { if (!resetDisabled) order.reset(); }}>
        {t("modelRules.reset")}
      </button>}
      <PriceUnitMenu value={priceUnit} onChange={setPriceUnit} triggerClassName="owner-catalog-unit" />
    </div>
  </div>;

  return <section ref={reorder.root} {...reorder.pointerEvents} className="owner-catalog" aria-label={t("nav.models")}
    aria-busy={saving || undefined}>
    {!row && order.feedback}
    <div hidden={!!row}>
      <span id={unit} hidden>{unitLabel}</span>
      <div className="owner-catalog-frame">
        {hasModels ? <table className="owner-catalog-table" role="table" data-rates={columns.length}
          aria-label={t("nav.models")} aria-describedby={unit}>
          <thead role="rowgroup">
            <tr role="row">
              <th scope="col" role="columnheader" className="owner-catalog-col-model">
                <button type="button" ref={groupToggle} className="owner-catalog-groups"
                  aria-expanded={grouped} aria-controls={grouped ? tools : undefined}
                  aria-description={t("ownerCatalog.groupTools")} data-relay-tooltip={t("ownerCatalog.groupTools")}
                  onClick={toggleGroups}>
                  {t("modelRules.model")}<ChevronDown aria-hidden="true" />
                </button>
              </th>
              {columns.map(column => <th key={column.id} scope="col" role="columnheader" className="owner-catalog-col-rate"
                data-relay-tooltip={unitLabel} data-relay-tooltip-press="">{column.label}</th>)}
              <th scope="col" role="columnheader" className="owner-catalog-col-access">{t("common.status")}</th>
            </tr>
            {toolbar && <tr role="row"><td role="cell" colSpan={columns.length + 2}>{toolbar}</td></tr>}
          </thead>
          {!visible.length && <tbody><tr><td colSpan={columns.length + 2}>
            <WorkspaceEmpty icon={Search} title={t("ownerCatalog.noMatches")} />
          </td></tr></tbody>}
          {visible.map(group => {
            const expanded = !grouped || !!query || !collapsed.has(group.id);
            const name = groupName(group);
            const movable = grouped && movableGroups.get(group.id);
            const fullGroup = query ? groups.find(item => item.id === group.id)! : group;
            const entries = grouped ? fullGroup.models.filter(model => model.access && model.imagePrice !== null) : [];
            const on = entries.length > 0 && entries.every(model => model.access!.enabled && !model.access!.mixed);
            const mixed = !on && entries.some(model => model.access!.enabled || model.access!.mixed);
            return <tbody key={group.id} role="rowgroup" data-group-id={group.id} {...reorder.state("group", group.id)}>
              {grouped && <tr className="owner-catalog-group" role="row">
                <td role="cell" colSpan={columns.length + 1}>
                  <ModelGroupHeading name={name} count={group.models.length} expanded={expanded}
                    controls={group.models.map(model => rowId(model.id)).join(" ")}
                    grip={grip("group", group.id, name, !!movable && order.inventory.length > 1)}
                    action={<>{groupAction?.(fullGroup)}
                    {priceDrafts && group.provider !== "other" && fullGroup.models.some(row => row.apiPricing) && <button
                      className="owner-model-group-action" type="button" aria-haspopup="dialog"
                      aria-label={t("priceDrafts.title", { company: name })}
                      disabled={priceDrafts.blocked} onClick={() => {
                        setPublisher(group.provider);
                      }}>{t("catalog.reviewPrices")}</button>}</>}
                    toggle={query ? undefined : () => toggle(group.id)} />
                </td>
                <td role="cell" className="owner-catalog-col-access">
                  {entries.length > 0 && <CatalogSwitch group enabled={on} mixed={mixed}
                    disabled={entries.some(model => model.access!.disabled)}
                    label={t("ownerCatalog.groupAccess", { name })}
                    change={enabled => setAccess(entries, enabled)} />}
                </td>
              </tr>}
              {group.models.map(item => {
                const canOpen = item.canOpen !== false;
                const publishing = item.feedback === "accountPricing.publishing";
                const hint = item.feedback && t(item.feedback);
                const description = hint ? `${rowBase}:feedback:${encodeURIComponent(item.id)}` : undefined;
                const nameProps = {
                  "aria-busy": publishing || undefined,
                  "aria-describedby": description,
                  "data-error": hint && !publishing ? true : undefined,
                  "data-relay-tooltip": hint,
                  "data-relay-tooltip-placement": hint ? "right" : undefined,
                };
                return <tr key={item.id} id={rowId(item.id)} role="row" hidden={!expanded}
                  data-model-id={item.id} {...reorder.state("model", item.id)}>
                  <th scope="row" role="rowheader" className="owner-catalog-col-model">
                    <div className="owner-catalog-model-name">
                      {grip("model", item.id, item.name, !!movable && movable.size > 1 && movable.has(item.id))}
                      <div>
                        {canOpen ? <button {...nameProps} className="owner-catalog-name owner-catalog-open" type="button"
                          data-relay-tooltip-press={hint ? "hold" : undefined}
                          aria-label={t("ownerCatalog.open", { model: item.name })}
                          onClick={event => { opener.current = event.currentTarget; setSelected(item.id); }}>
                          <bdi>{item.name}</bdi>
                        </button> : <bdi {...nameProps} className="owner-catalog-name" tabIndex={hint ? 0 : undefined}
                          data-relay-tooltip-press={hint ? "" : undefined}>{item.name}</bdi>}
                        {hint && <span id={description} className="sr-only" role="status">{hint}</span>}
                      </div>
                    </div>
                  </th>
                  <CatalogValues row={item} columns={columns} unit={priceUnit} expanded={expanded}
                    description={description} hint={hint} change={changeAccess} />
                </tr>;
              })}
            </tbody>;
          })}
        </table> : <WorkspaceEmpty icon={Models} title={t("modelRules.empty")} />}
      </div>
    </div>
    {row && <CatalogDetail key={row.id} row={row} editor={children(row)} back={() => {
      setSelected(undefined);
      requestAnimationFrame(() => {
        if (document.activeElement !== document.body) return;
        (opener.current?.isConnected ? opener.current : groupToggle.current)?.focus();
      });
    }} />}
    {active && company && priceDrafts && <OwnerPriceDrafts key={company.provider} company={groupName(company)}
      publisher={company.provider} actions={priceDrafts} close={() => setPublisher(undefined)}
      initialDiscount={modelEntry(groupDiscounts, company.provider)}
      includeCatalog={company.models.some(item => item.apiPricing && item.reference?.kind === "catalog")}
      names={new Map(company.models.map(item => [item.id, item.name]))} variantLabel={variantLabel}
      done={count => { setPublisher(undefined); success(t("priceDrafts.saved", { count: count.toLocaleString(locale) })); }} />}
  </section>;
}

function CatalogDetail({ row, editor, back }: {
  row: CatalogRow; editor: Editor;
  back: () => void;
}) {
  const { t, locale } = useLocale();
  const base = useId();
  const heading = useRef<HTMLHeadingElement>(null);
  const copyLabel = t("modelCatalog.copyId", { name: row.name });
  useEffect(() => { heading.current?.focus(); }, []);

  return <section className="owner-catalog-detail" aria-labelledby={`${base}-model`}>
    <header className="owner-catalog-detail-header">
      <button className="owner-catalog-back" type="button" onClick={back}
        aria-label={t("ownerCatalog.allModels")} data-relay-tooltip={t("ownerCatalog.allModels")}>
        <ChevronLeft aria-hidden="true" />
      </button>
      <div className="owner-catalog-identity">
        <div className="owner-catalog-detail-title">
          <h2 ref={heading} id={`${base}-model`} tabIndex={-1} data-relay-tooltip={row.name} data-relay-tooltip-press="">
            <bdi>{row.name}</bdi>
          </h2>
          <CopyButton text={row.id} label={copyLabel} manualLabel={copyLabel} compact />
        </div>
        <div className="owner-catalog-meta">
          {row.publisher && <bdi>{row.publisher}</bdi>}
          {row.name !== row.id && <code>{row.id}</code>}
          <span>{t("ownerCatalog.sources", { count: row.sources.toLocaleString(locale) })}</span>
          {row.clientState && <span>{t(clientStateLabels[row.clientState])}</span>}
        </div>
      </div>
      {editor.action}
    </header>
    <div className="owner-catalog-panel">{editor.tariff}</div>
  </section>;
}
