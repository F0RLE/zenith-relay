import { useTranslation } from "react-i18next";
import { RequestLedger, RequestTokenLine } from "@shared/usage/RequestLedger";
import type { ApiEquivalentSummary } from "@/features/relay/api/types";
import { formatFullNumber } from "@/features/relay/usageTotals";
import { usageBreakdown } from "./usageBreakdown";
import type { UsageRow } from "./usageData";
import { formatUsageApiEquivalent } from "@/features/relay/usageFormatting";

export function RequestTokenLedger({ row }: { row: UsageRow }) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage ?? i18n.language;
  const usage = usageBreakdown({ ...row, totalTokens: row.tokens });
  const { apiEquivalentBreakdown: parts, imageUsage: image } = row;
  const hasCosts = parts && Object.values(parts).some(part => part != null);
  if (!hasCosts && Object.values(usage).every((v) => v == null)) return null;

  function line(label: string, count: number | null | undefined, cost?: ApiEquivalentSummary | null, kind: "group" | "included" | "part" = "part") {
    // A per-image fee can be known even when the token count is absent.
    if (count == null && !(cost && cost.microUsd > 0)) return null;
    const included = kind === "included";
    const hint = included ? t(label === "imageCachedInput" ? "usage.imageCacheIncluded" : "usage.outputPriceIncludedHint")
      : cost ? t("usage.requestApiEquivalentHint", { count: cost.unpricedTokens }) : t("usage.tokenPriceUnavailable");
    return <RequestTokenLine label={t(`usage.${label}`)} count={count == null ? "—" : formatFullNumber(count, locale)}
      group={kind === "group"} hint={hint} included={included}
      {...(hasCosts && { cost: included ? t("usage.outputPriceIncluded") : cost ? formatUsageApiEquivalent(cost, locale, 6) : "—" })} />;
  }
  return <RequestLedger caption={t("usage.requestSections.ledger")} category={t("usage.requestSections.category")}
    quantity={t("usage.tokens")} {...(hasCosts && { cost: t("usage.apiEquivalent") })}
    input={usage.inputTotal} output={usage.outputTotal} count={usage.total}
    total={{ label: t("usage.totalTokens"), count: usage.total == null ? "—" : formatFullNumber(usage.total, locale) }}>
      <tbody>
        {line("inputTokens", usage.inputTotal, parts?.input, "group")}
        {image ? <>
          {line("imageTextInput", image.inputTextTokens, parts?.image?.inputText)}
          {line("imageImageInput", image.inputImageTokens, parts?.image?.inputImage)}
          {line("imageSvgInput", image.svgUsage?.inputTokens, parts?.image?.svgInput)}
          {line("imageCachedInput", image.cachedInputTokens, null, "included")}
        </> : <>
          {usage.uncachedInput != null && usage.uncachedInput > 0 ? line("uncachedInputTokens", usage.uncachedInput, parts?.uncachedInput) : null}
          {line("cachedInputTokens", usage.cacheRead, parts?.cacheRead)}
          {line("cacheWriteInputTokens", usage.cacheWrite, parts?.cacheWrite)}
        </>}
      </tbody>
      <tbody>
        {line("outputTokens", usage.outputTotal, parts?.output, "group")}
        {image ? <>
          {line("imageImageOutput", image.outputImageTokens, parts?.image?.outputImage)}
          {image.outputTextTokens ? line("imageTextOutput", image.outputTextTokens, parts?.image?.outputText) : null}
          {line("imageSvgOutput", image.svgUsage?.outputTokens, parts?.image?.svgOutput)}
        </> : null}
        {usage.reasoning != null && usage.reasoning > 0 ? <>
          {line("visibleOutputTokens", usage.visibleOutput, null, "included")}
          {line("reasoningTokens", usage.reasoning, null, "included")}
        </> : null}
      </tbody>
  </RequestLedger>;
}
