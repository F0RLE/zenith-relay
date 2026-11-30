import { useId, useRef, useState } from "react";
import { ControlError } from "../../api/control";
import { canPublishPrice, discountBasisPoints, type PriceDraftActions, type PriceDraftQuote,
  type PricePublicationStatus, type SkipPriceDraft } from "../../api/priceDrafts";
import { Dialog } from "../../components/Dialog";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey } from "../../i18n/types";
import { PriceStrip } from "./RulePriceStrip";
import "./owner-price-drafts.css";

const skipLabels = {
  missing_reference: "priceDrafts.missingReference", outside_pool: "priceDrafts.outsidePool",
  missing_cache_read: "priceDrafts.missingCacheRead", unchanged: "priceDrafts.unchanged",
} satisfies Record<SkipPriceDraft, MessageKey>;
const publicationLabels = {
  already_live: "priceDrafts.unchanged", pending_change: "priceDrafts.pending",
  notice_required: "priceDrafts.notice", supply_required: "priceDrafts.supply",
} satisfies Record<Exclude<PricePublicationStatus, "ready">, MessageKey>;
type Action = "preview" | "save" | "publish";

export function OwnerPriceDrafts({ actions, publisher, company, names, close, done }: {
  actions: PriceDraftActions; publisher: string; company: string; names: ReadonlyMap<string, string>;
  close: () => void; done: (action: "save" | "publish", count: number) => void;
}) {
  const { t, locale } = useLocale();
  const id = useId();
  const [value, setValue] = useState("");
  const [quote, setQuote] = useState<PriceDraftQuote>();
  const [phase, setPhase] = useState<Action>();
  const [reviewing, setReviewing] = useState(false);
  const [error, setError] = useState<MessageKey>();
  const flight = useRef(false);
  const entry = useRef<HTMLInputElement>(null);
  const review = useRef<HTMLParagraphElement>(null);
  const publishButton = useRef<HTMLButtonElement>(null);
  const discount = discountBasisPoints(value);
  const invalid = value.trim() !== "" && discount === null;
  const drafts = quote?.rows.filter(row => "rates" in row && row.save_draft).length ?? 0;
  const publishable = quote?.rows.filter(canPublishPrice) ?? [];
  const rows = reviewing ? publishable : quote?.rows ?? [];
  const available = !phase && !actions.blocked && discount !== null;
  const count = (n: number) => n.toLocaleString(locale);

  function showReview(open: boolean) {
    setReviewing(open);
    setError(undefined);
    requestAnimationFrame(() => (open ? review.current : publishButton.current)?.focus());
  }

  async function run(action: Action) {
    if (!available || discount === null || flight.current
      || (action === "save" && (reviewing || !quote || !drafts))
      || (action === "publish" && (!reviewing || !quote || !publishable.length))
      || (action === "preview" && reviewing)) return;
    flight.current = true;
    setPhase(action);
    setError(undefined);
    if (action === "preview") setQuote(undefined);
    try {
      if (action === "preview") setQuote(await actions.preview(publisher, discount));
      else if (quote) done(action, await actions[action](publisher, discount, quote.revision));
    } catch (e) {
      if (e instanceof ControlError && e.status === 401) {
        location.replace("/admin/login");
      } else {
        setQuote(undefined);
        setReviewing(false);
        setError(action === "preview" ? "priceDrafts.previewFailed" :
          e instanceof ControlError && e.code === "price_drafts_changed" ? "priceDrafts.changed" :
          action === "publish" ? "priceDrafts.publishUnconfirmed" : "priceDrafts.saveUnconfirmed");
        requestAnimationFrame(() => entry.current?.focus());
      }
    } finally {
      flight.current = false;
      setPhase(undefined);
    }
  }

  return <Dialog title={t(reviewing ? "priceDrafts.publishTitle" : "priceDrafts.title", { company })}
    className="owner-price-drafts" onClose={close} dismissible={!phase}>
    <form className="price-drafts-form" onSubmit={event => { event.preventDefault(); void run("preview"); }}>
      <div className="price-drafts-main">
        {reviewing ? <p ref={review} className="price-drafts-intro" tabIndex={-1}>{t("priceDrafts.publishNow")}</p> :
          <div className="price-drafts-entry">
            <label className="owner-catalog-field">
              <span>{t("priceDrafts.discount")}</span>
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
          </div>}
        {invalid && <small id={`${id}-invalid`} className="price-drafts-error">{t("priceDrafts.invalid")}</small>}
        {error && <p className="price-drafts-error" role="alert">{t(error)}</p>}
        {quote && <div className="price-drafts-result" aria-busy={!!phase}>
          <div className="price-drafts-summary">
            <strong role="status">{reviewing ? t("priceDrafts.reviewSummary", { count: count(publishable.length) })
              : rows.length ? t("priceDrafts.summary", { drafts: count(drafts), ready: count(publishable.length) })
              : t("priceDrafts.empty")}</strong>
            {rows.some(row => "rates" in row) && <span>{t("modelRules.units")}</span>}
          </div>
          {rows.length > 0 && <ul className="price-drafts-list">
            {rows.map(row => {
              const name = names.get(row.model);
              return <li key={JSON.stringify([row.model, row.variant?.id])} className="price-drafts-row"
                data-model={row.model} data-variant={row.variant?.id}>
                <div className="price-drafts-identity">
                  <strong><bdi>{name ?? row.model}</bdi></strong>
                  {name && name !== row.model && <small><bdi>{row.model}</bdi></small>}
                  {row.variant && <small><bdi>{row.variant.label}</bdi></small>}
                  {"rates" in row && <>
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
        {reviewing ? <>
          <button type="button" className="relay-button" disabled={!!phase} onClick={() => showReview(false)}>{t("catalog.publicationBack")}</button>
          <button type="button" className="relay-button primary" disabled={!available}
            onClick={() => void run("publish")}>{t(phase === "publish" ? "priceDrafts.publishing" : "priceDrafts.confirmPublish")}</button>
        </> : <>
          <button type="button" className="relay-button" disabled={!available || !drafts} onClick={() => void run("save")}>
            {t(phase === "save" ? "priceDrafts.saving" : "priceDrafts.save")}
          </button>
          <button ref={publishButton} type="button" className="relay-button primary" disabled={!available || !publishable.length}
            onClick={() => showReview(true)}>{t("priceDrafts.publish")}</button>
        </>}
      </footer>
    </form>
  </Dialog>;
}
