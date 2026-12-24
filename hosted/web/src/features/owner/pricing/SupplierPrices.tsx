import { useState } from "react";
import { cacheWriteWindows } from "@shared/pricing/pricing";
import { QuoteRate } from "./QuoteComparison";
import { PricePercent, PriceThreshold } from "./PricingControls";
import {
  components, supplierComponents, textRate, textProtocolLabels,
  type Rule, type SupplierComponent, type SupplierRates, type SupplierTerms,
} from "@/api/models/catalog";
import { ChevronDown, CircleHelp } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { formatMargin } from "@/i18n/values";
import { formatModelPrice, modelRate } from "@/features/models/model";
import { supplierPriceLabel, termsAt } from "@/features/models/supplierTerms";
import type { ApplyRule } from "../models/useOwnerRules";
import "./supplier-prices.css";

const scale = 1_000_000_000_000n;
const hundred = 100n * scale;
const integer = (s: string) => BigInt(s.replace(".", ""));
const decimal = (n: bigint) => `${n / scale}.${(n % scale).toString().padStart(12, "0")}`;
const priceAtPercent = (cost: string, percent: string) => decimal((integer(cost) * integer(percent) + hundred - 1n) / hundred);
const rateInput = (text: string) => text.trim() === "" ? null : textRate(text.trim().replace(",", ".")) ?? undefined;

// Purchases persist as fixed prices. Only hint a percentage when it describes every quoted base rate exactly.
function purchasePercentHint(reference: SupplierRates | undefined, prices: SupplierRates) {
  let percent: bigint | undefined;
  for (const key of components) {
    const base = reference?.[key], price = prices[key];
    if (base === undefined) continue;
    if (price === undefined) return "—";
    const units = integer(base), amount = integer(price) * hundred;
    if (units === 0n && amount === 0n) continue;
    if (units === 0n || amount % units !== 0n) return "—";
    percent ??= amount / units;
    if (percent * units !== amount) return "—";
  }
  return percent === undefined ? "—" : modelRate(decimal(percent)) ?? "—";
}

export function SourceMarkupEditor({ source, busy, apply }: { source: Rule; busy: boolean; apply: ApplyRule }) {
  const { t } = useLocale();
  const { percent: markup, revision } = source.source_markup;
  const [value, setValue] = useState(() => markup === null ? "" : modelRate(decimal(integer(markup) + hundred)) ?? "");
  const multiplier = rateInput(value);
  const percent = multiplier == null ? multiplier : integer(multiplier) < hundred ? undefined : decimal(integer(multiplier) - hundred);
  return <form className="source-markup-editor" onSubmit={event => {
    event.preventDefault();
    if (busy || percent === markup || percent === undefined) return;
    void apply(source, "save", { source_markup: { expected_revision: revision, percent } });
  }}>
    <div className="catalog-actions">
      <label className="supplier-percent" data-relay-tooltip={t("accountPricing.markupHint")}>
        <span>{t("accountPricing.sourceMultiplier")}</span>
        <PricePercent aria-label={t("accountPricing.percentage", { label: t("accountPricing.sourceMultiplier") })}
          maxLength={25} value={value} placeholder="100"
          aria-invalid={percent === undefined || undefined} disabled={busy} onChange={e => setValue(e.currentTarget.value)} />
      </label>
      {percent !== markup && <button className="key-button key-secondary" type="submit" disabled={busy || percent === undefined}>
        {t("common.save")}
      </button>}
    </div>
    {percent === undefined && <small role="status">{t("accountPricing.markupHint")}</small>}
  </form>;
}

export function exceedsSale(sale: SupplierTerms, buy: SupplierTerms) {
  const edges = new Set([0, ...buy.bands?.map(b => b.after) ?? [], ...sale.bands?.map(b => b.after) ?? []]);
  for (const edge of edges) {
    const cost = termsAt(buy, edge + 1), price = termsAt(sale, edge + 1);
    if (supplierComponents.some(k => cost[k] !== undefined && price[k] !== undefined && integer(price[k]) < integer(cost[k])))
      return true;
  }
  return false;
}

function draftRates(saved: SupplierRates | undefined): SupplierRates {
  return Object.fromEntries(supplierComponents.flatMap(key => {
    const displayed = modelRate(saved?.[key]);
    return displayed === null ? [] : [[key, displayed]];
  }));
}

