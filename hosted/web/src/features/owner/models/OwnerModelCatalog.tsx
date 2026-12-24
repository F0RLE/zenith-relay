import { useMemo, useRef, useState } from "react";
import { readModelDisplayOrder, rulesByModel, type OwnerCatalogModel, type Rule } from "@/api/models/catalog";
import type { MessageKey } from "@/i18n/types";
import type { PriceDraftActions } from "@/api/models/priceDrafts";
import { useLocale } from "@/i18n/LocaleProvider";
import { catalogCompanyLabel, groupCatalogCompanies } from "@/features/models/catalogOrder";
import { CatalogPanelLoading, ModelCatalogWorkspace, type CatalogRow } from "./ModelCatalogWorkspace";
import { LocalDiscountAction, useLocalDiscounts } from "../pricing/LocalModelPrices";
import { inheritedDiscount, modelEntry, saleModelKey, modelSaleRates } from "@/pricing/accountSalePricing";
import { supplierWrites } from "@/features/models/supplierTerms";
import { useOwnerModelOrder } from "./useOwnerModelOrder";
import { ImageTariff, ModelTariff } from "./ModelTariff";
import type { AccountSupplyContext } from "../pricing/AccountSupply";
import type { ApplyRule, Publications, SetPoolAccess } from "./useOwnerRules";
import { changeAccess, initialSupplier, type AccessTarget } from "./modelAccess";

function customerAccess(paid: boolean, rules: readonly Rule[], admitted: readonly Rule[], published: boolean) {
  if (!paid) return "unpublished";
  // A saved tariff can outlive its supply. Only an effective listing is live.
  const enabled = rules[0]?.pool_access?.enabled;
  if (enabled && rules.some(rule => rule.effective)) return "active";
  if (!admitted.some(rule => rule.ready)) return "unavailable";
  if (!admitted.some(rule => rule.purchase || rule.purchase_terms)) return "needsPurchase";
  if (!published && !rules.some(rule => rule.draft) && !initialSupplier(rules)) return "needsPrice";
  return enabled ? "unavailable" : "off";
}

export function useOwnerCatalog({ rows, publications, localAccounts, csrf, blocked, editable, active }: {
  rows: Rule[] | undefined; publications: Publications | undefined; localAccounts: boolean;
  csrf: string; blocked: boolean; editable: boolean; active: boolean;
}) {
  const byModel = useMemo(() => rulesByModel((rows ?? []).filter(rule => rule.admitted || rule.enabled)), [rows]);
  const paidModels = useMemo(() => {
    const models = new Set(byModel.keys());
    for (const publication of publications?.models.values() ?? []) {
      if (publication.enabled || publication.pending) models.add(publication.model);
    }
    return models;
  }, [byModel, publications]);
  const order = useOwnerModelOrder({ paidModels, localAccounts, csrf, blocked, editable, active: active && !!publications });
  const revision = order.layout?.local_revision;
  const pricingRevision = active && revision ? `${revision}:${order.layout?.revision}` : undefined;
  const discounts = useLocalDiscounts(pricingRevision);
  const pending = !order.loaded || !!pricingRevision && !discounts.snapshot && !discounts.failed;
  return { byModel, paidModels, order, pricingRevision, discounts, pending };
}

