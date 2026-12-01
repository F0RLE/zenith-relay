import { useCallback, useState } from "react";
import { uuidText } from "../../api/control";
import { readWalletHistory } from "../../api/history";
import type { Hours } from "../../api/usageReport";
import { Wallet } from "../../components/Icons";
import { WorkspaceEmpty } from "../../components/WorkspaceEmpty";
import { useLocale } from "../../i18n/LocaleProvider";
import { customerProfilePath } from "../app/routes";
import { ReportPeriods, ReportStatus, useReportRead } from "./ReportTools";
import { useFormatters } from "../../i18n/format";

const entries = { payment_credit: "billing.credited", request_hold: "receipt.hold",
  request_close: "receipt.closed", request_credit: "receipt.credit", refund_hold: "refund.held",
  refund_paid: "billing.paymentRefund", refund_release: "refund.released", referral_welcome: "referral.welcomeCredit",
  referral_transfer: "referral.transferCredit", referral_reversal: "referral.reversal" } as const;

export function OwnWalletHistory({ refresh = 0 }: { refresh?: number }) {
  const { t } = useLocale();
  const { formatUsd, formatUtcMinute } = useFormatters();
  const [hours, setHours] = useState<Hours>(24), [before, setBefore] = useState<string>();
  const [retry, setRetry] = useState(0);
  const requested = new URLSearchParams(location.search).get("id");
  const valid = requested === null || uuidText.test(requested);
  const load = useCallback((signal: AbortSignal) =>
    readWalletHistory(hours, requested ? { id: requested } : before ? { before } : {}, signal), [hours, before, requested, retry, refresh]);
  const { data, error } = useReportRead(valid ? load : null);
  return <section className="own-history" aria-label={t("nav.balance")}>
    {!requested && <ReportPeriods hours={hours} onChange={h => { setBefore(undefined); setHours(h); }} />}
    {!data ? <ReportStatus error={valid ? error : "invalid_filter"}
      retry={valid ? () => setRetry(v => v + 1) : () => location.assign(customerProfilePath)} />
      : !data.items.length ? <WorkspaceEmpty compact icon={Wallet} title={t("receipt.noEntries")} />
      : <ul className="own-key-list">{data.items.map(v => <li key={v.id}>
        <div className="own-key-detail"><strong>{t(entries[v.type])}</strong><span>{formatUtcMinute(v.at)}</span>
          {v.requestId && <a className="entry-account-link" href={"/app/usage?id=" + v.requestId}>{t("usage.requestIdentifier")}</a>}</div>
        <span className="wallet-history-amount">{["request_credit", "referral_welcome", "referral_transfer"].includes(v.type) ? "+" : ""}
          {formatUsd(v.type === "refund_paid" || v.type === "referral_reversal" ? -v.amount : v.amount)}</span>
      </li>)}</ul>}
    {data?.next && <button type="button" className="button" onClick={() => { if (data.next) setBefore(data.next); }}>{t("pagination.nextPage")}</button>}
    {(before || requested) && <a className="entry-account-link" href={customerProfilePath}>{t("nav.balance")}</a>}
  </section>;
}
