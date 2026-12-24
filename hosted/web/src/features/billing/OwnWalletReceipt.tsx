import { useCallback, useState } from "react";
import { isUuid } from "@/api/control";
import { readWalletReceipt } from "@/api/usage/history";
import { ChevronLeft, Wallet } from "@/components/Icons";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { useLocale } from "@/i18n/LocaleProvider";
import { useFormatters } from "@/i18n/format";
import { customerProfilePath } from "../app/routes";
import { ReportStatus, useReportRead } from "../usage/ReportTools";

const entries = { payment_credit: "billing.credited", request_hold: "receipt.hold",
  request_close: "receipt.closed", request_credit: "receipt.credit", refund_hold: "refund.held",
  refund_paid: "billing.paymentRefund", refund_release: "refund.released", referral_welcome: "referral.welcomeCredit",
  referral_transfer: "referral.transferCredit", referral_reversal: "referral.reversal" } as const;

export function OwnWalletReceipt({ id, refresh }: { id: string; refresh: number }) {
  const { t } = useLocale();
  const { formatUsd, formatUtcMinute } = useFormatters();
  const [retry, setRetry] = useState(0);
  const valid = isUuid(id);
  const load = useCallback((signal: AbortSignal) => readWalletReceipt(id, signal), [id, retry, refresh]);
  const { data, error } = useReportRead(valid ? load : null);
  const entry = data?.entry;
  return <section className="payment-panel wallet-receipt" aria-labelledby="wallet-receipt-heading">
    <header>
      <h3 id="wallet-receipt-heading">{t("receipt.walletEntry")}</h3>
      <a className="icon-button" href={customerProfilePath} aria-label={t("billing.paymentHistory")}
        data-relay-tooltip={t("billing.paymentHistory")}><ChevronLeft aria-hidden="true" /></a>
    </header>
    <div className="wallet-receipt-content">
      {!data ? <ReportStatus error={valid ? error : "invalid_filter"}
        retry={valid ? () => setRetry(v => v + 1) : () => location.assign(customerProfilePath)} />
        : !entry ? <WorkspaceEmpty compact icon={Wallet} title={t("receipt.noEntries")} />
        : <ul className="own-key-list"><li>
          <div className="own-key-detail"><strong>{t(entries[entry.type])}</strong><span>{formatUtcMinute(entry.at)}</span>
            {entry.requestId && <a className="entry-account-link" href={"/app/usage?id=" + entry.requestId}>{t("usage.requestIdentifier")}</a>}</div>
          <span className="wallet-receipt-amount">{["request_credit", "referral_welcome", "referral_transfer"].includes(entry.type) ? "+" : ""}
            {formatUsd(entry.type === "refund_paid" || entry.type === "referral_reversal" ? -entry.amount : entry.amount)}</span>
        </li></ul>}
    </div>
  </section>;
}
