import { useId, useState } from "react";
import { ChevronRight } from "@/components/Icons";
import { getNumberFormatter } from "@shared/formatting/numberFormatting";
import { cacheWriteComponents, cacheWriteWindows } from "@shared/pricing/pricing";
import type { Rule } from "@/api/models/catalog";
import {
  discountText, discountedPrice, emptyModelPriceDraft, inheritedDiscount, modelEntry,
  parseDiscount, parsePriceCell, priceComponents, priceEditorSelection, saleModelKey,
  type AccountPricingDraft, type SaleDiscounts, type TokenPriceReference,
} from "@/pricing/accountSalePricing";
import type { PriceSchedule } from "@shared/pricing/pricing";
import { OptionMenu } from "@/components/OptionMenu";
import { CatalogChoice } from "@/features/models/CatalogChoice";
import { inputRangeOptions } from "@/features/models/priceLabels";
import { PricePercent } from "./PricingControls";
import "@/features/models/models.css";
import "./account-pricing.css";

type MemberPriceModel = {
  model: string; publisher?: string | null | undefined; reference?: TokenPriceReference | undefined;
  protocol?: Rule["wire"];
};
export type AccountPricingLabels = Record<typeof priceComponents[number], string> & Record<PriceSchedule, string> & {
  model: string; unit: string; discount: string; discountColumn: string; accountDiscount: string; band: string;
  groupDiscount: string; modelDiscount: string; manual: string;
  tier: string; details: string; none: string; reference: string;
};

function DiscountField({ label, value, inherited, change }: {
  label: string; value: string; inherited?: number | undefined; change: (value: string) => void;
}) {
  return <PricePercent aria-label={label} hint={label} maxLength={6} value={value}
    placeholder={inherited === undefined ? "—" : discountText(inherited)} aria-invalid={parseDiscount(value) === null || undefined}
    onChange={event => change(event.currentTarget.value)} />;
}

export function AccountPricingEditor({ models, draft, onChange, labels, pool, disabled, locale, single = false, initialAfter = 0 }: {
  models: readonly MemberPriceModel[]; draft: AccountPricingDraft; onChange: (draft: AccountPricingDraft) => void;
  labels: AccountPricingLabels; pool?: SaleDiscounts | undefined; disabled?: boolean; locale: string; single?: boolean; initialAfter?: number;
}) {
  const numbers = getNumberFormatter(locale, { maximumFractionDigits: 6 });
  const columns = priceComponents.filter((key) => key === "input" || key === "output" ||
    models.some(({ model, reference }) => reference?.[key] !== undefined || key === "cacheRead" && !reference ||
      modelEntry(draft.models, saleModelKey(model))?.tiers.standard?.[0]?.[key] !== undefined));
  return <fieldset className="account-pricing" disabled={disabled}>
    <legend className="sr-only">{labels.unit}</legend>
    {!single && <header className="account-pricing-toolbar">
      <label><span data-relay-tooltip={labels.discount}>{labels.accountDiscount}</span>
        <DiscountField label={labels.accountDiscount} value={draft.discount}
          change={discount => onChange({ ...draft, discount })} />
      </label>
      <span>{labels.unit}</span>
    </header>}
    {!models.length ? <p className="account-pricing-empty">{labels.none}</p> :
      <div className={single ? "account-pricing-single" : "account-pricing-list"}
        style={single ? undefined : { gridTemplateColumns: `minmax(7rem, 2fr) repeat(${columns.length}, minmax(0, 1fr)) 93px` }}>
        {!single && <div className="account-pricing-columns" aria-hidden="true">
          <span>{labels.model}</span>{columns.map(key => <span key={key} data-component={key}>{labels[key]}</span>)}
          <span data-relay-tooltip={labels.discount}>{labels.discountColumn}</span>
        </div>}
        {models.map(({ model, publisher, reference, protocol }) => {
          const id = saleModelKey(model);
          const inherited = inheritedDiscount(pool, id, publisher, parseDiscount(draft.discount));
          return <ModelPriceRow key={id} single={single} model={model} reference={reference} protocol={protocol} numbers={numbers} initialAfter={initialAfter}
            draft={modelEntry(draft.models, id) ?? emptyModelPriceDraft()} columns={columns} labels={labels}
            inherited={inherited.value} source={inherited.source ? labels[inherited.source] : ""}
            update={entry => onChange({ ...draft, models: { ...draft.models, [id]: entry } })} />;
        })}
      </div>}
  </fieldset>;
}

