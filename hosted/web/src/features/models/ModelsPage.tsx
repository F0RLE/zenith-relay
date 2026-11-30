import { useId, useState } from "react";
import { CopyButton } from "../../components/CopyButton";
import { useLocale } from "../../i18n/LocaleProvider";
import { ModelContext } from "./ModelContext";
import { ModelCacheWritePrice, ModelPrice } from "./ModelPrice";
import { formatModelPrice, selectedModelVariant } from "./model";
import type { CustomerModel } from "./model";
import { ModelPricePublication, publicationDateTime } from "./publicationTime";
import { groupModels } from "../../../../../shared/frontend/modelCatalog";
import "./models.css";

export type { CustomerModel } from "./model";

const components = [
  ["input", "modelCatalog.input"], ["output", "modelCatalog.output"],
  ["cacheRead", "modelCatalog.cacheRead"], ["cacheWrite", "modelCatalog.cacheWrite"],
] as const;
const upcoming = { input: "input", output: "output", cacheRead: "cached", cacheWrite: null } as const;

function ModelRow({ model }: { model: CustomerModel }) {
  const { t, locale } = useLocale();
  const [selectedId, setSelectedId] = useState<string>();
  const selected = selectedModelVariant(model, selectedId);
  const change = model.scheduledChange;
  const priceDate = change?.action === "price" ? change.effective_at_s : undefined;
  return <tr className="catalog-row" data-model-id={model.id} data-variant-id={selected?.id}>
    <th scope="row"><div className="catalog-model-heading"><strong className="catalog-model-name">{model.name}</strong></div>
      {model.name !== model.id && <code className="catalog-model-id">{model.id}</code>}
      <ModelPricePublication model={model} />
    </th>
    <td className="catalog-protocol-cell"><span className="catalog-cell-label">{t("modelCatalog.protocol")}</span><span className="catalog-protocols">{model.protocols.length ? model.protocols.join(" · ") : "—"}</span></td>
    {components.map(([component, label]) => {
      const rate = upcoming[component];
      const next = change?.action === "price" && rate && change.rates[rate] !== model.rates[component] ? change.rates[rate] : undefined;
      return <td className="catalog-rate-cell" key={component}><span className="catalog-cell-label">{t(label)}</span>
        {component === "cacheWrite" ? <ModelCacheWritePrice model={selected ?? model} /> : <ModelPrice model={selected ?? model} component={component} />}
        {next !== undefined && priceDate !== undefined && <small className="catalog-price-schedule"
          data-relay-tooltip={publicationDateTime(priceDate, locale)}>{t("modelCatalog.nextPrice", { price: formatModelPrice(next, locale) })}</small>}
      </td>;
    })}
    <td className="catalog-context"><span className="catalog-cell-label">{t("modelCatalog.context")}</span><div className="catalog-context-value">
      <ModelContext model={model} selected={selected} onChange={setSelectedId} />
    </div></td>
    <td className="catalog-actions"><CopyButton text={model.id} label={t("modelCatalog.copyId", { name: model.name })} compact /></td>
  </tr>;
}

export function ModelsPage({ models = [], state }: {
  models?: readonly CustomerModel[];
  state?: { kind: "loading" } | { kind: "unavailable"; retry: () => void };
}) {
  const { t } = useLocale();
  const heading = useId();
  const groups = models.some(model => model.catalogProvider || model.publisher)
    ? groupModels(models, { metadata: model => ({ catalogProvider: model.catalogProvider ?? model.publisher ?? null }) }) : [];

  return <section className="models-page">
    <header className="page-heading"><h1 id={heading}>{t("modelCatalog.title")}</h1></header>
    <section className="table-shell catalog-frame" aria-labelledby={heading}>
      <table className="catalog-table">
        <caption className="sr-only">{t("modelCatalog.table")}</caption>
        <colgroup><col className="catalog-name-col" /><col className="catalog-protocol-col" />{components.map(([component]) => <col key={component} />)}<col className="catalog-context-col" /><col className="catalog-action-col" /></colgroup>
        <thead><tr><th scope="col">{t("common.model")}</th><th scope="col">{t("modelCatalog.protocol")}</th>{components.map(([component, label]) => <th key={component} scope="col">{t(label)}</th>)}<th scope="col">{t("modelCatalog.context")}</th><th scope="col"><span className="sr-only">{t("modelCatalog.actions")}</span></th></tr></thead>
        {groups.map(group => <tbody key={group.id} data-group-id={group.id}>
          <tr className="catalog-company"><th scope="rowgroup" colSpan={8}>{group.provider === "other" ? t("modelCatalog.otherCompany") : group.label}</th></tr>
          {group.models.map(model => <ModelRow key={model.id} model={model} />)}
        </tbody>)}
        {!groups.length && <tbody>
          {models.map(model => <ModelRow key={model.id} model={model} />)}
          {!models.length && <tr className="catalog-empty"><td colSpan={8}>
            {state?.kind === "unavailable" ? <>
              <p role="alert">{t("unavailable.server")}</p>
              <button type="button" className="button" onClick={state.retry}>{t("common.retry")}</button>
            </> : <p role="status">{t(state?.kind === "loading" ? "unavailable.connecting" : "modelCatalog.noModels")}</p>}
          </td></tr>}
        </tbody>}
      </table>
    </section>
  </section>;
}
