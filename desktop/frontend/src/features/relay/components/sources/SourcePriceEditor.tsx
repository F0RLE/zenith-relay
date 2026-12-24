import { ChevronDown, RotateCcw } from "@shared/ui/Icons";
import { useState, type CSSProperties } from "react";
import { useTranslation } from "react-i18next";
import type { SourceSummary } from "@/features/relay/api/types";
import { groupModels, modelIdKey } from "@shared/models/modelCatalog";
import { cacheWriteComponents, cacheWriteWindows } from "@shared/pricing/pricing";
import { memberModelCatalog, orderModelIdsBySnapshot } from "@/features/relay/modelCatalogSnapshot";
import {
  formatModelPricePlaceholder,
  parseEditableModelPrice,
} from "@/features/relay/modelPricing";
import { sourceModelsWithCacheWritePricing } from "@shared/sources/sourceProtocolBindings";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { IconButton, OptionMenu } from "../Ui";
import {
  applicablePriceBand,
  groupPriceBands,
  removeSourcePriceDraft,
  sourcePriceModels,
  sourcePriceQuote,
  sourcePriceCacheWrites,
  priceScheduleKey,
  publishedPriceBands,
  publishedPriceTiers,
  priceContextRanges,
  selectedPriceRates,
  type PriceBand,
  type PriceSchedule,
  type SourcePriceDraftField,
  type SourcePriceDrafts,
  updateSourcePriceScheduleDraft,
} from "./sourcePriceEditorModel";

type SourcePriceEditorProps = {
  source: SourceSummary;
  drafts: SourcePriceDrafts;
  onChange: (value: SourcePriceDrafts) => void;
  presentation: "tab" | "member";
};

const cacheWriteColumns = cacheWriteComponents.map(field => ({
  field, label: `sources.${field}Price` as const, labelFor: `sources.${field}PriceFor` as const,
}));

type Selection = { band: PriceBand; tier: PriceSchedule };
const defaultSelection: Selection = { band: "base", tier: "standard" };
const tierNames = { standard: "Standard", flex: "Flex", priority: "Priority", ultrafast: "Ultrafast" };
const originKeys = {
  provider: "sources.priceSourceProvider",
  liteLlmExact: "sources.priceSourceReference",
  liteLlmCanonical: "sources.priceSourceCanonical",
  manual: "sources.priceSourceManual",
  unpriced: "sources.priceSourceUnknown",
} as const;

function PriceSelectors({ label, tiers, bands, selection, onSelect, grouped }: {
  label: string; tiers: PriceSchedule[]; bands: PriceBand[]; selection: Selection;
  onSelect: (selection: Selection) => void; grouped: boolean;
}) {
  const { t } = useTranslation();
  if (tiers.length < 2 && bands.length < 2) return null;
  const options = bands.length < 2 ? [] : priceContextRanges(bands).map(({ band, min, max }) => ({
    value: band,
    label: min == null ? t("sources.shortContextPrice", { limit: `${(max ?? 0) / 1000}k` })
      : max == null ? t("sources.longContextPrice", { limit: `${min / 1000}k` })
      : `> ${min / 1000}k · ≤ ${max / 1000}k`,
    shortLabel: min == null ? `≤ ${(max ?? 0) / 1000}k`
      : max == null ? `> ${min / 1000}k` : `${min / 1000}–${max / 1000}k`,
  }));
  const contextLabel = t("sources.priceContextFor", { model: label });
  return <div className={grouped ? "source-price-filters" : "source-price-schedule"}>
    {tiers.length > 1 && <div className="source-price-picker">
      <OptionMenu className="source-price-tier" label={t("sources.priceTierFor", { model: label })}
        value={selection.tier} align="start" fitContent
        options={tiers.map(value => ({ value, label: tierNames[value] }))}
        onChange={value => onSelect({ ...selection, tier: value as PriceSchedule })} />
    </div>}
    {grouped && options.length > 1 && <span>{t("sources.priceContext")}</span>}
    {grouped && options.length === 2
      ? <div className="source-price-ranges" role="group" aria-label={contextLabel}>
        {options.map(option => <button key={option.value} type="button" aria-pressed={option.value === selection.band}
          aria-label={option.label} onClick={() => onSelect({ ...selection, band: option.value })}>{option.shortLabel}</button>)}
      </div>
      : options.length > 1 && <div className="source-price-picker">
        <OptionMenu className="source-price-context" label={contextLabel}
          value={selection.band} align="start" fitContent options={options}
          onChange={value => onSelect({ ...selection, band: value as PriceBand })} />
      </div>}
  </div>;
}

