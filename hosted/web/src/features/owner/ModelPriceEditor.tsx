import { useId, useRef, useState } from "react";
import type { ModelPublication } from "../../api/publications";
import { components, textRate, type MarkupRule, type Prices, type Rule, type SaleMode } from "../../api/catalog";
import { ChevronDown } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";
import { ModelPublicationControls } from "./ModelPublicationControls";
import { ModelSuspension } from "./ModelSuspension";
import { PriceStrip, priceLabels } from "./RulePriceStrip";
import { TariffPriceDiff, TariffRateLedger } from "./TariffWorkspaceFields";
import { higherRate, modelRate } from "../models/retailRate";
import type { ReactNode } from "react";
import type { ApplyPublication, ApplyRule, Publications } from "./useOwnerRules";

export const blank = { input: "", cached: "", output: "" };
const same = (a: Partial<Prices> | null, b: Partial<Prices> | null) => !!a && !!b && components.every(k => a[k] === b[k]);
const showRate = (s: string | null | undefined) => modelRate(s) ?? "";
const inputRate = (s: string) => textRate(s.trim().replace(",", "."));
const inputMarkup = (s: string) => s === "" ? null : inputRate(s) ?? undefined;
export const displayPrices = (p: Partial<Prices> | null): Prices => p
  ? { input: showRate(p.input), cached: showRate(p.cached), output: showRate(p.output) } : blank;
const modes = { fixed: "catalog.fixedPrices", api_default: "catalog.useApiDefault", model_markup: "catalog.modelMarkup" } as const;

export function editPrices(values: Prices, saved: Partial<Prices> | null) {
  const [input, cached, output] = components.map(k => inputRate(values[k]));
  const prices = input && cached && output ? { input, cached, output } : undefined;
  return {
    prices,
    changed: prices ? !same(prices, saved) : saved !== null || components.some(k => values[k] !== ""),
    invalid: components.some(k => values[k] !== "" && inputRate(values[k]) === null),
  };
}

export function RateFields({ values, onChange }: { values: Prices; onChange: (values: Prices) => void }) {
  const { t } = useLocale();
  return <div className="catalog-fields">{components.map(k => <label key={k}><span>{t(priceLabels[k])}</span>
    <input value={values[k]} inputMode="decimal" autoComplete="off" spellCheck={false} maxLength={25}
      aria-invalid={values[k] !== "" && inputRate(values[k]) === null} placeholder="—"
      onChange={e => onChange({ ...values, [k]: e.currentTarget.value })} /></label>)}</div>;
}

function MarkupField({ value, onChange, disabled }: {
  value: string; onChange: (value: string) => void; disabled?: boolean;
}) {
  const { t } = useLocale();
  return <label className="catalog-markup-field"><span>{t("catalog.defaultMarkup")}</span>
    <input value={value} inputMode="decimal" autoComplete="off" spellCheck={false} maxLength={25}
      aria-invalid={inputMarkup(value) === undefined} placeholder="—" disabled={disabled}
      onChange={e => onChange(e.currentTarget.value)} /></label>;
}

export function SourceMarkupEditor({ source, busy, apply }: { source: Rule; busy: boolean; apply: ApplyRule }) {
  const { t } = useLocale();
  const [value, setValue] = useState(() => showRate(source.source_markup.percent));
  const percent = inputMarkup(value);
  const changed = percent !== source.source_markup.percent;
  return <form className="catalog-form owner-setup-form source-markup-editor" onSubmit={event => {
    event.preventDefault();
    if (busy || !changed || percent === undefined) return;
    void apply(source, "save", { source_markup: { expected_revision: source.source_markup.revision, percent } });
  }}>
    <div className="catalog-actions">
      <MarkupField value={value} onChange={setValue} disabled={busy} />
      {changed && <button className="key-button key-secondary" type="submit" disabled={busy || percent === undefined}>
        {t("common.save")}
      </button>}
    </div>
    {percent === undefined && <small className="catalog-price-hint" role="status">{t("catalog.invalidRate")}</small>}
  </form>;
}

