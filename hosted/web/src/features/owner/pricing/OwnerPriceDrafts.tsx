import { useId, useRef, useState } from "react";
import { ControlError } from "@/api/control";
import { discountBasisPoints, type PriceDraftActions, type PriceDraftQuote,
  type PricePublicationStatus, type SkipPriceDraft } from "@/api/models/priceDrafts";
import { Dialog } from "@/components/Dialog";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { discountText } from "@/pricing/accountSalePricing";
import type { MessageKey } from "@/i18n/types";
import { PriceStrip } from "./RulePriceStrip";
import { TimingFields, usePriceTiming } from "./PriceTiming";
import "./owner-price-drafts.css";

const skipLabels = {
  missing_reference: "priceDrafts.missingReference", outside_pool: "priceDrafts.outsidePool",
  missing_cache_read: "priceDrafts.missingCacheRead", unchanged: "priceDrafts.unchanged",
} satisfies Record<SkipPriceDraft, MessageKey>;
const publicationLabels = {
  already_live: "priceDrafts.unchanged", pending_change: "priceDrafts.pending",
  notice_required: "priceDrafts.notice", supply_required: "priceDrafts.supply",
} satisfies Record<Exclude<PricePublicationStatus, "ready">, MessageKey>;
type Action = "preview" | "save";
export type PriceVariantLabel = (modelId: string, variantId: string) => string | undefined;

export function OwnerPriceDrafts({ actions, publisher, company, names, variantLabel, initialDiscount, includeCatalog, close, done }: {
  actions: PriceDraftActions; publisher: string; company: string; names: ReadonlyMap<string, string>;
  initialDiscount: number | undefined; includeCatalog: boolean;
  variantLabel: PriceVariantLabel | undefined;
  close: () => void; done: (count: number) => void;
}) {
  const { t, locale } = useLocale();
  const id = useId();
  const [value, setValue] = useState(() => discountText(initialDiscount));
  const [quote, setQuote] = useState<PriceDraftQuote>();
  const [phase, setPhase] = useState<Action>();
  const [error, setError] = useState<MessageKey>();
  const flight = useRef(false);
  const entry = useRef<HTMLInputElement>(null);
  const discount = discountBasisPoints(value);
  const invalid = value.trim() !== "" && discount === null;
  const rows = quote?.rows ?? [];
  const timing = usePriceTiming();
  const increases = rows.some(row => "rates" in row && row.save_draft && row.publication === "notice_required");
  const changed = rows.filter(row => "rates" in row && row.save_draft).length;
  const available = !phase && !actions.blocked && discount !== null;
  const count = (n: number) => n.toLocaleString(locale);

  async function run(action: Action) {
    if (!available || discount === null || flight.current
      || action === "save" && (!quote || !changed || increases && !timing.timing)) return;
    flight.current = true;
    setPhase(action);
    setError(undefined);
    if (action === "preview") setQuote(undefined);
    try {
      if (action === "preview") setQuote(await actions.preview(publisher, discount, includeCatalog));
      else if (quote) done(await actions.save(publisher, discount, quote.revision, includeCatalog,
        increases ? timing.timing ?? undefined : undefined));
    } catch (e) {
      if (e instanceof ControlError && e.status === 401) {
        location.replace("/admin/login");
      } else if (e instanceof ControlError && e.code === "price_time_past") {
        setError("catalog.futureTime");
      } else {
        setQuote(undefined);
        setError(action === "preview" ? "priceDrafts.previewFailed" :
          e instanceof ControlError && e.code === "price_drafts_changed" ? "priceDrafts.changed" :
          "priceDrafts.saveUnconfirmed");
        requestAnimationFrame(() => entry.current?.focus());
      }
    } finally {
      flight.current = false;
      setPhase(undefined);
    }
  }

  return <Dialog title={t("priceDrafts.title", { company })}
    className="owner-price-drafts" onClose={close} dismissible={!phase}>
    <form className="price-drafts-form" onSubmit={event => { event.preventDefault(); void run("preview"); }}>
      <div className="price-drafts-main">
        <p className="form-note">{t("priceDrafts.accessHint")}</p>
        <div className="price-drafts-entry">
            <label className="owner-catalog-field">
              <span>{t(includeCatalog ? "priceDrafts.baseDiscount" : "priceDrafts.discount")}</span>
              <span className="price-drafts-percent">
                <input ref={entry} data-initial-focus type="text" autoComplete="off" inputMode="decimal" maxLength={6}
                  placeholder="0–100" value={value} aria-invalid={invalid || undefined}
                  aria-describedby={invalid ? `${id}-invalid` : undefined} readOnly={!!phase}
                  onChange={event => { setValue(event.currentTarget.value); setQuote(undefined); setError(undefined); }} />
                <span aria-hidden="true">%</span>
              </span>
            </label>
            <button type="submit" className={`relay-button${quote ? "" : " primary"}`} disabled={!available}>
              {t(phase === "preview" ? "priceDrafts.calculating" : "priceDrafts.calculate")}
            </button>
        </div>
        {invalid && <small id={`${id}-invalid`} className="price-drafts-error">{t("priceDrafts.invalid")}</small>}
        {error && <FailureNotice message={t(error)} />}
        {increases && <TimingFields state={timing} disabled={!available} chooseMode increasesOnly />}
        {quote && <div className="price-drafts-result" aria-busy={!!phase}>
          <div className="price-drafts-summary">
            <strong role="status">{rows.length ? t("priceDrafts.summary", { count: count(changed) })
              : t("priceDrafts.empty")}</strong>
            {rows.some(row => "rates" in row) && <span>{t("modelRules.units")}</span>}
          </div>
          {rows.length > 0 && <ul className="price-drafts-list">
            {rows.map(row => {
              const name = names.get(row.model);
              return <li key={JSON.stringify([row.model, row.variantId])} className="price-drafts-row"
                data-model={row.model} data-variant={row.variantId}>
                <div className="price-drafts-identity">
                  <strong><bdi>{name ?? row.model}</bdi></strong>
                  {name && name !== row.model && <small><bdi>{row.model}</bdi></small>}
                  {row.variantId && <small><bdi>{variantLabel?.(row.model, row.variantId) ?? row.variantId}</bdi></small>}
                  {"rates" in row && <>
                    {row.catalog_base && <small>{t("ownerCatalog.referenceRate")}</small>}
                    {row.publication !== "ready" && <small>{t(publicationLabels[row.publication])}</small>}
                    {row.replaces_draft && <small>{t("priceDrafts.replacesDraft")}</small>}
                    {row.keeps_cache_read && <small>{t("priceDrafts.keepsCacheRead")}</small>}
                    {row.below_cost && <small className="price-drafts-risk">{t("ownerCatalog.belowCost")}</small>}
                  </>}
                </div>
                {"rates" in row ? <PriceStrip prices={row.rates} /> : <p>{t(skipLabels[row.reason])}</p>}
              </li>;
            })}
          </ul>}
        </div>}
      </div>
      <footer className="price-drafts-footer">
        <button type="button" className="relay-button primary" disabled={!available || !changed || increases && !timing.timing} onClick={() => void run("save")}>
          {t(phase === "save" ? "priceDrafts.saving" : "catalog.savePrices")}
        </button>
      </footer>
    </form>
  </Dialog>;
}
