import { RequestLedger, RequestTokenLine } from "@shared/usage/RequestLedger";
import { uncachedInputTokens } from "@shared/usage/usageMath";
import { useLocale } from "@/i18n/LocaleProvider";
import { useFormatters } from "@/i18n/format";
import type { UsageReceipt } from "./receipt";

export function RequestTokens({ receipt, cacheWrite }: { receipt: UsageReceipt; cacheWrite: bigint | null }) {
  const { t } = useLocale();
  const { formatInteger } = useFormatters();
  const { image, input, output, total, cached, quality } = receipt;
  if (image) return <section className="request-image-count" aria-label={t("receipt.generatedImages")}>
    <span>{t("receipt.generatedImages")}</span><strong>{formatInteger(image.count)}</strong>
  </section>;
  if (quality === "unknown") return receipt.status === "completed"
    ? <p className="receipt-usage-note">{t("request.tokensUnknown")}</p> : null;

  const ordinary = uncachedInputTokens(input, cached, cacheWrite);
  return <div className="receipt-usage">
    <RequestLedger caption={t("common.tokens")} category={t("common.tokens")} quantity={t("request.quantity")}
      input={input} output={output} count={total}
      total={{ label: t("usage.totalTokens"), count: formatInteger(total) }}>
      <tbody>
        <RequestTokenLine group label={t("usage.inputTokens")} count={formatInteger(input)} />
        {ordinary != null && <RequestTokenLine label={t("request.standardInput")} count={formatInteger(ordinary)} />}
        {cached != null && <RequestTokenLine label={t("request.readFromCache")} count={formatInteger(cached)} />}
        {cacheWrite != null && <RequestTokenLine label={t("request.writtenToCache")} count={formatInteger(cacheWrite)} />}
      </tbody>
      <tbody><RequestTokenLine group label={t("usage.outputTokens")} count={formatInteger(output)} /></tbody>
    </RequestLedger>
    {quality === "partial" && <small className="receipt-usage-note">{t("receipt.partial")}</small>}
  </div>;
}
