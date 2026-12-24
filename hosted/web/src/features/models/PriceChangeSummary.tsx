import { Clock3 } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { formatModelPrice, type ModelPriceUnit } from "./model";
import { inputRangeLabel, rateComponentLabel } from "./priceLabels";
import type { PriceChange } from "./priceChange";
import { localPublicationTime } from "./publicationTime";
import "./price-change.css";

export function PriceChangeSummary({ change, catalogUnit }: { change: PriceChange; catalogUnit?: ModelPriceUnit }) {
  const { t, locale } = useLocale();
  const unit = catalogUnit ?? "million";
  const unitLabel = t(unit === "thousand" ? "modelRules.unitsThousand" : "modelCatalog.tokenUnit");
  const { applied, previous_terms, effective_at_s } = change;
  const time = localPublicationTime(effective_at_s, locale);
  return <div className="price-change">
    <div className="price-change-columns" role="table" aria-label={change.model} data-compare={!!previous_terms}>
      <div className="price-change-heading" role="row">
        <span role="columnheader" aria-label={unitLabel}>{!catalogUnit && unitLabel}</span>
        {previous_terms && <span role="columnheader">{t(applied ? "priceChange.was" : "priceChange.now")}</span>}
        <span role="columnheader">{t(!previous_terms ? "priceChange.rate" : applied ? "priceChange.became" : "priceChange.next")}</span>
      </div>
      {change.bands.map(band => <div className="price-change-band" role="rowgroup" key={band.after}>
        {change.ranged && <div className="price-change-range" role="row"><span role="rowheader" aria-colspan={previous_terms ? 3 : 2}>
          {t("modelCatalog.inputTokens")} · {inputRangeLabel(band.after, band.end, locale)}
        </span></div>}
        {band.rows.map(({ component, from, to }) => <div key={component} className="price-change-rate" role="row"
          data-component={component} data-unchanged={from === to || undefined}>
          <span role="rowheader">{rateComponentLabel(component, t)}</span>
          {previous_terms && <span role="cell">{formatModelPrice(from, locale, 0, unit)}</span>}
          <strong role="cell">{formatModelPrice(to, locale, 0, unit)}</strong>
        </div>)}
      </div>)}
    </div>
    <time dateTime={new Date(effective_at_s * 1000).toISOString()}>
      <Clock3 aria-hidden="true" />{previous_terms ? t(applied ? "priceChange.appliedAt" : "modelCatalog.priceAt", { time }) : time}
    </time>
  </div>;
}
