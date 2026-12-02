import { useId, useRef, useState } from "react";
import type { ReactNode } from "react";
import { components, publicationTime, type Prices } from "../../api/catalog";
import { publicationReason, type ModelPublication, type PublicationChange } from "../../api/publications";
import { DatePicker } from "../../components/DatePicker";
import { useLocale } from "../../i18n/LocaleProvider";
import { PublicationTime } from "../models/publicationTime";
import { priceLabels } from "./RulePriceStrip";
import { TariffPriceDiff } from "./TariffWorkspaceFields";
import type { ApplyPublication } from "./useOwnerRules";
import "./model-publication.css";

export type PublicationPrice = { rates: Prices; review_revision: string };
type Compose = { action: "price" | "withdraw"; date: string; time: string; reason: string };
type Review = { change: PublicationChange; model: ModelPublication };
const impactLabels = {
  workspaces: "catalog.publicationWorkspaces", keys: "catalog.publicationKeys",
  reserved: "catalog.publicationQueued", holds: "catalog.publicationHolds",
} as const;

function reviewMatches(review: Review, current: ModelPublication | undefined, nextPrice?: PublicationPrice) {
  const { model, change } = review;
  if (!current || model.model !== current.model || model.revision !== current.revision) return false;
  if (change.action === "cancel") return current.pending?.id === change.plan_id && !current.pending.due;
  if (current.pending || current.scope_id !== change.scope_id) return false;
  return change.action === "withdraw" ? current.enabled
    : !!nextPrice && change.review_revision === nextPrice.review_revision
      && components.every(key => change.rates[key] === nextPrice.rates[key]);
}