export function OwnerModelCatalog({ data: { byModel, paidModels, order, pricingRevision, discounts, pending }, publications, apply, setPoolAccess, priceActions, editPricing, refreshRules, csrf, active, blocked, editable }: {
  data: ReturnType<typeof useOwnerCatalog>; publications: Publications; apply: ApplyRule;
  setPoolAccess: SetPoolAccess;
  priceActions: PriceDraftActions;
  editPricing: AccountSupplyContext["editPricing"];
  refreshRules: () => void;
  csrf: string; active: boolean; blocked: boolean; editable: boolean;
}) {
  const { t } = useLocale();
  const [saving, setSaving] = useState(false);
  const [feedback, setFeedback] = useState(new Map<string, MessageKey>());
  const running = useRef(false);
  const catalog = useMemo(() => {
    const inventory = new Map(order.visibleItems.map(item => [item.model, item]));
    // Keep rows usable while the independent rule and order reads converge.
    for (const id of paidModels) {
      if (!inventory.has(id)) inventory.set(id, { model: id, publisher: null });
    }
    return inventory;
  }, [order.visibleItems, paidModels]);
  const localRevision = order.layout?.local_revision;
  const { snapshot, displayed } = discounts;
  const preview = snapshot && displayed && displayed !== snapshot.discounts
    ? { revision: snapshot.revision, discounts: displayed } : undefined;
  const locked = blocked || !editable || saving;
  const groups = useMemo(() => {
    const companies = groupCatalogCompanies<OwnerCatalogModel>([...catalog.values()]);
    return companies.map(group => ({ ...group, models: group.models.map(({ model: id, local, reference }): CatalogRow => {
      const message = feedback.get(id);
      if (local?.image_price_micro_usd !== undefined) {
        return { id, name: id, publisher: catalogCompanyLabel(group, t), sources: local.members,
          current: null, imagePrice: local.image_price_micro_usd, ...(message && { feedback: message }),
          access: { enabled: local.enabled, disabled: locked || order.localBlocked || !localRevision } };
      }
      const rules = byModel.get(id) ?? [], publication = publications.models.get(id);
      const paid = rules[0]?.pool_access;
      const effective = rules.find(rule => rule.effective);
      const draft = rules.find(rule => rule.draft)?.draft;
      const admitted = rules.filter(rule => rule.admitted);
      const state = customerAccess(paidModels.has(id), rules, admitted, !!publication?.enabled);
      const clientState = local && !publication && (state === "needsPurchase" || state === "needsPrice" || state === "unavailable")
        ? "unpublished" : state;
      // A legacy private grant doesn't publish a model, and adding another
      // account doesn't change an existing customer switch.
      const enabled = paid?.enabled === true;
      const band = local && modelEntry(snapshot?.bands, saleModelKey(local.model));
      const discount = (source: typeof displayed) => {
        const price = inheritedDiscount(source, local?.model ?? id, group.provider, undefined);
        return price.source ? price.value : undefined;
      };
      const bps = discount(displayed);
      const saved = displayed !== snapshot?.discounts ? discount(snapshot?.discounts) : bps;
      const hasModelPrice = !!band?.catalog && saved !== undefined;
      const supplier = initialSupplier(rules, !!band?.catalog && bps !== undefined);
      const awaitingPrice = !enabled && supplier && !supplier.supplier_price?.selected &&
        (discounts.failed || snapshot?.revision !== localRevision);
      // The customer offer survives a pause, a new draft and supplier rotation.
      const previewSupplier = band?.account_supply && !supplier?.supplier_price?.selected ? undefined : supplier;
      const current = effective?.effective ?? publication?.rates ?? draft ?? previewSupplier?.supplier_price?.rates;
      const writes = effective ? supplierWrites(effective.effective_terms, effective.wire)
        : publication ? supplierWrites(publication.terms, publication.protocol)
        : draft ? {} : supplierWrites(previewSupplier?.supplier_price?.terms, previewSupplier?.wire);
      return { id, name: id, publisher: catalogCompanyLabel(group, t),
        sources: (local?.members ?? 0) + new Set(admitted.filter(rule => !(local && rule.account_supply)
          && rule.supplier_price?.available !== false).map(rule => rule.source_id)).size,
        current: current ? { ...current, ...writes } : null, clientState,
        ...(message && { feedback: message }),
        ...(admitted.some(rule => !rule.account_supply) && { apiPricing: true }),
        ...(reference && { reference }),
        canOpen: paidModels.has(id) || !!reference || !!local,
        ...(local && { localMembers: local.members }),
        ...(band && { sale: modelSaleRates(band, bps), hasModelPrice }),
        ...(band && bps !== saved && { savedSale: modelSaleRates(band, saved) }),
        ...((paid || local) && { access: { enabled,
          ...(message === "ownerCatalog.accessFailed" && local && local.enabled !== enabled && { mixed: true }),
          disabled: locked || !!local && (order.localBlocked || !localRevision || !!awaitingPrice) } }),
      };
    }) }));
  }, [byModel, catalog, discounts.failed, displayed, feedback, localRevision, locked, order.localBlocked, paidModels, publications, snapshot, t]);
  async function setAccess(items: readonly CatalogRow[], enabled: boolean, imagePrice?: number) {
    if (running.current || items.some(item => item.access?.disabled)) return;
    const targets: AccessTarget[] = [];
    const errors = new Map(feedback);
    for (const item of items) {
      errors.delete(item.id);
      if (item.access?.enabled === enabled) continue;
      const local = catalog.get(item.id)?.local;
      if (local?.image_price_micro_usd !== undefined) {
        if (enabled && local.image_price_micro_usd === null && imagePrice === undefined)
          errors.set(item.id, "ownerCatalog.priceRequired");
        else targets.push({ model: item.id, local, account: false, access: undefined, supplier: undefined });
        continue;
      }
      const rules = byModel.get(item.id) ?? [];
      const access = rules[0]?.pool_access;
      const supplier = initialSupplier(rules, item.hasModelPrice);
      const first = !publications.models.has(item.id) && !rules.some(r => r.enabled) && (!access || access.revision === "0");
      const account = !!local && first && !supplier?.supplier_price?.selected
        && !rules.some(r => r.draft && r.ready && (r.purchase || r.purchase_terms));
      const reason = !access || item.clientState === "unavailable" ? "ownerCatalog.noAvailableSources"
        : item.clientState === "needsPurchase" ? "catalog.purchaseRequired"
        : item.clientState === "needsPrice" ? "ownerCatalog.priceRequired" : undefined;
      if (enabled && !account && first && reason) errors.set(item.id, reason);
      else targets.push({ model: item.id, access, supplier, account,
        local: account || !first ? local : undefined });
    }
    setFeedback(new Map(errors));
    if (!targets.length) return;
    running.current = true;
    setSaving(true);
    const report = (model: string, state: MessageKey) => {
      if (state === "accountPricing.publishing") setFeedback(new Map(errors).set(model, state));
      else errors.set(model, state);
    };
    try {
      await changeAccess(targets, enabled, { csrf, revision: localRevision, apply, setPoolAccess, report, refresh: refreshRules }, imagePrice);
    } finally {
      if (targets.some(target => target.local)) {
        refreshRules();
        await order.update(() => readModelDisplayOrder());
      }
      running.current = false;
      setFeedback(errors);
      setSaving(false);
    }
  }
  if (pending) return active ? <CatalogPanelLoading /> : null;
  const refreshLayout = () => { void order.update(() => readModelDisplayOrder()); };
  const pricing = { csrf, discounts, disabled: order.localBlocked || !editable || saving, onChange: refreshLayout };
  return <ModelCatalogWorkspace groups={groups} active={active} saving={saving} order={{ ...order, blocked: order.blocked || saving }}
    canReorder={order.canReorder} canMove={order.canMove}
    priceDrafts={{ ...priceActions, blocked: locked }}
    {...(!discounts.failed && snapshot?.discounts.groups && { groupDiscounts: snapshot.discounts.groups })}
    groupAction={group => active && localRevision && group.models.some(row => row.localMembers !== undefined) &&
      <LocalDiscountAction {...pricing} name={catalogCompanyLabel(group, t)} scope={{ group: group.provider }} />}
    setAccess={setAccess}>{item => {
      const rules = byModel.get(item.id) ?? [];
      const publication = publications.models.get(item.id);
      const entry = catalog.get(item.id);
      const local = entry?.local;
      if (local?.image_price_micro_usd !== undefined) {
        return { tariff: <ImageTariff key={`${item.id}:${local.image_price_micro_usd}`} item={item} model={local.model}
          price={local.image_price_micro_usd} revision={pricingRevision} csrf={csrf}
          change={(enabled, price) => void setAccess([item], enabled, price)}
          supply={{ rules: [], blocked: locked, editPricing, onApplied: refreshLayout }} /> };
      }
      return {
        action: active && local && localRevision && <LocalDiscountAction {...pricing} name={item.name}
          scope={{ model: saleModelKey(local.model) }} publisher={entry?.publisher ?? "other"} />,
        tariff: <ModelTariff key={item.id} item={item} entry={entry} publication={publication} apply={apply} locked={locked}
          revision={pricingRevision} csrf={csrf} localDisabled={pricing.disabled} preview={preview} onSaved={discounts.reload}
          supply={{ rules, blocked: !!publication?.pending, editPricing, onApplied: refreshLayout }} />,
      };
    }}</ModelCatalogWorkspace>;
}
