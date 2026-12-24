import { useCallback, useState } from "react";
import { readPoolSalePricing } from "@/api/accounts/localAccounts";
import { readRules, rulesByModel, sameSupplierTerms, textProtocolLabels, type Rule } from "@/api/models/catalog";
import { readTariffImpact } from "@/api/owner/ownerEconomics";
import { Dialog } from "@/components/Dialog";
import { OptionMenu } from "@/components/OptionMenu";
import { useLocale } from "@/i18n/LocaleProvider";
import { formatInteger, formatMargin, formatUsd } from "@/i18n/values";
import { ReportStatus, useReportRead } from "@/features/usage/ReportTools";
import { tariffOffers } from "../pricing/tariffOffers";
import "./economics-dialog.css";

export function TariffImpact({ model, onClose }: { model: string; onClose: () => void }) {
  const { t } = useLocale();
  const [selection, select] = useState({ model, source: "" });
  const [retry, refresh] = useState(0);
  const read = useCallback(async (signal: AbortSignal) => {
    void retry;
    const groups = new Map<string, Rule[]>();
    for (const [id, rows] of rulesByModel(await readRules(signal))) {
      const { suppliers, selected } = tariffOffers(rows);
      const offers = suppliers.filter(row => row.supplier_price?.terms && !selected(row, row.supplier_price.terms));
      if (offers.length) groups.set(id, offers);
    }
    return groups;
  }, [retry]);
  const { data, error } = useReportRead(read, "/admin/login");
  const models = data ? [...data.keys()] : [];
  if (selection.model && !data?.has(selection.model)) models.unshift(selection.model);
  const chosen = selection.model || models[0] || "";
  const offers = data?.get(chosen) ?? [];
  const rule = offers.find(row => row.id === selection.source) ?? offers[0];
  const readAccounts = useCallback(async (signal: AbortSignal) => {
    void retry;
    const { accounts } = await readPoolSalePricing(chosen, signal);
    return new Map(accounts.flatMap(account => account.supply ? [[account.supply.source, account] as const] : []));
  }, [chosen, retry]);
  const accounts = useReportRead(offers.some(row => row.account_supply) ? readAccounts : null, "/admin/login");
  const label = (row: Rule) => row.account_supply ? accounts.data?.get(row.source_id)?.label ?? t("common.account") : row.source;
  const reload = () => refresh(n => n + 1);
  function forecast() {
    if (!rule) return <small>{t("economics.noAlternatives")}</small>;
    if (rule.account_supply) {
      if (!accounts.data) return <ReportStatus error={accounts.error} retry={reload} />;
      const terms = accounts.data.get(rule.source_id)?.supply?.terms;
      if (!terms) return <small>{t("accountPricing.routeUnavailable")}</small>;
      // Impact is priced against the saved rule, not an unpublished account discount.
      if (!rule.supplier_price?.terms || !sameSupplierTerms(rule.supplier_price.terms, terms))
        return <small>{t("economics.quoteChanged")}</small>;
    }
    return <ImpactResult rule={rule} retry={reload} />;
  }
  return <Dialog title={t("accountPricing.impact")} className="economics-dialog tariff-impact" onClose={onClose}>
    {!data ? <ReportStatus error={error} retry={reload} /> : <>
      {chosen && <div className="tariff-target">
        {models.length > 1
          ? <OptionMenu label={t("common.model")} value={chosen} onChange={model => select({ model, source: "" })}
              options={models.map(value => ({ value, label: value }))} />
          : <strong><bdi>{chosen}</bdi></strong>}
        {rule && (offers.length > 1
          ? <OptionMenu label={t("connections.source")} value={rule.id} onChange={source => select({ model: rule.model, source })}
              options={offers.map(row => ({ value: row.id, label: label(row),
                detail: row.account_supply ? t("common.account") : row.wire ? textProtocolLabels[row.wire] : t("pool.rotation.api") }))} />
          : <bdi>{label(rule)}</bdi>)}
      </div>}
      {forecast()}
    </>}
  </Dialog>;
}

function ImpactResult({ rule, retry }: { rule: Rule; retry: () => void }) {
  const { t, locale } = useLocale();
  const read = useCallback((signal: AbortSignal) => readTariffImpact(rule, signal), [rule]);
  const { data, error } = useReportRead(read, "/admin/login");
  if (!data) return <ReportStatus error={error} retry={retry} />;
  return <div className="tariff-estimate" aria-live="polite">
    {data.count ? <>
      <small>{t("accountPricing.sample", { count: formatInteger(data.count, locale) })}</small>
      <table>
        <thead><tr><td /><th scope="col">{t("economics.actual")}</th><th scope="col">{t("economics.forecast")}</th></tr></thead>
        <tbody>
          <tr><th scope="row">{t("economics.revenue")}</th><td>{formatUsd(data.previous, locale)}</td>
            <td>{formatUsd(data.proposed, locale)}</td></tr>
          <tr><th scope="row">{t("economics.ratio")}</th><td>{formatMargin(data.previous, data.purchase, locale)}</td>
            <td>{formatMargin(data.proposed, data.purchase, locale)}</td></tr>
        </tbody>
      </table>
      <small>{t("accountPricing.estimateHint")}</small>
    </> : <small>{t("accountPricing.noSample")}</small>}
    <small>{t("accountPricing.affected", { available: data.available, excluded: data.excluded })}</small>
  </div>;
}
