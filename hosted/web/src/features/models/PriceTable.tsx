import { useEffect, useId, useRef } from "react";
import type { ReactNode } from "react";
import type { PricePair as Pair } from "@/api/models/priceComparison";
import { ChevronLeft, ChevronRight, Clock3 } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { formatPercent } from "@/i18n/values";
import { formatModelPrice, type ModelPriceUnit, type pricePairPresentation } from "./model";
import { PriceBreakdown, type Breakdown } from "./PriceBreakdown";
import { pricePairUnit } from "./priceLabels";
import "./price-table.css";

type Rates = Pair<string | null>;
export type PriceRow = ReturnType<typeof pricePairPresentation> & {
  model: string;
  identity?: ReactNode;
  baseOnly?: boolean;
  scheduled?: boolean;
  targeted?: boolean;
  breakdown?: Breakdown;
};

function PricePair({ rates, savings, unit }: { rates: Rates; savings?: Pair<number | null>; unit: ModelPriceUnit }) {
  const { locale } = useLocale();
  const rate = (side: keyof Rates) => {
    const price = formatModelPrice(rates[side], locale, 2, unit);
    const Tag = savings?.[side] ? "s" : "span";
    return <Tag data-rate={side} data-long-rate={price.length > 7 || undefined}>{price}</Tag>;
  };
  return <span className="price-pair">
    {rate("input")}{" "}<span className="price-slash">/</span>{" "}{rate("output")}
  </span>;
}

function maxSaving({ reference }: PriceRow) {
  return Math.max(reference?.savings.input ?? 0, reference?.savings.output ?? 0);
}

export function PriceTable({ rows, heading, name, unit, descriptionId, baseOnly = false }: {
  rows: readonly PriceRow[];
  heading: string;
  name: string;
  unit: ModelPriceUnit;
  descriptionId?: string;
  baseOnly?: boolean;
}) {
  const { t, locale } = useLocale();
  const generatedId = useId();
  const target = useRef<HTMLTableRowElement>(null);
  const targetId = rows.find(row => row.targeted)?.model;
  // The workspace first reveals the staged pane and focuses its main region.
  useEffect(() => {
    if (targetId) {
      target.current?.focus({ preventScroll: true });
      target.current?.scrollIntoView({ block: "nearest" });
    }
  }, [targetId]);
  const noteId = descriptionId ?? generatedId;
  const official = rows.some(row => row.reference?.source);
  const catalog = rows.some(row => row.reference?.source === null);
  const comparison = official || catalog;
  const discount = rows.some(row => maxSaving(row) > 0);
  const comparisonLabel = !catalog ? t("landing.officialPrice")
    : official ? t("ownerCatalog.referenceRate") : t("landing.catalogPrice");
  const discountLabel = rows.some(row => row.baseOnly && maxSaving(row) > 0) ? t("landing.baseDiscount") : t("landing.discount");
  const discountHint = t("landing.maxDiscountHint");
  const relayLabel = t("landing.relayPrice", { name });
  return <>
    <div className="price-table-layout"><table className="price-table" role="table" data-comparison={comparison} aria-labelledby={heading} aria-describedby={noteId}>
      <thead role="rowgroup"><tr role="row">
        <th scope="col" role="columnheader">{t("landing.model")}</th>
        {comparison && <th scope="col" role="columnheader" className="price-heading">{comparisonLabel}</th>}
        <th scope="col" role="columnheader" className="price-heading">{relayLabel}</th>
        {discount && <th scope="col" role="columnheader" className="price-saving-heading"
          aria-description={discountHint} data-relay-tooltip={discountHint}>{discountLabel}</th>}
      </tr></thead>
      <tbody role="rowgroup">{rows.map(row => {
        const { reference } = row;
        const saving = maxSaving(row);
        const retail = <>
          {row.scheduled && <span className="scheduled-price-label" aria-hidden="true">
            <span className="price-rate-label">{relayLabel}</span><Clock3 className="price-clock" />
          </span>}
          <PricePair rates={row.rates} unit={unit} />
        </>;
        const label = reference ? t(reference.source ? "landing.officialPrice" : "landing.catalogPrice") : comparisonLabel;
        const price = <>
          <span className="price-rate-label" aria-hidden="true">{label}</span>
          {reference ? <PricePair rates={reference.rates} savings={reference.savings} unit={unit} /> : <span className="price-missing-rate">—</span>}
        </>;
        return <tr key={row.model} className="price-row" role="row" data-model-id={row.model}
          {...(row.targeted && { ref: target, tabIndex: -1 })}
          data-saving={saving > 0} data-breakdown={!!row.breakdown || undefined}>
          <th scope="row" role="rowheader" aria-label={row.identity ? row.model : undefined}>{row.identity ?? <code>{row.model}</code>}</th>
          {comparison && <td role="cell" className="price-official" data-relay-tooltip={label !== comparisonLabel ? label : undefined}>
            {reference?.source ? <a href={reference.source} rel="noreferrer">{price}</a>
              : <span className="price-reference">{price}</span>}
          </td>}
          <td role="cell" className="price-retail">
            {!row.scheduled && <span className="price-rate-label" aria-hidden="true">{relayLabel}</span>}
            {row.breakdown ? <PriceBreakdown breakdown={row.breakdown}>{retail}</PriceBreakdown> : retail}
          </td>
          {discount && <td role="cell" className="price-saving">
            {saving > 0 && <span className="price-discount">{formatPercent(-saving / 100, locale, 12)}</span>}
          </td>}
        </tr>;
      })}</tbody>
    </table></div>
    <p id={noteId} hidden>{t(pricePairUnit(unit, baseOnly))}</p>
  </>;
}

export function PricePager({ index, pages, move }: {
  index: number; pages: number; move: (step: number) => void;
}) {
  const { t } = useLocale();
  return <div className="price-pager">
    <button className="price-step" type="button" disabled={index === 0} onClick={() => move(-1)}
      aria-label={t("landing.previousModels")}><ChevronLeft aria-hidden="true" /></button>
    <span aria-live="polite">{index + 1} / {pages}</span>
    <button className="price-step" type="button" disabled={index === pages - 1} onClick={() => move(1)}
      aria-label={t("landing.nextModels")}><ChevronRight aria-hidden="true" /></button>
  </div>;
}
