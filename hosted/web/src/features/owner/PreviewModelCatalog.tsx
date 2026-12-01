import { useEffect, useState } from "react";
import type { Prices } from "../../api/catalog";
import { ControlError } from "../../api/control";
import { canPublishPrice, type PriceDraftActions } from "../../api/priceDrafts";
import type { SupplyPlan } from "../../api/modelSupply";
import type { TariffTemplate, TemplateLayer } from "../../api/tariffTemplates";
import { Cloud } from "../../components/Icons";
import { WorkspaceEmpty } from "../../components/WorkspaceEmpty";
import { useLocale } from "../../i18n/LocaleProvider";
import { catalogGroups, moveCatalogItem, type CatalogMove } from "../models/catalogOrder";
import { selectedModelVariant, type CustomerModel, type ModelRates } from "../models/model";
import { canonicalRetailRate } from "../models/retailRate";
import { CurrentCatalogRates, ModelCatalogWorkspace, type CatalogRow } from "./ModelCatalogWorkspace";
import { PreviewSupply } from "./ModelSupply";
import { planPreviewPriceDrafts } from "./previewPriceDrafts";
import { PreviewTariffEditor } from "./PreviewTariffEditor";
import { previewTariffDiffers, previewTariffFields, previewTariffKey, previewTariffLabel,
  type PlannedPreviewPrice, type PreviewPriceChange } from "./previewTariffs";
import { PreviewTariffTemplates } from "./TariffTemplates";
import { applyOwnerModelRule, setOwnerModelRate, type OwnerCatalogSettings } from "./modelRules";
import type { OwnerConnection } from "./model";

function asPrices(rates: ModelRates) {
  const input = canonicalRetailRate(rates.input), cached = canonicalRetailRate(rates.cacheRead), output = canonicalRetailRate(rates.output);
  return { ...(input !== null && { input }), ...(cached !== null && { cached }), ...(output !== null && { output }) };
}

