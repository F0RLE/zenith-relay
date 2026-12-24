import { useState } from "react";
import { priceRangeStarts } from "@shared/pricing/pricing";
import { textProtocolLabels, type OwnerCatalogModel, type SupplierTerms } from "@/api/models/catalog";
import type { ModelPublication } from "@/api/models/publications";
import { formatMicroUsdInput, parseMicroUsdInput } from "@/api/moneyInput";
import { maxImagePrice } from "@/api/pool/localPoolCatalog";
import { Cloud } from "@/components/Icons";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { ownerConnectionsPath } from "@/features/app/routes";
import { CatalogChoice } from "@/features/models/CatalogChoice";
import { inputRangeOptions } from "@/features/models/priceLabels";
import { priceThresholds } from "@/features/models/priceChange";
import { quoteRates } from "@/features/models/supplierTerms";
import { useLocale } from "@/i18n/LocaleProvider";
import type { SaleDiscounts } from "@/pricing/accountSalePricing";
import type { AccountSupplyContext } from "../pricing/AccountSupply";
import { ModelSourcePrices, useLocalDiscounts } from "../pricing/LocalModelPrices";
import { PendingModelPrice } from "../pricing/PendingModelPrice";
import { raisesPrice } from "../pricing/PriceTiming";
import { PriceQuoteFooter, type PriceQuote } from "../pricing/PriceQuoteCards";
import { QuoteComparison } from "../pricing/QuoteComparison";
import { exceedsSale, SupplierPriceSummary } from "../pricing/SupplierPrices";
import { tariffOffers } from "../pricing/tariffOffers";
import { CurrentCatalogRates, type CatalogRow } from "./ModelCatalogWorkspace";
import type { ApplyRule } from "./useOwnerRules";
import "@/features/models/models.css";

export function ImageTariff({ item, model, price, revision, csrf, change, supply }: {
  item: CatalogRow; model: string; price: number | null; revision: string | undefined; csrf: string;
  change: (enabled: boolean, price?: number) => void; supply: AccountSupplyContext;
}) {
  const { t } = useLocale();
  const quotes = useLocalDiscounts(revision, model);
  const [draft, setDraft] = useState(() => price === null ? "" : formatMicroUsdInput(BigInt(price)));
  const amount = parseMicroUsdInput(draft);
  const invalid = amount === null || amount < 1n || amount > BigInt(maxImagePrice);
  const enabled = !!item.access?.enabled;
  const disabled = !item.access || !!item.access.disabled;
  return <>
    <form className="relay-form owner-image-tariff" onSubmit={event => {
      event.preventDefault();
      if (disabled) return;
      if (enabled) change(false);
      else if (!invalid) change(true, Number(amount));
    }}>
      <label>{t("ownerCatalog.imagePrice")}
        <input type="text" inputMode="decimal" maxLength={11} value={draft} disabled={disabled || enabled}
          aria-invalid={!!draft && invalid} onChange={event => setDraft(event.currentTarget.value)} />
      </label>
      <button type="submit" className={enabled ? "relay-button" : "relay-button primary"}
        disabled={disabled || !enabled && invalid}>{t(enabled ? "localAccounts.disable" : "localAccounts.enable")}</button>
      {item.feedback && <small role="alert">{t(item.feedback)}</small>}
    </form>
    <ModelSourcePrices model={model} members={item.sources} publisher="" quotes={quotes} after={0}
      accountRates={new Map()} apiQuotes={[]} csrf={csrf} disabled={disabled} perImage
      preview={undefined} onSaved={supply.onApplied} supply={supply} />
  </>;
}

