import { createContext, useContext, type Dispatch, type SetStateAction } from "react";
import type { CatalogReference } from "@/api/models/catalog";
import { formatModelPrice } from "@/features/models/model";
import { useLocale } from "@/i18n/LocaleProvider";
import type { RateKey } from "@/pricing/accountSalePricing";

export const referenceLabels = {
  official: "landing.officialPrice", catalog: "ownerCatalog.referenceRate", cached_catalog: "ownerCatalog.cachedReferenceRate",
} as const;

export const QuoteComparison = createContext<{
  reference: CatalogReference | undefined;
  setOffer: Dispatch<SetStateAction<string | undefined>>;
  draft: string | undefined;
  setDraft: Dispatch<SetStateAction<string | undefined>>;
  panel: HTMLDivElement | null;
  raises: boolean;
  revision: string;
} | null>(null);

export function QuoteRate({ component, value }: { component: RateKey | undefined; value: string | null | undefined }) {
  const { t, locale } = useLocale();
  const reference = useContext(QuoteComparison)?.reference;
  const key = component === "cacheRead" ? "cached" : component;
  const rate = key && reference?.rates[key];
  const kind = (key?.startsWith("cacheWrite") ? reference?.cache_write_kind : undefined) ?? reference?.kind;
  const hint = value != null && rate !== undefined && kind
    ? `${t(referenceLabels[kind])}: ${formatModelPrice(rate, locale)}` : undefined;
  return <bdi tabIndex={hint ? 0 : undefined} aria-description={hint} data-relay-tooltip={hint}
    data-relay-tooltip-press={hint ? "" : undefined}>{formatModelPrice(value ?? null, locale)}</bdi>;
}
