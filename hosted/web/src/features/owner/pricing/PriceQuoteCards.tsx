import { useContext, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import type { PriceTiming } from "@/api/models/catalog";
import { discountText, parseDiscount, priceComponents, type RateKey } from "@/pricing/accountSalePricing";
import { PricePercent } from "./PricingControls";
import { Check, ChevronDown, SortDescending } from "@/components/Icons";
import { ResourceCardHeading } from "../connections/ResourceCardControls";
import { QuoteComparison, QuoteRate } from "./QuoteComparison";
import { TimingFields, usePriceTiming } from "./PriceTiming";
import { OptionMenu } from "@/components/OptionMenu";
import { useLocale } from "@/i18n/LocaleProvider";
import { formatInteger } from "@/i18n/values";
import { accountPricingLabels } from "./accountPricingLabels";
import { PoolSelectionToolbar, type PoolSelection } from "../pool/PoolWorkspace";
import "./price-quotes.css";

export type PriceQuote = {
  id: string;
  name: string;
  available: boolean;
  status: string;
  detail?: string | null;
  selected?: boolean;
  rates: Partial<Record<RateKey, string>>;
  breakdown?: ReactNode;
  action?: ReactNode;
  account?: {
    tools: ReactNode;
    selected: boolean; select: ReactNode; access: ReactNode; error: ReactNode;
  };
};

function PriceApplyPanel({ raises, cancel, apply }: {
  raises: boolean; cancel: () => void; apply: (timing?: PriceTiming) => void;
}) {
  const { t } = useLocale();
  const state = usePriceTiming();
  const panel = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    panel.current?.focus({ preventScroll: true });
    panel.current?.closest(".owner-current-rates")?.scrollIntoView({ block: "nearest" });
  }, []);
  return <div className="price-apply-panel" ref={panel} role="group" aria-label={t("accountPricing.choosePrice")}
    tabIndex={-1} onKeyDown={event => {
      if (event.key === "Escape") { event.stopPropagation(); event.preventDefault(); cancel(); }
    }}>
    {raises && <TimingFields state={state} disabled={false} chooseMode="compact" />}
    <div className="price-apply-actions">
      <button type="button" className="relay-button" onClick={cancel}>{t("common.cancel")}</button>
      <button type="button" className="relay-button primary" disabled={raises && !state.timing}
        aria-description={t("accountPricing.priceNotice")}
        onClick={() => { if (!raises) apply(); else if (state.timing) apply(state.timing); }}>
        {t(raises && state.scheduled ? "catalog.schedule" : "catalog.applyNow")}
      </button>
    </div>
  </div>;
}

export function PriceQuoteFooter(props: { selected: true } | {
  selected?: false; disabled: boolean; busy?: boolean; addSupply?: boolean; offerId: string; version: string;
  onApply: (timing?: PriceTiming) => void;
}) {
  const { t } = useLocale();
  const trigger = useRef<HTMLButtonElement>(null);
  const comparison = useContext(QuoteComparison);
  const { setOffer, setDraft, revision, draft } = comparison ?? {};
  const id = !props.selected && !props.addSupply && !props.disabled ? props.offerId : undefined;
  const version = props.selected ? undefined : props.version;
  const pinned = !!id && draft === id;
  const clear = () => setOffer?.(current => current === id ? undefined : current);
  // A filtered-out, disabled or repriced source must never keep a pending action.
  useLayoutEffect(() => {
    if (id) return () => {
      setOffer?.(current => current === id ? undefined : current);
      setDraft?.(current => current === id ? undefined : current);
    };
  }, [id, setOffer, setDraft, revision, version]);
  function cancel() {
    setDraft?.(undefined);
    trigger.current?.focus();
    setOffer?.(undefined);
  }
  const notice = !props.selected && !props.addSupply ? t("accountPricing.priceNotice") : undefined;
  return <>
    {/* Keep the write owned by the live card, but show its controls next to the comparison. */}
    {!props.selected && pinned && comparison?.panel && createPortal(
      <PriceApplyPanel raises={comparison.raises} cancel={cancel} apply={timing => {
        setDraft?.(undefined);
        setOffer?.(undefined);
        props.onApply(timing);
      }} />, comparison.panel)}
    <footer className="owner-resource-footer relay-card-action-strip">
      {props.selected
        ? <span className="price-quote-selected"><Check aria-hidden />{t("accountPricing.chosenPrice")}</span>
        : <button type="button" ref={trigger} className="relay-icon-button" disabled={props.disabled} aria-busy={props.busy}
            aria-pressed={props.addSupply ? undefined : pinned}
            data-relay-tooltip={notice} aria-description={notice}
            onPointerMove={event => { if (id && !draft && event.pointerType === "mouse") setOffer?.(id); }}
            onPointerLeave={clear}
            onFocus={event => { if (id && !draft && event.currentTarget.matches(":focus-visible")) setOffer?.(id); }}
            onBlur={clear} onClick={() => {
              clear();
              if (props.addSupply) props.onApply();
              else setDraft?.(pinned ? undefined : id);
            }}>
            {t(props.busy ? "priceDrafts.saving" : props.addSupply ? "accountPricing.addSupply" : "accountPricing.choosePrice")}
          </button>}
    </footer>
  </>;
}

