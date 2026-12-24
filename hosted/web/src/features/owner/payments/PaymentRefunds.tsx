import { useEffect, useRef, useState } from "react";
import { ControlError, isUuid, readControlOnce } from "@/api/control";
import { readFailure } from "@/features/changeFailure";
import { customerCasePath } from "@/api/customer/customerAccess";
import { OwnerConfirmationCancelled, ownerConfirmationMessage, type readOwnerOverview } from "@/api/owner/ownerSession";
import { readRefundCases, refundLabels, reviewRefund, type RefundAction } from "@/api/billing/refunds";
import { CreditCard, RefreshCw } from "@/components/Icons";
import { WorkspaceEmpty } from "@/components/WorkspaceEmpty";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { useFormatters } from "@/i18n/format";
import type { MessageKey } from "@/i18n/types";
import "@/features/billing/refunds.css";

type Session = Awaited<ReturnType<typeof readOwnerOverview>>;
type Review = { id: string; operation: string; action: RefundAction };
type Page = Awaited<ReturnType<typeof readRefundCases>>;
const problems: Record<string, MessageKey> = {
  refund_balance: "refund.insufficient", refund_conflict: "refund.changed", refund_remainder: "refund.remainderChanged",
  refund_closed: "refund.closed",
};

export function PaymentRefunds({ session, search }: { session: Session; search: string }) {
  const { t } = useLocale();
  const { formatUsdCode, formatUtcMinute } = useFormatters();
  const payment = new URLSearchParams(search).get("payment_id");
  const valid = payment === null || isUuid(payment);
  const [before, setBefore] = useState<string>();
  const [page, setPage] = useState<Page>();
  const [problem, setProblem] = useState<MessageKey>();
  const [decision, setDecision] = useState<"refund.reviewUnconfirmed" | "refund.reviewRefreshFailed">();
  const [confirm, setConfirm] = useState<Review>();
  const [busy, setBusy] = useState(false);
  const running = useRef(false), heading = useRef<HTMLHeadingElement>(null);

  function denied(err: unknown) {
    if (err instanceof ControlError && err.status === 401) { location.replace("/admin/login"); return true; }
    return false;
  }

  useEffect(() => valid ? readControlOnce(signal => readRefundCases(payment, undefined, signal), setPage, err => {
    if (!denied(err)) setProblem(readFailure(err));
  }) : undefined, [payment, valid]);

  async function run(fn: () => Promise<void>, applying = false) {
    if (running.current) return;
    running.current = true; setBusy(true); setProblem(undefined);
    try { await fn(); }
    catch (err) {
      if (err instanceof OwnerConfirmationCancelled || denied(err)) return;
      const message = ownerConfirmationMessage(err) ?? (err instanceof ControlError && err.code && Object.hasOwn(problems, err.code)
        ? problems[err.code] : undefined);
      if (applying && !message) {
        // Do not offer the opposite decision against a possibly stale request.
        setPage(undefined);
        setDecision("refund.reviewUnconfirmed");
        requestAnimationFrame(() => heading.current?.focus());
      } else setProblem(message ?? readFailure(err));
    } finally { running.current = false; setBusy(false); }
  }

  async function load(cursor: string | undefined) {
    const next = await readRefundCases(payment, cursor);
    setPage(next); setBefore(cursor); setDecision(undefined);
    if (decision !== "refund.reviewUnconfirmed" || !next.items.some(r => r.id === confirm?.id && r.state === "requested"))
      setConfirm(undefined);
  }

  function apply(command: Review) {
    void run(async () => {
      await reviewRefund(session.csrf, command.id, command.operation, command.action);
      try { await load(before); }
      catch (error) {
        if (denied(error)) return;
        // The server confirmed the decision, not completion of the transfer.
        setConfirm(undefined);
        setPage(undefined);
        setDecision("refund.reviewRefreshFailed");
      }
      requestAnimationFrame(() => heading.current?.focus());
    }, true);
  }

  const pending = !page && !problem && !decision && valid;
  return <section className="owner-refunds" aria-label={t("refund.title")} aria-busy={busy || pending}>
    <div className="owner-refund-header">
      <h2 ref={heading} tabIndex={-1}>{t("refund.requests")}</h2>
      {valid && <button type="button" className="button refund-refresh" aria-label={t("refund.refresh")} data-relay-tooltip={t("refund.refresh")}
        disabled={busy || pending} onClick={() => void run(() => load(before))}><RefreshCw aria-hidden="true" /></button>}
    </div>
    {!valid && <FailureNotice message={t("refund.invalidPayment")} />}
    {payment !== null && <a className="entry-account-link" href="/admin/payments">{t("refund.all")}</a>}
    {(decision || problem) && <FailureNotice message={<>
      {decision && <div>{t(decision)}</div>}
      {problem && <div>{t(problem)}</div>}
    </>} />}
    {pending && <WorkspacePending as="p" />}
    {page && !page.items.length && <WorkspaceEmpty icon={CreditCard} title={t("refund.empty")} />}
    {!!page?.items.length && <ul className="own-key-list">{page.items.map(r => {
      const amount = formatUsdCode(r.amount, 2);
      const selected = confirm?.id === r.id ? confirm : undefined;
      const start = (action: RefundAction) => {
        setProblem(undefined); setConfirm({ id: r.id, action, operation: crypto.randomUUID() });
      };
      return <li key={r.id}>
        <div className="own-key-detail">
          <strong>{r.label}</strong>
          <span>{formatUtcMinute(r.at)}</span>
          <a className="entry-account-link refund-id" href={"/admin/payments?payment_id=" + r.paymentId}>{r.paymentId}</a>
          <a className="entry-account-link" href={customerCasePath(r.workspace)}
            aria-label={t("access.openCase", { id: r.workspace })}>{t("access.case")}</a>
        </div>
        <div className="own-key-tools">
          <strong>{amount}</strong>
          <div className="refund-state" data-state={r.state}>{t(refundLabels[r.state])}</div>
        </div>
        {r.state === "requested" && <div className="owner-refund-confirm">
          {selected ? <>
            <p>{t(selected.action === "approve" ? "refund.approveQuestion" : "refund.declineQuestion", { amount })}</p>
            <div className="refund-actions">
              <button type="button" autoFocus className="key-button key-secondary" disabled={busy} onClick={() => {
                setConfirm(undefined); setProblem(undefined);
                requestAnimationFrame(() => document.getElementById(`${r.id}-${selected.action}`)?.focus());
              }}>{t("common.cancel")}</button>
              <button type="button" className={`key-button ${selected.action === "approve" ? "key-primary" : "key-secondary"}`}
                disabled={busy} onClick={() => apply(selected)}>
                {t(selected.action === "approve" ? "refund.confirmApprove" : "refund.confirmDecline")}</button>
            </div>
          </> : <div className="refund-actions">
            <button id={`${r.id}-approve`} type="button" className="key-button key-secondary" disabled={busy}
              onClick={() => start("approve")}>{t("refund.approve")}</button>
            <button id={`${r.id}-decline`} type="button" className="button" disabled={busy}
              onClick={() => start("decline")}>{t("refund.decline")}</button>
          </div>}
        </div>}
      </li>;
    })}</ul>}
    {(before || page?.next) && <div className="refund-actions refund-pager">
      {before && <button type="button" className="button" disabled={busy}
        onClick={() => void run(() => load(undefined))}>{t("refund.newest")}</button>}
      {page?.next && <button type="button" className="button" disabled={busy}
        onClick={() => void run(() => load(page.next!))}>{t("pagination.nextPage")}</button>}
    </div>}
  </section>;
}