function termsPayload(base: SupplierRates, rows: NonNullable<SupplierTerms["bands"]>) {
  let invalid = false;
  const normalize = (rates: SupplierRates): SupplierRates => Object.fromEntries(supplierComponents.flatMap(key => {
    const rate = rateInput(rates[key] ?? "");
    if (rate === undefined) invalid = true;
    return rate == null ? [] : [[key, rate]];
  }));
  const terms: SupplierTerms = normalize(base);
  const bands = rows.map(({ after, rates }) => ({ after, rates: normalize(rates) }))
    .filter(row => Object.keys(row.rates).length).sort((a, b) => a.after - b.after);
  if (bands.length) terms.bands = bands;
  return { terms, invalid };
}

function purchaseFloor(cost: SupplierTerms, sale: SupplierTerms, percent: string) {
  let invalid = false, below = false;
  const edges = new Set([0, ...cost.bands?.map(b => b.after) ?? [], ...sale.bands?.map(b => b.after) ?? []]);
  if (edges.size > 9) invalid = true;
  for (const edge of edges) {
    const costs = termsAt(cost, edge + 1), overrides = termsAt(sale, edge + 1);
    for (const key of supplierComponents) {
      const cost = costs[key], fixed = overrides[key];
      if (fixed !== undefined && cost === undefined) invalid = true;
      else if (fixed !== undefined && cost !== undefined && integer(fixed) < integer(cost)) below = true;
      else if (fixed === undefined && cost !== undefined && textRate(priceAtPercent(cost, percent)) === null) invalid = true;
    }
  }
  return { invalid, below };
}

function RateFields({ columns, values, reference, purchase, wire, onChange, official }: {
  columns: readonly SupplierComponent[]; values: SupplierRates; reference: SupplierRates; wire: Rule["wire"];
  purchase?: SupplierRates | undefined; official?: boolean;
  onChange: (values: SupplierRates) => void;
}) {
  const { t, locale } = useLocale();
  const compare = purchase ?? (official ? reference : undefined);
  const explanation = purchase ? t("accountPricing.inheritedFromPurchase") : official ? t("accountPricing.referencePlaceholders") : undefined;
  return <div className="supplier-rate-fields" data-compare={!!compare || undefined}>
    {compare && <span className="supplier-rate-base">{t(purchase ? "catalog.purchase" : "ownerCatalog.referenceRate")}</span>}
    <span className="supplier-rate-side">{t(purchase ? "catalog.sale" : "catalog.purchase")}
      {explanation && <span tabIndex={0} data-relay-tooltip={explanation} aria-label={explanation} role="img"><CircleHelp aria-hidden /></span>}
    </span>
    {columns.map(key => {
    const value = values[key] ?? "";
    const cost = purchase?.[key], price = rateInput(value) ?? reference[key];
    const margin = cost && price ? formatMargin(integer(price), integer(cost), locale) : "—";
    const hint = cost && price && rateInput(value) !== undefined
      ? `${t("catalog.purchase")}: ${formatModelPrice(cost, locale)} · ${t("catalog.sale")}: ${formatModelPrice(price, locale)} · ${t("economics.ratio")}: ${margin}`
      : undefined;
    const name = supplierPriceLabel(t, key, wire);
    return <div className="supplier-rate-cell" key={key} data-relay-tooltip={hint}>
      <span>{name}</span>
      {compare && <bdi>{formatModelPrice(compare[key] ?? null, locale)}</bdi>}
      <input aria-label={name} inputMode="decimal" autoComplete="off" spellCheck={false} maxLength={25}
        value={value} placeholder={modelRate(reference[key]) ?? "—"} aria-invalid={rateInput(value) === undefined || undefined}
        onChange={event => onChange({ ...values, [key]: event.currentTarget.value })} />
    </div>;
  })}</div>;
}

