import { componentTokens, componentTotal, tokenTotal } from "./model";
import type { ComponentId, RequestRecord } from "./model";
import { useLocale } from "../../i18n/LocaleProvider";
import { useFormatters } from "../../i18n/format";

export function RequestTokens({ record }: { record: RequestRecord }) {
  const { tokens, billing } = record;
  const quantities = componentTokens(tokens);
  const sum = componentTotal(billing.components);
  const mismatch = sum !== null && billing.postedMicroUsd !== null && sum !== billing.postedMicroUsd;
  return <RequestTokenLedger counts={{ ...quantities, total: tokenTotal(tokens), inputTotal: tokens.input, reasoning: tokens.reasoning,
    visible: tokens.output === null || tokens.reasoning === null ? null : tokens.output - tokens.reasoning }}
    costs={{ ...billing.components, inputTotal: componentTotal({ ...billing.components, output: 0n }) }} mismatch={mismatch} />;
}

type TokenCount = number | bigint | null;

export function RequestTokenLedger({ counts, costs, mismatch = false }: {
  counts: Record<ComponentId | "total" | "inputTotal" | "reasoning" | "visible", TokenCount>;
  costs?: Record<ComponentId | "inputTotal", bigint | null>;
  mismatch?: boolean;
}) {
  const { t } = useLocale();
  const { formatInteger, formatUsd } = useFormatters();
  const chargeLine = (id: ComponentId, label: string) => <div className="token-row" key={id}>
    <dt>{label}</dt><dd>{formatInteger(counts[id])}</dd>
    <dd className="token-charge" aria-label={t("request.componentCost", { label })}>{formatUsd(costs?.[id] ?? null)}</dd>
  </div>;

  return <section className="request-token-details" aria-label={t("common.tokens")}>
    <div className="request-token-header">
      <dl className="request-token-total"><div><dt>{t("usage.totalTokens")}</dt><dd>{formatInteger(counts.total)}</dd></div></dl>
      <span aria-hidden="true">{t("request.quantity")}</span><span aria-hidden="true">{t("request.cost")}</span>
    </div>
    <div className="token-grid">
      <dl className="token-group">
        <div className="token-heading"><dt>{t("usage.inputTokens")}</dt><dd>{formatInteger(counts.inputTotal)}</dd><dd className="token-charge">{formatUsd(costs?.inputTotal ?? null)}</dd></div>
        {chargeLine("input", t("request.standardInput"))}{chargeLine("cacheRead", t("request.readFromCache"))}{chargeLine("cacheWrite", t("request.writtenToCache"))}
      </dl>
      <dl className="token-group">
        <div className="token-heading"><dt>{t("usage.outputTokens")}</dt><dd>{formatInteger(counts.output)}</dd><dd className="token-charge">{formatUsd(costs?.output ?? null)}</dd></div>
        <div className="token-row"><dt>{t("request.visibleOutput")}</dt><dd>{formatInteger(counts.visible)}</dd><dd className="token-included">{costs ? t("request.included") : "—"}</dd></div>
        <div className="token-row"><dt>{t("request.reasoning")}</dt><dd>{formatInteger(counts.reasoning)}</dd><dd className="token-included">{costs ? t("request.included") : "—"}</dd></div>
      </dl>
    </div>
    {mismatch && <p role="alert" className="error-note">{t("request.costMismatch")}</p>}
  </section>;
}