export function SourcePriceEditor({ source, drafts, onChange, presentation }: SourcePriceEditorProps) {
  const { t } = useTranslation();
  const { runtime } = useRelayState();
  const [selections, setSelections] = useState<Record<string, Selection>>({});
  const [groupSelections, setGroupSelections] = useState<Record<string, Selection>>({});
  const models = orderModelIdsBySnapshot(sourcePriceModels(source), runtime?.gateway.models ?? [], runtime?.gateway.modelCatalog);
  const catalog = memberModelCatalog(runtime?.gateway);
  const groups = groupModels(models, {
    metadata: (model) => catalog.get(modelIdKey(model)),
  });
  const detectedPrices = new Map(Object.entries(source.detectedModelPrices ?? {}).map(([model, price]) => [modelIdKey(model), price]));
  const resolvedPrices = new Map(Object.entries(source.resolvedModelPrices ?? {}).map(([model, price]) => [modelIdKey(model), price]));
  const messagesCacheWriteModels = new Set(sourceModelsWithCacheWritePricing(source).map(modelIdKey));
  const reset = (model: string) => onChange(removeSourcePriceDraft(drafts, model));
  const manualOverrideCount = Object.keys(drafts).length;
  const sourceOf = (key: string) => resolvedPrices.get(key)?.source ?? (detectedPrices.has(key) ? "provider" : "unpriced");
  const origins = presentation === "tab" ? new Set(models.map(model => sourceOf(modelIdKey(model)))) : undefined;
  const commonOrigin = origins?.size === 1 ? origins.values().next().value : undefined;
  const summary = manualOverrideCount ? t("sources.manualPrices", { count: manualOverrideCount })
    : !commonOrigin || commonOrigin === "manual" ? t("sources.automaticPrices")
    : t(commonOrigin === "provider" ? "sources.providerPrices" : originKeys[commonOrigin]);
  const priceRow = (model: string) => {
    const key = modelIdKey(model);
    const resolved = resolvedPrices.get(key);
    const quote = sourcePriceQuote(detectedPrices.get(key), resolved);
    const savedDraft = drafts[key];
    const writes = new Set(sourcePriceCacheWrites(quote, savedDraft));
    if (messagesCacheWriteModels.has(key) && !writes.has("cacheWrite")) {
      for (const field of Object.values(cacheWriteWindows.messages)) writes.add(field);
    }
    return { model, key, quote, resolved, savedDraft, writes, tiers: publishedPriceTiers(quote, savedDraft) };
  };
  const content = (
    <div className="source-price-content">
      <div className="source-price-groups">
        {groups.map((group) => {
        const label = group.provider === "other" ? t("modelGroups.other") : group.label;
        const items = group.models.map(priceRow);
        const tiers = items[0]!.tiers;
        // Keep per-model controls for member policies and incompatible tier lists.
        const grouped = presentation === "tab" && items.every(item => item.tiers.join() === tiers.join());
        const groupSelection = groupSelections[group.id] ?? defaultSelection;
        const rows = items.map(item => {
          const previous = grouped ? groupSelection : selections[item.key] ?? defaultSelection;
          const tier = item.tiers.includes(previous.tier) ? previous.tier : "standard";
          return { ...item, tier, previous, bands: publishedPriceBands(item.quote, item.savedDraft, tier) };
        });
        const groupBands = grouped ? groupPriceBands(rows) : [];
        const groupBand = groupBands.includes(groupSelection.band) ? groupSelection.band : "base";
        const writeColumns = cacheWriteColumns.filter(column => rows.some(row => row.writes.has(column.field)));
        return (
          <details key={group.id} className="source-price-group" open={presentation === "member" || groups.length === 1 || undefined}>
          <summary>
            <strong>{label}</strong>
            <span>{t("sources.groupModelsCount", { count: group.models.length })}</span>
            <ChevronDown aria-hidden />
          </summary>
          {grouped && <PriceSelectors grouped label={label} tiers={tiers} bands={groupBands}
            selection={{ tier: rows[0]!.tier, band: groupBand }}
            onSelect={value => setGroupSelections(previous => ({ ...previous, [group.id]: value }))} />}
          <div className="source-price-table"
            data-many-rates={writeColumns.length >= 3 || undefined}
            style={{ "--source-price-columns": 3 + writeColumns.length, "--member-price-columns": 3 + writeColumns.length } as CSSProperties}>
            <div className="member-price-grid-head">
              <span>{t("common.model")}</span>
              <div>
                <span>{t("sources.inputPrice")}</span>
                <span>{t("sources.outputPrice")}</span>
                <span>{t("sources.cachedInputPrice")}</span>
                {writeColumns.map(column => <span key={column.field}>{t(column.label)}</span>)}
              </div>
              <span />
            </div>
            {rows.map(({ model, key, savedDraft, resolved, quote, writes, tiers, tier, bands, previous }) => {
              const priceSource = sourceOf(key);
              const referencePrice = priceSource === "liteLlmExact" || priceSource === "liteLlmCanonical";
              const origin = [
                t(originKeys[priceSource]),
                referencePrice && resolved?.stale ? t("sources.priceReferenceStale") : null,
                savedDraft && priceSource !== "manual" ? t("sources.priceManualFallback") : null,
              ].filter(Boolean).join(" · ");
              const band = grouped ? applicablePriceBand(bands, groupBand) : bands.includes(previous.band) ? previous.band : "base";
              const selection = { tier, band };
              const draft = selection.band === "base" && selection.tier === "standard"
                ? savedDraft : savedDraft?.schedules?.[priceScheduleKey(selection.band, selection.tier)];
              const rates = selectedPriceRates(quote, selection.band, selection.tier);
              const setField = (field: SourcePriceDraftField, text: string) =>
                onChange(updateSourcePriceScheduleDraft(drafts, key, selection.band, selection.tier, field, text, quote));
              const requiredBase = selection.band === "base" && selection.tier === "standard";
              return (
                <div
                  className="source-price-row"
                  key={key}
                  data-custom-price={savedDraft ? "true" : "false"}
                >
                <div className="source-price-model">
                  <code tabIndex={0} data-price-source={priceSource} data-relay-tooltip={`${model}\n${origin}`}>{model}</code>
                  {!grouped && <PriceSelectors grouped={false} label={model} tiers={tiers} bands={bands}
                    selection={selection} onSelect={value => setSelections(current => ({ ...current, [key]: value }))} />}
                </div>
                <div className="source-price-fields">
                  <PriceInput
                    label={t("sources.inputPriceFor", { model })}
                    caption={t("sources.inputPrice")}
                    value={draft?.input ?? ""}
                    placeholder={formatModelPricePlaceholder(rates.input)}
                    invalid={draft != null && (requiredBase || draft.input.trim() !== "") && parseEditableModelPrice(draft.input) == null}
                    onChange={(priceText) => setField("input", priceText)}
                  />
                  <PriceInput
                    label={t("sources.outputPriceFor", { model })}
                    caption={t("sources.outputPrice")}
                    value={draft?.output ?? ""}
                    placeholder={formatModelPricePlaceholder(rates.output)}
                    invalid={draft != null && (requiredBase || draft.output.trim() !== "") && parseEditableModelPrice(draft.output) == null}
                    onChange={(priceText) => setField("output", priceText)}
                  />
                  <PriceInput
                    label={t("sources.cachedInputPriceFor", { model })}
                    caption={t("sources.cachedInputPrice")}
                    value={draft?.cached ?? ""}
                    placeholder={formatModelPricePlaceholder(rates.cacheRead)}
                    invalid={draft != null && draft.cached.trim() !== "" && parseEditableModelPrice(draft.cached) == null}
                    onChange={(priceText) => setField("cached", priceText)}
                  />
                  {writeColumns.map((column) => {
                    if (!writes.has(column.field)) return <span key={column.field} className="source-price-empty" aria-hidden />;
                    const value = draft?.[column.field] ?? "";
                    return <PriceInput key={column.field}
                      label={t(column.labelFor, { model })}
                      caption={t(column.label)}
                      value={value}
                      placeholder={formatModelPricePlaceholder(rates[column.field])}
                      invalid={value.trim() !== "" && parseEditableModelPrice(value) == null}
                      onChange={(priceText) => setField(column.field, priceText)}
                    />;
                  })}
                </div>
                {savedDraft ? <IconButton label={t("sources.useDefaultPrice", { model })} icon={<RotateCcw aria-hidden />} onClick={() => reset(key)} /> : <span className="source-price-action" />}
                </div>
              );
            })}
          </div>
          </details>
        );
      })}
      </div>
    </div>
  );
  if (presentation === "member") {
    return (
      <section className="source-price-section member-price-section">
        <header className="member-model-heading">
          <strong>{t("sources.apiCostUnit")}</strong>
          <span>{summary}</span>
        </header>
        {content}
      </section>
    );
  }
  return (
    <section className="source-price-tab member-price-section" aria-label={t("sources.editorPricesTab")}>
      {groups.length ? <>
        <div className="source-prices-head"><span>{t("sources.apiCostUnit")}</span><span>{summary}</span></div>
        {content}
      </> : <p className="source-sheet-empty">{t("sources.noModels")}</p>}
    </section>
  );
}

function PriceInput({
  label,
  caption,
  value,
  placeholder,
  invalid,
  onChange,
}: {
  label: string;
  caption: string;
  value: string;
  placeholder: string;
  invalid: boolean;
  onChange: (priceText: string) => void;
}) {
  return (
    <label className="source-price-field">
    {caption ? <span className="source-price-caption">{caption}</span> : null}
    <span className="source-price-input">
      <span className="source-price-currency" aria-hidden>$</span>
      <input
        aria-label={label}
        aria-invalid={invalid || undefined}
        type="text"
        inputMode="decimal"
        autoComplete="off"
        spellCheck={false}
        value={value}
        placeholder={placeholder}
        onChange={(event) => onChange(event.target.value)}
      />
    </span>
    </label>
  );
}
