import { useState } from "react";
import { WorkspacePending } from "@/components/WorkspacePending";
import { CopyButton, CopyValueButton } from "@/components/CopyButton";
import { Models } from "@/components/Icons";
import { useSiteBrand } from "@/components/SiteBrand";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { CustomerModelsFrame } from "./CustomerModelsFrame";
import { ModelContext } from "./ModelContext";
import { ModelFormatHint } from "./ModelFormatHint";
import { modelContextRanges, modelRate, pricePairPresentation, pricingAtRange, selectedModelVariant, type CustomerModel, type ModelPriceUnit } from "./model";
import { TokenTariff } from "./PriceBreakdown";
import { priceChange, priceThresholds } from "./priceChange";
import { PriceChangeSummary } from "./PriceChangeSummary";
import { CatalogPrices } from "./PricingBlock";
import { localPublicationTime, ModelPricePublication } from "./publicationTime";

type LoadState = { kind: "loading" } | { kind: "unavailable"; retry: () => void };

export function CustomerModelsPage({ models = [], state, target, active = true }: {
  models?: readonly CustomerModel[];
  state?: LoadState;
  target?: string | null;
  active?: boolean;
}) {
  const { t, locale } = useLocale();
  const { displayName } = useSiteBrand();
  const [variants, setVariants] = useState<ReadonlyMap<string, string>>(() => new Map());

  function row(model: CustomerModel, after: number, unit: ModelPriceUnit) {
    const selected = selectedModelVariant(model, variants.get(model.id));
    const published = model.publishedTariff;
    const pricing = published
      ? pricingAtRange(model, after, published.terms, model.bandReferences, published.protocol)
      : selected ?? model;
    const pair = pricePairPresentation(pricing);
    const pending = model.scheduledChange?.action === "price" ? model.scheduledChange : undefined;
    const change = pending && published && priceChange({
      ...pending, model: model.id, previous_terms: published.terms, protocol: published.protocol,
    }, after);
    const tariff = change ? <PriceChangeSummary change={change} catalogUnit={unit} />
      : <TokenTariff rates={pricing.rates} unit={unit} />;
    const context = (model.contextTokens != null && Number.isSafeInteger(model.contextTokens) && model.contextTokens > 0)
      || Boolean(selected && modelContextRanges(model, selected.tier).some(range => range.min != null || range.max != null));
    const metadata = context || model.protocols.length > 0;
    const hasTariff = Boolean(change) || Object.values(pricing.rates).some(rate => modelRate(rate) !== null);
    const copyLabel = t("modelCatalog.copyId", { name: model.name });
    return {
      model: model.id,
      baseOnly: after === 0 && Boolean(published?.terms.bands?.length) && !model.bandReferences?.length,
      ...pair,
      scheduled: !!change,
      targeted: active && model.id === target,
      identity: <div className="customer-price-model">
        {model.name !== model.id && <strong>{model.name}</strong>}
        {model.formats ? <div className="customer-price-model-id">
          <ModelFormatHint model={model.id} formats={model.formats} />
          <CopyButton text={model.id} label={copyLabel} compact />
        </div> : <CopyValueButton text={model.id} label={copyLabel} />}
        <ModelPricePublication model={model} />
      </div>,
      ...((hasTariff || metadata) && { breakdown: {
        label: t("modelCatalog.detailsFor", { name: model.name }),
        ...(change && { description: t("modelCatalog.priceAt", { time: localPublicationTime(change.effective_at_s, locale) }) }),
        content: <>
          {tariff}
          {metadata && <dl className="price-breakdown-meta">
            {context && <div><dt>{t("modelCatalog.context")}</dt><dd>
              <ModelContext model={model} selected={selected} onChange={id => setVariants(current => new Map(current).set(model.id, id))} />
            </dd></div>}
            {model.protocols.length > 0 && <div><dt>{t("modelCatalog.protocol")}</dt><dd>{model.protocols.join(" · ")}</dd></div>}
          </dl>}
        </>,
      } }),
    };
  }

  const initialModel = models.find(m => m.id === target);
  return <CustomerModelsFrame>{heading => models.length
    ? <CatalogPrices key={initialModel?.id} models={models} heading={heading} name={displayName} row={row}
      thresholds={model => priceThresholds(model.publishedTariff?.terms,
        model.scheduledChange?.action === "price" ? model.scheduledChange.terms : undefined)}
      initialModel={initialModel} />
    : state ? <div className="customer-price-state">
      {state.kind === "unavailable" ? <FailureNotice message={t("unavailable.server")}>
        <button type="button" className="button" onClick={state.retry}>{t("common.retry")}</button>
      </FailureNotice> : <WorkspacePending />}
    </div> : <WorkspaceEmpty icon={Models} title={t("modelCatalog.noModels")} />}</CustomerModelsFrame>;
}