export function ModelTariff({ item, entry, publication, apply, locked, revision, csrf, localDisabled, preview, onSaved, supply }: {
  item: CatalogRow; entry: OwnerCatalogModel | undefined; publication: ModelPublication | undefined;
  apply: ApplyRule; locked: boolean; revision: string | undefined; csrf: string; localDisabled: boolean;
  preview: { revision: string; discounts: SaleDiscounts } | undefined; onSaved: () => void; supply: AccountSupplyContext;
}) {
  const { t, locale } = useLocale();
  const [selection, select] = useState(0);
  const [offer, setOffer] = useState<string>();
  const [draft, setDraft] = useState<string>();
  const [panel, setPanel] = useState<HTMLDivElement | null>(null);
  const { rules } = supply;
  const local = revision ? entry?.local : undefined;
  const quotes = useLocalDiscounts(local && revision, local?.model);
  const accounts = local ? quotes.snapshot?.accounts ?? [] : [];
  const { suppliers, effective, terms, active, selected } = tariffOffers(rules, publication);
  // Account quotes have their own editable cards, not a second API card.
  const apiSources = suppliers.filter(rule => !rule.account_supply);
  const increase = (next: SupplierTerms) => active && raisesPrice(terms, next);
  const starts = priceRangeStarts([
    ...priceThresholds(terms, publication?.pending?.action === "price" ? publication.pending.terms : undefined),
    ...apiSources.flatMap(rule => priceThresholds(rule.purchase_terms, rule.supplier_price?.terms ?? undefined)),
    ...accounts.flatMap(account => priceThresholds(account.supply?.terms)),
  ]);
  // The range changes the comparison, never the scope of a tariff write.
  const after = starts.includes(selection) ? selection : 0;
  const rates = after && terms ? quoteRates(terms, after, effective?.wire ?? publication?.protocol) : undefined;
  const offers = new Map<string, { name: string; rates: ReturnType<typeof quoteRates>; raises: boolean }>();
  const apiQuotes = apiSources.map((rule): PriceQuote => {
    const price = rule.supplier_price!;
    const next = price.terms;
    const rates = quoteRates(next ?? {}, after, rule.wire);
    const offerId = `api:${rule.id}`;
    const chosen = !!next && selected(rule, next);
    if (next && !chosen) offers.set(offerId, { name: rule.source, rates, raises: increase(next) });
    const cost = rule.purchase_terms ?? rule.purchase;
    const blockedByCost = price.blocked_by_cost ?? (terms && cost && exceedsSale(terms, cost));
    const missing = t(cost ? "catalog.belowCost" : "accountPricing.notQuoted");
    const status = blockedByCost ? t("accountPricing.aboveSale") : !next ? missing
      : t(rule.ready ? "accountPricing.ready" : "accountPricing.inactive");
    return {
      id: offerId, name: rule.source, detail: rule.wire ? textProtocolLabels[rule.wire] : null,
      rates, selected: chosen, available: rule.ready && !!next && !blockedByCost, status,
      breakdown: cost && <SupplierPriceSummary terms={next ?? {}} purchase={cost} wire={rule.wire} after={after} />,
      action: <>
        {blockedByCost && <small className="supplier-over-cost">{t("accountPricing.aboveSale")}</small>}
        {!next ? <small>{missing}</small> : !chosen && !supply.blocked &&
          <PriceQuoteFooter disabled={locked || !!preview} offerId={offerId} version={JSON.stringify([rule.revision, next])}
            onApply={timing => void apply(rule, "supplier_use", { supplier_terms: next, ...(timing && { timing }) })} />}
      </>,
    };
  });
  const accountSources = new Map(rules.filter(rule => rule.account_supply).map(rule => [rule.source_id, rule]));
  const accountRates = new Map<string, ReturnType<typeof quoteRates>>();
  for (const account of accounts) {
    if (!account.supply) continue;
    const source = accountSources.get(account.supply.source);
    const rates = quoteRates(account.supply.terms, after, account.supply.protocol ?? source?.wire);
    accountRates.set(account.id, rates);
    if (account.allowed !== false && source && !selected(source, account.supply.terms)) {
      offers.set(`account:${account.id}`, { name: account.label, rates, raises: increase(account.supply.terms) });
    }
  }
  const comparison = draft ?? offer;
  const range = starts.length > 1 && <div className="owner-price-range">
    <CatalogChoice label={t("modelCatalog.inputTokens")} value={String(after)}
      options={inputRangeOptions(starts, locale)} onChange={value => select(Number(value))} />
  </div>;
  // Catalog references describe the base range only.
  return <QuoteComparison.Provider value={{ reference: after ? undefined : item.reference, setOffer, draft, setDraft, panel,
    raises: !!draft && !!offers.get(draft)?.raises,
    revision: JSON.stringify([publication?.revision, rules[0]?.pool_access, active, terms]) }}>
    {rules.some(r => !r.account_supply && r.admitted) && !rules.some(r => r.purchase || r.purchase_terms) && <div className="owner-catalog-scope">
      <span>{t("catalog.purchaseRequired")}</span>
      <a href={`${ownerConnectionsPath}?tab=api`}>{t("pool.apiSources")}</a>
    </div>}
    {item.current || item.reference || offers.size || item.sale && Object.keys(item.sale).length > 0
      ? <CurrentCatalogRates row={item} rangeRates={rates} range={range} comparison={comparison ? offers.get(comparison) : undefined}
          offers={[...offers.values()]}>
          <div className="price-quote-target" ref={setPanel} />
        </CurrentCatalogRates> : range}
    {publication?.pending && <PendingModelPrice key={publication.pending.id} publication={publication} after={after}
      csrf={csrf} disabled={locked} editPricing={supply.editPricing} />}
    {local || apiQuotes.length
      ? <ModelSourcePrices model={local?.model ?? item.id} members={local?.members} publisher={entry?.publisher ?? "other"}
          apiQuotes={apiQuotes} quotes={quotes} accountRates={accountRates} after={after} csrf={csrf} disabled={localDisabled || locked}
          preview={preview} onSaved={onSaved} supply={{ ...supply, selected }} />
      : <WorkspaceEmpty compact icon={Cloud} title={t("ownerCatalog.noAvailableSources")} />}
  </QuoteComparison.Provider>;
}
