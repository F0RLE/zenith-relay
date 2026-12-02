import { useId, useRef, useState } from "react";
import { publicationTime } from "../../api/catalog";
import { DatePicker } from "../../components/DatePicker";
import { useLocale } from "../../i18n/LocaleProvider";
import { selectedModelVariant, type CustomerModel, type ModelRateComponent, type ModelRates } from "../models/model";
import { PublicationTime } from "../models/publicationTime";
import { modelRateInput, parseModelRate } from "./modelRules";
import {
  previewRateLabel, previewTariffDiffers, previewTariffFields, previewTariffIncreases, previewTariffKey, previewTariffLabel,
  type PlannedPreviewPrice, type PreviewPriceChange,
} from "./previewTariffs";
import { TariffChoices, TariffPriceDiff, TariffRateLedger } from "./TariffWorkspaceFields";
import "./model-publication.css";

type Edits = Partial<Record<ModelRateComponent, string>>;
type Review = { signature: string; selected: ReadonlySet<string> };
const noticeSeconds = 24 * 3600;

export function PreviewTariffEditor({ model, catalogModel, enabled, variantId, select, supplyReady, drafts, plans, save, publish, schedule, cancel }: {
  model: CustomerModel; catalogModel: CustomerModel; enabled: boolean;
  variantId?: string | undefined; select: (variant: string) => void; supplyReady: boolean;
  drafts: Record<string, ModelRates>; plans: Record<string, PlannedPreviewPrice>;
  save: (changes: Record<string, ModelRates>) => void;
  publish: (changes: PreviewPriceChange[]) => void;
  schedule: (changes: PreviewPriceChange[], effectiveAt: number) => void;
  cancel: (key: string) => void;
}) {
  const { t, locale } = useLocale();
  const id = useId();
  const heading = useRef<HTMLHeadingElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const timeField = useRef<HTMLInputElement>(null);
  const [edits, setEdits] = useState<Record<string, { origin: string; values: Edits }>>({});
  const [lastBand, setLastBand] = useState<Record<string, string>>({});
  const [review, setReview] = useState<Review>();
  const [when, setWhen] = useState<{ date: string; time: string }>();
  const variants = model.pricingVariants?.length ? model.pricingVariants : [undefined];
  const offers = variants.map(variant => {
    const key = previewTariffKey(model.id, variant);
    const current = variant?.rates ?? model.rates, draft = drafts[key];
    const basis = draft ?? current, plan = plans[key];
    const origin = JSON.stringify([current, draft]);
    const values = edits[key]?.origin === origin ? edits[key].values : {};
    const next: ModelRates = {};
    const declared = catalogModel.pricingVariants?.find(option => option.id === variant?.id)?.rates ?? catalogModel.rates;
    const fields = previewTariffFields(declared);
    const rows = fields.map(key => {
      const value = values[key] ?? modelRateInput(basis[key]);
      const rate = parseModelRate(value);
      if (rate !== undefined) next[key] = rate;
      return { key, label: previewRateLabel(key, t), reference: current[key], field: {
        value, invalid: rate === undefined,
        changed: rate !== undefined && modelRateInput(rate) !== modelRateInput(current[key]),
        maxLength: 31, change: (value: string) => setEdits(previous => ({ ...previous,
          [previewTariffKey(model.id, variant)]: { origin, values: { ...values, [key]: value } },
        })),
      } };
    });
    const invalid = rows.some(row => row.field.invalid);
    const dirty = fields.some(key => key in values && (parseModelRate(values[key]!) === undefined
      || modelRateInput(next[key]) !== modelRateInput(basis[key])));
    return { key, variant, current, draft, plan, next, invalid, dirty, rows,
      pending: !!draft && previewTariffDiffers(draft, current, fields),
      labels: variant && previewTariffLabel(model, variant, t, locale) };
  });
  const selected = selectedModelVariant(model, variantId);
  const offer = offers.find(offer => offer.variant?.id === selected?.id) ?? offers[0]!;
  const dirty = offers.filter(offer => offer.dirty), invalid = dirty.some(offer => offer.invalid);
  const pending = offers.filter(offer => offer.pending && (!offer.plan ||
    previewTariffDiffers(offer.draft!, offer.plan.rates, offer.rows.map(row => row.key))));
  const eligible = supplyReady && !model.scheduledChange ? pending.filter(offer => !offer.dirty && !offer.invalid && !offer.plan) : [];
  const signature = JSON.stringify(eligible.map(offer => [offer.key, offer.current, offer.draft]));
  const stale = review && review.signature !== signature;
  const chosen = eligible.filter(offer => review?.selected.has(offer.key));
  const immediate = chosen.filter(offer => !previewTariffIncreases(offer.draft!, offer.current));
  const increases = chosen.filter(offer => previewTariffIncreases(offer.draft!, offer.current));
  const payload = (items: typeof chosen): PreviewPriceChange[] => items.map(offer => ({
    key: offer.key, model: model.id, variant: offer.variant, rates: offer.draft!,
  }));
  const status = (items: typeof offers) => items.some(offer => offer.dirty) ? t("ownerCatalog.unsaved")
    : items.some(offer => offer.plan) ? t("ownerCatalog.scheduled") : items.some(offer => offer.pending) ? t("ownerCatalog.draft") : undefined;
  const tiers = [...new Set(model.pricingVariants?.map(variant => variant.tier))];
  const bands = offers.filter(offer => offer.variant?.tier === selected?.tier && offer.labels);
  const bandName = (item: typeof offer) => item.labels?.band ?? t("ownerCatalog.allInputTokens");
  const effectiveAt = when?.date && when.time ? Date.parse(`${when.date}T${when.time}:00Z`) / 1000 : NaN;
  const timeAllowed = publicationTime(effectiveAt) && effectiveAt >= Math.ceil(Date.now() / 1000) + noticeSeconds;

  function closeReview() {
    setReview(undefined);
    setWhen(undefined);
    requestAnimationFrame(() => trigger.current?.focus({ preventScroll: true }));
  }

  return review ? <section className="owner-tariff-review" aria-labelledby={`${id}-review`}>
    <h3 id={`${id}-review`} ref={heading} tabIndex={-1}>{t("ownerCatalog.checkRates")}</h3>
    {stale ? <p role="alert">{t("catalog.publicationChanged")}</p> : <>
      {eligible.map(offer => {
        const increase = previewTariffIncreases(offer.draft!, offer.current);
        const label = offer.labels?.label ?? model.name;
        return <div className="owner-tariff-review-item" key={offer.key}>
          <div className="owner-tariff-review-heading">
            {eligible.length > 1 ? <label>
              <input type="checkbox" checked={review.selected.has(offer.key)} onChange={event => {
                const selected = new Set(review.selected);
                if (event.currentTarget.checked) selected.add(offer.key); else selected.delete(offer.key);
                setReview({ ...review, selected });
              }} /><bdi>{label}</bdi>
            </label> : <strong><bdi>{label}</bdi></strong>}
            <small>{t(increase ? "priceDrafts.notice" : "ownerCatalog.effectiveNow")}</small>
          </div>
          <TariffPriceDiff rows={offer.rows.map(row => ({ ...row, value: offer.draft?.[row.key] }))} />
        </div>;
      })}
      {when && increases.length > 0 && <fieldset className="catalog-publication-fields owner-tariff-effective">
        <legend className="sr-only">{t("catalog.schedulePrice")}</legend>
        <DatePicker label={t("catalog.publicationDate")} value={when.date} onChange={date => setWhen({ ...when, date })} />
        <label><span>{t("catalog.publicationClock")}</span><input ref={timeField} type="time" required value={when.time}
          onChange={e => setWhen({ ...when, time: e.currentTarget.value })} /></label>
        <small>{t("catalog.publicationMinimum")}</small>
      </fieldset>}
    </>}
    <div className="owner-tariff-actions">
      <button type="button" className="relay-button" onClick={closeReview}>{t("catalog.publicationBack")}</button>
      {!stale && increases.length > 0 && <button type="button" className={`relay-button${immediate.length ? "" : " primary"}`}
        disabled={!!when && !timeAllowed} onClick={() => {
          if (!when) {
            const initial = new Date(Math.ceil((Date.now() + (noticeSeconds + 3600) * 1000) / 60000) * 60000).toISOString();
            setWhen({ date: initial.slice(0, 10), time: initial.slice(11, 16) });
            requestAnimationFrame(() => timeField.current?.focus());
          } else if (timeAllowed && effectiveAt >= Math.ceil(Date.now() / 1000) + noticeSeconds) {
            schedule(payload(increases), effectiveAt); closeReview();
          }
        }}>{t(when ? "ownerCatalog.confirmSchedule" : "catalog.schedulePrice")}</button>}
      {!stale && immediate.length > 0 && <button type="button" className="relay-button primary" onClick={() => {
        publish(payload(immediate)); closeReview();
      }}>{t("priceDrafts.confirmPublish")}</button>}
    </div>
  </section> : <>
    {(tiers.length > 1 || bands.length > 1) && <div className="owner-tariff-selectors">
      {selected && tiers.length > 1 && <TariffChoices label={t("ownerCatalog.priceMode")} value={selected.tier}
        options={tiers.flatMap(tier => {
          const items = offers.filter(offer => offer.variant?.tier === tier), first = items[0];
          return first?.labels ? [{ value: tier, label: first.labels.mode, detail: status(items) }] : [];
        })} onChange={tier => {
          const next = model.pricingVariants?.find(variant => variant.tier === tier && variant.id === lastBand[tier])
            ?? model.pricingVariants?.find(variant => variant.tier === tier && variant.contextBand === selected.contextBand)
            ?? model.pricingVariants?.find(variant => variant.tier === tier);
          if (next) {
            setLastBand(previous => ({ ...previous, [selected.tier]: selected.id }));
            select(next.id);
          }
        }} />}
      {selected && bands.length > 1 && <TariffChoices label={t("ownerCatalog.inputBand")} value={selected.id}
        options={bands.map(item => ({ value: item.variant!.id, label: bandName(item), detail: status([item]) }))} onChange={id => {
          setLastBand(previous => ({ ...previous, [selected.tier]: id }));
          select(id);
        }} />}
    </div>}
    {bands.length === 1 && offer.labels?.band && <p className="owner-catalog-note">{offer.labels.band}</p>}
    {offer.plan && <div className="owner-tariff-plan">
      <div className="owner-tariff-review-heading"><strong>{t("catalog.priceScheduled")}</strong>
        <PublicationTime seconds={offer.plan.effectiveAt} /></div>
      <TariffPriceDiff rows={offer.rows.map(row => ({ ...row, value: offer.plan?.rates[row.key] }))} />
      <button type="button" className="relay-button" onClick={() => cancel(offer.key)}>{t("catalog.cancelChange")}</button>
    </div>}
    <form className="owner-tariff-form" onSubmit={event => {
      event.preventDefault();
      if (!dirty.length || invalid) return;
      save(Object.fromEntries(dirty.map(offer => [offer.key, offer.next])));
      setEdits({});
    }}>
      <fieldset className="owner-catalog-layer-fields">
        <legend className="sr-only">{t("ownerCatalog.saleDraft")}</legend>
        <TariffRateLedger reference={t("ownerCatalog.liveRates")} next={t("ownerCatalog.newRate")}
          rows={enabled ? offer.rows : offer.rows.map(row => ({ ...row, reference: null }))} />
      </fieldset>
      <div className="owner-tariff-footer">
        {invalid ? <small role="alert">{t("catalog.invalidRate")}</small> : <small role="status">
          {dirty.length ? t("ownerCatalog.changedVariants", { count: dirty.length.toLocaleString(locale) })
            : pending.length && eligible.length === 0 && !supplyReady ? t("priceDrafts.supply")
            : pending.length && eligible.length === 0 && (model.scheduledChange || offer.plan) ? t("priceDrafts.pending")
            : pending.length ? t("ownerCatalog.savedVariants", { count: pending.length.toLocaleString(locale) }) : ""}
        </small>}
        <div className="owner-tariff-actions">
          <button type="submit" className={`relay-button${dirty.length && !eligible.length ? " primary" : ""}`} disabled={!dirty.length || invalid}>
            {t(dirty.length > 1 ? "priceDrafts.save" : "ownerCatalog.saveDraft")}
          </button>
          <button type="button" ref={trigger} className="relay-button primary" disabled={!eligible.length} onClick={() => {
            setReview({ signature, selected: new Set(eligible.map(offer => offer.key)) });
            requestAnimationFrame(() => heading.current?.focus());
          }}>{t("ownerCatalog.checkRates")}</button>
        </div>
      </div>
    </form>
  </>;
}
