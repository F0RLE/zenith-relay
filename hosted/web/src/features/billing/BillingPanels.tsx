import type { CSSProperties, ReactNode, Ref } from "react";
import { useFormatters } from "@/i18n/format";
import { useLocale } from "@/i18n/LocaleProvider";
import "./billing-history.css";

export type WalletBalance = { available: bigint; reserved?: bigint; inference?: bigint; refund?: bigint };

export function BalancePanel({ balance, children, feedback }: {
  balance: WalletBalance;
  children?: ReactNode;
  feedback?: { amount: string; durationMs: number } | null;
}) {
  const { t } = useLocale();
  const { formatUsd } = useFormatters();
  const { available, reserved = 0n, inference = 0n, refund = 0n } = balance;
  return <div className="balance-panel" data-confirming-topup={!!feedback || undefined}
    style={feedback ? { "--topup-feedback-duration": `${feedback.durationMs}ms` } as CSSProperties : undefined}>
    <div inert={!!feedback}>
      <dl className="topup-balance-row"><dt>{t("billing.availableBalance")}</dt><dd>{formatUsd(available)}</dd></dl>
      {reserved > 0n && <dl className="wallet-reserve-breakdown">
        <dt>{t("refund.totalReserved")}</dt><dd>{formatUsd(reserved)}</dd>
        {inference > 0n && <><dt>{t("refund.inferenceReserved")}</dt><dd>{formatUsd(inference)}</dd></>}
        {refund > 0n && <><dt>{t("refund.refundReserved")}</dt><dd>{formatUsd(refund)}</dd></>}
      </dl>}
      {children}
    </div>
    {feedback && <span className="topup-confirmation" aria-hidden="true"><span>+{feedback.amount}</span></span>}
    {feedback !== undefined && <span className="sr-only" role="status">{feedback && t("billing.receipt", { amount: feedback.amount })}</span>}
  </div>;
}

export const paymentsPerPage = 8;

export function PaymentMethodField({ children }: { children: ReactNode }) {
  const { t } = useLocale();
  return <div className="topup-method-field">
    <span aria-hidden="true">{t("billing.paymentMethod")}</span>
    {children}
  </div>;
}

export function PaymentHistoryPanel({ children, actions, id, className, headingRef, title, Heading = "h3" }: {
  children: ReactNode; actions?: ReactNode; id?: string; className?: string; headingRef?: Ref<HTMLHeadingElement>;
  title?: string; Heading?: "h2" | "h3";
}) {
  const { t } = useLocale();
  const label = title ?? t("billing.paymentHistory");
  return <section className={className ? `payment-panel ${className}` : "payment-panel"} id={id} aria-label={label}>
    <header><Heading ref={headingRef} tabIndex={headingRef ? -1 : undefined}>{label}</Heading>{actions}</header>
    {children}
  </section>;
}

export function PaymentHistoryTable({ children }: { children: ReactNode }) {
  const { t } = useLocale();
  return <div className="table-scroll" role="region" aria-label={t("billing.paymentOperations")}>
    <table className="payment-table">
      <thead><tr>
        <th scope="col">{t("billing.dateUtc")}</th><th scope="col">{t("billing.operation")}</th>
        <th scope="col">{t("common.status")}</th><th scope="col">{t("common.amount")}</th>
      </tr></thead>
      <tbody>{children}</tbody>
    </table>
  </div>;
}
