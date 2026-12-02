import { useId } from "react";
import type { ReactNode } from "react";
import { ChevronLeft, ChevronRight } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import { formatModelPrice } from "./model";
import { PriceBreakdown, type Breakdown } from "./PriceBreakdown";
import "./price-table.css";

type Pair<T> = { input: T; output: T };
type Rates = Pair<string | null>;
export type TokenPrice = {
  rates: Rates;
  official?: { rates: Rates; savings: Pair<number | null>; source?: string } | null;
};
export type ImagePrice = {
  model: string;
  image: { official: string; relay: string; source: string; savings: number };
};
export type PriceRow = {
  model: string;
  identity?: ReactNode;
  variantId?: string | undefined;
  next?: Rates;
  breakdown?: Breakdown;
} & (TokenPrice | ImagePrice);

function PricePair({ rates, savings }: { rates: Rates; savings?: Pair<number | null> }) {
  const { locale } = useLocale();
  const rate = (side: keyof Rates) => {
    const price = formatModelPrice(rates[side], locale, 2);
    const Tag = savings?.[side] ? "s" : "span";
    return <Tag data-rate={side} data-long-rate={price.length > 7 || undefined}>{price}</Tag>;
  };
  return <span className="price-pair">
    {rate("input")}{" "}<span className="price-slash">/</span>{" "}{rate("output")}
  </span>;
}

function rowSavings(row: PriceRow) {
  return "image" in row ? { input: row.image.savings, output: row.image.savings } : row.official?.savings;
}

function Discount({ values }: { values: Pair<number | null> }) {
  const { input, output } = values;
  const { locale, t } = useLocale();
  const percent = (value: number) => new Intl.NumberFormat(locale, {
    style: "percent", maximumFractionDigits: 12,
  }).format(-value / 100);
  return input && input === output ? <span className="price-discount">{percent(input)}</span>
    : <span className="price-discount-pair">
      {input && <span className="price-discount">{t("landing.discountInput", { percent: percent(input) })}</span>}
      {output && <span className="price-discount">{t("landing.discountOutput", { percent: percent(output) })}</span>}
    </span>;
}

export function PriceTable({ rows, heading, description, name, preview = false, descriptionId }: {
  rows: readonly PriceRow[];
  heading: string;
  description: string;
  name: string;
  preview?: boolean;
  descriptionId?: string;
}) {
  const { t, locale } = useLocale();
  const generatedId = useId();
  const noteId = descriptionId ?? generatedId;
  const imageEstimate = new Intl.NumberFormat(locale, { maximumSignificantDigits: 2 });
  const perImage = (usd: string) => `≈ $${imageEstimate.format(Number(usd))}`;
  const comparison = rows.some(row => "image" in row || row.official);
  const discount = rows.some(row => {
    const values = rowSavings(row);
    return values?.input || values?.output;
  });
  const comparisonLabel = t("landing.officialPrice");
  const relayLabel = t(preview ? "landing.estimatedPrice" : "landing.relayPrice", { name });
  return <>
    <div className="price-table-layout"><table className="price-table" role="table" data-comparison={comparison} aria-labelledby={heading} aria-describedby={noteId}>
      <thead role="rowgroup"><tr role="row">
        <th scope="col" role="columnheader">{t("landing.model")}</th>
        {comparison && <th scope="col" role="columnheader" className="price-heading">{comparisonLabel}</th>}
        <th scope="col" role="columnheader" className="price-heading">{relayLabel}</th>
        {discount && <th scope="col" role="columnheader" className="price-saving-heading">{t("landing.discount")}</th>}
      </tr></thead>
      <tbody role="rowgroup">{rows.map(row => {
        const official = "image" in row ? row.image : row.official;
        const savings = rowSavings(row);
        const saving = Boolean(savings?.input || savings?.output);
        const retail = "image" in row ? <span className="price-image-rate">{perImage(row.image.relay)}</span> : <PricePair rates={row.rates} />;
        const reference = <>
          <span className="price-rate-label" aria-hidden="true">{comparisonLabel}</span>
          {"image" in row ? <s>{perImage(row.image.official)}</s>
            : row.official ? <PricePair rates={row.official.rates} savings={row.official.savings} /> : <span className="price-missing-rate">—</span>}
        </>;
        return <tr key={row.model} className="price-row" role="row" data-model-id={row.model} data-variant-id={row.variantId}
          data-saving={saving} data-breakdown={!!row.breakdown || undefined}>
          <th scope="row" role="rowheader" aria-label={row.identity ? row.model : undefined}>{row.identity ?? <code>{row.model}</code>}</th>
          {comparison && <td role="cell" className="price-official">
            {official?.source ? <a href={official.source} rel="noreferrer">{reference}</a> : reference}
          </td>}
          <td role="cell" className="price-retail">
            <span className="price-rate-label" aria-hidden="true">{relayLabel}</span>
            {row.breakdown ? <PriceBreakdown breakdown={row.breakdown}>{retail}</PriceBreakdown> : retail}
            {row.next && <small className="price-next">{t("modelCatalog.nextPrice", {
              price: `${formatModelPrice(row.next.input, locale, 2)} / ${formatModelPrice(row.next.output, locale, 2)}`,
            })}</small>}
          </td>
          {discount && <td role="cell" className="price-saving">{saving && savings && <Discount values={savings} />}</td>}
        </tr>;
      })}</tbody>
    </table></div>
    <p id={noteId} hidden>{description}</p>
  </>;
}

export function PricePager({ kind, value, move, atStart = false, atEnd = false, announce = true }: {
  kind: "providers" | "models"; value: string; move?: (step: number) => void; atStart?: boolean; atEnd?: boolean;
  announce?: boolean;
}) {
  const { t } = useLocale();
  return <div className="price-pager" data-kind={kind}>
    {move && <button className="price-step" type="button" disabled={atStart} onClick={() => move(-1)}
      aria-label={t(kind === "providers" ? "landing.previousProvider" : "landing.previousModels")}><ChevronLeft aria-hidden="true" /></button>}
    <span aria-live={announce ? "polite" : "off"}>{value}</span>
    {move && <button className="price-step" type="button" disabled={atEnd} onClick={() => move(1)}
      aria-label={t(kind === "providers" ? "landing.nextProvider" : "landing.nextModels")}><ChevronRight aria-hidden="true" /></button>}
  </div>;
}
