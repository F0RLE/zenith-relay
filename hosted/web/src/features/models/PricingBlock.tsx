import { useState, useSyncExternalStore, type ReactNode } from "react";
import { priceRangeStarts } from "@shared/pricing/pricing";
import { useLocale } from "@/i18n/LocaleProvider";
import { CatalogChoice } from "./CatalogChoice";
import type { CatalogCompany } from "./catalogOrder";
import type { ModelPriceUnit } from "./model";
import { inputRangeOptions } from "./priceLabels";
import { PricePager, PriceTable, type PriceRow } from "./PriceTable";
import { PriceUnitMenu } from "./PriceUnitMenu";
import { useCatalogCompany } from "./useCatalogCompany";
import "./pricing-block.css";

const compactPrices = () => matchMedia("(max-width: 700px), (max-height: 900px)");
const pageSize = () => compactPrices().matches ? 4 : 10;

function subscribeSize(notify: () => void) {
  const media = compactPrices();
  media.addEventListener("change", notify);
  return () => media.removeEventListener("change", notify);
}

export function CatalogPrices<T extends CatalogCompany>({ models, heading, name, row, thresholds, initialModel, descriptionId, footer }: {
  models: readonly T[];
  heading: string;
  name: string;
  row: (model: T, after: number, unit: ModelPriceUnit) => PriceRow;
  thresholds: (model: T) => number[];
  initialModel?: T | undefined;
  descriptionId?: string;
  footer?: (baseOnly: boolean) => ReactNode;
}) {
  const { t, locale } = useLocale();
  const [unit, setUnit] = useState<ModelPriceUnit>("million");
  const limit = useSyncExternalStore(subscribeSize, pageSize);
  const [selection, select] = useState(0);
  const { group, menu, label } = useCatalogCompany(models, () => {
    setPage(undefined);
    select(0);
  }, initialModel);
  const [page, setPage] = useState<{ group: string; offset: number } | undefined>(() =>
    initialModel && group ? { group: group.id, offset: Math.max(0, group.models.indexOf(initialModel)) } : undefined);
  if (!group) return null;
  const { id, models: items } = group;
  const starts = priceRangeStarts(items.flatMap(thresholds));
  const after = starts.includes(selection) ? selection : 0;
  const pages = Math.ceil(items.length / limit);
  // Keep the first visible model on screen when the viewport changes page size.
  const offset = page?.group === id ? page.offset : 0;
  const index = Math.min(Math.floor(offset / limit), pages - 1);
  const rows = items.slice(index * limit, (index + 1) * limit).map(item => row(item, after, unit));
  const baseOnly = rows.some(item => item.baseOnly);
  return <>
    <div className="pricing-controls">
      {menu ?? (label && <span className="pricing-company">{label}</span>)}
      {starts.length > 1 && <div className="pricing-context">
        <CatalogChoice label={t("modelCatalog.inputTokens")} value={String(after)}
          options={inputRangeOptions(starts, locale)} onChange={value => select(Number(value))} />
      </div>}
      <PriceUnitMenu value={unit} onChange={setUnit} triggerClassName="pricing-unit" />
    </div>
    <PriceTable rows={rows} heading={heading} name={name} unit={unit}
      baseOnly={baseOnly} {...(descriptionId && { descriptionId })} />
    {pages > 1 && <PricePager index={index} pages={pages}
      move={step => setPage({ group: id, offset: (index + step) * limit })} />}
    {footer?.(baseOnly)}
  </>;
}

export function PricingBlock({ children, compact }: { children: (heading: string) => ReactNode; compact?: boolean }) {
  const { t } = useLocale();
  const heading = "pricing-title";
  return <section className="pricing-section landing-stop" data-compact={compact || undefined} id="pricing" tabIndex={-1} aria-labelledby={heading}>
    <div className="pricing-block">
      <h2 className="pricing-title" id={heading}>{t("landing.pricing")}</h2>
      <div className="pricing-sheet">{children(heading)}</div>
    </div>
  </section>;
}
