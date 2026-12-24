import type { AccountPricingLabels } from "./AccountPricingEditor";
import type { Translator } from "@/i18n/types";
import { priceLabels } from "@/features/models/priceLabels";

export function accountPricingLabels(t: Translator): AccountPricingLabels {
  return {
    model: t("modelRules.model"), unit: t("modelRules.units"), discount: t("accountPricing.discount"),
    accountDiscount: t("accountPricing.accountDiscount"), reference: t("landing.officialPrice"), discountColumn: t("landing.discount"),
    groupDiscount: t("accountPricing.groupDiscount"), modelDiscount: t("accountPricing.modelDiscount"), manual: t("catalog.fixedPrices"),
    details: t("accountPricing.details"), none: t("modelRules.empty"),
    input: t(priceLabels.input), output: t(priceLabels.output), cacheRead: t(priceLabels.cached),
    cacheWrite: t("modelCatalog.cacheWrite"), cacheWrite5m: t("accountPricing.cacheWrite5m"),
    cacheWrite1h: t("accountPricing.cacheWrite1h"),
    cacheWrite30m: t("accountPricing.cacheWrite30m"), cacheWrite12h: t("accountPricing.cacheWrite12h"),
    tier: t("accountPricing.tier"), standard: t("accountPricing.base"), flex: t("modelCatalog.flexTier"),
    priority: t("modelCatalog.priorityTier"), ultrafast: t("modelCatalog.ultrafastTier"),
    band: t("accountPricing.context"),
  };
}
