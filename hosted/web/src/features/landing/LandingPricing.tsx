import { useEffect, useState } from "react";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { catalogPollMs, observeControl } from "@/api/control";
import { readPublicModels, type PublicModelPrice } from "@/api/public/publicModels";
import { ArrowRight } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { pricePairPresentation, pricingAtRange, publishedPricing, type ModelPriceUnit } from "../models/model";
import { TokenTariff } from "../models/PriceBreakdown";
import { priceThresholds } from "../models/priceChange";
import { CatalogPrices, PricingBlock } from "../models/PricingBlock";

type PriceCatalog = Awaited<ReturnType<typeof readPublicModels>> | "failed" | null;

export function useLandingPricing(enabled: boolean) {
  const [catalog, setCatalog] = useState<PriceCatalog>(null);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    if (enabled) return observeControl(readPublicModels, setCatalog, () => setCatalog("failed"), { pollMs: catalogPollMs });
  }, [attempt, enabled]);
  return {
    catalog,
    visible: enabled && (catalog === "failed" || Boolean(catalog?.items.length)),
    retry: () => { setCatalog(null); setAttempt(n => n + 1); },
  };
}

export function LandingPricing({ name, catalog: result, retry }: {
  name: string; catalog: PriceCatalog; retry: () => void;
}) {
  const { t } = useLocale();
  const failed = result === "failed";
  const catalog = failed ? null : result;
  function row(item: PublicModelPrice, after: number, unit: ModelPriceUnit) {
    const pricing = pricingAtRange(publishedPricing(item), after, item.terms ?? item.rates, item.band_references, item.protocol);
    return {
      model: item.model, baseOnly: Boolean(item.baseOnly),
      ...pricePairPresentation(pricing),
      breakdown: {
        label: t("modelCatalog.detailsFor", { name: item.model }),
        content: <TokenTariff rates={pricing.rates} unit={unit} />,
      },
    };
  }
  return <PricingBlock compact={failed}>{heading => catalog?.items.length
    ? <CatalogPrices models={catalog.items} heading={heading} name={name} row={row}
      thresholds={item => priceThresholds(item.terms)}
      descriptionId="landing-price-note"
      footer={baseOnly => (catalog.hasMore || baseOnly) && <div className="landing-price-more">
        <a className="landing-jump" href="/app/models">{t("landing.pricingDetails")}<ArrowRight aria-hidden="true" /></a>
      </div>} />
    : failed ? <FailureNotice className="pricing-retry" message={t("landing.priceLoadError")}>
      <button type="button" className="key-button key-secondary" onClick={retry}>{t("common.retry")}</button>
    </FailureNotice> : null}
  </PricingBlock>;
}
