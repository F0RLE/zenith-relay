import { useLocale } from "../../i18n/LocaleProvider";
import { CatalogChoice } from "./CatalogChoice";
import { modelContextRanges, type CustomerModel, type ModelPricingVariant } from "./model";

export function ModelContext({ model, selected, onChange }: {
  model: CustomerModel; selected: ModelPricingVariant | undefined; onChange: (id: string) => void;
}) {
  const { t, locale } = useLocale();
  const ranges = selected ? modelContextRanges(model, selected.tier) : [];
  const number = new Intl.NumberFormat(locale, { notation: "compact", maximumFractionDigits: 1 });
  const maximum = model.contextTokens != null && Number.isSafeInteger(model.contextTokens) && model.contextTokens > 0
    ? number.format(model.contextTokens) : null;
  const options = ranges.flatMap(({ band, min, max }) => {
    const variant = model.pricingVariants?.find(item => item.tier === selected?.tier && item.contextBand === band);
    if (!variant || (min == null && max == null)) return [];
    const low = min == null ? "" : `> ${number.format(min)}`;
    const high = max == null ? "" : `≤ ${number.format(max)}`;
    const shortLabel = low && high ? `${low} · ${high}` : low || high;
    const label = low && high ? shortLabel : t(low ? "modelCatalog.longContext" : "modelCatalog.shortContext", { tokens: number.format((min ?? max)!) });
    return [{ value: variant.id, label, shortLabel }];
  });
  if (!selected || !options.length) return <span>{maximum ?? "—"}</span>;
  return <CatalogChoice label={t("modelCatalog.contextFor", { name: model.name })}
    {...(maximum && { description: t("modelCatalog.maxContext", { tokens: maximum }) })}
    value={selected.id} options={options} onChange={onChange} />;
}