export function ModelPublicationControls({ model, earliest, nextPrice, busy, apply, children }: {
  model: ModelPublication | undefined; earliest: number; nextPrice?: PublicationPrice | undefined; busy: boolean;
  apply: ApplyPublication; children?: ReactNode;
}) {
  const { t, locale } = useLocale();
  const [compose, setCompose] = useState<Compose>();
  const [review, setReview] = useState<Review>();
  const form = useRef<HTMLFormElement>(null);
  const actions = useRef<HTMLDivElement>(null);
  const section = useRef<HTMLElement>(null);
  const trigger = useRef<Compose["action"] | "cancel" | undefined>(undefined);
  const controls = useId();
  const pending = model?.pending;
  const open = !pending && !!model?.scope_id && compose
    && (compose.action === "withdraw" ? model.enabled : !!nextPrice) ? compose : undefined;

  function focusDate() {
    requestAnimationFrame(() => form.current?.querySelector("input")?.focus());
  }

  function start(action: Compose["action"]) {
    const initial = new Date(Math.ceil((earliest + 3600) / 60) * 60000).toISOString();
    trigger.current = action;
    setReview(undefined);
    setCompose({ action, date: initial.slice(0, 10), time: initial.slice(11, 16), reason: "" });
    focusDate();
  }

  function close() {
    setCompose(undefined);
    setReview(undefined);
    const original = `[data-publication-action="${trigger.current}"]:not(:disabled)`;
    requestAnimationFrame(() => {
      const target = actions.current?.querySelector<HTMLElement>(original)
        ?? section.current?.querySelector<HTMLElement>(original)
        ?? section.current?.querySelector<HTMLElement>("[tabindex='-1']")
        ?? actions.current?.querySelector<HTMLElement>("[data-publication-action]:not(:disabled)");
      target?.focus({ preventScroll: true });
    });
  }

  function back() {
    if (open && review?.change.action !== "cancel") { setReview(undefined); focusDate(); }
    else close();
  }

  const second = open?.date && open.time ? Date.parse(`${open.date}T${open.time}:00Z`) / 1000 : NaN;
  const validTime = publicationTime(second) && second >= earliest;
  const intent = review && reviewMatches(review, model, nextPrice) ? review : undefined;
  const stale = !!review && !intent;
  const price = intent?.change.action === "price" ? intent.change.rates : pending?.rates;
  const effective = pending?.effective_at_s
    ?? (intent && intent.change.action !== "cancel" ? intent.change.effective_at_s : undefined);
  const tooSoon = !!intent && intent.change.action !== "cancel" && intent.change.effective_at_s < earliest;

  return <>
    <div className="catalog-actions" ref={actions}>
      {children}
      {model?.scope_id && !pending && <>
        {nextPrice && <button className="key-button key-primary" type="button" disabled={busy} data-publication-action="price"
          aria-expanded={open?.action === "price"} aria-controls={open?.action === "price" ? controls : undefined}
          onClick={() => start("price")}>{t("catalog.schedulePrice")}</button>}
        {model.enabled && <button className="key-button key-secondary" type="button" disabled={busy} data-publication-action="withdraw"
          aria-expanded={open?.action === "withdraw"} aria-controls={open?.action === "withdraw" ? controls : undefined}
          onClick={() => start("withdraw")}>{t("catalog.scheduleWithdrawal")}</button>}
      </>}
    </div>
    {stale && <div className="catalog-publication" id={pending ? undefined : controls}>
      <small className="catalog-price-hint" role="alert">{t("catalog.publicationChanged")}</small>
      <div className="catalog-actions">
        <button type="button" className="key-button key-secondary" disabled={busy} autoFocus onClick={back}>
          {t(open ? "common.edit" : "common.close")}</button>
      </div>
    </div>}
    {model && open && !review && <form className="catalog-publication owner-setup-form" id={controls} ref={form}
      aria-label={t(open.action === "price" ? "catalog.schedulePrice" : "catalog.scheduleWithdrawal")}
      onSubmit={e => {
        e.preventDefault();
        if (busy || !validTime || !model.scope_id || !publicationReason(open.reason.trim())) return;
        const announcement = { effective_at_s: second, scope_id: model.scope_id, reason: open.reason.trim() };
        const change: PublicationChange | undefined = open.action === "withdraw" ? { action: "withdraw", ...announcement }
          : nextPrice && { action: "price", ...announcement, ...nextPrice };
        if (change) setReview({ change, model });
      }}>
      <fieldset className="catalog-publication-fields" disabled={busy}>
        <DatePicker label={t("catalog.publicationDate")} value={open.date} onChange={date => setCompose({ ...open, date })} />
        <label><span>{t("catalog.publicationClock")}</span><input type="time" required value={open.time}
          onChange={e => setCompose({ ...open, time: e.currentTarget.value })} /></label>
        <label><span>{t("catalog.publicationReason")}</span><input required dir="auto" maxLength={160} value={open.reason}
          onChange={e => setCompose({ ...open, reason: e.currentTarget.value })} /></label>
      </fieldset>
      <small className="catalog-price-hint">{t("catalog.publicationMinimum")}</small>
      <div className="catalog-actions">
        <button className="key-button key-secondary" type="button" disabled={busy} onClick={close}>{t("common.cancel")}</button>
        <button className="key-button key-primary" type="submit" disabled={busy || !validTime || !publicationReason(open.reason.trim())}>
          {t("catalog.reviewChange")}</button>
      </div>
    </form>}
    {model && effective !== undefined && <section className="catalog-publication" id={controls} ref={section} aria-labelledby={`${controls}-heading`}>
      <div className="catalog-publication-heading">
        <strong id={`${controls}-heading`} tabIndex={-1}>{t(pending
          ? pending.action === "price" ? "catalog.priceScheduled" : "catalog.withdrawalScheduled"
          : price ? "catalog.schedulePrice" : "catalog.scheduleWithdrawal")}</strong>
        <PublicationTime seconds={effective} />
      </div>
      {price && <TariffPriceDiff rows={components.map(key => ({
        key, label: t(priceLabels[key]), reference: (intent?.model ?? model).rates[key], value: price[key],
      }))} />}
      {(pending || intent && intent.change.action !== "cancel") && <p className="catalog-publication-reason" dir="auto">
        {pending?.reason ?? (intent?.change.action !== "cancel" ? intent?.change.reason : undefined)}
      </p>}
      {intent && intent.change.action !== "cancel" && <>
        <dl className="catalog-publication-impact" aria-label={t("catalog.publicationImpact")}>
          {(Object.keys(impactLabels) as (keyof typeof impactLabels)[]).map(key => <div key={key}>
            <dt>{t(impactLabels[key])}</dt><dd>{intent.model.impact[key].toLocaleString(locale)}</dd>
          </div>)}
        </dl>
        <small className="catalog-price-hint">{t(price ? "catalog.publicationPriceImpact" : "catalog.publicationRemovalImpact")}</small>
      </>}
      {pending && !intent && <small className="catalog-price-hint" role="status">{pending.due ? t("catalog.publicationDue")
        : t("catalog.publicationRecipients", { count: pending.recipients.toLocaleString(locale) })}</small>}
      {intent?.change.action === "cancel" && <small className="catalog-price-hint">{t("catalog.publicationCancelImpact")}</small>}
      {tooSoon && <small className="catalog-price-hint" role="alert">{t("catalog.publicationMinimum")}</small>}
      <div className="catalog-actions">
        {intent ? <>
          <button autoFocus type="button" className="key-button key-secondary" disabled={busy} onClick={back}>
            {t(intent.change.action === "cancel" ? "catalog.publicationBack" : "common.edit")}</button>
          <button type="button" className="key-button key-primary" disabled={busy || tooSoon}
            onClick={async () => { if (await apply(intent.model, intent.change) !== "rejected") close(); }}>
            {t(intent.change.action === "cancel" ? "catalog.confirmCancelChange" : "catalog.announceChange")}</button>
        </> : pending && !pending.due && !stale && <button type="button" className="key-button key-secondary" disabled={busy}
          data-publication-action="cancel" onClick={() => {
            trigger.current = "cancel";
            setReview({ change: { action: "cancel", plan_id: pending.id }, model });
          }}>{t("catalog.cancelChange")}</button>}
      </div>
    </section>}
  </>;
}
