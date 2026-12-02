import { useEffect, useRef, useState } from "react";
import { components, textRate, type Prices, type Rule } from "../../api/catalog";
import { ControlError } from "../../api/control";
import { readTariffTemplates, saveTariffTemplate, type TariffTemplate, type TemplateLayer } from "../../api/tariffTemplates";
import { useLocale } from "../../i18n/LocaleProvider";
import { formatModelPrice } from "../models/model";
import { CatalogPanelLoading } from "./ModelCatalogWorkspace";
import { displayPrices, editPrices } from "./ModelPriceEditor";
import { priceLabels } from "./RulePriceStrip";
import { TariffChoices, TariffRateLedger } from "./TariffWorkspaceFields";
import type { ApplyRule } from "./useOwnerRules";

const names = {
  global: "ownerCatalog.global", publisher: "ownerCatalog.publisher",
  model: "modelRules.model", variant: "ownerCatalog.variant",
} as const;

type View = Awaited<ReturnType<typeof readTariffTemplates>>;
type Scope = { model: string; publisher?: string | undefined; variant?: string | undefined };

function rateLayer(layers: readonly TariffTemplate[], key: keyof Prices) {
  return layers.reduce<TariffTemplate | undefined>((match, item) => item.rates[key] === undefined ? match : item, undefined);
}

function TemplateEditor({ view, draft, fixed, disabled, save, useRates, model, publisher, variant }: {
  view: View; draft: Partial<Prices> | null; fixed: boolean; disabled: boolean;
  save: (template: TariffTemplate, rates: Partial<Prices>) => void; useRates: (rates: Prices) => void;
} & Scope) {
  const { t, locale } = useLocale();
  const [layer, setLayer] = useState<TemplateLayer>("model");
  const [edits, setEdits] = useState<Record<string, { revision: string; values: Prices }>>({});
  const selected = view.layers.find(item => item.layer === layer) ?? view.layers[0]!;
  const scope = `${selected.layer}:${selected.target}`;
  const edit = edits[scope];
  const fields = edit?.revision === selected.revision ? edit.values : displayPrices(selected.rates);
  const rates: Partial<Prices> = {};
  const details = { global: t("ownerCatalog.allModels"), publisher, model, variant };
  const label = (item: TariffTemplate) => t(names[item.layer]);
  const subject = (item: TariffTemplate) => details[item.layer] ?? (item.layer === "publisher" ? item.target : undefined);
  const options = view.layers.map(item => ({ value: item.layer, label: label(item), detail: subject(item) }));
  const parents = view.layers.slice(0, view.layers.indexOf(selected));
  const invalidFields = new Set<keyof Prices>();
  for (const key of components) {
    const field = fields[key].trim();
    if (field) {
      const rate = textRate(field.replace(",", "."));
      if (rate === null) invalidFields.add(key);
      else rates[key] = rate;
    }
  }
  const invalid = invalidFields.size > 0;
  const changed = !invalid && components.some(key => rates[key] !== selected.rates[key]);
  const chain = changed ? view.layers.map(item => item === selected ? { ...item, rates } : item) : view.layers;
  const resolved = editPrices(displayPrices(view.resolved), draft);
  const copied = !resolved.changed && fixed;
  const canCopy = !disabled && !invalid && !changed && !!resolved.prices && !copied;
  const hint = t(invalid ? "catalog.invalidRate" : "ownerCatalog.inherit");
  const rows = components.map(key => {
    const parent = rateLayer(parents, key);
    const winner = rateLayer(chain, key);
    const reference = changed ? winner?.rates[key] : view.resolved[key];
    return {
      key, label: t(priceLabels[key]), reference,
      source: reference === undefined || !winner ? undefined : winner.layer === "global" || winner.layer === "variant"
        ? label(winner) : subject(winner),
      field: {
        value: fields[key], invalid: invalidFields.has(key), maxLength: 25,
        inherited: formatModelPrice(parent?.rates[key] ?? null, locale),
        changed: !invalidFields.has(key) && rates[key] !== selected.rates[key],
        change: (value: string) => setEdits({ ...edits, [scope]: { revision: selected.revision, values: { ...fields, [key]: value } } }),
      },
    };
  });
  return <>
    <TariffChoices label={t("ownerCatalog.templateLevel")} options={options} value={selected.layer}
      onChange={setLayer} disabled={disabled} />
    <form className="owner-tariff-form" onSubmit={e => {
        e.preventDefault();
        if (!disabled && changed) save(selected, rates);
      }}>
      <fieldset className="owner-catalog-layer-fields" disabled={disabled}>
        <legend className="sr-only">{label(selected)}</legend>
        <TariffRateLedger rows={rows} reference={t(changed ? "ownerCatalog.afterTemplateSave" : "ownerCatalog.resolved")}
          next={t("ownerCatalog.templateRates")} />
      </fieldset>
      <div className="owner-tariff-footer">
        <small role={invalid ? "alert" : undefined}>{hint}</small>
        <div className="owner-tariff-actions">
          <button className={`relay-button${changed ? " primary" : ""}`} type="submit"
            disabled={disabled || !changed}>{t("ownerCatalog.saveTemplate")}</button>
          <button type="button" className={`relay-button${canCopy ? " primary" : ""}`} disabled={!canCopy}
            onClick={() => { if (canCopy && resolved.prices) useRates(resolved.prices); }}>
            {t(copied && resolved.prices && !changed && !invalid ? "ownerCatalog.inDraft" : "ownerCatalog.useTemplate")}
          </button>
        </div>
      </div>
    </form>
  </>;
}

