import { useEffect, useRef, useState } from "react";
import { readPurchaseLimit, type PurchaseLimit } from "@/api/billing/purchaseLimit";
import { WorkspacePending } from "@/components/WorkspacePending";
import type { Locale } from "@/i18n/catalog";
import { useLocale } from "@/i18n/LocaleProvider";
import { formatUsdCode } from "@/i18n/values";
import { SourceMetricRow } from "./OwnerSourceBody";

function purchaseMoney(n: bigint, locale: Locale) {
  const digits = (n % 1_000_000n).toString().padStart(6, "0").replace(/0+$/, "").length;
  return formatUsdCode(n, Math.max(2, digits), locale);
}

function PurchaseLimitSummary({ view }: { view: PurchaseLimit }) {
  const { t, locale } = useLocale();
  const month = new Intl.DateTimeFormat(locale, { month: "long", year: "numeric", timeZone: "UTC" })
    .format(new Date(view.month_utc));
  return <>
    <time dateTime={view.month_utc.slice(0, 7)}>{t("purchaseLimit.monthUtc", { month })}</time>
    <dl className="owner-account-values">
      <div><dt>{t("purchaseLimit.spent")}</dt><dd>{purchaseMoney(view.accounted, locale)}</dd></div>
      <div><dt>{t("purchaseLimit.outstanding")}</dt><dd>{purchaseMoney(view.outstanding, locale)}</dd></div>
      {view.remaining !== null && <div><dt>{t("purchaseLimit.remaining")}</dt><dd>{purchaseMoney(view.remaining, locale)}</dd></div>}
    </dl>
    {view.unpriced && <small>{t("purchaseLimit.unpriced")}</small>}
  </>;
}

export function SourceSpending({ source, revision, compact = false }: { source: string; revision: number; compact?: boolean }) {
  const { t, locale } = useLocale();
  const root = useRef<HTMLDivElement>(null);
  const [visible, setVisible] = useState(false);
  const [view, setView] = useState<PurchaseLimit | null>();
  useEffect(() => {
    if (!root.current) return;
    const observer = new IntersectionObserver(entries => {
      if (entries.some(entry => entry.isIntersecting)) {
        observer.disconnect();
        setVisible(true);
      }
    });
    observer.observe(root.current);
    return () => observer.disconnect();
  }, []);
  useEffect(() => {
    if (!visible) return;
    const controller = new AbortController();
    void readPurchaseLimit(source, AbortSignal.any([controller.signal, AbortSignal.timeout(6000)]))
      .then(result => { if (!controller.signal.aborted) setView(result); })
      .catch(() => { if (!controller.signal.aborted) setView(null); });
    return () => controller.abort();
  }, [source, revision, visible]);
  return <div ref={root} className="owner-source-costs" data-compact={compact || undefined} aria-busy={view === undefined || undefined}>
    {compact ? <SourceMetricRow metrics={[
      { label: t("source.balance.wallet"), hint: t("source.balanceNotReported") },
      { label: t("purchaseLimit.spent"), value: view ? purchaseMoney(view.accounted, locale) : undefined,
        hint: view ? t("source.accountedSpending", { month: view.month_utc.slice(0, 7) })
          : t(view === null ? "purchaseLimit.spendingReadFailed" : "unavailable.connecting") },
    ]} /> :
    <>
    {view ? <PurchaseLimitSummary view={view} />
      : view === null ? <small role="status">{t("purchaseLimit.spendingReadFailed")}</small> : <WorkspacePending blocksNavigation={false} />}
    </>}
  </div>;
}