function comparePrice(a: string | undefined, b: string | undefined) {
  if (a === undefined || b === undefined) return Number(b !== undefined) - Number(a !== undefined);
  const [aWhole = "", aPart = ""] = a.split(".");
  const [bWhole = "", bPart = ""] = b.split(".");
  return bWhole.length - aWhole.length || bWhole.localeCompare(aWhole)
    || bPart.padEnd(12, "0").localeCompare(aPart.padEnd(12, "0"));
}

export function PriceQuoteCards({ quotes, total, filtered, selection, controls, children, perImage }: {
  quotes: readonly PriceQuote[]; total: number; filtered: boolean; children?: ReactNode;
  selection: PoolSelection | undefined; controls: ReactNode; perImage?: boolean;
}) {
  const { t, locale } = useLocale();
  const title = t("accountPricing.sources"), sortBy = t("accountPricing.sortBy");
  const labels = accountPricingLabels(t);
  const [sort, setSort] = useState<RateKey>("input");
  const columns = priceComponents.filter(key => key === "input" || key === "output" || key === "cacheRead"
    || quotes.some(quote => quote.rates[key] !== undefined));
  const component = columns.includes(sort) ? sort : "input";
  const ordered = [...quotes].sort((a, b) => comparePrice(a.rates[component], b.rates[component])
    || a.name.localeCompare(b.name) || a.id.localeCompare(b.id));
  const heading = <h3>{title} <small>{formatInteger(filtered ? quotes.length : total, locale)}</small></h3>;
  const sortMenu = !perImage && total > 1 && <OptionMenu className="price-sort" label={sortBy} tooltip={sortBy} value={component}
    options={columns.map(key => ({ value: key, label: labels[key] }))}
    onChange={value => setSort(value as RateKey)}
    triggerIcon={<>
      <span className="option-value">
        <SortDescending />
        <span>{labels[component]}</span>
      </span>
      <ChevronDown aria-hidden="true" />
    </>} />;
  return <section className="price-quotes" aria-label={title}>
    <div className="price-quotes-bar">
      <PoolSelectionToolbar total={quotes.length} activity={heading} selection={selection}
        selectAllLabel={t("accountPricing.selectAccounts")}>
        {controls}{sortMenu}
      </PoolSelectionToolbar>
    </div>
    {children}
    {ordered.length > 0 && <ul className="price-quotes-grid">{ordered.map(quote => <li key={quote.id} className="price-quote-card owner-resource-card"
      data-source-kind={quote.account ? "account" : "api"} data-selected={quote.account?.selected || undefined}>
      <ResourceCardHeading name={quote.name} api={!quote.account} tone={quote.available ? "ready" : "idle"}
        status={quote.status} meta={quote.detail ? <small><bdi>{quote.detail}</bdi></small> : null}
        actions={quote.account && <>{quote.account.access}{quote.account.select}</>} />
      {quote.account?.error}
      {quote.account?.tools}
      {perImage ? null : quote.breakdown ?? <dl>{columns.filter(key => !key.startsWith("cacheWrite") || quote.rates[key] !== undefined)
        .map(key => <div key={key}><dt>{labels[key]}</dt>
        <dd><QuoteRate component={key} value={quote.rates[key]} /></dd></div>)}</dl>}
      {quote.action}
      {quote.selected && <PriceQuoteFooter selected />}
    </li>)}</ul>}
  </section>;
}

export function SaleDiscountForm({ label, current, placeholder, disabled, saveLabel, onSave, preview }: {
  label: string; current: number | undefined; placeholder?: number | undefined;
  disabled?: boolean; saveLabel: string; onSave: (value: number | undefined) => Promise<void> | void;
  preview?: (value: number | undefined) => ReactNode;
}) {
  const inputId = useId();
  const [value, setValue] = useState(() => discountText(current));
  const parsed = parseDiscount(value);
  return <form className="price-discount-form" onSubmit={event => {
    event.preventDefault();
    if (!disabled && parsed !== null && parsed !== current) void onSave(parsed);
  }}>
    <label htmlFor={inputId}>{label}</label>
    <PricePercent id={inputId} value={value} maxLength={6} disabled={disabled} placeholder={discountText(placeholder) || "—"}
      aria-invalid={parsed === null || undefined} onFocus={event => event.currentTarget.select()}
      onChange={event => setValue(event.currentTarget.value)} />
    <button className="relay-button primary" type="submit" disabled={disabled || parsed === null || parsed === current}>{saveLabel}</button>
    {parsed !== current && parsed !== null && preview?.(parsed)}
  </form>;
}