export function TariffTemplates({ rule, publisher, csrf, disabled, active, apply }: {
  rule: Rule; publisher?: string | undefined; csrf: string; disabled: boolean; active: boolean; apply: ApplyRule;
}) {
  const { t } = useLocale();
  const [view, setView] = useState<View>();
  const [problem, setProblem] = useState<"read" | "write">();
  const [revision, reload] = useState(0);
  const [busy, setBusy] = useState(false);
  const writing = useRef(false);
  useEffect(() => {
    if (!active) return;
    const abort = new AbortController();
    void readTariffTemplates(rule.id, abort.signal).then(data => {
      if (!abort.signal.aborted) { setView(data); setProblem(undefined); }
    }).catch(error => {
      if (abort.signal.aborted) return;
      if (error instanceof ControlError && error.status === 401) location.replace("/admin/login");
      else setProblem("read");
    });
    return () => abort.abort();
  }, [active, rule.id, revision]);
  async function save(template: TariffTemplate, rates: Partial<Prices>) {
    if (disabled || writing.current || problem) return;
    writing.current = true; setBusy(true);
    try {
      await saveTariffTemplate(rule.id, csrf, template, rates);
      setView(await readTariffTemplates(rule.id));
    } catch (error) {
      if (error instanceof ControlError && error.status === 401) location.replace("/admin/login");
      else setProblem("write");
    } finally { writing.current = false; setBusy(false); }
  }

  if (problem) return <div className="catalog-actions">
      <small role="alert">{t(problem === "write" ? "ownerCatalog.templateChanged" : "unavailable.server")}</small>
      <button type="button" className="relay-button" onClick={() => reload(x => x + 1)}>{t("common.retry")}</button>
    </div>;
  return !view ? <CatalogPanelLoading />
    : <TemplateEditor view={view} model={rule.model} publisher={publisher}
      draft={rule.draft} fixed={rule.sale_rule.mode === "fixed"} disabled={disabled || busy}
      save={(template, rates) => void save(template, rates)} useRates={rates => void apply(rule, "save", { rates })} />;
}

export function PreviewTariffTemplates({ layers, draft, save, useRates, ...scope }: {
  layers: TariffTemplate[]; draft: Partial<Prices> | null;
  save: (template: TariffTemplate, rates: Partial<Prices>) => void; useRates: (rates: Prices) => void;
} & Scope) {
  const resolved = Object.assign({}, ...layers.map(layer => layer.rates)) as Partial<Prices>;
  return <TemplateEditor {...scope} view={{ layers, resolved }} draft={draft} fixed disabled={false} save={save} useRates={useRates} />;
}