type ModeEdit = { mode: SaleMode; percent: string };
function PriceForm({ source, offer, mode, onMode, busy, apply, scoped, publication, earliest, applyPublication, editKey, workspace, purchaseSource }: {
  source: Rule; offer: Rule; mode: ModeEdit; onMode: (m: ModeEdit) => void; busy: boolean; apply: ApplyRule; scoped: boolean;
  publication: ModelPublication | undefined; earliest: number; applyPublication: ApplyPublication; editKey: string;
  workspace: boolean; purchaseSource: ReactNode;
}) {
  const { t } = useLocale();
  const form = useId();
  const rule = offer.sale_rule;
  const current = publication?.enabled ? publication.rates : null;
  const fixedBasis = offer.draft ?? (workspace ? current : null);
  const initialFields = () => ({ editKey, buy: displayPrices(source.purchase), fixed: displayPrices(fixedBasis),
    base: showRate(source.source_markup.percent) });
  const [fields, setFields] = useState(initialFields);
  const [checked, setChecked] = useState<string>();
  const reviewHeading = useRef<HTMLHeadingElement>(null);
  const reviewButton = useRef<HTMLButtonElement>(null);
  if (fields.editKey !== editKey) setFields(initialFields());
  const { buy, fixed, base } = fields;
  const purchase = editPrices(buy, source.purchase), sale = editPrices(fixed, fixedBasis);
  const defaultMarkup = inputMarkup(base);
  const percent = inputRate(mode.percent);
  const fromMarkup = mode.mode !== "fixed";
  const markupInvalid = mode.mode === "model_markup" && mode.percent !== "" && percent === null;
  const defaultInvalid = defaultMarkup === undefined;
  const defaultChanged = !scoped && source.admitted && defaultMarkup !== source.source_markup.percent;
  const saleChanged = !fromMarkup && (sale.changed || rule.mode !== "fixed");
  const changed = purchase.changed || saleChanged || defaultChanged;
  const complete = (!purchase.changed || !!purchase.prices) && (!saleChanged || !!sale.prices);
  const needsReview = fromMarkup && (rule.mode !== mode.mode || (mode.mode === "model_markup" && rule.percent !== percent) || rule.stale);
  const needsPublication = changed || needsReview || !same(offer.draft, offer.effective);
  const proposed = offer.draft;
  const previous = publication?.rates;
  const increase = proposed && previous && components.some(k => higherRate(proposed[k], previous[k]));
  const canPublish = !changed && !needsReview && offer.supply_ready && !!proposed && !publication?.pending;
  const checkKey = JSON.stringify([offer.id, offer.revision, publication?.revision, proposed]);
  const checkCurrent = checked === checkKey && !changed && !needsReview && !publication?.pending;
  const directReview = !!proposed && !increase && needsPublication;
  function closeCheck() {
    setChecked(undefined);
    requestAnimationFrame(() => reviewButton.current?.focus({ preventScroll: true }));
  }
  const reviewed = fromMarkup && mode.mode === rule.mode && (mode.mode !== "model_markup" || percent === rule.percent);
  const review: MarkupRule | undefined = mode.mode === "api_default" ? { mode: "api_default" }
    : mode.mode === "model_markup" && percent !== null ? { mode: "model_markup", percent } : undefined;
  const hint = purchase.invalid || (!fromMarkup && sale.invalid) || markupInvalid || defaultInvalid ? "catalog.invalidRate"
    : !complete ? "catalog.incompleteRates" : fromMarkup && rule.stale ? "catalog.reviewStale"
    : offer.draft && offer.ready && !offer.supply_ready ? "catalog.purchaseRequired"
    : !saleChanged && (!fromMarkup || reviewed) && rule.below_cost ? "catalog.belowCost" : undefined;
  const purchaseFields = source.admitted && <fieldset disabled={busy}>
    <legend className={workspace ? "sr-only" : undefined}>{t("catalog.purchase")}</legend>
    {workspace && purchaseSource}
    <RateFields values={buy} onChange={value => setFields({ ...fields, buy: value })} />
    {!scoped && <MarkupField value={base} onChange={value => setFields({ ...fields, base: value })} />}
  </fieldset>;
  const modeControl = <span className="catalog-select">
    <select aria-label={t("catalog.pricingMode")} value={mode.mode} onChange={e => {
      onMode({ ...mode, mode: e.currentTarget.value as SaleMode });
    }}>{(Object.keys(modes) as SaleMode[]).map(k => <option key={k} value={k}>{t(modes[k])}</option>)}</select>
    <ChevronDown aria-hidden="true" />
  </span>;
  const markupField = mode.mode === "model_markup" && <label className="catalog-markup-field"><span>{t("catalog.markupPercent")}</span>
    <input value={mode.percent} inputMode="decimal" autoComplete="off" spellCheck={false} maxLength={25}
      aria-invalid={markupInvalid} onChange={e => onMode({ ...mode, percent: e.currentTarget.value })} /></label>;
  const saleFields = <fieldset disabled={busy} className={workspace ? "owner-rule-sale" : undefined}>
    <legend className={workspace ? "sr-only" : undefined}>{t(workspace ? "ownerCatalog.saleDraft" : "catalog.sale")}</legend>
    {workspace ? <>
      <div className="owner-rule-method">
        <label className="owner-catalog-field"><span>{t("catalog.pricingMode")}</span>{modeControl}</label>
        {markupField}
      </div>
      <TariffRateLedger reference={t("ownerCatalog.liveRates")} next={t("ownerCatalog.newRate")} rows={components.map(key => ({
        key, label: t(priceLabels[key]), reference: current?.[key],
        ...(fromMarkup ? { value: reviewed ? offer.draft?.[key] : null } : { field: {
          value: fixed[key], invalid: fixed[key] !== "" && inputRate(fixed[key]) === null,
          changed: fixed[key] !== "" && inputRate(fixed[key]) !== null && inputRate(fixed[key]) !==
            current?.[key],
          change: (value: string) => setFields({ ...fields, fixed: { ...fixed, [key]: value } }), maxLength: 25,
        } }),
      }))} />
    </> : <>
      {modeControl}
      {!fromMarkup ? <RateFields values={fixed} onChange={value => setFields({ ...fields, fixed: value })} /> : <>
        {markupField}
        {reviewed && offer.draft && <div className="catalog-effective"><span>{t("catalog.reviewed")}</span><PriceStrip prices={offer.draft} /></div>}
      </>}
    </>}
  </fieldset>;

  return <>
    {!workspace && offer.effective && needsPublication && !increase && !publication?.pending &&
      <div className="catalog-effective"><span>{t("catalog.current")}</span><PriceStrip prices={offer.effective} /></div>}
    {!source.ready && <small>{t(source.admitted ? "catalog.checkRequired" : "connections.outsidePool")}</small>}
    {checked === undefined && <form className="catalog-form owner-setup-form" id={form} onSubmit={e => {
      e.preventDefault();
      if (!complete || !changed || busy || defaultInvalid) return;
      void apply(source, "save", {
        ...(purchase.changed && purchase.prices && { purchase_rates: purchase.prices }),
        ...(saleChanged && sale.prices && { rates: sale.prices }),
        ...(defaultChanged && { source_markup: { expected_revision: source.source_markup.revision, percent: defaultMarkup } }),
      });
    }}>
      <div className="catalog-edit-prices">
        {workspace ? <>
          {saleFields}
          {purchaseFields && <details className="owner-rule-purchase">
            <summary><span>{t("catalog.purchase")}</span><ChevronDown aria-hidden="true" /></summary>
            {purchaseFields}
          </details>}
        </> : <>{purchaseFields}{saleFields}</>}
      </div>
      {hint ? <small className="catalog-price-hint" role="status">{t(hint)}</small>
        : workspace && !changed && !needsReview && proposed && needsPublication && !publication?.pending &&
          <small className="catalog-price-hint" role="status">{t("ownerCatalog.unpublishedDraft")}</small>}
    </form>}
    {checked === undefined ? <ModelPublicationControls model={publication} earliest={earliest} busy={busy} apply={applyPublication}
      nextPrice={canPublish && proposed && increase ? { rates: proposed, review_revision: rule.revision } : undefined}>
      {changed && <button className={`key-button ${workspace ? "key-primary" : "key-secondary"}`}
        type="submit" form={form} disabled={busy || !complete || defaultInvalid}>
        {t(workspace && saleChanged ? "ownerCatalog.saveDraft" : "catalog.savePrices")}
      </button>}
      {needsReview && <button className={`key-button ${workspace && !changed ? "key-primary" : "key-secondary"}`}
        type="button" disabled={busy || changed || !review}
        onClick={() => { if (review) void apply(offer, "review", { sale_rule: review }); }}>{t("catalog.reviewPrices")}</button>}
      {needsPublication && !increase && !publication?.pending && <button ref={reviewButton} type="button"
        className={`key-button ${changed || needsReview ? "key-secondary" : "key-primary"}`}
        disabled={busy || !canPublish} onClick={() => {
          setChecked(checkKey);
          requestAnimationFrame(() => reviewHeading.current?.focus());
        }}>{t("ownerCatalog.checkRates")}</button>}
      {!workspace && offer.effective && <span className="catalog-live">{t("catalog.published")}</span>}
      {offer.enabled && publication?.scope_id && <ModelSuspension offer={offer} busy={busy} apply={apply} />}
    </ModelPublicationControls> : <section className="owner-tariff-review" aria-labelledby={`${form}-review`}>
      <h3 id={`${form}-review`} ref={reviewHeading} tabIndex={-1}>{t("ownerCatalog.checkRates")}</h3>
      {checkCurrent && directReview && offer.supply_ready ? <>
        <p>{t(current && same(current, proposed) ? "ownerCatalog.unchangedTerms" : "priceDrafts.publishNow")}</p>
        {rule.below_cost && <small className="catalog-price-hint">{t("catalog.belowCost")}</small>}
        {!same(current, proposed) && <TariffPriceDiff rows={components.map(key => ({
          key, label: t(priceLabels[key]), reference: current?.[key], value: proposed[key],
        }))} />}
      </> : <p role="alert">{t("catalog.publicationChanged")}</p>}
      <div className="catalog-actions">
        <button type="button" className="key-button key-secondary" disabled={busy} onClick={closeCheck}>{t("catalog.publicationBack")}</button>
        {checkCurrent && directReview && offer.supply_ready && <button type="button" className="key-button key-primary" disabled={busy || !canPublish}
          onClick={async () => { if (await apply(offer, "publish") !== "rejected") closeCheck(); }}>
          {t("catalog.publish")}
        </button>}
      </div>
    </section>}
  </>;
}

