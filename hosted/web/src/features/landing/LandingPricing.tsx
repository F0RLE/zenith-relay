import { lazy, Suspense, useEffect, useState } from "react";
import { readPublicModels } from "../../api/publicModels";
import { ArrowRight } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import { PriceTable, type PriceRow } from "../models/PriceTable";
import { PricingBlock } from "../models/PricingBlock";

const emptyCatalog = { items: [], hasMore: false };
const PreviewPricing = import.meta.env.DEV
  ? lazy(async () => ({ default: (await import("./PreviewPricing")).PreviewPricing }))
  : null;

export function LandingPricing({ name, allowPreview, cabinet }: { name: string; allowPreview: boolean; cabinet: boolean }) {
  const { t } = useLocale();
  const [catalog, setCatalog] = useState<Awaited<ReturnType<typeof readPublicModels>> | null>(null);
  useEffect(() => {
    const request = new AbortController();
    void readPublicModels(request.signal).catch(() => emptyCatalog).then(result => {
      if (!request.signal.aborted) setCatalog(result);
    });
    return () => request.abort();
  }, []);
  const preview = allowPreview && catalog?.items.length === 0;
  const rows: PriceRow[] = (catalog?.items ?? []).map(({ model, rates, official }) => ({
    model, rates, official: official && {
      rates: official, source: official.source,
      savings: {
        input: official.discount_tenths.input === null ? null : official.discount_tenths.input / 10,
        output: official.discount_tenths.output === null ? null : official.discount_tenths.output / 10,
      },
    },
  }));
  return <PricingBlock>{heading => preview && PreviewPricing
    ? <Suspense fallback={null}><PreviewPricing name={name} heading={heading} descriptionId="landing-price-note" /></Suspense>
    : rows.length ? <>
      <PriceTable rows={rows} heading={heading} description={t("landing.priceUnit")} descriptionId="landing-price-note" name={name} />
      {cabinet && catalog?.hasMore && <div className="landing-price-more">
        <a className="landing-jump" href="/app/models">{t("landing.allPricing")}<ArrowRight aria-hidden="true" /></a>
      </div>}
    </> : catalog && <p role="status">{t("landing.noPrices")}</p>}
  </PricingBlock>;
}
