import { components, type Prices } from "../../api/catalog";
import { useLocale } from "../../i18n/LocaleProvider";
import { formatModelPrice } from "../models/model";

export const priceLabels = { input: "modelCatalog.input", cached: "modelCatalog.cacheRead", output: "modelCatalog.output" } as const;

export function PriceStrip({ prices }: { prices: Partial<Prices> }) {
  const { t, locale } = useLocale();
  return <dl className="catalog-prices">{components.map(k => {
    const rate = prices[k];
    return <div key={k} data-component={k}>
      <dt>{t(priceLabels[k])}</dt>
      <dd data-relay-tooltip={rate === undefined ? undefined : t("modelRules.units")}>{formatModelPrice(rate ?? null, locale)}
        {rate !== undefined && <span className="sr-only"> {t("modelRules.units")}</span>}</dd>
    </div>;
  })}</dl>;
}