export function PreviewModelCatalog({ models, connections, settings, update, active }: {
  models: CustomerModel[]; connections: OwnerConnection[]; settings: OwnerCatalogSettings; update: (value: OwnerCatalogSettings) => void; active: boolean;
}) {
  const { t, locale } = useLocale();
  const [drafts, setDrafts] = useState<Record<string, ModelRates>>({});
  const [plans, setPlans] = useState<Record<string, PlannedPreviewPrice>>({});
  const [variants, setVariants] = useState<Record<string, string>>({});
  const [supply, setSupply] = useState<Record<string, SupplyPlan>>({});
  const [templates, setTemplates] = useState<Record<string, TariffTemplate>>({});
  const [announcement, setAnnouncement] = useState("");
  const templateKey = (layer: TemplateLayer, target: string) => `${layer}:${target}`;
  const template = (layer: TemplateLayer, target: string): TariffTemplate =>
    templates[templateKey(layer, target)] ?? { layer, target, revision: "0", rates: {} };
  const inventory = catalogGroups(models, settings.modelDisplayOrder);
  const entries = new Map(inventory.flatMap(group => group.models.map(model => {
    const members = connections.filter(item => item.inPool && !item.trashed && item.models.includes(model.id));
    const enabled = settings.rules[model.id]?.enabled !== false;
    const current = applyOwnerModelRule(model, settings.rules[model.id]);
    return [model.id, { model, group, members, enabled, current }] as const;
  })));
  const groups = inventory.map(group => ({ ...group, models: group.models.map((model): CatalogRow => {
    const { current, enabled, members } = entries.get(model.id)!;
    const variant = selectedModelVariant(current);
    return { id: model.id, name: model.name, publisher: group.provider === "other" ? t("modelCatalog.otherCompany") : group.label,
      current: enabled ? asPrices(variant?.rates ?? current.rates) : null, sources: members.length,
      status: enabled ? "live" : drafts[previewTariffKey(model.id, variant)] ? "draft" : "inactive",
      ...(Object.values(plans).some(plan => plan.model === model.id) && { scheduled: "price" }) };
  }) }));
  function publish(changes: readonly PreviewPriceChange[], applyToDraft = false) {
    let rules = settings.rules;
    const applied = changes.flatMap(({ key, model: id, variant, rates }) => {
      const entry = entries.get(id);
      if (!entry) return [];
      const { model, current } = entry;
      const fields = previewTariffFields(model.pricingVariants?.find(option => option.id === variant?.id)?.rates ?? model.rates);
      for (const component of fields) {
        const rate = rates[component];
        if (rate !== undefined) rules = setOwnerModelRate(rules, model, variant?.id, component, rate);
      }
      const live = selectedModelVariant(current, variant?.id)?.rates ?? current.rates;
      return [{ key, fields, rates, nextLive: { ...live, ...rates } }];
    });
    update({ ...settings, rules });
    setDrafts(previous => {
      const remaining = { ...previous };
      for (const { key, fields, rates, nextLive } of applied) {
        const draft = remaining[key];
        if (!draft) continue;
        const nextDraft = applyToDraft ? { ...draft, ...rates } : draft;
        if (previewTariffDiffers(nextDraft, nextLive, fields)) remaining[key] = nextDraft;
        else delete remaining[key];
      }
      return remaining;
    });
  }
  const pending = Object.values(plans);
  const dueAt = pending.length ? Math.min(...pending.map(plan => plan.effectiveAt)) * 1000 : undefined;
  useEffect(() => {
    if (dueAt === undefined) return;
    let timer: ReturnType<typeof setTimeout>;
    function activate() {
      const due = Object.values(plans).filter(plan => plan.effectiveAt * 1000 <= Date.now());
      if (!due.length) {
        timer = setTimeout(activate, Math.max(0, Math.min(2_147_483_647, dueAt! - Date.now())));
        return;
      }
      publish(due);
      setPlans(previous => {
        const remaining = { ...previous };
        for (const plan of due) delete remaining[plan.key];
        return remaining;
      });
    }
    timer = setTimeout(activate, Math.max(0, Math.min(2_147_483_647, dueAt - Date.now())));
    return () => clearTimeout(timer);
  }, [dueAt, models, plans, settings, update]);
  function move(item: CatalogMove) {
    const modelDisplayOrder = moveCatalogItem(models, settings.modelDisplayOrder, item);
    if (!modelDisplayOrder) return;
    update({ ...settings, modelDisplayOrder });
    setAnnouncement(t("modelRules.orderSaved"));
  }
  function reset() {
    update({ ...settings, modelDisplayOrder: [] });
    setAnnouncement(t("modelRules.orderReset"));
  }
  function plan(publisher: string, discount: number) {
    const models = inventory.find(group => group.provider === publisher)?.models ?? [];
    return planPreviewPriceDrafts(publisher, discount, models.flatMap(model => {
      const { current, members } = entries.get(model.id)!;
      const variants = model.pricingVariants?.length ? model.pricingVariants : [undefined];
      return variants.map(variant => {
        const key = previewTariffKey(model.id, variant);
        return {
          model: model.id, key, admitted: members.length > 0,
          ...(variant && { variant: { id: variant.id, label: previewTariffLabel(model, variant, t, locale).label } }),
          official: variant ? variant.comparison?.officialRates : model.comparison?.officialRates,
          draft: drafts[key], current: selectedModelVariant(current, variant?.id)?.rates ?? current.rates, published: true,
          supplyReady: members.some(member => !member.paused), pending: !!current.scheduledChange || !!plans[key],
        };
      });
    }));
  }
  const priceDrafts: PriceDraftActions = {
    preview: async (publisher, discount) => plan(publisher, discount).quote,
    save: async (publisher, discount, revision) => {
      const { quote, changes } = plan(publisher, discount);
      const count = Object.keys(changes).length;
      if (quote.revision !== revision || !count) throw new ControlError(409, "price_drafts_changed");
      setDrafts(current => ({ ...current, ...changes }));
      return count;
    },
    publish: async (publisher, discount, revision) => {
      const { quote } = plan(publisher, discount);
      const rows = quote.rows.filter(canPublishPrice);
      if (quote.revision !== revision || !rows.length) throw new ControlError(409, "price_drafts_changed");
      const changes = rows.map(({ model, rates, variant: rowVariant }) => {
        const variant = entries.get(model)!.model.pricingVariants?.find(variant => variant.id === rowVariant?.id);
        return { key: previewTariffKey(model, variant), model, variant,
          rates: { input: rates.input, output: rates.output, cacheRead: rates.cached } };
      });
      publish(changes, true);
      return rows.length;
    },
  };
  return <ModelCatalogWorkspace groups={groups} active={active}
    order={{ inventory, move, reset, hasCustomOrder: settings.modelDisplayOrder.length > 0, announcement }}
    priceDrafts={priceDrafts}>{row => {
      const { model, group, current, enabled, members } = entries.get(row.id)!;
      if (!members.length) return { tariff: <>
        {row.current && <CurrentCatalogRates prices={row.current} />}
        <WorkspaceEmpty compact icon={Cloud} title={t("ownerCatalog.noSources")} />
      </> };
      const variant = selectedModelVariant(current, variants[row.id]);
      const rates = variant?.rates ?? current.rates;
      const key = previewTariffKey(row.id, variant);
      const draft = drafts[key] ?? null;
      const save = (next: Record<string, ModelRates>) => setDrafts(previous => ({ ...previous, ...next }));
      const fromTemplate = (next: Prices) => save({ [key]: { ...(draft ?? rates), input: next.input, cacheRead: next.cached, output: next.output } });
      const variantLabel = variant && previewTariffLabel(current, variant, t, locale).label;
      const accounts = members.filter(member => member.kind === "account" && !member.paused).length;
      return {
        tariff: <>
          <PreviewTariffEditor model={current} catalogModel={model} enabled={enabled} variantId={variant?.id} drafts={drafts} plans={plans}
            supplyReady={members.some(member => !member.paused)}
            select={id => setVariants(previous => ({ ...previous, [row.id]: id }))}
            save={save} publish={publish}
            schedule={(changes, effectiveAt) => setPlans(previous => ({ ...previous,
              ...Object.fromEntries(changes.map(change => [change.key, { ...change, effectiveAt }])) }))}
            cancel={key => setPlans(({ [key]: _cancelled, ...remaining }) => remaining)} />
          <label className="owner-catalog-availability">
            <input type="checkbox" role="switch" aria-label={t("modelRules.enabledFor", { name: model.name })} checked={enabled}
              onChange={event => update({ ...settings, rules: { ...settings.rules,
                [row.id]: { ...settings.rules[row.id], enabled: event.currentTarget.checked } } })} />
            {t("ownerCatalog.availableToCustomers")}
          </label>
        </>,
        templates: () => <PreviewTariffTemplates layers={[
          template("global", ""), ...(group.provider !== "other" ? [template("publisher", group.label)] : []),
          template("model", row.id), template("variant", `${row.id}:${variant?.id ?? "standard"}`),
        ]} model={row.name} publisher={row.publisher} variant={variantLabel}
          draft={draft && asPrices(draft)} save={(item, rates) => setTemplates(previous => ({
          ...previous, [templateKey(item.layer, item.target)]: { ...item, rates, revision: String(Number(item.revision) + 1) },
        }))} useRates={fromTemplate} />,
        supply: () => <PreviewSupply accounts={accounts} view={{ ...(supply[row.id] ?? { primary: "api", backup_sources: [] }), revision: "0",
          subscription_qualified: accounts > 0,
          api_sources: members.filter(member => member.kind === "api").map(api => ({
            id: api.id, label: api.name, eligible: !api.paused, budgeted: true, below_cost: false,
          })) }} save={plan => setSupply(previous => ({ ...previous, [row.id]: plan }))} />,
      };
    }}</ModelCatalogWorkspace>;
}
