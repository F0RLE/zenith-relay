import { useMemo } from "react";
import { groupModels } from "../../../../../shared/frontend/modelCatalog";
import { rulesByModel, type Rule } from "../../api/catalog";
import type { PriceDraftActions } from "../../api/priceDrafts";
import { Cloud } from "../../components/Icons";
import { WorkspaceEmpty } from "../../components/WorkspaceEmpty";
import { useLocale } from "../../i18n/LocaleProvider";
import { CatalogPanelLoading, CurrentCatalogRates, ModelCatalogWorkspace, type CatalogRow } from "./ModelCatalogWorkspace";
import { ModelPriceEditor } from "./ModelPriceEditor";
import { ModelPublicationControls } from "./ModelPublicationControls";
import { ModelSupply } from "./ModelSupply";
import { TariffTemplates } from "./TariffTemplates";
import { useOwnerModelOrder } from "./useOwnerModelOrder";
import type { ApplyPublication, ApplyRule, Publications } from "./useOwnerRules";

export function OwnerModelCatalog({ rows, publications, apply, applyPublication, csrf, active, blocked, editable, priceActions }: {
  rows: Rule[]; publications: Publications; apply: ApplyRule; applyPublication: ApplyPublication;
  csrf: string; active: boolean; blocked: boolean; editable: boolean; priceActions: PriceDraftActions;
}) {
  const { t } = useLocale();
  const order = useOwnerModelOrder({ rows, csrf, blocked, editable, active });
  const byModel = useMemo(() => rulesByModel(rows), [rows]);
  const groups = useMemo(() => {
    const publishers = new Map(order.layout?.items.map(item => [item.model, item.publisher]));
    const ids = new Set([...publishers.keys(), ...byModel.keys(), ...publications.models.keys()]);
    return groupModels([...ids].map(id => ({ id })), {
      metadata: item => ({ catalogProvider: publishers.get(item.id) ?? null }),
    }).map(group => ({ ...group, models: group.models.map(({ id }): CatalogRow => {
      const rules = byModel.get(id) ?? [], publication = publications.models.get(id);
      return { id, name: id, publisher: group.label,
        sources: new Set(rules.filter(rule => rule.admitted).map(rule => rule.source_id)).size,
        current: publication?.enabled ? publication.rates : null,
        ...(publication?.pending && { scheduled: publication.pending.action }),
        status: publication?.enabled ? "live" : rules.some(rule => rule.draft !== null) ? "draft" : "inactive" };
    }) }));
  }, [byModel, order.layout, publications]);
  if (!order.loaded) return active ? <CatalogPanelLoading /> : null;
  const locked = blocked || !editable;
  const priceDrafts = editable ? { ...priceActions, blocked: order.blocked } : undefined;
  return <ModelCatalogWorkspace groups={groups} active={active} order={order} canReorder={editable}
    {...(priceDrafts && { priceDrafts })}>{item => {
      const rules = byModel.get(item.id) ?? [];
      const publication = publications.models.get(item.id);
      const basis = rules.find(rule => rule.enabled) ?? rules.find(rule => rule.admitted && rule.ready) ?? rules.find(rule => rule.admitted);
      return basis ? {
        tariff: <ul className="catalog-list owner-catalog-editor">
          <ModelPriceEditor sources={rules} busy={locked} apply={apply} publications={publications}
            applyPublication={applyPublication} workspace />
        </ul>,
        templates: active => <TariffTemplates key={basis.id} rule={basis} publisher={item.publisher}
          csrf={csrf} disabled={locked} apply={apply} active={active} />,
        supply: active => <ModelSupply key={basis.id} item={basis.id} csrf={csrf} disabled={locked}
          version={rules.map(rule => rule.revision).join(":") + (publication?.revision ?? "")} active={active} />,
      } : {
        tariff: <>
          {item.current && <CurrentCatalogRates prices={item.current} />}
          {publication?.pending && <ModelPublicationControls model={publication} earliest={publications.earliest}
            busy={blocked} apply={applyPublication} />}
          <WorkspaceEmpty compact icon={Cloud} title={t("ownerCatalog.noSources")} />
        </>,
      };
    }}</ModelCatalogWorkspace>;
}
