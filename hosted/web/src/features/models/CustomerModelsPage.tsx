import { useState } from "react";
import { groupModels } from "../../../../../shared/frontend/modelCatalog";
import { CopyValueButton } from "../../components/CopyButton";
import { Models } from "../../components/Icons";
import { OptionMenu } from "../../components/OptionMenu";
import { useSiteBrand } from "../../components/SiteBrand";
import { WorkspaceEmpty } from "../../components/WorkspaceEmpty";
import { useLocale } from "../../i18n/LocaleProvider";
import { CustomerModelsFrame } from "./CustomerModelsFrame";
import { ModelContext } from "./ModelContext";
import { modelContextRanges, modelRate, pricePresentation, selectedModelVariant, type CustomerModel } from "./model";
import { TokenTariff } from "./PriceBreakdown";
import { PricePager, PriceTable, type PriceRow } from "./PriceTable";
import { usePricingPageSize } from "./PricingBlock";
import { ModelPricePublication } from "./publicationTime";
import "./models.css";

type LoadState = { kind: "loading" } | { kind: "unavailable"; retry: () => void };

export function CustomerModelsPage({ models = [], state }: {
  models?: readonly CustomerModel[];
  state?: LoadState;
}) {
  const { t } = useLocale();
  const { displayName } = useSiteBrand();
  const limit = usePricingPageSize();
  const [provider, setProvider] = useState<string>();
  const [page, setPage] = useState<{ group: string; index: number }>();
  const [variants, setVariants] = useState<ReadonlyMap<string, string>>(() => new Map());
  const groups = groupModels(models, { metadata: model => ({ catalogProvider: model.catalogProvider ?? model.publisher ?? null }) });
  const group = groups.find(item => item.id === provider) ?? groups[0];
  const hasProvider = groups.some(item => item.provider !== "other");
  const pages = group ? Math.ceil(group.models.length / limit) : 1;
  const index = Math.min(page && page.group === group?.id ? page.index : 0, pages - 1);

  const rows: PriceRow[] = (group?.models.slice(index * limit, (index + 1) * limit) ?? []).map(model => {
    const selected = selectedModelVariant(model, variants.get(model.id));
    const pricing = selected ?? model;
    const input = pricePresentation(pricing, "input"), output = pricePresentation(pricing, "output");
    const change = model.scheduledChange?.action === "price" ? model.scheduledChange.rates : undefined;
    const next = change && (modelRate(change.input) !== input.price || modelRate(change.output) !== output.price)
      ? { input: change.input, output: change.output } : undefined;
    const nextCached = change && modelRate(change.cached) !== modelRate(pricing.rates.cacheRead) ? change.cached : undefined;
    const context = (model.contextTokens != null && Number.isSafeInteger(model.contextTokens) && model.contextTokens > 0)
      || Boolean(selected && modelContextRanges(model, selected.tier).some(range => range.min != null || range.max != null));
    const metadata = context || model.protocols.length > 0;
    const hasTariff = nextCached !== undefined || Object.values(pricing.rates).some(rate => modelRate(rate) !== null);
    return {
      model: model.id,
      variantId: selected?.id,
      rates: { input: input.price, output: output.price },
      official: input.official === null && output.official === null ? null : {
        rates: { input: input.official, output: output.official },
        savings: { input: input.discount, output: output.discount },
      },
      ...(next && { next }),
      identity: <div className="customer-price-model">
        {model.name !== model.id && <strong>{model.name}</strong>}
        <CopyValueButton text={model.id} label={t("modelCatalog.copyId", { name: model.name })} />
        <ModelPricePublication model={model} />
      </div>,
      ...((hasTariff || metadata) && { breakdown: {
        label: t("modelCatalog.detailsFor", { name: model.name }),
        unit: t("modelCatalog.tokenUnit"),
        content: <>
          <TokenTariff rates={pricing.rates} {...(nextCached !== undefined && { nextCacheRead: nextCached })} />
          {metadata && <dl className="price-breakdown-meta">
            {context && <div><dt>{t("modelCatalog.context")}</dt><dd>
              <ModelContext model={model} selected={selected} onChange={id => setVariants(current => new Map(current).set(model.id, id))} />
            </dd></div>}
            {model.protocols.length > 0 && <div><dt>{t("modelCatalog.protocol")}</dt><dd>{model.protocols.join(" · ")}</dd></div>}
          </dl>}
        </>,
      } }),
    };
  });

  return <CustomerModelsFrame>{heading => group ? <>
    {hasProvider && <div className="pricing-controls">
      <OptionMenu label={t("modelStatus.companies")} value={group.id} triggerClassName="model-company-trigger"
        options={groups.map(item => ({ value: item.id, label: item.provider === "other" ? t("modelCatalog.otherCompany") : item.label }))}
        onChange={value => { if (value !== group.id) { setProvider(value); setPage(undefined); } }} />
    </div>}
    <PriceTable rows={rows} heading={heading} description={t("landing.priceUnit")} name={displayName} />
    {pages > 1 && <PricePager kind="models" value={`${index + 1} / ${pages}`} atStart={index === 0}
      atEnd={index === pages - 1} move={step => setPage({ group: group.id, index: index + step })} />}
  </> : state ? <div className="customer-price-state">
    {state.kind === "unavailable" ? <>
      <p role="alert">{t("unavailable.server")}</p>
      <button type="button" className="button" onClick={state.retry}>{t("common.retry")}</button>
    </> : <p role="status">{t("unavailable.connecting")}</p>}
  </div> : <WorkspaceEmpty icon={Models} title={t("modelCatalog.noModels")} />}</CustomerModelsFrame>;
}