export function ModelPriceEditor({ sources, busy, apply, sourceId, publications, applyPublication, workspace = false }: {
  sources: Rule[]; busy: boolean; apply: ApplyRule; sourceId?: string;
  publications: Publications; applyPublication: ApplyPublication;
  workspace?: boolean;
}) {
  const { t } = useLocale();
  const [selected, setSelected] = useState<string>();
  const [mode, setMode] = useState<ModeEdit & { origin: string }>();
  const live = sources.find(r => r.enabled);
  const suppliers = sources.filter(r => r.admitted);
  const source = sourceId ? suppliers.find(r => r.source_id === sourceId)
    : suppliers.find(r => r.id === selected) ?? (live?.admitted ? live : undefined)
      ?? suppliers.find(r => r.ready) ?? suppliers[0] ?? sources[0];
  if (!source) return null;
  const offer = live ?? source;
  const origin = `${offer.id}:${offer.sale_rule.revision}`;
  const editorMode = mode?.origin === origin ? mode : { mode: offer.sale_rule.mode, percent: showRate(offer.sale_rule.percent) };
  const purchaseSource = !sourceId && (suppliers.length < 2 ? <small className={workspace ? "owner-catalog-fixed-source" : undefined}>{source.source}</small>
    : <div className="catalog-select catalog-source-select">
      <select aria-label={t("connections.source")} disabled={busy} value={source.id}
        onChange={e => setSelected(e.currentTarget.value)}>{suppliers.map(r => <option key={r.id} value={r.id}>{r.source}</option>)}</select>
      <ChevronDown aria-hidden="true" />
    </div>);
  return <li className="catalog-editor">
    {!workspace && <div className="catalog-identity"><strong>{offer.model}</strong>
      {purchaseSource}
    </div>}
    <PriceForm editKey={sourceId
      ? JSON.stringify([source.id, source.purchase, origin, offer.draft, offer.enabled])
      : JSON.stringify([source.id, source.revision, source.source_markup.revision, offer.revision,
        publications.models.get(offer.model)?.revision])}
      source={source} offer={offer} mode={editorMode} onMode={v => setMode({ ...v, origin })} busy={busy} apply={apply} scoped={!!sourceId}
      workspace={workspace} purchaseSource={purchaseSource}
      publication={publications.models.get(offer.model)} earliest={publications.earliest} applyPublication={applyPublication} />
  </li>;
}
