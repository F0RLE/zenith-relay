import { useLayoutEffect, useRef, useState } from "react";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { readTopUp, type TopUp } from "@/api/billing/checkout";
import { ControlError } from "@/api/control";
import { changeFailure } from "@/features/changeFailure";
import { formatMicroUsdInput, microUsdPerCent, parseCreditInput } from "@/api/moneyInput";
import { refundIsOpen, refundLabels, requestRefund } from "@/api/billing/refunds";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { customerWalletEntryPath } from "../app/routes";
import { useFormatters } from "@/i18n/format";
import { readPendingAmountOperation, storeAmountOperation } from "./pendingAmountOperation";
import "./refunds.css";

export function OwnRefund({ payment, csrf, workspace, disabled, onUpdate }: {
  payment: TopUp; csrf: string; workspace: string; disabled: boolean; onUpdate: (p: TopUp) => void;
}) {
  const { t } = useLocale();
  const { formatUsd: money } = useFormatters();
  const storage = `relay.pendingRefund.${workspace}.${payment.id}`;
  const [attempt, setAttempt] = useState(() => {
    const saved = readPendingAmountOperation(storage);
    return saved && saved.amount <= payment.amount && saved.amount % microUsdPerCent === 0n ? saved : undefined;
  });
  const [editing, setEditing] = useState(!!attempt);
  const [input, setInput] = useState(() => attempt ? formatMicroUsdInput(attempt.amount, 2) : "");
  const [pending, setPending] = useState(false);
  const [problem, setProblem] = useState<MessageKey>();
  const [confirmed, setConfirmed] = useState<Awaited<ReturnType<typeof requestRefund>>>();
  const running = useRef(false);
  const trigger = useRef<HTMLButtonElement>(null), field = useRef<HTMLInputElement>(null);
  const status = useRef<HTMLSpanElement>(null);
  const focusResult = useRef(false);
  const current = confirmed ?? payment.refund;
  const canRequest = !confirmed && payment.refundable > 0n && (!current || !refundIsOpen(current.state));
  const amount = parseCreditInput(input);
  const valid = amount !== null && amount > 0n && amount <= payment.refundable;
  const issue = problem ?? (attempt && editing && !pending ? "refund.unconfirmed" : undefined);

  useLayoutEffect(() => {
    const node = status.current;
    if (!focusResult.current || !node) return;
    focusResult.current = false;
    if (document.activeElement === document.body || node.closest(".payment-refund")?.contains(document.activeElement))
      node.focus({ preventScroll: true });
  }, [current]);

  async function refreshRefund(result: Awaited<ReturnType<typeof requestRefund>>) {
    try {
      const updated = await readTopUp(payment.id);
      if (updated.refund?.id !== result.id || updated.refund.amount !== result.amount)
        throw new Error("Missing refund status");
      focusResult.current = true;
      onUpdate(updated);
      setConfirmed(undefined); setProblem(undefined);
    } catch (error) {
      if (error instanceof ControlError && error.status === 401) { location.replace("/login"); return; }
      setProblem("refund.refreshFailed");
    }
  }

  async function submit() {
    if (running.current || disabled) return;
    if (confirmed) {
      running.current = true; setPending(true);
      try { await refreshRefund(confirmed); }
      finally { running.current = false; setPending(false); }
      return;
    }
    const op = attempt ?? (canRequest && valid ? { operation: crypto.randomUUID(), amount } : undefined);
    if (!op) return;
    running.current = true; setPending(true); setProblem(undefined);
    setAttempt(op);
    storeAmountOperation(storage, op, true);
    try {
      const result = await requestRefund(csrf, payment.id, op.operation, op.amount);
      focusResult.current = true;
      setConfirmed(result);
      storeAmountOperation(storage, op, false);
      setAttempt(undefined); setInput(""); setEditing(false);
      await refreshRefund(result);
    } catch (e) {
      if (e instanceof ControlError && e.status === 401) { location.replace("/login"); return; }
      if (e instanceof ControlError && (e.code === "refund_remainder" || e.code === "refund_conflict")) {
        storeAmountOperation(storage, op, false);
        setAttempt(undefined);
        setProblem(e.code === "refund_remainder" ? "refund.remainderChanged" : "refund.changed");
        try { onUpdate(await readTopUp(payment.id)); }
        catch (readError) {
          if (readError instanceof ControlError && readError.status === 401) location.replace("/login");
        }
      } else if (e instanceof ControlError && (e.code === "refund_closed" || e.code === "invalid_refund")) {
        storeAmountOperation(storage, op, false);
        setAttempt(undefined); setProblem(changeFailure(e, "refund.changed"));
      }
    } finally { running.current = false; setPending(false); }
  }

  const canEdit = canRequest || !!attempt;
  if (!current && !canEdit) return null;
  return <div className="payment-refund" aria-busy={pending}>
    <div className="refund-line">
      {current && <span ref={status} tabIndex={-1} className="refund-state" data-state={current.state}>
        {t(refundLabels[current.state])} · {money(current.amount)}</span>}
      {current?.receipt && current.state === "succeeded" && <a className="entry-account-link checkout-receipt"
        href={customerWalletEntryPath(current.receipt)}>{t("refund.receipt")}</a>}
      {canEdit && !editing && <button type="button" className="button refund-trigger" ref={trigger} disabled={disabled}
        onClick={() => { setEditing(true); requestAnimationFrame(() => field.current?.focus()); }}>
        {t(attempt ? "common.retry" : "refund.request")}</button>}
    </div>
    {editing && canEdit && <form className="owner-setup-form refund-form" onSubmit={e => { e.preventDefault(); void submit(); }}>
      <label className="checkout-field">{t("refund.amount")}
        <input ref={field} inputMode="decimal" maxLength={8} autoComplete="off" value={input}
          disabled={disabled || pending || !!attempt} aria-invalid={!attempt && !!input && !valid}
          onChange={e => { setInput(e.target.value); setProblem(undefined); }} />
      </label>
      <small>{t("refund.limit", { amount: money(payment.refundable) })}</small>
      <div className="refund-actions">
        <button type="button" className="button" disabled={disabled || pending} onClick={() => {
          setEditing(false); setProblem(undefined);
          requestAnimationFrame(() => trigger.current?.focus());
        }}>{t("common.cancel")}</button>
        <button type="submit" className="button primary-button" disabled={disabled || pending || (!valid && !attempt)}>
          {t(attempt ? "common.retry" : "refund.sendRequest")}</button>
      </div>
    </form>}
    {issue && <FailureNotice message={t(issue)}>
      {confirmed && <button type="button" className="button" disabled={disabled || pending}
        onClick={() => void submit()}>{t("checkout.checkStatus")}</button>}
    </FailureNotice>}
  </div>;
}