function ModelPriceRow({ model, reference, protocol, draft, columns, labels, inherited, source, update, numbers, single, initialAfter }: MemberPriceModel & {
  single: boolean; initialAfter: number;
  draft: ReturnType<typeof emptyModelPriceDraft>; columns: readonly typeof priceComponents[number][];
  labels: AccountPricingLabels; inherited: number; source: string; update: (next: typeof draft) => void; numbers: Intl.NumberFormat;
}) {
  const [open, setOpen] = useState(false);
  const [selectedTier, setTier] = useState<PriceSchedule>("standard");
  const [selectedBand, setBand] = useState(() => initialAfter
    ? priceEditorSelection(reference, draft.tiers, "standard", 0).bands.filter(n => n <= initialAfter).at(-1) ?? 0 : 0);
  const details = useId();
  const basis = parseDiscount(draft.discount) ?? inherited;
  const origin = parseDiscount(draft.discount) != null ? labels.discount : source;
  const display = (price: number | undefined) => price === undefined ? "—" : numbers.format(price / 1_000_000);
  function priceHint(official: number | undefined, manual: number | null | undefined) {
    const reference = official === undefined ? "" : `${labels.reference}: ${display(official)}`;
    if (manual != null) return [reference, `${labels.manual}: ${display(manual)}`].filter(Boolean).join(" · ");
    if (official === undefined) return undefined;
    return origin ? `${reference} · ${origin}: ${numbers.format(basis / 100)}% → ${display(discountedPrice(official, basis))}` : reference;
  }
  const { eligible, tier, bands, band, references } = priceEditorSelection(reference, draft.tiers, selectedTier, selectedBand);
  const row = draft.tiers[tier]?.[band];
  const priced = (key: typeof priceComponents[number]) => references?.[key] !== undefined || row?.[key] !== undefined;
  const windows = protocol === "responses" || protocol === "messages" ? cacheWriteWindows[protocol] : undefined;
  const fields = priceComponents.filter(key => {
    if (protocol && key.startsWith("cacheWrite")) return (key === windows?.short || key === windows?.long) && priced(key);
    return key === "input" || key === "output" || priced(key) || key === "cacheRead" && (single || !references)
      || key === "cacheWrite" && single && !cacheWriteComponents.some(priced);
  });
  const discount = <DiscountField label={`${labels.discount} · ${model}`} value={draft.discount} inherited={inherited}
    change={discount => update({ ...draft, discount })} />;
  return <div className="account-pricing-model" data-open={open || undefined}>
    {single ? <header className="account-pricing-toolbar">
      <label data-relay-tooltip={source || labels.discount}>{labels.discountColumn}{discount}</label>
      <span>{labels.unit}</span>
    </header> : <div className="account-pricing-row">
      <button className="account-pricing-model-toggle" type="button" aria-expanded={open} aria-controls={details}
        aria-label={`${model} · ${labels.details}`} onClick={() => setOpen(value => !value)}>
        <ChevronRight /><span>{model}</span>
      </button>
      {columns.map(key => {
        const manual = parsePriceCell(draft.tiers.standard?.[0]?.[key] ?? "");
        const rate = manual ?? discountedPrice(reference?.[key], basis);
        return <span className="account-pricing-value" key={key} data-caption={labels[key]}
          data-unavailable={rate === undefined && key.startsWith("cache") || undefined}
          data-relay-tooltip={priceHint(reference?.[key], manual)}
          data-inherited={manual == null || undefined}><bdi>{display(rate)}</bdi></span>;
      })}
      {discount}
    </div>}
    {(single || open) && <section id={details} className="account-pricing-detail" aria-label={`${model} · ${labels.details}`}>
      {(bands.length > 1 || eligible.length > 1) && <div className="account-pricing-controls">
        {eligible.length > 1 && <div>{labels.tier}
          <OptionMenu label={labels.tier} value={tier} options={eligible.map(key => ({ value: key, label: labels[key] }))}
            onChange={value => { setTier(value as PriceSchedule); setBand(0); }} />
        </div>}
        {bands.length > 1 && <div>{labels.band}
          <CatalogChoice label={labels.band} value={String(band)} options={inputRangeOptions(bands, numbers.resolvedOptions().locale)}
            onChange={value => setBand(Number(value))} />
        </div>}
      </div>}
      <div className="account-pricing-cells">{fields.map(key => {
        const value = row?.[key] ?? "";
        return <label key={key} data-relay-tooltip={priceHint(references?.[key], parsePriceCell(value))}><span>{labels[key]}</span>
          <input aria-label={`${labels[key]} · ${model}`} value={value} inputMode="decimal" maxLength={15}
            autoComplete="off" placeholder={display(discountedPrice(references?.[key], basis))}
            aria-invalid={parsePriceCell(value) === null || undefined}
            onChange={event => update({ ...draft, tiers: { ...draft.tiers, [tier]: {
              ...draft.tiers[tier], [band]: { ...row, [key]: event.currentTarget.value },
            } } })} />
        </label>;
      })}</div>
    </section>}
  </div>;
}