export function SupplierPrices({ side, source, busy, apply }: {
  side: "purchase" | "sale"; source: Rule; busy: boolean; apply: ApplyRule;
}) {
  const { t, locale } = useLocale();
  const sale = side === "sale";
  const rule = source.supplier_price;
  const buy: SupplierTerms | null = source.purchase_terms ?? source.purchase;
  const saved: SupplierTerms | null | undefined = sale ? rule?.overrides : buy;
  const [values, setValues] = useState(() => draftRates(saved ?? undefined));
  const [rows, setRows] = useState(() => (saved?.bands ?? []).map(b => ({ ...b, rates: draftRates(b.rates) })));
  const [percentInput, setPercent] = useState(() => sale ? modelRate(rule?.percent) ?? "" : "");
  const [after, setAfter] = useState("");
  const parsed = termsPayload(values, rows);
  const percent = rateInput(percentInput);
  const inheritedPercent = decimal(hundred + (source.source_markup.percent === null ? 0n : integer(source.source_markup.percent)));
  const effectivePercent = percent ?? inheritedPercent;
  const official = source.official_reference;
  const fixedReference = (threshold: number): SupplierRates => {
    if (!sale || !buy) return threshold === 0 ? official ?? {} : {};
    const base = termsAt(buy, threshold + 1);
    const overrides = termsAt(parsed.terms, threshold + 1);
    return Object.fromEntries(supplierComponents.flatMap(k => {
      const cost = base[k];
      return cost === undefined ? [] : [[k, overrides[k] ?? priceAtPercent(cost, effectivePercent)]];
    }));
  };
  const priceCheck = sale && buy ? purchaseFloor(buy, parsed.terms, effectivePercent) : undefined;
  const ttlColumns = supplierComponents.filter(k => k === "short" || k === "long").filter(k =>
    sale ? buy?.[k] !== undefined : source.wire === "messages" || source.wire === "responses");
  const ceiling = (source.context_limit ?? 0) - 1;
  const bandEdges = [...new Set([...rows.map(b => b.after), ...sale && buy?.bands ? buy.bands.map(b => b.after) : []])].sort((a, b) => a - b);
  const threshold = Number(after);
  const canAdd = Number.isInteger(threshold) && threshold > 0 && threshold <= ceiling
    && !bandEdges.includes(threshold) && bandEdges.length < 8;
  const percentInvalid = percent === undefined || typeof percent === "string"
    && (sale ? integer(percent) < hundred : integer(percent) > 10_000n * scale);
  const missingBase = !sale && components.some(k => parsed.terms[k] === undefined);
  const missingTtl = !sale && (parsed.terms.bands ?? []).some(row =>
    ttlColumns.some(k => row.rates[k] !== undefined && parsed.terms[k] === undefined));
  const invalid = parsed.invalid || priceCheck?.invalid || percentInvalid || missingTtl;
  const old = termsPayload(saved ?? {}, saved?.bands ?? []).terms;
  const changed = JSON.stringify(old) !== JSON.stringify(parsed.terms) || sale && percent !== (rule?.percent ?? null);
  const details = ceiling > 0 || ttlColumns.length > 0;
  const purchaseFromReference = () => {
    if (sale || !official || percent == null || percentInvalid) return;
    setValues(Object.fromEntries(supplierComponents.flatMap(k => {
      const base = official[k as keyof typeof official];
      return base === undefined ? values[k] === undefined ? [] : [[k, values[k]]]
        : [[k, modelRate(priceAtPercent(base, percent)) ?? values[k] ?? ""]];
    })));
  };
  return <li className="owner-source-price-row">
    <form className="supplier-price-form" aria-label={source.model} onSubmit={event => {
      event.preventDefault();
      if (!changed || busy || invalid || priceCheck?.below || missingBase) return;
      if (!sale) void apply(source, "purchase_save", { purchase_terms: parsed.terms });
      else if (buy && percent !== undefined) void apply(source, "supplier_save", { supplier_rule: { percent, overrides: parsed.terms } });
    }}>
      <header className="supplier-price-heading">
        <div className="source-sheet-meta"><strong>{source.model}</strong>{source.wire && <span>{textProtocolLabels[source.wire]}</span>}</div>
        {(sale && buy || !sale && official) && <label className="supplier-percent" data-relay-tooltip={t(sale ? "accountPricing.markupHint" : "accountPricing.purchaseFromReference")}>
          <span>{t(sale ? "accountPricing.markup" : "accountPricing.referencePercent")}</span>
          <PricePercent aria-label={t("accountPricing.percentage", { label: t(sale ? "accountPricing.markup" : "accountPricing.referencePercent") })}
            maxLength={25} value={percentInput} disabled={busy}
            placeholder={sale ? modelRate(inheritedPercent) ?? "100" : purchasePercentHint(official, parsed.terms)}
            aria-invalid={percentInvalid || undefined} onChange={event => setPercent(event.currentTarget.value)} />
        </label>}
      </header>
      {sale && !buy ? <small>{t("accountPricing.notQuoted")}</small> : <fieldset disabled={busy}>
        <legend className="sr-only">{t(sale ? "catalog.sale" : "catalog.purchase")}</legend>
        {rule?.blocked_by_cost && <small className="supplier-over-cost" role="status">{t("accountPricing.aboveSale")}</small>}
        <RateFields columns={components} values={values} reference={fixedReference(0)} purchase={sale ? buy ?? undefined : undefined}
          official={!sale && !!official} wire={source.wire} onChange={setValues} />
        {!sale && official && percent != null && !percentInvalid &&
          <button className="relay-button" type="button" onClick={purchaseFromReference}>{t("accountPricing.useReference")}</button>}
        {details && <details className="supplier-price-details">
          <summary>{t("accountPricing.details")}<ChevronDown aria-hidden /></summary>
          {ttlColumns.length > 0 && <RateFields columns={ttlColumns} values={values}
            reference={fixedReference(0)} purchase={sale ? buy ?? undefined : undefined} wire={source.wire} onChange={setValues} />}
          {ttlColumns.some(k => (values[k] || buy?.[k] !== undefined)
            && !((source.cache_evidence ?? 0) & (k === "short" ? 1 : 2))) &&
            <small>{t("accountPricing.ttlNeedsEvidence")}</small>}
          {bandEdges.map(edge => {
            const row = rows.find(b => b.after === edge);
            return <div className="supplier-price-band" key={edge}>
              <header><strong>{t("accountPricing.overTokens").replace("{tokens}", edge.toLocaleString(locale))}</strong>
                {row && <button className="relay-button" type="button" onClick={() => setRows(rows.filter(b => b.after !== edge))}>
                  {t("accountPricing.resetBand")}
                </button>}
              </header>
              <RateFields columns={[...components, ...ttlColumns]} values={row?.rates ?? {}}
                purchase={sale && buy ? termsAt(buy, edge + 1) : undefined}
                reference={{ ...fixedReference(edge), ...(!sale ? parsed.terms : {}) }} wire={source.wire}
                onChange={rates => setRows([...rows.filter(b => b.after !== edge), { after: edge, rates }])} />
            </div>;
          })}
          {ceiling > 0 && bandEdges.length < 8 && <PriceThreshold label={t("accountPricing.threshold")}
            max={ceiling} value={after} onChange={setAfter}>
            <button className="relay-button" type="button" disabled={!canAdd}
              onClick={() => { setRows([...rows, { after: threshold, rates: {} }]); setAfter(""); }}>
              {t("accountPricing.addBand")}
            </button>
          </PriceThreshold>}
        </details>}
        {(priceCheck?.below || invalid) && <small className="catalog-price-hint" role="status">{t(
          priceCheck?.below ? "catalog.belowCost" : missingTtl ? "accountPricing.baseTtlRequired" : "catalog.invalidRate",
        )}</small>}
        {changed && <button className="key-button key-secondary" type="submit"
          disabled={busy || invalid || priceCheck?.below || missingBase}>{t("common.save")}</button>}
      </fieldset>}
    </form>
  </li>;
}

export function SupplierPriceSummary({ terms, wire, purchase, after }: {
  terms: SupplierTerms; wire: Rule["wire"]; purchase: SupplierTerms; after: number;
}) {
  const { t, locale } = useLocale();
  const sale = termsAt(terms, after + 1), buy = termsAt(purchase, after + 1);
  const windows = wire === "responses" || wire === "messages" ? cacheWriteWindows[wire] : undefined;
  const rows = supplierComponents.filter(key => sale[key] !== undefined || buy[key] !== undefined);
  return <table className="supplier-quote" aria-label={t("modelRules.units")} data-relay-tooltip={t("modelRules.units")}>
    <thead><tr><td /><th scope="col">{t("catalog.purchase")}</th><th scope="col">{t("catalog.sale")}</th></tr></thead>
    <tbody>{rows.map(key => <tr key={key}>
      <th scope="row">{supplierPriceLabel(t, key, wire)}</th>
      <td><bdi>{formatModelPrice(buy[key] ?? null, locale)}</bdi></td>
      <td><QuoteRate value={sale[key]} component={key === "short" || key === "long"
        ? windows?.[key] : key === "cached" ? "cacheRead" : key} /></td>
    </tr>)}</tbody>
  </table>;
}
